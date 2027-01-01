use super::*;
use crate::storage::TorrentStorage;
use crate::type_aliases::BF;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecheckFileChange {
    pub file_index: usize,
    pub lost_bytes: u64,
    pub recovered_bytes: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecheckResult {
    pub verified_bytes: u64,
    pub lost_bytes: u64,
    pub recovered_bytes: u64,
    pub copied_bytes: u64,
    /// Files whose verified piece coverage changed, in manifest order. A shared
    /// piece contributes only the bytes that overlap each non-padding file.
    pub changed_files: Vec<RecheckFileChange>,
}

/// A single full scan on the existing torrent. No peer can see the new piece
/// map before the caller has compared it and reapplied its queue policy.
pub struct ManualRecheck {
    handle: Arc<ManagedTorrent>,
    init: Arc<TorrentStateInitializing>,
    previous: BF,
}

#[derive(Debug, thiserror::Error)]
#[error("{reason}")]
pub(super) struct ScanFailure {
    reason: String,
    previous: BF,
    was_complete: bool,
}

impl ManagedTorrent {
    pub fn manual_recheck_failed(&self) -> bool {
        self.with_state(|s| matches!(s, ManagedTorrentState::Error(e) if e.is::<ScanFailure>()))
    }
    pub fn manually_checking(&self) -> bool {
        self.with_state(|s| matches!(s, ManagedTorrentState::Initializing(i) if i.manual_was_complete.is_some()))
    }

    pub fn local_check_control(&self) -> Option<LocalCheckControl> {
        self.with_state(|s| match s {
            ManagedTorrentState::Initializing(i) => i.manual_control.clone(),
            _ => None,
        })
    }

    pub(crate) fn cancel_manual_check(&self) {
        if let Some(control) = self.local_check_control() {
            control.cancel();
        }
    }

    pub fn begin_manual_recheck(
        self: &Arc<Self>,
        files: Box<dyn TorrentStorage>,
    ) -> anyhow::Result<ManualRecheck> {
        self.begin_controlled_recheck(files, LocalCheckControl::default())
    }

    pub fn begin_controlled_recheck(
        self: &Arc<Self>,
        files: Box<dyn TorrentStorage>,
        control: LocalCheckControl,
    ) -> anyhow::Result<ManualRecheck> {
        let metadata = self
            .metadata
            .load_full()
            .context("missing torrent metadata")?;
        let mut g = self.locked.write();
        if let ManagedTorrentState::Live(live) = &g.state {
            g.state = ManagedTorrentState::Paused(live.pause()?);
        }
        let (previous, was_complete) = match &g.state {
            ManagedTorrentState::Paused(paused) => (
                BF::from_bitslice(paused.chunk_tracker.get_have_pieces().as_slice()),
                paused.hns().finished(),
            ),
            ManagedTorrentState::Error(e) => {
                let failed = e
                    .downcast_ref::<ScanFailure>()
                    .context("torrent is not ready to recheck")?;
                (failed.previous.clone(), failed.was_complete)
            }
            _ => anyhow::bail!("torrent is not ready to recheck"),
        };
        let mut init = TorrentStateInitializing::new(
            self.shared.clone(),
            metadata,
            g.only_files.clone(),
            files,
            false,
        );
        init.manual_was_complete = Some(was_complete);
        init.manual_control = Some(control);
        let init = Arc::new(init);
        g.state = ManagedTorrentState::Initializing(init.clone());
        self.state_change_notify.notify_waiters();
        Ok(ManualRecheck {
            handle: self.clone(),
            init,
            previous,
        })
    }
}

impl ManualRecheck {
    pub fn control(&self) -> &LocalCheckControl {
        self.init.manual_control.as_ref().expect("manual check has a control")
    }

    pub fn set_recovery_progress(&self, bytes: u64) {
        self.init.recovery_bytes.store(bytes, Ordering::Relaxed);
        self.control().progress(self.init.get_checked_bytes());
    }

    /// Run the optional local repair before scanning the destination through
    /// fresh handles. It shares the disk and initialization limits with scans.
    pub async fn prepare_recovery(
        &self,
        repair: impl std::future::Future<Output = anyhow::Result<u64>>,
    ) -> anyhow::Result<u64> {
        let session = self.handle.shared.session.upgrade().context("session is closed")?;
        self.init.recovery_bytes.store(0, Ordering::Relaxed);
        let result = self.control().run(
            &session.concurrent_initialize_semaphore,
            &self.init.shared.spawner,
            repair,
        ).await;
        let total = self.init.metadata.lengths().total_length();
        if self.init.recovery_bytes.load(Ordering::Relaxed) != total {
            self.set_recovery_progress(total);
        }
        result
    }

    pub async fn invalidate_cache(&self) -> anyhow::Result<()> {
        let session = self
            .handle
            .shared
            .session
            .upgrade()
            .context("session is closed")?;
        session
            .bitv_factory
            .clear(self.handle.info_hash().into())
            .await
    }

    pub async fn verify(
        &self,
        validate: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<(TorrentStatePaused, RecheckResult)> {
        let paused = self.init.check_with(true, validate).await?;
        let mut result = RecheckResult::default();
        let current = paused.chunk_tracker.get_have_pieces().as_slice();
        let metadata = &self.init.metadata;
        let lengths = metadata.lengths();
        for piece in lengths.iter_piece_infos() {
            let index = piece.piece_index.get() as usize;
            let bytes = u64::from(piece.len);
            if current[index] {
                result.verified_bytes += bytes;
                if !self.previous[index] {
                    result.recovered_bytes += bytes;
                }
            } else if self.previous[index] {
                result.lost_bytes += bytes;
            }
        }
        if result.lost_bytes != 0 || result.recovered_bytes != 0 {
            for (file_index, file) in metadata.file_infos.iter().enumerate() {
                if file.attrs.padding || file.len == 0 {
                    continue;
                }
                let range = file.piece_range_usize();
                if self.previous[range.clone()] == current[range] {
                    continue;
                }
                let mut change = RecheckFileChange { file_index, ..Default::default() };
                for piece in file.piece_range.clone() {
                    let index = piece as usize;
                    if self.previous[index] != current[index] {
                        let bytes = lengths.size_of_piece_in_file(piece, file.offset_in_torrent, file.len);
                        if current[index] {
                            change.recovered_bytes += bytes;
                        } else {
                            change.lost_bytes += bytes;
                        }
                    }
                }
                result.changed_files.push(change);
            }
        }
        Ok((paused, result))
    }

    /// Returns the latest requested run flag; the caller owns the decision to
    /// resume, including when a formerly complete seeder now needs a queue slot.
    pub fn finish(
        self,
        outcome: anyhow::Result<(TorrentStatePaused, RecheckResult)>,
    ) -> anyhow::Result<(RecheckResult, bool)> {
        let mut g = self.handle.locked.write();
        anyhow::ensure!(
            matches!(&g.state, ManagedTorrentState::Initializing(i) if Arc::ptr_eq(i, &self.init)),
            "torrent was removed during verification"
        );
        let run = !g.paused;
        let result = match outcome {
            Ok((paused, report)) => {
                g.state = ManagedTorrentState::Paused(paused);
                g.paused = true;
                Ok((report, run))
            }
            Err(error) => {
                g.state = ManagedTorrentState::Error(
                    ScanFailure {
                        reason: format!("{error:#}"),
                        previous: self.previous,
                        was_complete: self.init.manual_was_complete.unwrap_or(false),
                    }
                    .into(),
                );
                Err(error)
            }
        };
        self.handle.state_change_notify.notify_waiters();
        result
    }
}
