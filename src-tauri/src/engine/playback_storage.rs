use super::*;
use crate::{diagnostics::IssueKind, stream::TransferState};
use librqbit::ManagedTorrentState;
use std::sync::Weak;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackStorageContext {
    PausedForSpace { waiting: bool },
    DiskFull { waiting: bool },
    StorageQuota { waiting: bool },
    DriveUnavailable,
}

impl Engine {
    fn playback_handle(&self, id: usize, hash: &str, source: &Weak<ManagedTorrent>) -> Result<Arc<ManagedTorrent>> {
        let handle = self.checked_handle(id, hash)?;
        ensure!(Weak::ptr_eq(source, &Arc::downgrade(&handle)), "Esta transferencia ha cambiado.");
        Ok(handle)
    }

    /// Uses the same error classification as the inspector, without polling the disk or enumerating peers.
    pub(crate) fn playback_storage_context(
        &self, id: usize, hash: &str, source: &Weak<ManagedTorrent>,
    ) -> Option<PlaybackStorageContext> {
        let handle = self.playback_handle(id, hash, source).ok()?;
        self.storage_context(&handle, hash)
    }

    fn storage_context(&self, handle: &ManagedTorrent, hash: &str) -> Option<PlaybackStorageContext> {
        let kind = handle.with_state(|state| match state {
            ManagedTorrentState::Error(error) if state.drive_write_failed()
                || error.chain().any(|cause| cause.to_string() == SAVED_FOLDER_UNAVAILABLE) =>
            {
                Some(IssueKind::DriveUnavailable)
            }
            ManagedTorrentState::Error(error) => Some(crate::diagnostics::classify(&error.root_cause().to_string())),
            _ => None,
        });
        if let Some(kind) = kind {
            if kind == IssueKind::DriveUnavailable { return Some(PlaybackStorageContext::DriveUnavailable); }
            if !kind.is_space_limit() { return None; }
            let waiting = handle.disk_full_write_incident().is_some_and(|(generation, _)| {
                self.space_waits.watching_write(handle.id(), hash, generation)
            });
            return Some(if kind == IssueKind::DiskQuota {
                PlaybackStorageContext::StorageQuota { waiting }
            } else {
                PlaybackStorageContext::DiskFull { waiting }
            });
        }
        if !handle.needs_space_review() || !handle.is_paused() { return None; }
        let view = self.queue.view();
        let shared = view.space_holds.contains_key(hash);
        if !shared && view.slots.get(hash).is_some_and(|s| s.waiting) { return None; }
        Some(PlaybackStorageContext::PausedForSpace {
            waiting: shared || self.space_waits.resume_wait_status(handle.id(), hash).is_some(),
        })
    }

    pub(crate) async fn promote_playback_transfer(
        &self, id: usize, hash: &str, source: &Weak<ManagedTorrent>, displaced: &TransferTarget,
    ) -> Result<()> {
        let _lock = self.mutations.lock().await;
        let handle = self.playback_handle(id, hash, source)?;
        ensure!(self.storage_context(&handle, hash).is_none()
            && matches!(handle.scheduling_state(), (TorrentStatsState::Paused, false))
            && displaced.resolve(self).is_ok(), "Esta transferencia ha cambiado.");
        self.prioritize_handle(&handle, hash, displaced).await
    }

    pub(crate) async fn recover_playback_transfer(
        &self, id: usize, hash: &str, source: &Weak<ManagedTorrent>, action: TransferState,
    ) -> Result<()> {
        let lock = self.mutations.lock().await;
        let handle = self.playback_handle(id, hash, source)?;
        // A click can arrive after the manager has scheduled a space wait, or after a
        // remote write has failed. Only the manager owns that recovery decision.
        ensure!(self.storage_context(&handle, hash).is_none(), "Esta transferencia ha cambiado.");
        let (state, _) = handle.scheduling_state();
        // Queued playback also needs the outgoing transfer from the preview.
        match (action, state) {
            (TransferState::Paused, TorrentStatsState::Paused) if !self.is_queued(hash) => {
                self.resume_handle(&handle).await
            }
            (TransferState::Failed, TorrentStatsState::Error) => {
                self.ensure_no_pending_relink(&handle)?;
                self.retry_handle(handle, hash, lock).await
            }
            _ => bail!("Esta transferencia ha cambiado."),
        }
    }
}
