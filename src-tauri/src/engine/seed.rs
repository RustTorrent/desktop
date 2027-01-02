//! Explicit, session-only uploads. The creator owns the only status receiver.
//! Dropping it releases the temporary handle, even during the piece check.
use super::{Engine, create::{Plan, seed_storage_monitored}};
use librqbit::TorrentStatsState;
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Duration};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeedStatus {
    Checking(u64),
    Sharing { peers: u32, sent: u64, upload: u64 },
    Stopped(SeedFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeedFailure {
    Duplicate,
    NoDiscovery,
    Source,
    Unavailable,
}

pub(super) const SEED_BUSY: &str =
    "Este torrent se está compartiendo desde el creador. Detén el envío antes de añadirlo.";

impl Engine {
    pub(crate) fn created_upload_bps(&self) -> u64 {
        self.session.temporary_seed_upload_bps()
    }

    pub(crate) fn can_find_seed_peers(&self, private: bool, trackers: usize) -> bool {
        trackers > 0 || (!private && self.session.get_dht().is_some())
    }

    /// The payload is the exact buffer committed by the creator. Never reopen
    /// the exported path, which another program may already have replaced.
    pub(crate) async fn share_created(
        &self,
        source: Arc<Plan>,
        metadata: Arc<Vec<u8>>,
        status: watch::Sender<SeedStatus>,
    ) {
        let task = self.run_created_seed(source, metadata, &status);
        tokio::select! {
            biased;
            _ = status.closed() => {}
            result = task => {
                if let Err(error) = result {
                    let _ = status.send(SeedStatus::Stopped(error));
                }
            }
        }
    }

    async fn run_created_seed(
        &self,
        source: Arc<Plan>,
        metadata: Arc<Vec<u8>>,
        status: &watch::Sender<SeedStatus>,
    ) -> Result<(), SeedFailure> {
        let parsed = librqbit::torrent_from_bytes(&metadata).map_err(|_| SeedFailure::Unavailable)?;
        let hash = parsed.info_hash;
        if !self.can_find_seed_peers(parsed.info.data.private, parsed.iter_announce().count()) {
            return Err(SeedFailure::NoDiscovery);
        }
        let fault = Arc::new(AtomicBool::new(false));
        let failure = || if fault.load(Ordering::Acquire) {
            SeedFailure::Source
        } else {
            SeedFailure::Unavailable
        };
        let total = source.total;
        let mut seed = {
            let _guard = self.mutations.lock().await;
            if self.session.get(hash.into()).is_some() || self.missing_metainfo_id(hash).is_some()
                || self.session.has_temporary_seed(hash)
            {
                return Err(SeedFailure::Duplicate);
            }
            let storage = seed_storage_monitored(source, fault.clone());
            self.session.prepare_seed((*metadata).clone(), storage).await.map_err(|_| failure())?
        };
        // Initialization is paused, with no peer discovery. The library lock is
        // already free so the reader can keep using the other transfers.
        loop {
            let view = seed.stats();
            match view.state {
                TorrentStatsState::Initializing { .. } => {
                    let _ = status.send(SeedStatus::Checking(view.progress_bytes.min(total)));
                }
                TorrentStatsState::Paused if view.finished && view.progress_bytes == total => break,
                _ => return Err(SeedFailure::Source),
            }
            tokio::time::sleep(Duration::from_millis(180)).await;
        }
        if fault.load(Ordering::Acquire) {
            return Err(SeedFailure::Source);
        }
        if status.is_closed() {
            return Ok(());
        }
        seed.start().await.map_err(|_| failure())?;
        loop {
            let view = seed.stats();
            if fault.load(Ordering::Acquire) {
                return Err(SeedFailure::Source);
            }
            let live = view.live.ok_or(SeedFailure::Unavailable)?;
            let _ = status.send(SeedStatus::Sharing {
                peers: live.snapshot.peer_stats.live,
                sent: view.uploaded_bytes,
                upload: live.upload_speed.as_bytes(),
            });
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    }
}
