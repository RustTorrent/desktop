use super::*;
use librqbit::dht::Id20;

#[derive(Clone)]
pub(crate) struct MissingMetainfo {
    pub id: usize,
    pub hash: String,
    pub name: Option<String>,
}

pub(super) fn library_write_error(error: anyhow::Error) -> anyhow::Error {
    if !error.is::<librqbit::PersistenceWriteError>() { return error; }
    let message = match error.downcast_ref::<std::io::Error>() {
        Some(io) if cfg!(windows) && matches!(io.raw_os_error(), Some(32 | 33)) =>
            "Otro programa tiene abierto un archivo de la biblioteca. Ciérralo y vuelve a intentarlo.",
        Some(io) if librqbit::storage::filesystem::disk_quota_exceeded(io) =>
            "Se ha alcanzado la cuota de almacenamiento de la biblioteca. Libera espacio o amplía la cuota para guardar el índice.",
        Some(io) if librqbit::storage::filesystem::insufficient_disk_space(io) =>
            "No queda espacio para guardar el índice. Libera espacio en el disco de la biblioteca y vuelve a intentarlo.",
        _ => "No se pudo guardar la transferencia en la biblioteca. Comprueba el espacio y los permisos y vuelve a intentarlo.",
    };
    error.context(message)
}

impl Engine {
    #[cfg(windows)]
    pub(crate) fn missing_metainfo_count(&self) -> usize {
        // The tray needs a count, so skip resolving names and formatting hashes.
        self.session.unavailable_torrents().len()
    }

    pub(crate) fn missing_metainfo(&self) -> Vec<MissingMetainfo> {
        self.session.unavailable_torrents().into_iter().map(|(id, hash)| MissingMetainfo {
            id, name: self.session.unavailable_torrent_name(id, hash), hash: hash.as_string(),
        }).collect()
    }

    pub(crate) fn missing_metainfo_id(&self, hash: Id20) -> Option<usize> {
        self.session.unavailable_torrents().into_iter()
            .find_map(|(id, expected)| (expected == hash).then_some(id))
    }

    pub(crate) async fn forget_metainfo(&self, id: usize, expected_hash: Id20) -> Result<()> {
        let _lock = self.mutations.lock().await;
        self.session.forget_unavailable_torrent(id, expected_hash).await
            .context("No se pudo quitar la transferencia de la biblioteca.")?;
        // Older indices may contain two rows for the same hash. The surviving
        // transfer still owns its queue position, pending move and saved scenes.
        if self.missing_metainfo_id(expected_hash).is_some() || self.session.get(expected_hash.into()).is_some() {
            self.selection_revision.fetch_add(1, Ordering::Release);
            return Ok(());
        }
        let hash = expected_hash.as_string();
        self.transfer_detached(id, &hash);
        let scenes = self.finish_removed_files(&hash, None).await;
        let queue = self.queue.after_removal(&self.session, &[(id, hash)]).await;
        match (scenes, queue) {
            (Err(scenes), Err(queue)) => bail!("{scenes:#}\n{queue:#}"),
            (scenes, queue) => scenes.and(queue),
        }
    }

    pub(crate) async fn repair_metainfo(&self, id: usize, expected: Id20, bytes: Vec<u8>) -> Result<ImportResult> {
        let _lock = self.mutations.lock().await;
        self.repair_metainfo_locked(id, expected, bytes).await
    }

    pub(super) async fn repair_metainfo_locked(&self, id: usize, expected: Id20, bytes: Vec<u8>) -> Result<ImportResult> {
        let torrent = crate::imports::parse_torrent(&bytes).map_err(anyhow::Error::msg)?;
        ensure!(torrent.info_hash == expected, "Este archivo .torrent pertenece a otra transferencia.");
        crate::imports::preview_metadata(torrent).map_err(anyhow::Error::msg)?;
        self.session.repair_torrent_metadata(id, expected, bytes.into(), self.queue.policy().is_some())
            .await.map_err(|error| if error.is::<librqbit::PersistenceWriteError>() {
                library_write_error(error)
            } else {
                error.context("No se pudo recuperar el índice de la transferencia.")
            })?;
        self.queue.reconcile_or_retry(&self.session).await;
        Ok(ImportResult { id, created: false })
    }
}
