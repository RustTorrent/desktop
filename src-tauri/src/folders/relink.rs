use super::*;
use crate::engine::{MAX_TORRENT_BYTES, VerifiedRelink, validate_relink_candidate_with};
use std::io::Read;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct OriginalFolder {
    id: usize,
    path: PathBuf,
    identity: (u64, u64),
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct PendingRelink {
    // Identifies one pending UI action during this session, including old saved relinks.
    #[serde(skip, default = "Uuid::new_v4")]
    pub(super) token: Uuid,
    id: usize,
    source: PathBuf,
    destination: PathBuf,
    identity: (u64, u64),
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    restore_source: bool,
    #[serde(skip)]
    pub(super) applied: bool,
    #[serde(skip)]
    pub(super) error: Option<String>,
}

impl Folders {
    pub(crate) fn guarded_transfer_ids(&self) -> std::collections::HashSet<usize> {
        let state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        state.guarded_originals.values().map(|original| original.id).collect()
    }

    pub(crate) fn save_drive_recovery(
        &self,
        origins: Vec<(usize, String, PathBuf, (u64, u64))>,
        recovered: Vec<(usize, String, PathBuf, (u64, u64))>,
    ) -> Result<()> {
        if origins.is_empty() && recovered.is_empty() {
            return Ok(());
        }
        let mut state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        for (id, hash, path, identity) in recovered {
            if !next.relinks.contains_key(&hash)
                && next.guarded_originals.get(&hash) == Some(&OriginalFolder { id, path, identity })
            {
                next.guarded_originals.remove(&hash);
            }
        }
        for (id, hash, path, identity) in origins {
            next.guarded_originals.insert(hash, OriginalFolder { id, path, identity });
        }
        if state.guarded_originals != next.guarded_originals {
            write_json(&self.preferences_file, &next)?;
            *state = next;
        }
        Ok(())
    }

    pub(crate) fn guarded_original(&self, id: usize, hash: &str, path: &Path) -> Option<(u64, u64)> {
        let state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        state.guarded_originals.get(hash)
            .filter(|original| original.id == id && original.path == path)
            .map(|original| original.identity)
    }

    pub(crate) fn take_applied_relinks(&mut self) -> BTreeMap<String, VerifiedRelink> {
        std::mem::take(&mut self.applied_relinks)
    }

    pub(crate) fn finish_applied_relinks(&self, hashes: &[String]) -> Result<()> {
        if hashes.is_empty() {
            return Ok(());
        }
        let mut state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        for hash in hashes {
            state.relinks.remove(hash);
            state.guarded_originals.remove(hash);
        }
        // Storage is already open. A read-only preferences file can leave a replayable
        // receipt on disk, but the live library must no longer offer to cancel it.
        write_json(&self.preferences_file, &*state)
    }

    pub(crate) fn schedule_relink(
        &self,
        id: usize,
        hash: &str,
        source: &Path,
        destination: &Path,
        identity: (u64, u64),
        original_identity: Option<(u64, u64)>,
    ) -> Result<()> {
        let request = PendingRelink {
            token: Uuid::new_v4(),
            id,
            source: source.to_owned(),
            destination: destination.to_owned(),
            identity,
            restore_source: false,
            applied: false,
            error: None,
        };
        request.check_paths(hash)?;
        self.update(|state| {
            ensure!(
                !state.moves.contains_key(hash) && !state.relinks.contains_key(hash),
                "Ya hay un cambio de ubicación pendiente."
            );
            if let Some(identity) = original_identity {
                // Cancelling the destination or rolling back the session must still
                // protect an unrelated directory that now occupies the old path.
                state.guarded_originals.insert(hash.to_owned(), OriginalFolder {
                    id, path: source.to_owned(), identity,
                });
            }
            state.relinks.insert(hash.to_owned(), request);
            Ok(())
        })
    }
}

pub(super) fn apply_pending(
    session_dir: &Path,
    preferences: &mut Preferences,
    progress: &MoveProgress,
) -> Result<(bool, BTreeMap<String, VerifiedRelink>)> {
    let mut completed = Vec::new();
    let mut verified = BTreeMap::new();
    for (hash, request) in &mut preferences.relinks {
        progress.check_cancelled()?;
        match request.apply(session_dir, hash, progress) {
            Ok(Some(candidate)) => {
                request.applied = true;
                verified.insert(hash.clone(), candidate);
            }
            Ok(None) => completed.push(hash.clone()),
            Err(error) => {
                progress.check_cancelled()?;
                if error.is::<RestoreOriginalFailed>() {
                    return Err(error);
                }
                request.error = Some(format!("{error:#}"));
            }
        }
    }
    let changed = !completed.is_empty();
    for hash in completed {
        preferences.relinks.remove(&hash);
    }
    Ok((changed, verified))
}

#[derive(Debug)]
struct RestoreOriginalFailed;

impl std::fmt::Display for RestoreOriginalFailed {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("No se pudo guardar la ubicación original de la descarga.")
    }
}

impl std::error::Error for RestoreOriginalFailed {}

impl PendingRelink {
    pub(super) fn mode(&self) -> RelinkMode {
        if self.restore_source { RelinkMode::RestoreOriginal } else { RelinkMode::UseFolder }
    }

    pub(super) fn next_path(&self) -> &Path {
        if self.restore_source { &self.source } else { &self.destination }
    }

    pub(super) fn request_rollback(&mut self) {
        self.token = Uuid::new_v4();
        self.restore_source = true;
        self.error = None;
    }

    fn check_paths(&self, hash: &str) -> Result<()> {
        ensure!(
            hash.len() == 40 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "Identificador de descarga no válido."
        );
        for path in [&self.source, &self.destination] {
            ensure!(
                path.is_absolute()
                    && !path.components().any(|part| part == std::path::Component::ParentDir)
                    && path.file_name().and_then(|s| s.to_str()) == Some(hash),
                "La ubicación guardada no pertenece a esta descarga."
            );
        }
        ensure!(
            !self.destination.starts_with(&self.source) && !self.source.starts_with(&self.destination),
            "Elige la carpeta de esta descarga en su nueva ubicación."
        );
        Ok(())
    }

    fn apply(
        &self,
        session_dir: &Path,
        hash: &str,
        progress: &MoveProgress,
    ) -> Result<Option<VerifiedRelink>> {
        self.check_paths(hash)?;
        let session_path = session_dir.join("session.json");
        let mut session: serde_json::Value = serde_json::from_reader(fs::File::open(&session_path)?)?;
        let entries = session["torrents"]
            .as_object_mut()
            .context("Formato de biblioteca desconocido.")?;
        let key = self.id.to_string();
        let Some(row) = entries.get(&key).filter(|row| row["info_hash"].as_str() == Some(hash)) else {
            // The transfer was removed; an import of the same hash under another ID is independent.
            return Ok(None);
        };
        let current = Path::new(row["output_folder"].as_str().context("Descarga sin ubicación.")?);
        let committed = current == self.destination;
        if self.restore_source {
            if committed {
                self.restore_original(session_dir, hash, &key, &mut session)
                    .context(RestoreOriginalFailed)?;
            }
            return Ok(None);
        }
        ensure!(
            committed || current == self.source,
            "La ubicación de la descarga cambió después de elegir la carpeta."
        );
        ensure!(
            !entries.iter().any(|(id, row)| id != &key && row["info_hash"].as_str() == Some(hash)),
            "Hay dos entradas de la biblioteca para esta descarga."
        );
        let candidate = self.verify(session_dir, hash, progress);
        progress.check_cancelled()?;
        let candidate = match candidate {
            Ok(candidate) => candidate,
            Err(e) if committed => {
                // The process stopped between committing the path and opening storage.
                // Do not restore the engine on an unrecognised replacement volume.
                self.restore_original(session_dir, hash, &key, &mut session)
                    .context(RestoreOriginalFailed)?;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        // This receipt is still present until the engine actually opens the guarded
        // files. On replay, discard any bitmap from an interrupted first scan as well.
        let discard = discard_bitmap(session_dir, hash);
        if committed {
            discard.context(RestoreOriginalFailed)?;
        } else {
            discard?;
        }
        if !committed {
            let row = entries.get_mut(&key).context("La descarga ya no está en la biblioteca.")?;
            row["output_folder"] = serde_json::to_value(&self.destination)?;
            // A legacy row may not have this flag. Its verified folder must never be
            // created empty if the drive is unplugged before session restoration.
            row["output_folder_initialized"] = true.into();
            candidate.validate()?;
            write_json(&session_path, &session)?;
            #[cfg(unix)]
            fs::File::open(session_dir).and_then(|dir| dir.sync_all()).context(RestoreOriginalFailed)?;
        }
        Ok(Some(candidate))
    }

    fn restore_original(&self, session_dir: &Path, hash: &str, key: &str, session: &mut serde_json::Value) -> Result<()> {
        discard_bitmap(session_dir, hash)?;
        session["torrents"][key]["output_folder"] = serde_json::to_value(&self.source)?;
        write_json(&session_dir.join("session.json"), session)?;
        #[cfg(unix)]
        fs::File::open(session_dir)?.sync_all()?;
        Ok(())
    }

    fn verify(&self, session_dir: &Path, hash: &str, progress: &MoveProgress) -> Result<VerifiedRelink> {
        let metainfo = session_dir.join(format!("{hash}.torrent"));
        reject_existing_link(&metainfo)?;
        ensure!(fs::symlink_metadata(&metainfo)?.is_file(), "El índice del torrent no es un archivo.");
        let mut bytes = Vec::new();
        fs::File::open(metainfo)?
            .take(MAX_TORRENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_TORRENT_BYTES, "El archivo .torrent supera el límite de 16 MiB.");
        let candidate = validate_relink_candidate_with(hash, &bytes, &self.destination, || progress.check_cancelled())?;
        ensure!(
            candidate.path == self.destination && candidate.identity == self.identity,
            "La carpeta elegida cambió desde que se comprobó. Vuelve a seleccionarla."
        );
        Ok(candidate)
    }
}

fn discard_bitmap(session_dir: &Path, hash: &str) -> Result<()> {
    match fs::remove_file(session_dir.join(format!("{hash}.bitv"))) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e).context("No se pudo descartar el mapa de piezas anterior."),
    }
    #[cfg(unix)]
    fs::File::open(session_dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::validate_relink_candidate;
    use serde_json::{Value, json};
    use sha1w::{ISha1, Sha1};

    struct Fixture {
        root: tempfile::TempDir,
        hash: String,
        request: PendingRelink,
        initial: Value,
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let root = tempfile::tempdir()?;
            let base = dunce::canonicalize(root.path())?;
            let mut metainfo = b"d4:infod6:lengthi3e4:name4:data12:piece lengthi16384e6:pieces20:".to_vec();
            let mut sha = Sha1::new();
            sha.update(b"abc");
            metainfo.extend(sha.finish());
            metainfo.extend(b"ee");
            let hash = librqbit::torrent_from_bytes(&metainfo)?.info_hash.as_string();
            let source = base.join("old").join(&hash);
            let destination = base.join("new").join(&hash);
            fs::create_dir_all(&destination)?;
            fs::write(destination.join("data"), b"abc")?;
            let verified = validate_relink_candidate(&hash, &metainfo, &destination)?;
            let request = PendingRelink {
                token: Uuid::new_v4(),
                id: 7, source, destination, identity: verified.identity,
                restore_source: false, applied: false, error: None,
            };
            let initial = json!({"torrents": {
                "7": {"info_hash": hash, "output_folder": request.source, "only_files": [0],
                      "is_paused": true, "custom": [12, 15]},
                "2": {"info_hash": "another", "output_folder": "separate"}
            }, "other": {"example": 1}});
            write_json(&base.join("session.json"), &initial)?;
            fs::write(base.join(format!("{hash}.torrent")), metainfo)?;
            fs::write(base.join(format!("{hash}.bitv")), [255])?;
            Ok(Self { root, hash, request, initial })
        }

        fn queue(&self) -> Result<Folders> {
            let folders = Folders::load(self.root.path().into(), self.root.path())?;
            folders.schedule_relink(
                self.request.id, &self.hash, &self.request.source,
                &self.request.destination, self.request.identity, None,
            )?;
            Ok(folders)
        }

        fn session(&self) -> Result<Value> {
            Ok(serde_json::from_reader(fs::File::open(self.root.path().join("session.json"))?)?)
        }

        fn bitmap(&self) -> PathBuf {
            self.root.path().join(format!("{}.bitv", self.hash))
        }
    }

    #[test]
    fn commits_existing_location_and_retires_receipt_after_guarded_open() -> Result<()> {
        let f = Fixture::new()?;
        assert_eq!(f.queue()?.status(&f.hash, &f.request.source).pending_relink, Some(RelinkMode::UseFolder));
        let mut folders = Folders::load(f.root.path().into(), f.root.path())?;
        let guards = folders.take_applied_relinks();
        assert_eq!(guards[&f.hash].identity, f.request.identity);
        let mut expected = f.initial.clone();
        let row = &mut expected["torrents"]["7"];
        row["output_folder"] = serde_json::to_value(&f.request.destination)?;
        row["output_folder_initialized"] = true.into();
        assert_eq!(f.session()?, expected);
        assert!(!f.bitmap().exists());
        assert!(!f.request.source.exists());
        drop(guards);
        drop(folders); // A previous process committed the path, but never acknowledged it.
        let mut folders = Folders::load(f.root.path().into(), f.root.path())?;
        assert!(folders.take_applied_relinks().contains_key(&f.hash));
        folders.finish_applied_relinks(std::slice::from_ref(&f.hash))?;
        fs::write(f.bitmap(), [128])?;
        let restored = Folders::load(f.root.path().into(), f.root.path())?;
        assert!(restored.status(&f.hash, &f.request.destination).pending_path.is_none());
        assert_eq!(fs::read(f.bitmap())?, [128]);
        Ok(())
    }

    #[test]
    fn crash_before_guarded_open_rejects_a_replaced_volume_and_restores_old_path() -> Result<()> {
        let f = Fixture::new()?;
        f.queue()?;
        drop(Folders::load(f.root.path().into(), f.root.path())?);
        fs::rename(&f.request.destination, f.request.destination.with_file_name("offline"))?;
        fs::create_dir(&f.request.destination)?;
        fs::write(f.request.destination.join("data"), b"abc")?;
        fs::write(f.bitmap(), [255])?;
        let mut folders = Folders::load(f.root.path().into(), f.root.path())?;
        assert!(folders.take_applied_relinks().is_empty());
        assert!(folders.status(&f.hash, &f.request.source).move_error.is_some());
        assert_eq!(f.session()?["torrents"]["7"]["output_folder"], f.initial["torrents"]["7"]["output_folder"]);
        assert!(!f.bitmap().exists() && !f.request.source.exists());
        assert_eq!(fs::read(f.request.destination.join("data"))?, b"abc");
        Ok(())
    }

    #[test]
    fn cancelling_an_unacknowledged_open_restores_original_before_next_start() -> Result<()> {
        let f = Fixture::new()?;
        f.queue()?;
        let mut folders = Folders::load(f.root.path().into(), f.root.path())?;
        drop(folders.take_applied_relinks());
        folders.cancel(&f.hash)?;
        let status = folders.status(&f.hash, &f.request.destination);
        assert_eq!(status.pending_path, Some(f.request.source.clone()));
        assert_eq!(status.pending_relink, Some(RelinkMode::RestoreOriginal));
        fs::write(f.bitmap(), [255])?;
        let reopened = Folders::load(f.root.path().into(), f.root.path())?;
        assert_eq!(f.session()?["torrents"]["7"]["output_folder"], f.initial["torrents"]["7"]["output_folder"]);
        assert!(reopened.status(&f.hash, &f.request.source).pending_path.is_none());
        assert!(!f.bitmap().exists() && !f.request.source.exists());
        assert_eq!(fs::read(f.request.destination.join("data"))?, b"abc");
        Ok(())
    }

    #[test]
    fn changed_directory_identity_preserves_original_session_and_can_be_cancelled() -> Result<()> {
        let f = Fixture::new()?;
        f.queue()?;
        fs::rename(&f.request.destination, f.request.destination.with_file_name("first"))?;
        fs::create_dir(&f.request.destination)?;
        fs::write(f.request.destination.join("data"), b"abc")?;
        let folders = Folders::load(f.root.path().into(), f.root.path())?;
        let status = folders.status(&f.hash, &f.request.source);
        assert_eq!(status.pending_relink, Some(RelinkMode::UseFolder));
        assert!(status.move_error.is_some());
        assert_eq!(f.session()?, f.initial);
        assert_eq!(fs::read(f.bitmap())?, [255]);
        folders.cancel(&f.hash)?;
        let reopened = Folders::load(f.root.path().into(), f.root.path())?;
        assert!(reopened.status(&f.hash, &f.request.source).pending_path.is_none());
        assert_eq!(fs::read(f.request.destination.join("data"))?, b"abc");
        Ok(())
    }

    #[test]
    fn clean_shutdown_retires_only_the_original_that_recovered() -> Result<()> {
        let f = Fixture::new()?;
        let source = &f.request.source;
        let id = f.request.id;
        let expected = (20, 33);
        let record = (id, f.hash.clone(), source.clone(), expected);
        let load = || Folders::load(f.root.path().into(), f.root.path());
        load()?.save_drive_recovery(vec![record.clone()], vec![])?;
        let stored = load()?;
        assert_eq!(stored.guarded_original(id, &f.hash, source), Some(expected));
        assert_eq!(stored.guarded_original(id + 1, &f.hash, source), None);
        assert_eq!(stored.guarded_original(id, &f.hash, &f.request.destination), None);
        assert_eq!(stored.guarded_original(id, "other", source), None);
        stored.save_drive_recovery(vec![], vec![(id, f.hash.clone(), source.clone(), (20, 99))])?;
        assert!(load()?.guarded_transfer_ids().contains(&id));
        stored.save_drive_recovery(vec![], vec![record.clone()])?;
        assert!(load()?.guarded_transfer_ids().is_empty());
        stored.save_drive_recovery(vec![record], vec![])?;
        stored.forget(&f.hash)?;
        assert!(load()?.guarded_transfer_ids().is_empty());
        Ok(())
    }

    #[test]
    fn removed_transfer_cannot_relink_an_independent_reimport() -> Result<()> {
        let f = Fixture::new()?;
        f.queue()?;
        let mut reimport = f.initial.clone();
        let rows = reimport["torrents"].as_object_mut().unwrap();
        let old = rows.remove("7").unwrap();
        rows.insert("9".into(), old);
        write_json(&f.root.path().join("session.json"), &reimport)?;
        let reopened = Folders::load(f.root.path().into(), f.root.path())?;
        assert!(reopened.status(&f.hash, &f.request.source).pending_relink.is_none());
        assert_eq!(f.session()?, reimport);
        assert_eq!(fs::read(f.bitmap())?, [255]);
        Ok(())
    }
}
