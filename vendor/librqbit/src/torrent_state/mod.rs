pub mod initializing;
mod local_check;
pub use local_check::{LocalCheckControl, LocalCheckState};
mod manual_recheck;
mod write_failure;
pub use manual_recheck::{ManualRecheck, RecheckFileChange, RecheckResult};
pub mod live;
pub mod paused;
mod payload;
pub(crate) use payload::PayloadTotals;
pub mod stats;
mod streaming;
pub mod utils;

use std::collections::{HashSet, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context;
use anyhow::bail;
use arc_swap::ArcSwapOption;
use buffers::ByteBufOwned;
use bytes::Bytes;
use futures::FutureExt;
use futures::future::BoxFuture;
use librqbit_core::hash_id::Id20;
use librqbit_core::lengths::{Lengths, ValidPieceIndex};

use librqbit_core::spawn_utils::spawn_with_cancel;
use librqbit_core::torrent_metainfo::ValidatedTorrentMetaV1Info;
pub use live::*;
use parking_lot::RwLock;

use tokio::sync::Notify;
use tokio::time::timeout;
use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;
use tracing::debug;
use tracing::debug_span;
use tracing::trace;
use tracing::warn;

use crate::Session;
use crate::chunk_tracker::ChunkTracker;
use crate::file_info::{FileInfo, FilePriorityOverrides, file_download_order};
use crate::limits::{Limits, LimitsConfig};
use crate::session::TorrentId;
use crate::spawn_utils::BlockingSpawner;
use crate::storage::BoxStorageFactory;
use crate::stream_connect::StreamConnector;
use crate::torrent_state::stats::LiveStats;
use crate::type_aliases::FileInfos;
use crate::type_aliases::PeerStream;

use initializing::TorrentStateInitializing;

use self::paused::TorrentStatePaused;
pub use self::stats::{TorrentStats, TorrentStatsState};
pub use self::streaming::FileStream;

// State machine transitions.
//
// - error -> initializing
// - initializing -> paused
// - paused -> live
// - live -> paused
//
// - initializing -> error
// - live -> error
pub enum ManagedTorrentState {
    Initializing(Arc<TorrentStateInitializing>),
    Paused(TorrentStatePaused),
    Live(Arc<TorrentStateLive>),
    Error(anyhow::Error),

    // This is used when swapping between states, outside world should never see it.
    None,
}

impl ManagedTorrentState {
    /// The peer writer failed on a manifest file because its volume or share was unavailable.
    pub fn drive_write_failed(&self) -> bool {
        matches!(self, Self::Error(error) if error.downcast_ref::<write_failure::WriteFailure>()
            .is_some_and(|failure| failure.drive_unavailable))
    }

    pub fn name(&self) -> &'static str {
        match self {
            ManagedTorrentState::Initializing(_) => "initializing",
            ManagedTorrentState::Paused(_) => "paused",
            ManagedTorrentState::Live(_) => "live",
            ManagedTorrentState::Error(_) => "error",
            ManagedTorrentState::None => "<invalid: none>",
        }
    }

    fn assert_paused(self) -> TorrentStatePaused {
        match self {
            Self::Paused(paused) => paused,
            _ => panic!("Expected paused state"),
        }
    }

    pub(crate) fn take(&mut self) -> Self {
        std::mem::replace(self, Self::None)
    }
}

pub(crate) struct ManagedTorrentLocked {
    // The torrent might not be in "paused" state technically,
    // but the intention might be for it to stay paused.
    //
    // This should change only on "unpause".
    pub(crate) paused: bool,
    pub(crate) paused_for_space: bool,
    pub(crate) state: ManagedTorrentState,
    pub(crate) only_files: Option<Vec<usize>>,
    pub(crate) file_priorities: FilePriorityOverrides,
}

impl ManagedTorrentLocked {
    fn active_write_failure(&self) -> Option<&write_failure::WriteFailure> {
        if self.paused { return None; }
        let ManagedTorrentState::Error(error) = &self.state else { return None };
        error.downcast_ref()
    }
}

#[derive(Default)]
pub(crate) struct ManagedTorrentOptions {
    /// Private lifetime of a read-only source, including its initial check.
    pub seed_token: Option<CancellationToken>,
    pub force_tracker_interval: Option<Duration>,
    pub peer_connect_timeout: Option<Duration>,
    pub peer_read_write_timeout: Option<Duration>,
    pub peer_max_request_window: Option<usize>,
    pub allow_overwrite: bool,
    pub output_folder: PathBuf,
    pub initial_peers: Vec<SocketAddr>,
    pub peer_limit: Option<usize>,
    #[cfg(feature = "disable-upload")]
    pub _disable_upload: bool,
}

impl ManagedTorrentOptions {
    #[cfg(feature = "disable-upload")]
    pub fn disable_upload(&self) -> bool {
        self._disable_upload
    }

    #[cfg(not(feature = "disable-upload"))]
    pub const fn disable_upload(&self) -> bool {
        false
    }
}

// Torrent bencodee "info" + some precomputed fields based on it for frequent access.
pub struct TorrentMetadata {
    pub info: ValidatedTorrentMetaV1Info<ByteBufOwned>,
    pub torrent_bytes: Bytes,
    pub info_bytes: Bytes,
    pub file_infos: FileInfos,
}

impl TorrentMetadata {
    pub(crate) fn new(
        info: ValidatedTorrentMetaV1Info<ByteBufOwned>,
        torrent_bytes: Bytes,
        info_bytes: Bytes,
    ) -> anyhow::Result<Self> {
        let file_infos = info
            .iter_file_details_ext()
            .map(|fd| {
                Ok::<_, anyhow::Error>(FileInfo {
                    relative_filename: fd.details.filename.to_pathbuf(),
                    offset_in_torrent: fd.offset,
                    piece_range: fd.pieces,
                    len: fd.details.len,
                    attrs: fd.details.attrs(),
                })
            })
            .collect::<anyhow::Result<Vec<FileInfo>>>()?;

        Ok(Self {
            info,
            torrent_bytes,
            info_bytes,
            file_infos,
        })
    }

    pub fn lengths(&self) -> &Lengths {
        self.info.lengths()
    }

    /// Resolve a file-relative byte to the same torrent piece used by the peer inspector.
    pub fn read_piece_at(&self, file_id: usize, offset: u64) -> Option<ValidPieceIndex> {
        let file = self.file_infos.get(file_id)?;
        if offset >= file.len || file.attrs.padding {
            return None;
        }
        Some(self.lengths().compute_current_piece(offset, file.offset_in_torrent)?.id)
    }
}

#[derive(Clone, Copy)]
pub struct TrackerObservation {
    pub failure: Option<tracker_comms::TrackerFailure>,
    pub seeders: Option<u64>,
    pub leechers: Option<u64>,
    pub received: Instant,
    pub interval: Duration,
    pub can_retry: bool,
    pub retrying: bool,
}

pub(crate) struct ObservedTracker {
    pub report: TrackerObservation,
    pub retry: Option<tracker_comms::TrackerRetry>,
}

impl ObservedTracker {
    fn can_retry(&self, now: Instant) -> bool {
        self.retry.as_ref().is_some_and(|retry| !retry.wake.is_closed() && now >= retry.eligible_at
            && now.saturating_duration_since(self.report.received) < self.report.interval)
    }
}

pub(crate) type TrackerObservations = Arc<RwLock<HashMap<url::Url, ObservedTracker>>>;

/// Common information about torrent shared among all possible states.
///
// The reason it's not inlined into ManagedTorrent is to break the Arc cycle:
// ManagedTorrent contains the current torrent state, which in turn needs access to a bunch
// of stuff, but it shouldn't access the state.
pub struct ManagedTorrentShared {
    pub id: TorrentId,
    pub info_hash: Id20,
    pub(crate) payload: PayloadTotals,
    pub(crate) share_target: AtomicU16,
    pub(crate) ratelimits: Limits,
    pub(crate) spawner: BlockingSpawner,
    pub(crate) trackers: tokio::sync::watch::Sender<Vec<url::Url>>,
    pub(crate) tracker_observations: TrackerObservations,
    pub peer_id: Id20,
    pub span: tracing::Span,
    pub(crate) options: ManagedTorrentOptions,
    pub(crate) connector: Arc<StreamConnector>,
    pub(crate) storage_factory: BoxStorageFactory,
    pub(crate) output_folder_initialized: AtomicBool,
    // Kept for the lifetime of this handle. A drive letter can be reassigned
    // before a failed transfer is retried.
    pub(crate) storage_folder_id: std::sync::OnceLock<(u64, u64)>,
    pub(crate) reconnecting_storage: AtomicBool,
    pub(crate) session: Weak<Session>,

    // "dn" from magnet link
    pub(crate) magnet_name: Option<String>,

    pub(crate) client_name_and_version: String,
}

impl ManagedTorrentShared {
    pub fn remember_storage_folder(&self, id: (u64, u64)) {
        let _ = self.storage_folder_id.set(id);
    }

    pub fn storage_folder_id(&self) -> Option<(u64, u64)> {
        self.storage_folder_id.get().copied()
    }

    pub fn reconnecting_storage(&self) -> bool {
        self.reconnecting_storage.load(Ordering::Acquire)
    }

    /// Once this destination has held torrent files, a missing directory can
    /// indicate an absent drive. Storage factories can require it on reopen.
    pub fn output_folder_initialized(&self) -> bool {
        self.output_folder_initialized.load(Ordering::Relaxed)
    }

    pub(crate) fn open_storage(&self, metadata: &TorrentMetadata) -> anyhow::Result<Box<dyn crate::storage::TorrentStorage>> {
        let storage = self.storage_factory.create_and_init(self, metadata)?;
        self.reconnecting_storage.store(false, Ordering::Release);
        if self.options.seed_token.is_none()
            && !self.output_folder_initialized()
            && self.output_folder().is_dir()
        {
            self.output_folder_initialized.store(true, Ordering::Relaxed);
        }
        Ok(storage)
    }

    pub fn output_folder(&self) -> &Path {
        &self.options.output_folder
    }

    pub fn trackers(&self) -> Vec<url::Url> {
        self.trackers.borrow().clone()
    }

    pub fn subscribe_trackers(&self) -> tokio::sync::watch::Receiver<Vec<url::Url>> {
        self.trackers.subscribe()
    }

    pub fn tracker_observations(&self) -> Vec<(url::Url, TrackerObservation)> {
        let observations = self.tracker_observations.read();
        let now = Instant::now();
        self.trackers.borrow().iter().filter_map(|url| {
            observations.get(url).map(|tracker| (url.clone(), TrackerObservation {
                can_retry: tracker.can_retry(now), ..tracker.report
            }))
        }).collect()
    }

    pub(crate) fn client_name_and_version(&self) -> &str {
        &self.client_name_and_version
    }
}

#[derive(Debug, thiserror::Error)]
#[error("could not reopen the saved torrent storage")]
pub(crate) struct RestoreStorageFailure;

pub struct ManagedTorrent {
    // Static torrent configuration that doesn't change.
    pub shared: Arc<ManagedTorrentShared>,
    // Torrent metadata. Maybe be None when the magnet is resolving (not implemented yet)
    pub metadata: ArcSwapOption<TorrentMetadata>,
    pub(crate) state_change_notify: Notify,
    pub(crate) selection_edit: tokio::sync::Mutex<()>,
    pub(crate) locked: RwLock<ManagedTorrentLocked>,
}

impl ManagedTorrent {
    pub fn storage_restore_failed(&self) -> bool {
        self.with_state(|s| matches!(s, ManagedTorrentState::Error(e) if e.is::<RestoreStorageFailure>()))
    }

    pub fn id(&self) -> TorrentId {
        self.shared.id
    }

    pub fn name(&self) -> Option<String> {
        if let Some(m) = &*self.metadata.load() {
            return m
                .info
                .name()
                .map(|n| n.into_owned())
                .or_else(|| self.shared.magnet_name.clone());
        }
        self.shared.magnet_name.clone()
    }

    pub fn shared(&self) -> &ManagedTorrentShared {
        &self.shared
    }

    /// The resolved on-disk folder this torrent's files are written under.
    pub fn output_folder(&self) -> &Path {
        &self.shared.options.output_folder
    }

    pub fn with_metadata<R>(
        &self,
        mut f: impl FnMut(&Arc<TorrentMetadata>) -> R,
    ) -> anyhow::Result<R> {
        let r = self.metadata.load();
        let r = r.as_ref().context("torrent is not resolved")?;
        Ok(f(r))
    }

    pub fn info_hash(&self) -> Id20 {
        self.shared.info_hash
    }

    pub fn only_files(&self) -> Option<Vec<usize>> {
        self.locked.read().only_files.clone()
    }

    pub fn needs_space_review(&self) -> bool {
        self.locked.read().paused_for_space
    }

    pub fn file_priorities(&self) -> FilePriorityOverrides {
        self.locked.read().file_priorities.clone()
    }

    pub fn file_choices(&self) -> (Option<Vec<usize>>, FilePriorityOverrides) {
        let state = self.locked.read();
        (state.only_files.clone(), state.file_priorities.clone())
    }

    /// Requested payload bytes received and payload bytes sent since the
    /// transfer was added, including retries. Existing files contribute zero.
    pub fn payload_totals(&self) -> (u64, u64) {
        self.shared.payload.snapshot()
    }

    pub fn rate_limits(&self) -> LimitsConfig {
        let _state = self.locked.read();
        self.shared.ratelimits.get_config()
    }

    /// Upload ratio in hundredths. Zero disables the rule and u16::MAX
    /// requests a pause as soon as the selected files finish downloading.
    pub fn share_target(&self) -> u16 {
        self.shared.share_target.load(Ordering::Relaxed)
    }

    pub(crate) fn apply_transfer_limits(&self, limits: LimitsConfig, target: u16) {
        let _state = self.locked.write();
        self.shared.ratelimits.set_download_bps(limits.download_bps);
        self.shared.ratelimits.set_upload_bps(limits.upload_bps);
        self.shared.share_target.store(target, Ordering::Relaxed);
    }

    /// Snapshot verified file byte counts without calculating rates or peer statistics.
    /// The slice is available for live and paused transfers with a chunk tracker.
    pub fn with_file_verified_bytes<R>(&self, f: impl FnOnce(&[u64]) -> R) -> Option<R> {
        self.with_chunk_tracker(|chunks| f(chunks.per_file_have_bytes())).ok()
    }

    pub fn file_priority(&self, index: usize) -> crate::file_info::FilePriority {
        self.locked.read().file_priorities.get(&index).copied().unwrap_or_default()
    }

    pub(crate) fn apply_file_priorities(&self, priorities: FilePriorityOverrides) {
        let mut g = self.locked.write();
        if let ManagedTorrentState::Live(live) = &g.state {
            live.reorder_files(g.only_files.as_deref(), &priorities);
        }
        g.file_priorities = priorities;
    }

    pub fn with_state<R>(&self, f: impl FnOnce(&ManagedTorrentState) -> R) -> R {
        f(&self.locked.read().state)
    }

    pub(crate) fn with_state_mut<R>(&self, f: impl FnOnce(&mut ManagedTorrentState) -> R) -> R {
        f(&mut self.locked.write().state)
    }

    pub(crate) fn with_chunk_tracker<R>(
        &self,
        f: impl FnOnce(&ChunkTracker) -> R,
    ) -> anyhow::Result<R> {
        let g = self.locked.read();
        match &g.state {
            ManagedTorrentState::Paused(p) => Ok(f(&p.chunk_tracker)),
            ManagedTorrentState::Live(l) => Ok(f(l
                .lock_read("chunk_tracker")
                .get_chunks()
                .context("error getting chunks")?)),
            _ => bail!("no chunk tracker, torrent neither paused nor live"),
        }
    }

    /// Inspect the peer inventory for one playback read without waking a paused torrent.
    pub fn peer_piece_coverage_for_read(
        &self, file_id: usize, offset: u64,
    ) -> Option<peer::stats::snapshot::PeerStatsSnapshot> {
        use peer::stats::snapshot::{PeerStatsSnapshot, ReadPiece};
        let live = match &self.locked.read().state {
            ManagedTorrentState::Live(live) => live.clone(),
            ManagedTorrentState::Paused(paused) => {
                let piece = paused.metadata.read_piece_at(file_id, offset)?;
                return paused.chunk_tracker.is_piece_have(piece).then(|| PeerStatsSnapshot {
                    peers: HashMap::new(),
                    total_pieces: paused.metadata.lengths().total_pieces(),
                    coverage: None,
                    read_piece: Some(ReadPiece::Verified(piece.get())),
                });
            }
            _ => return None,
        };
        let snapshot = live.snapshot_coverage(Some((file_id, offset)));
        self.live().filter(|current| Arc::ptr_eq(current, &live)).map(|_| snapshot)
    }

    /// Wake only the configured monitor whose displayed failure is still current.
    pub fn retry_tracker(&self, url: &url::Url, received: Instant) -> bool {
        let private = self.with_metadata(|m| m.info.info().private).unwrap_or(true);
        self.with_state(|state| {
            if !matches!(state, ManagedTorrentState::Live(_)) { return false; }
            let configured = {
                let urls = self.shared.trackers.borrow();
                if private { urls.first() == Some(url) } else { urls.contains(url) }
            };
            if !configured { return false; }
            let mut reports = self.shared.tracker_observations.write();
            let Some(observed) = reports.get_mut(url) else { return false };
            if observed.report.received != received || !observed.can_retry(Instant::now()) { return false; }
            let Some(retry) = observed.retry.take() else { return false };
            observed.report.retrying = retry.wake.send(()).is_ok();
            observed.report.retrying
        })
    }

    /// Get the live state if the torrent is live.
    pub fn live(&self) -> Option<Arc<TorrentStateLive>> {
        let g = self.locked.read();
        match &g.state {
            ManagedTorrentState::Live(live) => Some(live.clone()),
            _ => None,
        }
    }

    // Get live torrent but wait a bit until it's initialized if it is
    pub(crate) async fn live_wait_initializing(
        &self,
        duration: Duration,
    ) -> Option<Arc<TorrentStateLive>> {
        timeout(duration, self.wait_until_initialized())
            .await
            .ok()?
            .ok()?;
        self.live()
    }

    fn stop_with_error(&self, source: &Arc<TorrentStateLive>, error: anyhow::Error) {
        let mut g = self.locked.write();
        if !matches!(&g.state, ManagedTorrentState::Live(current) if Arc::ptr_eq(current, source)) {
            return; // A retired peer must not overwrite a newer verification or live state.
        }

        let paused = source.pause().inspect_err(|err| {
            warn!(id = self.shared.id, "error pausing live torrent after fatal error: {err:#}");
        }).ok();
        let failure = write_failure::WriteFailure::capture(&error, paused);
        self.shared.reconnecting_storage.store(failure.drive_unavailable, Ordering::Release);
        g.state = ManagedTorrentState::Error(error.context(failure));
        self.state_change_notify.notify_waiters();
    }

    /// peer_rx: the peer stream. If start_paused=false, must be set.
    /// start_paused: if set, the torrent will initialize (check file integrity), but will not start
    pub(crate) fn start(
        self: &Arc<Self>,
        peer_rx: Option<PeerStream>,
        start_paused: bool,
    ) -> anyhow::Result<()> {
        self.start_with_retry(|| peer_rx, start_paused, true)
    }

    pub(crate) fn start_with_retry(
        self: &Arc<Self>,
        peer_rx: impl FnOnce() -> Option<PeerStream>,
        start_paused: bool,
        retry_error: bool,
    ) -> anyhow::Result<()> {
        fn _start<'a>(
            t: &'a Arc<ManagedTorrent>,
            peer_rx: Option<PeerStream>,
            start_paused: bool,
            session: Arc<Session>,
            g: Option<parking_lot::RwLockWriteGuard<'a, ManagedTorrentLocked>>,
            token: CancellationToken,
        ) -> anyhow::Result<()> {
            let mut g = g.unwrap_or_else(|| t.locked.write());

            match &g.state {
                ManagedTorrentState::Live(_) => {
                    bail!("torrent is already live");
                }
                ManagedTorrentState::Initializing(init) => {
                    let init = init.clone();
                    if init.manual_was_complete.is_some() { return Ok(()); }
                    init.clear_pause_request();
                    if !init.try_start_check() {
                        return Ok(());
                    }

                    let t = t.clone();
                    let span = t.shared().span.clone();
                    let token = token.clone();

                    spawn_with_cancel(
                        debug_span!(parent: span.clone(), "initialize_and_start"),
                        "initialize_and_start",
                        token.clone(),
                        async move {
                            let concurrent_init_semaphore =
                                session.concurrent_initialize_semaphore.clone();
                            let _permit = concurrent_init_semaphore
                                .acquire()
                                .await
                                .context("bug: concurrent init semaphore was closed")?;

                            let check_result = init.check_with(start_paused, || Ok(())).await;
                            init.finish_check();

                            match check_result {
                                Ok(paused) => {
                                    let mut g = t.locked.write();
                                    if let ManagedTorrentState::Initializing(_) = &g.state {
                                    } else {
                                        debug!(
                                            "no need to start torrent anymore, as it switched state from initializing"
                                        );
                                        return Ok(());
                                    }

                                    g.state = ManagedTorrentState::Paused(paused);
                                    t.state_change_notify.notify_waiters();
                                    // Pause/resume can change while the initial disk check runs.
                                    // A session restored paused has no initial peer stream.
                                    let paused_now = g.paused;
                                    let peer_rx = if start_paused && !paused_now {
                                        session.make_peer_rx_managed_torrent(&t, true)
                                    } else {
                                        peer_rx
                                    };
                                    _start(&t, peer_rx, paused_now, session, Some(g), token)
                                }
                                Err(err) => {
                                    if init.is_pause_requested() {
                                        debug!("initial check paused");
                                        t.state_change_notify.notify_waiters();
                                        return Ok(());
                                    }

                                    let result = anyhow::anyhow!("{:?}", err);
                                    t.locked.write().state = ManagedTorrentState::Error(err);
                                    t.state_change_notify.notify_waiters();
                                    Err(result)
                                }
                            }
                        },
                    );
                    Ok(())
                }
                ManagedTorrentState::Paused(_) => {
                    if start_paused {
                        return Ok(());
                    }
                    let paused = g.state.take().assert_paused();
                    let order = file_download_order(
                        &paused.metadata.file_infos,
                        g.only_files.as_deref(),
                        &g.file_priorities,
                    );
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let live = TorrentStateLive::new(paused, order, tx, token.clone())?;
                    g.state = ManagedTorrentState::Live(live.clone());
                    t.state_change_notify.notify_waiters();

                    spawn_fatal_errors_receiver(t, &live, rx, token);
                    if let Some(peer_rx) = peer_rx {
                        spawn_peer_adder(&live, peer_rx);
                    }
                    Ok(())
                }
                ManagedTorrentState::Error(_) => bail!("torrent storage must be reopened before starting"),
                ManagedTorrentState::None => bail!("bug: torrent is in empty state"),
            }
        }

        let session = self
            .shared
            .session
            .upgrade()
            .context("session is dead, cannot start torrent")?;
        let mut g = self.locked.write();
        let lifetime = self
            .shared
            .options
            .seed_token
            .as_ref()
            .unwrap_or_else(|| session.cancellation_token());
        anyhow::ensure!(!lifetime.is_cancelled(), "torrent is stopping");
        anyhow::ensure!(
            !matches!(&g.state, ManagedTorrentState::Error(e) if e.is::<manual_recheck::ScanFailure>()),
            "manual verification must be retried before resuming"
        );
        if !retry_error {
            anyhow::ensure!(
                !matches!(&g.state, ManagedTorrentState::Error(_) | ManagedTorrentState::None),
                "torrent is in an error state"
            );
            if !g.paused {
                return Ok(());
            }
        }
        // Check the original destination before changing run intent or starting
        // tracker and DHT discovery. A disconnected drive can fail repeatedly.
        if matches!(g.state, ManagedTorrentState::Error(_)) {
            let metadata = self.metadata.load_full().context("missing torrent metadata")?;
            let storage = self.shared.open_storage(&metadata)?;
            g.state = ManagedTorrentState::Initializing(Arc::new(TorrentStateInitializing::new(
                self.shared.clone(), metadata, g.only_files.clone(), storage, true,
            )));
            self.state_change_notify.notify_waiters();
        }
        g.paused = start_paused;
        // An ordinary resume during a local scan changes only the eventual
        // run intent. Do not construct tracker or DHT streams for it yet.
        if matches!(&g.state, ManagedTorrentState::Initializing(i) if i.manual_control.is_some()) {
            return Ok(());
        }
        let cancellation_token = lifetime.child_token();

        _start(
            self,
            peer_rx(),
            start_paused,
            session,
            Some(g),
            cancellation_token,
        )
    }

    pub fn is_paused(&self) -> bool {
        self.locked.read().paused
    }

    /// The current peer-write ENOSPC incident and its remaining selected bytes.
    /// Metadata-store and manual verification failures concern a different disk operation.
    pub fn disk_full_write_incident(&self) -> Option<(u64, Option<u64>)> {
        self.locked.read().active_write_failure()?.disk_incident()
    }

    /// Verified pieces retained when the peer writer stopped for disk space.
    /// A fresh write failure has a different generation, even at the same path.
    pub fn disk_full_verified_pieces(&self) -> Option<(u64, crate::type_aliases::BF)> {
        self.locked.read().active_write_failure()?.disk_verified_pieces()
    }

    /// State needed to schedule a transfer, without cloning per-file or peer statistics.
    pub fn scheduling_state(&self) -> (TorrentStatsState, bool) {
        let g = self.locked.read();
        match &g.state {
            ManagedTorrentState::Initializing(i) => (TorrentStatsState::Initializing { paused: g.paused }, i.manual_was_complete.unwrap_or(false)),
            ManagedTorrentState::Paused(p) => (TorrentStatsState::Paused, p.hns().finished()),
            ManagedTorrentState::Live(l) => (
                TorrentStatsState::Live,
                l.get_hns().is_some_and(|hns| hns.finished()),
            ),
            ManagedTorrentState::None | ManagedTorrentState::Error(_) => (TorrentStatsState::Error, false),
        }
    }

    /// Pause the torrent if it's live.
    pub(crate) fn pause(&self) -> anyhow::Result<()> {
        let mut g = self.locked.write();
        match &g.state {
            ManagedTorrentState::Live(live) => {
                let paused = live.pause()?;
                g.state = ManagedTorrentState::Paused(paused);
                g.paused = true;
                self.state_change_notify.notify_waiters();
                Ok(())
            }
            ManagedTorrentState::Initializing(init) => {
                let init = init.clone();
                g.paused = true;
                if init.manual_was_complete.is_none() { init.request_pause(); }
                self.state_change_notify.notify_waiters();
                Ok(())
            }
            ManagedTorrentState::Paused(_) => {
                bail!("torrent is already paused");
            }
            state if state.drive_write_failed() => {
                // The storage is already stopped. Remember an explicit pause
                // without clearing the failed file or its verified progress.
                g.paused = true;
                self.state_change_notify.notify_waiters();
                Ok(())
            }
            ManagedTorrentState::Error(_) => {
                bail!("can't pause torrent in error state")
            }
            ManagedTorrentState::None => bail!("bug: torrent is in empty state"),
        }
    }

    /// Get transfer statistics, including the verified byte count for each file.
    pub fn stats(&self) -> TorrentStats {
        self.collect_stats(true)
    }

    /// Read transfer totals for a library row without allocating the per-file list.
    pub fn stats_without_file_progress(&self) -> TorrentStats {
        self.collect_stats(false)
    }

    fn collect_stats(&self, include_files: bool) -> TorrentStats {
        use stats::TorrentStatsState as S;
        let mut resp = TorrentStats {
            total_bytes: self
                .metadata
                .load()
                .as_ref()
                .map(|r| r.info.lengths().total_length())
                .unwrap_or_default(),
            file_progress: Vec::new(),
            failed_file_index: None,
            drive_write_failed: false,
            state: S::Error,
            manual_transfer: None,
            error: None,
            progress_available: false,
            progress_bytes: 0,
            uploaded_bytes: 0,
            finished: false,
            live: None,
        };

        {
            let g = self.locked.read();
            match &g.state {
                ManagedTorrentState::Initializing(i) => {
                    resp.state = S::Initializing { paused: g.paused && i.manual_was_complete.is_none() };
                    resp.progress_available = true;
                    resp.manual_transfer = i.manual_was_complete.map(|was_complete| stats::ManualTransferIntent {
                        paused: g.paused,
                        was_complete,
                    });
                    resp.progress_bytes = i.get_checked_bytes();
                }
                ManagedTorrentState::Paused(p) => {
                    resp.state = S::Paused;
                    let hns = p.hns();
                    resp.progress_available = true;
                    resp.total_bytes = hns.total();
                    resp.progress_bytes = hns.progress();
                    resp.finished = hns.finished();
                    if include_files {
                        resp.file_progress = p.chunk_tracker.per_file_have_bytes().to_owned();
                    }
                }
                ManagedTorrentState::Live(l) => {
                    resp.state = S::Live;
                    let live_stats = LiveStats::from(l.as_ref());
                    if let Some(hns) = l.get_hns() {
                        resp.progress_available = true;
                        resp.total_bytes = hns.total();
                        resp.progress_bytes = hns.progress();
                        resp.finished = hns.finished();
                    }
                    resp.uploaded_bytes = l.get_uploaded_bytes();
                    if include_files {
                        resp.file_progress = l
                            .lock_read("file_progress")
                            .get_chunks()
                            .ok()
                            .map(|c| c.per_file_have_bytes().to_owned())
                            .unwrap_or_default();
                    }
                    resp.live = Some(live_stats);
                }
                ManagedTorrentState::Error(e) => {
                    resp.state = S::Error;
                    resp.failed_file_index = e.downcast_ref::<crate::file_ops::PayloadWriteTarget>()
                        .map(|target| target.index);
                    if let Some(failure) = e.downcast_ref::<write_failure::WriteFailure>() {
                        resp.drive_write_failed = failure.drive_unavailable;
                        failure.fill_stats(&mut resp, include_files);
                    }
                    resp.error = Some(format!("{e:?}"))
                }
                ManagedTorrentState::None => {
                    resp.state = S::Error;
                    resp.error = Some("bug: torrent in broken \"None\" state".to_string());
                }
            }
        }

        resp
    }

    #[inline(never)]
    pub fn wait_until_initialized(&self) -> BoxFuture<'_, anyhow::Result<()>> {
        async move {
            // TODO: rewrite, this polling is horrible
            loop {
                let done = self.with_state(|s| match s {
                    ManagedTorrentState::Initializing(_) => Ok(false),
                    ManagedTorrentState::Error(e) => bail!("{:?}", e),
                    ManagedTorrentState::None => bail!("bug: torrent state is None"),
                    _ => Ok(true),
                })?;
                if done {
                    return Ok(());
                }
                let _ = timeout(
                    Duration::from_millis(100),
                    self.state_change_notify.notified(),
                )
                .await;
            }
        }
        .boxed()
    }

    #[inline(never)]
    pub fn wait_until_completed(&self) -> BoxFuture<'_, anyhow::Result<()>> {
        async move {
            // TODO: rewrite, this polling is horrible
            let live = loop {
                let live = self.with_state(|s| match s {
                    ManagedTorrentState::Initializing(_) | ManagedTorrentState::Paused(_) => {
                        Ok(None)
                    }
                    ManagedTorrentState::Live(l) => Ok(Some(l.clone())),
                    ManagedTorrentState::Error(e) => bail!("{:?}", e),
                    ManagedTorrentState::None => bail!("bug: torrent state is None"),
                })?;
                if let Some(live) = live {
                    break live;
                }
                let _ = timeout(Duration::from_secs(1), self.state_change_notify.notified()).await;
            };

            live.wait_until_completed().await;
            Ok(())
        }
        .boxed()
    }

    pub(crate) fn apply_file_choices(&self, only_files: &HashSet<usize>, included: Vec<usize>, priorities: FilePriorityOverrides) -> anyhow::Result<()> {
        let metadata = self.metadata.load();
        let metadata = metadata.as_ref().context("torrent is not resolved")?;
        let mut g = self.locked.write();
        match &mut g.state {
            ManagedTorrentState::Initializing(_) => bail!("can't update initializing torrent"),
            ManagedTorrentState::Error(error) => {
                if let Some(failure) = error.downcast_mut::<write_failure::WriteFailure>() {
                    failure.set_selection(metadata, only_files);
                }
            }
            ManagedTorrentState::None => {}
            ManagedTorrentState::Paused(p) => {
                p.update_only_files(only_files)?;
                p.streams.retain_opening_hints(only_files);
            }
            ManagedTorrentState::Live(l) => {
                let order = file_download_order(&metadata.file_infos, Some(&included), &priorities);
                l.update_only_files(only_files, order)?;
                l.streams.retain_opening_hints(only_files);
            }
        };

        g.only_files = Some(included);
        g.file_priorities = priorities;
        Ok(())
    }
}

pub type ManagedTorrentHandle = Arc<ManagedTorrent>;

fn spawn_fatal_errors_receiver(
    state: &Arc<ManagedTorrent>,
    live: &Arc<TorrentStateLive>,
    rx: tokio::sync::oneshot::Receiver<anyhow::Error>,
    token: CancellationToken,
) {
    let span = state.shared.span.clone();
    let id = state.shared.id;
    let info_hash = state.shared.info_hash;
    let state = Arc::downgrade(state);
    let live = Arc::downgrade(live);
    spawn_with_cancel::<&'static str>(
        debug_span!(parent: span, "fatal_errors_receiver"),
        "fatal_errors_receiver",
        token,
        async move {
            let e = match rx.await {
                Ok(e) => e,
                Err(_) => return Ok(()),
            };
            if let (Some(state), Some(live)) = (state.upgrade(), live.upgrade()) {
                state.stop_with_error(&live, e);
            } else {
                warn!(
                    ?id,
                    ?info_hash,
                    "tried to stop the torrent with error, but couldn't upgrade the arc"
                );
            }
            Ok(())
        },
    );
}

fn spawn_peer_adder(live: &Arc<TorrentStateLive>, mut peer_rx: PeerStream) {
    live.spawn(
        debug_span!(parent: live.torrent().span.clone(), "external_peer_adder"),
        format!("[{}]external_peer_adder", live.shared.id),
        {
            let live = live.clone();
            async move {
                let live = {
                    let weak = Arc::downgrade(&live);
                    drop(live);
                    weak
                };

                loop {
                    match timeout(Duration::from_secs(5), peer_rx.next()).await {
                        Ok(Some(peer)) => {
                            trace!(?peer, "received peer");
                            let live = match live.upgrade() {
                                Some(live) => live,
                                None => return Ok(()),
                            };
                            live.add_peer_if_not_seen(peer)?;
                        }
                        Ok(None) => {
                            debug!("peer_rx closed, closing peer adder");
                            return Ok(());
                        }
                        // If timeout, check if the torrent is live.
                        Err(_) if live.strong_count() == 0 => {
                            debug!("timed out waiting for peers, torrent isn't live, closing peer adder");
                            return Ok(());
                        }
                        Err(_) => continue,
                    }
                }
            }
        },
    );
}
