use super::recheck_storage::{Root, Stamp, pin_root_identity, stamp};
use super::*;
use librqbit::storage::filesystem::OurFileExt;
use sha1w::{ISha1, Sha1};

const CHANGED: &str = "La carpeta elegida ha cambiado. Vuelve a seleccionarla.";
const NOT_FOUND: &str = "Elige la carpeta de esta transferencia o la carpeta que la contiene.";
const NO_PIECE: &str = "No se ha encontrado ninguna pieza completa que coincida con este torrent.";
const PENDING: &str = "Reinicia RustTorrent o cancela el cambio de carpeta antes de reintentar.";

struct Entry {
    path: Option<PathBuf>,
    offset: u64,
    len: u64,
    before: Option<Stamp>,
}

impl Entry {
    fn open(&self, root: &Root) -> Result<Option<fs::File>> {
        let path = self.path.as_deref().context("El torrent contiene un archivo de relleno.")?;
        let file = root.read_manifest(path)?;
        let current = file.as_ref().map(stamp).transpose()?;
        ensure!(current == self.before, CHANGED);
        Ok(file)
    }
}

pub(crate) struct VerifiedRelink {
    pub(crate) path: PathBuf,
    pub(crate) identity: (u64, u64),
    root: Root,
    _pin: fs::File,
    entries: Arc<[Entry]>,
}

impl VerifiedRelink {
    pub(crate) fn validate(&self) -> Result<()> {
        self.validate_with(|| Ok(()))
    }

    fn validate_with(&self, checkpoint: impl Fn() -> Result<()>) -> Result<()> {
        self.root.ensure_current()?;
        for entry in self.entries.iter().filter(|entry| entry.path.is_some()) {
            checkpoint()?;
            entry.open(&self.root)?;
        }
        self.root.ensure_current()
    }

    pub(super) fn storage(&self) -> Result<FilesystemStorage> {
        self.validate()?;
        let root = self.root.clone();
        let entries = self.entries.clone();
        Ok(FilesystemStorage::for_recheck(self.path.clone(), entries.len(), Arc::new(move |i, write, previous| {
            let entry = entries.get(i).context(CHANGED)?;
            let path = entry.path.as_deref().context(CHANGED)?;
            if write {
                if let Some(previous) = previous {
                    ensure!(Some(stamp(previous)?) == entry.before, CHANGED);
                }
                // A formerly absent leaf must still be absent. Never adopt a
                // new file that appeared between the scan and a peer write.
                root.write_manifest(path, entry.before.as_ref())
            } else {
                entry.open(&root)?.ok_or_else(|| std::io::Error::from(ErrorKind::NotFound).into())
            }
        })))
    }
}

#[cfg(test)]
pub(crate) fn validate_relink_candidate(hash: &str, torrent_bytes: &[u8], picked: &Path) -> Result<VerifiedRelink> {
    validate_relink_candidate_with(hash, torrent_bytes, picked, || Ok(()))
}

pub(crate) fn validate_relink_candidate_with(
    hash: &str,
    torrent_bytes: &[u8],
    picked: &Path,
    checkpoint: impl Fn() -> Result<()>,
) -> Result<VerifiedRelink> {
    inspect_candidate(hash, torrent_bytes, picked, None, checkpoint)
}

pub(super) fn storage_on_return(shared: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<FilesystemStorage> {
    inspect_candidate(&shared.info_hash.as_string(), &meta.torrent_bytes, shared.output_folder(),
        shared.storage_folder_id(), || Ok(()))?.storage()
}

fn inspect_candidate(
    hash: &str, torrent_bytes: &[u8], picked: &Path,
    expected_identity: Option<(u64, u64)>, checkpoint: impl Fn() -> Result<()>,
) -> Result<VerifiedRelink> {
    checkpoint()?;
    let torrent = crate::imports::parse_torrent(torrent_bytes).map_err(anyhow::Error::msg)?;
    ensure!(torrent.info_hash.as_string() == hash, "El índice no corresponde a esta descarga.");
    let info = torrent.info.data;
    let sizes = info.length.into_iter().chain(info.files.iter().flatten().map(|file| file.length));
    ensure!(crate::imports::matches_piece_table(sizes, info.piece_length, info.pieces.0.len()),
        "Los metadatos de este torrent no son válidos.");
    let info = info.validate()?;
    let picked = if picked.file_name().and_then(|s| s.to_str()) == Some(hash) {
        picked.to_owned()
    } else {
        picked.join(hash)
    };
    // Open the supplied spelling before canonicalizing it; canonicalization
    // alone could silently resolve a junction or symbolic link.
    let original = Root::at(&picked).context(NOT_FOUND)?;
    let path = existing_root(&picked)?;
    ensure!(path.file_name().and_then(|s| s.to_str()) == Some(hash), NOT_FOUND);
    let root = Root::at(&path)?;
    let (identity, pin) = pin_root_identity(&path).context(CHANGED)?;
    ensure!(original.same_root(&root) && root.identity() == identity, CHANGED);
    if expected_identity.is_some_and(|expected| expected != identity) {
        return Err(anyhow::anyhow!("La ruta original pertenece ahora a otra carpeta. Localiza la carpeta de la transferencia.")
            .context(SAVED_FOLDER_UNAVAILABLE));
    }
    root.ensure_current()?;

    let mut entries = Vec::new();
    let mut names = HashSet::new();
    for entry in info.iter_file_details_ext() {
        checkpoint()?;
        let file = entry.details;
        let (name, before) = if file.attrs().padding {
            (None, None)
        } else {
            ensure!(!file.attrs().symlink, "El torrent contiene enlaces simbólicos");
            for component in file.filename.iter_components() {
                check_component(&component)?;
            }
            let name = file.filename.to_pathbuf();
            ensure!(names.insert(PathBuf::from(name.to_string_lossy().to_lowercase())), "El torrent contiene nombres de archivo duplicados");
            let before = root.read_manifest(&name)?.as_ref().map(stamp).transpose()?;
            ensure!(before.as_ref().is_none_or(|s| s.len() <= file.len),
                "Un archivo de la carpeta supera el tamaño indicado en el torrent.");
            (Some(name), before)
        };
        entries.push(Entry { path: name, offset: entry.offset, len: file.len, before });
    }
    for name in &names {
        ensure!(!name.ancestors().skip(1).any(|parent| names.contains(parent)),
            "El índice usa una misma ruta como archivo y carpeta.");
    }
    let proof = VerifiedRelink { path, identity, root, _pin: pin, entries: entries.into() };
    if expected_identity.is_some() {
        // The same directory may contain zero complete pieces. The retry will
        // hash every piece from its checked, initially read-only storage.
        return Ok(proof);
    }
    // Zero padding participates in the digest, but a padding-only piece
    // cannot establish that this directory holds the user's transfer.
    let piece_len = u64::from(info.lengths().default_piece_length());
    let total = info.lengths().total_length();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut cached: Option<(usize, fs::File)> = None;
    for index in 0..info.lengths().total_pieces() {
        checkpoint()?;
        let start = u64::from(index) * piece_len;
        let end = total.min(start + piece_len);
        let first = proof.entries.partition_point(|file| file.offset + file.len <= start);
        let mut hash = Sha1::new();
        let mut complete = true;
        let mut payload = false;
        for (i, file) in proof.entries.iter().enumerate().skip(first).take_while(|(_, f)| f.offset < end) {
            let mut offset = start.saturating_sub(file.offset);
            let stop = (end - file.offset).min(file.len);
            if offset >= stop { continue; }
            if file.path.is_some() {
                if file.before.as_ref().is_none_or(|s| s.len() < stop) {
                    complete = false;
                    break;
                }
                if cached.as_ref().is_none_or(|(last, _)| *last != i) {
                    cached = Some((i, file.open(&proof.root)?.context(CHANGED)?));
                }
                payload = true;
            }
            while offset < stop {
                checkpoint()?;
                let len = (stop - offset).min(buffer.len() as u64) as usize;
                let chunk = &mut buffer[..len];
                if file.path.is_some() {
                    cached.as_ref().context(CHANGED)?.1.pread_exact(offset, chunk)?;
                } else {
                    chunk.fill(0);
                }
                hash.update(chunk);
                offset += len as u64;
            }
        }
        if complete && payload && info.info().compare_hash(index, hash.finish()) == Some(true) {
            proof.validate_with(&checkpoint)?;
            return Ok(proof);
        }
    }
    bail!(NO_PIECE)
}

impl Engine {
    pub(crate) fn recovery_volume_space(&self, id: usize, hash: &str, path: &Path) -> Option<(u64, u64)> {
        let handle = self.checked_handle(id, hash).ok()?;
        if path != handle.output_folder() { return None; }
        let (id, space) = recheck_storage::volume_at_root(path)?;
        if handle.shared().storage_folder_id().is_some_and(|original| original != id) {
            return None;
        }
        Some((space.available_space(), space.total_space()))
    }

    fn can_relink_handle(handle: &ManagedTorrent) -> bool {
        handle.with_state(|state| state.drive_write_failed()
            || matches!(state, librqbit::ManagedTorrentState::Error(e)
                if e.chain().any(|cause| cause.to_string() == SAVED_FOLDER_UNAVAILABLE)))
    }

    pub(super) fn ensure_no_pending_relink(&self, handle: &ManagedTorrent) -> Result<()> {
        ensure!(self.folders.status(&handle.info_hash().as_string(), handle.output_folder()).pending_relink.is_none(), PENDING);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn schedule_folder_relink(
        &self,
        id: usize,
        hash: &str,
        picked: PathBuf,
        cancel: CancellationToken,
    ) -> Result<Option<PathBuf>> {
        self.schedule_target_relink(&self.transfer_target(id, hash), picked, cancel).await
    }

    pub(crate) async fn schedule_target_relink(
        &self,
        target: &TransferTarget,
        picked: PathBuf,
        cancel: CancellationToken,
    ) -> Result<Option<PathBuf>> {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let handle = target.resolve(self)?;
        let (id, hash) = (target.id, target.hash.as_str());
        ensure!(Self::can_relink_handle(&handle), "Esta transferencia ya no está esperando su carpeta.");
        let torrent = handle.with_metadata(|meta| meta.torrent_bytes.clone())?;
        let digest = hash.to_owned();
        let session = self.session.cancellation_token().clone();
        let scan_cancel = cancel.clone();
        let candidate = tokio::task::spawn_blocking(move || {
            validate_relink_candidate_with(&digest, &torrent, &picked, || {
                ensure!(!session.is_cancelled(), "La sesión se está cerrando.");
                ensure!(!scan_cancel.is_cancelled(), "Comprobación cancelada.");
                Ok(())
            })
        }).await?;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let candidate = candidate?;
        let admission = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(None),
            guard = self.mutations.clone().lock_owned() => guard,
        };
        target.resolve(self)?;
        ensure!(Self::can_relink_handle(&handle),
            "La transferencia seleccionada ha cambiado.");
        let folders = self.folders.clone();
        let digest = hash.to_owned();
        let session = self.session.cancellation_token().clone();
        let path = tokio::task::spawn_blocking(move || {
            // The worker can finish after its UI task is dropped. Keep the
            // transfer's identity stable until the journal write completes.
            let _admission = admission;
            let source = handle.output_folder();
            match fs::symlink_metadata(source) {
                Ok(_) if handle.shared().storage_folder_id().is_some_and(|original|
                    !Root::at(source).is_ok_and(|root| root.identity() == original)) => (),
                Ok(_) => bail!("La carpeta original vuelve a estar disponible. Reintenta la transferencia."),
                Err(e) if unavailable_folder(&e) => (),
                Err(e) => return Err(e.into()),
            }
            let checked = candidate.validate_with(|| {
                ensure!(!session.is_cancelled(), "La sesión se está cerrando.");
                ensure!(!cancel.is_cancelled(), "Comprobación cancelada.");
                Ok(())
            });
            if cancel.is_cancelled() {
                return Ok(None);
            }
            checked?;
            ensure!(!session.is_cancelled(), "La sesión se está cerrando.");
            folders.schedule_relink(id, &digest, source, &candidate.path, candidate.identity,
                handle.shared().storage_folder_id())?;
            Ok::<_, anyhow::Error>(Some(candidate.path))
        }).await??;
        if path.is_some() {
            self.space_waits.cancel(id, hash);
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests;
