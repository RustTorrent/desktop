//! Explicit, session-scoped sharing of local originals.
use super::*;
use crate::{TorrentStats, TorrentStatsState};

/// Sole owner of an ephemeral source. Dropping the owner stops verification,
/// discovery and uploads. A source has no downloadable library entry.
#[must_use = "dropping the owner stops sharing"]
pub struct TemporarySeed {
    handle: ManagedTorrentHandle,
    token: CancellationToken,
}

impl Session {
    /// Reserve a hash and begin local verification using the supplied read-only
    /// storage. No peer stream is opened until the owner explicitly starts it.
    pub async fn prepare_seed(
        self: &Arc<Self>,
        bytes: Vec<u8>,
        storage: BoxStorageFactory,
    ) -> anyhow::Result<TemporarySeed> {
        #[cfg(feature = "disable-upload")]
        anyhow::ensure!(!self._disable_upload, "uploading is disabled");
        let source = torrent_from_bytes(bytes.into())?.into_add_result(None)?;
        let opts = AddTorrentOptions {
            paused: true,
            storage_factory: Some(storage),
            ..Default::default()
        };
        let token = self.cancellation_token.child_token();
        let added = self
            .add_torrent_internal(source, opts, Registration::TemporarySeed(token.clone()))
            .await?;
        let AddTorrentResponse::Added(_, handle) = added else {
            bail!("could not reserve this torrent for sharing");
        };
        let seed = TemporarySeed { handle, token };
        seed.handle.start(None, true)?;
        Ok(seed)
    }

    /// The session token has already cancelled discovery and connections.
    /// Take the map out first so no torrent lock is acquired under the DB lock.
    pub(super) fn stop_temporary_seeds(&self) {
        let seeds = std::mem::take(&mut self.db.write().temporary_seeds);
        for handle in seeds.values().filter_map(Weak::upgrade) {
            interrupt_check(&handle);
        }
    }

    pub fn has_temporary_seed(&self, info_hash: Id20) -> bool {
        self.db.read().temporary_seeds.contains_key(&info_hash)
    }

    /// The normal list intentionally excludes originals. Count their current
    /// traffic separately without holding the database lock during sampling.
    pub fn temporary_seed_upload_bps(&self) -> u64 {
        let seeds = self
            .db
            .read()
            .temporary_seeds
            .values()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        seeds.iter()
            .filter_map(|seed| seed.stats_without_file_progress().live)
            .map(|live| live.upload_speed.as_bytes())
            .fold(0, u64::saturating_add)
    }
}

impl TemporarySeed {
    /// Wait for every piece before allowing any network activity. Incomplete
    /// sources cannot enter the normal download or storage-retry path.
    pub async fn start(&mut self) -> anyhow::Result<()> {
        let session = self
            .handle
            .shared()
            .session
            .upgrade()
            .context("session is closed")?;
        tokio::select! {
            biased;
            _ = self.token.cancelled() => bail!("sharing stopped"),
            result = self.handle.wait_until_initialized() => result?,
        }
        let stats = self.stats();
        anyhow::ensure!(
            matches!(stats.state, TorrentStatsState::Paused)
                && stats.finished
                && stats.total_bytes > 0
                && stats.progress_bytes == stats.total_bytes,
            "the source did not pass verification"
        );
        self.handle.start_with_retry(
            || session.make_peer_rx_managed_torrent(&self.handle, true),
            false,
            false,
        )
    }

    pub fn stats(&self) -> TorrentStats {
        let mut stats = self.handle.stats_without_file_progress();
        if self.token.is_cancelled() {
            // A stopped session can leave a cancelled check in Initializing.
            stats.state = TorrentStatsState::Error;
            stats.error = Some("sharing stopped".to_owned());
            stats.live = None;
        }
        stats
    }
}

// A blocking read can outlive the cancelled future. Ask the check to stop at
// its next checkpoint too, without joining it on the UI thread.
fn interrupt_check(handle: &ManagedTorrent) {
    handle.with_state(|state| {
        if let ManagedTorrentState::Initializing(init) = state {
            init.request_pause();
        }
    });
}

impl Drop for TemporarySeed {
    fn drop(&mut self) {
        self.token.cancel();
        interrupt_check(&self.handle);
        if let Some(session) = self.handle.shared().session.upgrade() {
            let hash = self.handle.info_hash();
            let mut db = session.db.write();
            if db.temporary_seeds.get(&hash)
                .is_some_and(|weak| weak.ptr_eq(&Arc::downgrade(&self.handle)))
            {
                db.temporary_seeds.remove(&hash);
            }
        }
    }
}
