use std::{
    collections::BTreeMap,
    io,
    pin::Pin,
    sync::{Arc, Mutex, Weak, atomic::{AtomicU64, Ordering}},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use librqbit::{ManagedTorrent, ManagedTorrentState};
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Grant, Grants};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransferState {
    Downloading,
    Queued,
    Paused,
    Failed,
    Checking,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PieceWait {
    /// File-relative byte offset requested by the decoder.
    pub offset: u64,
    pub state: TransferState,
}

#[derive(Default)]
struct Requests {
    issued: u64,
    invalid_through: u64,
    first_request: Option<Instant>,
    confirmed_speed: Option<f32>,
    ranges: BTreeMap<u64, RangeState>,
    // Mirror the newest accepted range for the piece scheduler. A peer
    // must never take the activity mutex while holding the torrent lock.
    latest: Arc<AtomicU64>,
    interrupted_by_recheck: bool,
    index: Option<IndexProbe>,
    last_recovery: Option<RecoverySample>,
}

struct IndexProbe {
    offset: u64,
    allow_local_fallback: bool,
    skipped: Option<SkippedIndex>,
}

#[derive(Clone, Copy)]
enum SkippedIndex {
    Local,
    Paused,
}

impl IndexProbe {
    fn optional(&self, offset: u64, paused: bool) -> bool {
        self.offset == offset && (paused || self.allow_local_fallback)
    }
}

struct RangeState {
    // The HTTP reader may be asleep when a newer range returns control.
    // Keep this separate from the task waiting for buffered data.
    priority_waker: Option<Waker>,
    wait: Option<(u64, Instant)>,
    cancel: CancellationToken,
    reserve: Option<Reserve>,
    generation: u64,
    end: u64,
}

impl Requests {
    fn publish_current(&self) {
        // Zero is never issued, including while an index check is in progress.
        let id = self.ranges.last_key_value().map_or(0, |(&id, _)| id);
        self.latest.store(id, Ordering::Release);
    }

    fn current(&self) -> Option<(u64, &RangeState)> {
        let (&id, range) = self.ranges.last_key_value()?;
        (!range.cancel.is_cancelled()).then_some((id, range))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct BufferSample {
    pub available: u64,
    pub target: u64,
    pub holding: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RecoveryReason {
    Target,
    Deadline,
    EndOfRange,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RecoverySample {
    pub available: u64,
    pub target: u64,
    pub elapsed: Duration,
    pub reason: RecoveryReason,
    pub delivered_at: Instant,
}

pub(crate) struct PlaybackRead {
    pub pending_offset: Option<u64>,
    pub buffer: Option<BufferSample>,
    pub last_recovery: Option<RecoverySample>,
    stall: Option<ObservedStall>,
}

// Only the wait which passed the notice delay may start a new reserve. A
// decoder can replace the HTTP request at the very same offset during a UI poll.
struct ObservedStall {
    grant: Uuid,
    request: u64,
    generation: u64,
    wait: (u64, Instant),
}

const NOTICE_DELAY: Duration = Duration::from_millis(450);

struct Reserve {
    sizing: ReserveSizing,
    sample: BufferSample,
    requested_at: Instant,
    reader: Option<Waker>,
}

struct ReserveSizing {
    bytes_at_normal_speed: f64,
    range_bytes: u64,
}

impl ReserveSizing {
    fn new(file_bytes: u64, length_ms: i64, repeated: bool, range_bytes: u64) -> Self {
        let seconds = if repeated { 5.0 } else { 2.5 };
        let bytes_per_second = if length_ms > 0 {
            file_bytes as f64 * 1000.0 / length_ms as f64
        } else {
            256.0 * 1024.0
        };
        Self { bytes_at_normal_speed: bytes_per_second * seconds, range_bytes }
    }

    fn target(&self, speed: f32) -> u64 {
        let bytes = self.bytes_at_normal_speed * f64::from(speed.clamp(0.25, 4.0));
        let bounded = bytes.ceil().clamp(64.0 * 1024.0, 6.0 * 1024.0 * 1024.0) as u64;
        bounded.min(self.range_bytes)
    }
}

impl RangeState {
    fn reserve(&mut self, sizing: ReserveSizing, speed: f32, requested_at: Instant) {
        self.generation += 1;
        self.reserve = Some(Reserve {
            sample: BufferSample { available: 0, target: sizing.target(speed), holding: true },
            sizing,
            requested_at,
            reader: None,
        });
    }

    fn release(&mut self) -> Option<Waker> {
        self.reserve.take().and_then(|r| r.reader)
    }
}

#[derive(Clone, Default)]
pub(super) struct Activity(Arc<Mutex<Requests>>);

/// Owned only by the player. HTTP requests never extend its lifetime.
#[derive(Clone)]
pub(crate) struct ReadActivity(Arc<Lease>);

struct Lease {
    token: Uuid,
    torrent: Weak<ManagedTorrent>,
    lifetime: CancellationToken,
    grants: Weak<Mutex<std::collections::VecDeque<Grant>>>,
    activity: Activity,
    file_index: usize,
    file_bytes: u64,
    complete_at_open: bool,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.lifetime.cancel();
        if let Some(grants) = self.grants.upgrade() {
            grants
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|g| g.token != self.token);
        }
    }
}

impl ReadActivity {
    pub(crate) fn source(&self) -> Weak<ManagedTorrent> {
        self.0.torrent.clone()
    }

    pub(crate) fn first_request(&self) -> Option<Instant> {
        self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner()).first_request
    }

    pub(crate) fn recheck_source(&self) -> Option<Weak<ManagedTorrent>> {
        if !self.revoked() {
            return None;
        }
        self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner())
            .interrupted_by_recheck.then(|| self.0.torrent.clone())
    }

    pub(super) fn new(grant: &Grant, grants: &Grants, activity: Activity) -> Self {
        Self(Arc::new(Lease {
            token: grant.token,
            torrent: grant.torrent.clone(),
            lifetime: grant.lifetime.clone(),
            grants: Arc::downgrade(grants),
            activity,
            file_index: grant.file.index,
            file_bytes: grant.file.bytes,
            complete_at_open: grant.file.progress_bytes == Some(grant.file.bytes),
        }))
    }

    pub(crate) fn complete_at_open(&self) -> bool {
        self.0.complete_at_open
    }

    pub(crate) fn first_piece_verified(&self) -> bool {
        self.0.torrent.upgrade().is_some_and(|torrent| torrent.file_byte_verified(self.0.file_index, 0))
            && !self.revoked()
    }

    fn read_grant(&self) -> Option<(Arc<ManagedTorrent>, usize, CancellationToken)> {
        let grants = self.0.grants.upgrade()?;
        let grants = grants.lock().ok()?;
        let grant = grants.iter().find(|grant| grant.token == self.0.token)?;
        Some((grant.torrent.upgrade()?, grant.file.index, grant.cancel.clone()))
    }

    /// Inspect only contiguous bytes already on disk. Looking for an index or a
    /// decoder hint must not ask peers for a piece or create a buffering notice.
    pub(crate) async fn verified_window(&self, offset: u64, limit: usize) -> Option<Vec<u8>> {
        let (torrent, index, cancel) = self.read_grant()?;
        let bytes = cancel.run_until_cancelled(torrent.read_verified_window(index, offset, limit)).await?.ok()?;
        (!cancel.is_cancelled()).then_some(bytes)
    }

    pub(crate) fn file_bytes(&self) -> u64 {
        self.0.file_bytes
    }

    pub(crate) fn piece_index_at(&self, offset: u64) -> Option<u32> {
        let (torrent, file, cancel) = self.read_grant()?;
        let piece = torrent.with_metadata(|meta| meta.read_piece_at(file, offset)).ok()??;
        (!cancel.is_cancelled()).then_some(piece.get())
    }

    pub(crate) fn piece_sources(&self, offset: u64) -> Option<librqbit::PieceSources> {
        let (torrent, file_id, cancel) = self.read_grant()?;
        let live = torrent.live()?;
        let sources = live.missing_piece_sources(file_id, offset)?;
        (!cancel.is_cancelled() && Arc::ptr_eq(&live, &torrent.live()?)).then_some(sources)
    }

    pub(crate) async fn wait_for_verified_offsets(&self, offsets: &[u64]) -> bool {
        let Some((torrent, index, cancel)) = self.read_grant() else { return false };
        matches!(cancel.run_until_cancelled(torrent.wait_for_verified_offsets(index, offsets)).await, Some(Ok(())))
    }

    pub(crate) fn set_optional_index(&self, offset: u64, allow_local_fallback: bool) {
        if offset == 0 || offset >= self.0.file_bytes { return; }
        self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner()).index =
            Some(IndexProbe { offset, allow_local_fallback, skipped: None });
    }

    // Keep this decision stable for a whole local preview, including the
    // handoff to playback. A new destination can require the real index.
    pub(crate) fn allow_index_fallback(&self, allowed: bool) {
        let mut requests = self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = &mut requests.index {
            index.allow_local_fallback = allowed;
        }
    }

    pub(crate) async fn retry_index_on_seek(&self) -> bool {
        let skipped = self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner()).index
            .as_ref().and_then(|index| Some((index.skipped?, index.offset)));
        let Some((reason, offset)) = skipped else { return false };
        if self.state() != Some(TransferState::Downloading) { return false; }
        // A resumed transfer gets a fresh demuxer as before. For a movie that
        // started live, keep its known clusters usable until Cues actually arrive.
        if matches!(reason, SkippedIndex::Paused) { return true; }
        let Some((torrent, file, cancel)) = self.read_grant() else { return false };
        cancel.run_until_cancelled(super::matroska::index_verified(
            &torrent, file, offset, self.file_bytes() - offset,
        )).await == Some(Some(true)) && self.state() == Some(TransferState::Downloading)
    }

    #[cfg(test)]
    pub(crate) fn skipped_local_index(&self) -> bool {
        self.0.activity.0.lock().unwrap().index.as_ref()
            .is_some_and(|index| matches!(index.skipped, Some(SkippedIndex::Local)))
    }

    pub(crate) async fn opening_prefix(&self, limit: usize) -> Option<(Vec<u8>, u64)> {
        let size = self.0.file_bytes;
        if size == 0 || limit == 0 { return Some((Vec::new(), size)); }
        if let Some(bytes) = self.verified_window(0, limit).await && !bytes.is_empty() {
            return Some((bytes, size));
        }
        // Only the first byte is indispensable for playback. Wait for its
        // piece, then inspect what is local.
        let (torrent, index, cancel) = self.read_grant()?;
        cancel.run_until_cancelled(async {
            let arrival = self.0.activity.arrive(0, cancel.clone());
            let range = arrival.accept()?;
            let stream = torrent.stream_range_with_request(index, 0, 1, Some(range.selector())).await.ok()?;
            range.observe_stream(stream, false).read_u8().await.ok()
        }).await.flatten()?;
        Some((self.verified_window(0, limit).await?, size))
    }

    pub(crate) fn prepare_next_file(&self, index: usize, tail_bytes: u64) -> Option<librqbit::NextFilePreparation> {
        if self.revoked() { return None; }
        // A remove and reimport can reuse the same hash and library ID. Keep
        // this hint on the exact torrent that granted the player's active read.
        let guard = self.0.torrent.upgrade()?.prepare_next_file_with_tail(index, tail_bytes)?;
        (!self.revoked()).then_some(guard)
    }

    pub(crate) fn state(&self) -> Option<TransferState> {
        if self.0.lifetime.is_cancelled() {
            return None;
        }
        Some(self.0.torrent.upgrade()?.with_state(|state| match state {
            ManagedTorrentState::Live(_) => TransferState::Downloading,
            ManagedTorrentState::Paused(_) => TransferState::Paused,
            ManagedTorrentState::Error(_) => TransferState::Failed,
            ManagedTorrentState::Initializing(_) | ManagedTorrentState::None => {
                TransferState::Checking
            }
        }))
    }

    pub(crate) fn waiting(&self) -> Option<PieceWait> {
        let offset = self.0.activity.waiting(Instant::now())?;
        Some(PieceWait {
            offset,
            state: self.state()?,
        })
    }

    pub(crate) fn still_downloading_at(&self, offset: u64) -> bool {
        // The UI already observed a sustained stall. VLC may have reopened the
        // same byte in a new HTTP request since then, resetting the notice timer.
        self.0.activity.current_wait().is_some_and(|(current, _)| current == offset)
            && self.state() == Some(TransferState::Downloading)
    }

    /// Completion needs an immediate answer, even before the waiting notice
    /// appears or when a reserve yields with verified bytes still withheld.
    pub(crate) fn blocks_completion(&self) -> bool {
        self.revoked()
            || self.0.activity.blocks_completion()
            || self.state() == Some(TransferState::Failed)
    }

    pub(crate) fn permits_eof(&self) -> bool {
        !self.blocks_completion()
    }

    pub(crate) fn revoked(&self) -> bool {
        self.0.lifetime.is_cancelled()
    }

    pub(crate) fn lifetime(&self) -> CancellationToken {
        self.0.lifetime.clone()
    }

    pub(crate) fn pending_reads(&self) -> PendingReads {
        self.0.activity.pending_reads()
    }

    pub(crate) fn playback_read(&self, now: Instant) -> PlaybackRead {
        let requests = self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        let current = requests.current();
        let buffer = current.and_then(|(_, range)| range.reserve.as_ref()).map(|reserve| reserve.sample);
        // A reserve is armed only after playback has already stalled. Subsequent
        // pieces in that same range belong to the visible wait. A seek starts a
        // different range and gets its own grace period, even at the same byte.
        let stall = current.and_then(|(request, range)| {
            let wait = range.wait?;
            (buffer.is_none() && now.saturating_duration_since(wait.1) >= NOTICE_DELAY).then_some(ObservedStall {
                grant: self.0.token, request, generation: range.generation, wait,
            })
        });
        let pending_offset = current.filter(|_| buffer.is_some() || stall.is_some())
            .and_then(|(_, range)| range.wait).map(|(offset, _)| offset);
        PlaybackRead { pending_offset, buffer, last_recovery: requests.last_recovery, stall }
    }

    pub(crate) fn recovery_snapshot(&self) -> (Option<BufferSample>, Option<RecoverySample>) {
        let read = self.playback_read(Instant::now());
        (read.buffer, read.last_recovery)
    }

    pub(crate) fn reserve(&self) -> Option<BufferSample> {
        self.recovery_snapshot().0
    }

    pub(crate) fn buffer_after_stall(&self, sample: &PlaybackRead, length_ms: i64, repeated: bool) -> bool {
        let Some(stall) = &sample.stall else { return false };
        let mut requests = self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        let speed = requests.confirmed_speed.unwrap_or(1.0);
        let Some(mut entry) = requests.ranges.last_entry() else { return false };
        if self.revoked() || self.0.token != stall.grant || *entry.key() != stall.request { return false; }
        let range = entry.get_mut();
        if range.generation != stall.generation || range.wait != Some(stall.wait) { return false; }
        if range.reserve.is_some() || range.cancel.is_cancelled() { return false; }
        let range_bytes = range.end.saturating_sub(stall.wait.0);
        if range_bytes == 0 { return false; }
        let sizing = ReserveSizing::new(self.0.file_bytes, length_ms, repeated, range_bytes);
        range.reserve(sizing, speed, Instant::now());
        true
    }

    /// The decoder confirmed this speed for the current input. Arming a new
    /// hold and resizing the existing one share the same lock and rate.
    pub(crate) fn update_reserve_speed(&self, speed: f32) {
        if !speed.is_finite() || speed <= 0.0 { return; }
        let wake = {
            let mut requests = self.0.activity.0.lock().unwrap_or_else(|e| e.into_inner());
            requests.confirmed_speed = Some(speed);
            let Some(mut entry) = requests.ranges.last_entry() else { return };
            let range = entry.get_mut();
            if range.cancel.is_cancelled() { return; }
            let Some(reserve) = &mut range.reserve else { return };
            let target = reserve.sizing.target(speed);
            if target == reserve.sample.target { return; }
            reserve.sample.target = target;
            reserve.reader.take()
        };
        if let Some(wake) = wake { wake.wake(); }
    }

    pub(crate) fn release_reserve(&self) {
        self.0.activity.release_reserve();
    }
}

/// Snapshot taken before asking the demuxer to seek. If it is still waiting
/// for an old byte range, the player can reopen with a fresh grant.
pub(crate) struct PendingReads {
    activity: Activity,
    pending: Vec<(u64, (u64, Instant))>,
}

impl PendingReads {
    /// True only while the newest active request is stalled at one of the
    /// exact reads captured before the seek, in the same live grant.
    pub(crate) fn still_waiting(&self) -> bool {
        let requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        requests.ranges.last_key_value().is_some_and(|(id, range)| {
            !range.cancel.is_cancelled()
                && range
                    .wait
                    .is_some_and(|wait| self.pending.contains(&(*id, wait)))
        })
    }
}

impl Activity {
    pub(super) fn optional_index(&self, offset: u64, paused: bool) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).index
            .as_ref().is_some_and(|index| index.optional(offset, paused))
    }

    fn release_reserve(&self) {
        // Only the newest request may hold a reserve. Wake outside the mutex.
        let wake = self.0.lock().unwrap_or_else(|e| e.into_inner()).ranges
            .last_entry().and_then(|mut current| current.get_mut().release());
        if let Some(wake) = wake { wake.wake(); }
    }

    pub(super) fn interrupt_for_recheck(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).interrupted_by_recheck = true;
    }

    fn current_wait(&self) -> Option<(u64, Instant)> {
        // A new HTTP range takes precedence immediately, including while its first
        // read is ready. This prevents a previous seek from covering the new video.
        let requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        requests.current()?.1.wait
    }

    fn blocks_completion(&self) -> bool {
        let requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        requests.current().is_some_and(|(_, range)| range.wait.is_some() || range.reserve.is_some())
    }

    fn waiting(&self, now: Instant) -> Option<u64> {
        let (offset, since) = self.current_wait()?;
        (now.saturating_duration_since(since) >= NOTICE_DELAY).then_some(offset)
    }

    fn pending_reads(&self) -> PendingReads {
        let requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = requests
            .ranges
            .iter()
            .filter_map(|(&id, range)| Some((id, range.wait?)))
            .collect();
        PendingReads {
            activity: self.clone(),
            pending,
        }
    }

    pub(super) fn arrive(&self, offset: u64, cancel: CancellationToken) -> Arrival<'_> {
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        requests.issued += 1;
        Arrival { activity: self, id: requests.issued, offset, cancel }
    }

    #[cfg(test)]
    fn start(&self, offset: u64, cancel: CancellationToken) -> RangeRead {
        self.arrive(offset, cancel).accept().unwrap()
    }

    pub(super) fn reset(&self) {
        // Keep request IDs monotonic: late drops from old readers must never
        // clear a new reader opened with the same URL after a download retry.
        let mut requests = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let wake = requests.ranges.last_entry().and_then(|mut old| old.get_mut().release());
        requests.invalid_through = requests.issued;
        requests.ranges.clear();
        requests.publish_current();
        requests.last_recovery = None;
        drop(requests);
        if let Some(wake) = wake { wake.wake(); }
    }
}

/// Reserving an order has no effect on playback until the range is accepted.
pub(super) struct Arrival<'a> {
    activity: &'a Activity,
    id: u64,
    offset: u64,
    cancel: CancellationToken,
}

impl Arrival<'_> {
    fn valid(&self, requests: &Requests) -> bool {
        self.id > requests.invalid_through && !self.cancel.is_cancelled()
    }

    pub(super) fn skip_index(&self, paused: bool) -> bool {
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if !self.valid(&requests) { return false; }
        let Some(index) = &mut requests.index else { return false };
        if !index.optional(self.offset, paused) { return false; }
        index.skipped = Some(if paused { SkippedIndex::Paused } else { SkippedIndex::Local });
        true
    }

    pub(super) fn accept(self) -> Option<RangeRead> {
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if !self.valid(&requests) { return None; }
        let Self { activity, id, offset, cancel } = self;
        requests.first_request.get_or_insert_with(Instant::now);
        let wake = requests.ranges.last_entry()
            .filter(|old| *old.key() < id)
            .and_then(|mut old| old.get_mut().release());
        requests.ranges.insert(id, RangeState {
            priority_waker: None, wait: None, cancel, reserve: None, generation: 0, end: u64::MAX,
        });
        requests.publish_current();
        let latest = requests.latest.clone();
        drop(requests);
        if let Some(wake) = wake { wake.wake(); }
        Some(RangeRead { activity: activity.clone(), latest, id, offset, pending: false })
    }
}

pub(super) struct RangeRead {
    activity: Activity,
    latest: Arc<AtomicU64>,
    id: u64,
    offset: u64,
    pending: bool,
}

impl RangeRead {
    fn bind_reader(&self, end: u64, priority_waker: Option<Waker>) {
        if let Some(range) = self.activity.0.lock().unwrap_or_else(|e| e.into_inner()).ranges.get_mut(&self.id) {
            range.end = end;
            range.priority_waker = priority_waker;
        }
    }

    #[cfg(test)]
    fn set_end(&self, end: u64) {
        self.bind_reader(end, None);
    }

    fn active_reserve(&self, wake: &Waker) -> Option<(u64, u64)> {
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if requests.ranges.last_key_value()?.0 != &self.id { return None; }
        let range = requests.ranges.get_mut(&self.id)?;
        if range.cancel.is_cancelled() { return None; }
        let reserve = range.reserve.as_mut()?;
        if reserve.reader.as_ref().is_none_or(|old| !old.will_wake(wake)) {
            reserve.reader = Some(wake.clone());
        }
        Some((range.generation, reserve.sample.target))
    }

    fn staged(&self, generation: u64, available: usize) {
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(range) = requests.ranges.get_mut(&self.id)
            && range.generation == generation && let Some(reserve) = &mut range.reserve
        {
            reserve.sample.available = available as u64;
        }
    }

    /// An increased target can race the final read against the old target.
    /// Authorize delivery under the same lock that accepts speed changes.
    fn finish_reserve_if_ready(&self, generation: u64, available: usize, reason: RecoveryReason, at: Instant) -> bool {
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut current) = requests.ranges.last_entry() else { return true };
        if *current.key() != self.id { return true; }
        let range = current.get_mut();
        if range.generation != generation || range.cancel.is_cancelled() { return true; }
        let Some(reserve) = &mut range.reserve else { return true };
        if reason == RecoveryReason::Target && (available as u64) < reserve.sample.target {
            reserve.sample.available = available as u64;
            return false;
        }
        let target = reserve.sample.target;
        let elapsed = at.saturating_duration_since(reserve.requested_at);
        range.reserve = None;
        if available != 0 {
            let reason = if self.offset == range.end { RecoveryReason::EndOfRange } else { reason };
            requests.last_recovery = Some(RecoverySample {
                available: available as u64, target, reason, elapsed, delivered_at: at,
            });
        }
        true
    }

    fn set_pending(&mut self, pending: bool) {
        if pending == self.pending {
            return;
        }
        self.pending = pending;
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(range) = requests.ranges.get_mut(&self.id) {
            range.wait = pending.then(|| (self.offset, Instant::now()));
        }
    }

    pub(super) fn selector(&self) -> (u64, Arc<AtomicU64>) {
        (self.id, self.latest.clone())
    }

    pub(super) fn observe_stream(
        self, reader: tokio::io::Take<librqbit::FileStream>, inspect: bool,
    ) -> ObservedReader<super::mp4::MediaReader> {
        self.bind_reader(self.offset.saturating_add(reader.limit()), Some(reader.get_ref().priority_waker()));
        self.observe_with(super::mp4::MediaReader::new(reader, inspect),
            |stream| stream.inner.get_ref().waiting_for_piece(),
            |stream| stream.inner.get_mut().cancel_pending_read())
    }

    #[cfg(test)]
    fn observe<R: AsyncRead + Unpin>(self, reader: R) -> ObservedReader<R> {
        self.observe_with(reader, |_| true, |_| {})
    }

    fn observe_with<R>(
        self, reader: R, waiting_for_piece: fn(&R) -> bool, cancel_read: fn(&mut R),
    ) -> ObservedReader<R>
    where
        R: AsyncRead + Unpin,
    {
        ObservedReader {
            reader,
            waiting_for_piece,
            cancel_read,
            request: self,
            staged: Vec::new(),
            delivered: 0,
            filling: None,
            deadline: None,
        }
    }
}

impl Drop for RangeRead {
    fn drop(&mut self) {
        let mut requests = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if requests.ranges.remove(&self.id).is_none() || self.latest.load(Ordering::Relaxed) != self.id {
            return;
        }
        // Publish first. The restored reader can already be blocked on a
        // piece, with no further read or bitfield message to nudge the peers.
        requests.publish_current();
        let wake = requests.current().and_then(|(_, range)| range.priority_waker.clone());
        drop(requests);
        if let Some(wake) = wake {
            wake.wake();
        }
    }
}

const PREFIX_DEADLINE: Duration = Duration::from_secs(8);

pub(super) struct ObservedReader<R> {
    reader: R,
    waiting_for_piece: fn(&R) -> bool,
    cancel_read: fn(&mut R),
    request: RangeRead,
    staged: Vec<u8>,
    delivered: usize,
    filling: Option<u64>,
    deadline: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<R: AsyncRead + Unpin> ObservedReader<R> {
    fn fill_reserve(
        &mut self, cx: &mut Context<'_>, generation: u64, target: usize,
        now: &impl Fn() -> Instant,
    ) -> Poll<io::Result<RecoveryReason>> {
        use std::future::Future;
        let mut chunk = [0; 16 * 1024];
        for _ in 0..16 {
            // Start one timer at the first usable byte. A trickle must not keep
            // extending the hold, and a completely empty range needs no timer.
            if let Some(timer) = &mut self.deadline
                && (now() >= timer.deadline().into_std() || timer.as_mut().poll(cx).is_ready())
            {
                return Poll::Ready(Ok(RecoveryReason::Deadline));
            }
            if self.staged.len() >= target { return Poll::Ready(Ok(RecoveryReason::Target)); }
            let take = (target - self.staged.len()).min(chunk.len());
            let mut part = ReadBuf::new(&mut chunk[..take]);
            match Pin::new(&mut self.reader).poll_read(cx, &mut part) {
                Poll::Ready(Ok(())) => {
                    self.request.set_pending(false);
                    let bytes = part.filled();
                    if bytes.is_empty() { return Poll::Ready(Ok(RecoveryReason::EndOfRange)); }
                    if self.staged.is_empty() {
                        let until = tokio::time::Instant::from_std(now() + PREFIX_DEADLINE);
                        self.deadline = Some(Box::pin(tokio::time::sleep_until(until)));
                    }
                    self.staged.extend_from_slice(bytes);
                    self.request.offset += bytes.len() as u64;
                    if self.staged.len() == target { return Poll::Ready(Ok(RecoveryReason::Target)); }
                }
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Pending => {
                    self.request.set_pending((self.waiting_for_piece)(&self.reader));
                    self.request.staged(generation, self.staged.len());
                    return Poll::Pending;
                }
            }
        }
        self.request.staged(generation, self.staged.len());
        cx.waker().wake_by_ref(); // Yield after 256 KiB, even if the next piece is already ready.
        Poll::Pending
    }

    fn poll_at(
        &mut self, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>, now: impl Fn() -> Instant,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 { return Poll::Ready(Ok(())); }
        let mut finished = false;
        // With a nonempty prefix and no active fill, we are draining an earlier
        // hold. Deliver all its bytes before entering a new reserve on this range.
        if self.staged.is_empty() || self.filling.is_some() {
            if let Some((generation, target)) = self.request.active_reserve(cx.waker())
                && (self.staged.is_empty() || self.filling == Some(generation))
            {
                self.filling = Some(generation);
                let reason = std::task::ready!(self.fill_reserve(cx, generation, target as usize, &now))?;
                if !self.request.finish_reserve_if_ready(generation, self.staged.len(), reason, now()) {
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                finished = true;
            }
            self.filling = None;
            self.deadline = None;
        }
        let available = self.staged.len();
        if available != 0 {
            // A deadline, lower target or seek can end the fill while its
            // next read is queued for disk. Once we return even one byte,
            // a full HTTP send buffer can leave that waiter unpolled.
            if self.delivered == 0 {
                (self.cancel_read)(&mut self.reader);
            }
            let end = (self.delivered + buf.remaining()).min(available);
            buf.put_slice(&self.staged[self.delivered..end]);
            self.delivered = end;
            self.request.set_pending(false);
            if end == available {
                self.staged = Vec::new();
                self.delivered = 0;
            }
        }
        if available != 0 || finished { return Poll::Ready(Ok(())); }
        let before = buf.filled().len();
        let result = Pin::new(&mut self.reader).poll_read(cx, buf);
        // Disk contention must not trigger a network stall or a recovery buffer.
        self.request.set_pending(result.is_pending() && (self.waiting_for_piece)(&self.reader));
        if let Poll::Ready(Ok(())) = &result {
            self.request.offset += (buf.filled().len() - before) as u64;
        }
        result
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for ObservedReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.poll_at(cx, buf, Instant::now)
    }
}

#[cfg(test)]
mod recovery_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eof_is_blocked_from_the_first_missing_byte_until_that_read_finishes() {
        let activity = Activity::default();
        let grant = CancellationToken::new();
        let reader = ReadActivity(Arc::new(Lease {
            token: Uuid::new_v4(), torrent: Weak::new(), lifetime: grant.clone(),
            grants: Weak::new(), activity: activity.clone(), file_index: 0, file_bytes: 1024, complete_at_open: false,
        }));
        let mut range = activity.start(100, grant.child_token());
        range.set_pending(true);
        let (_, since) = activity.current_wait().unwrap();
        assert!(activity.waiting(since).is_none());
        assert!(!reader.permits_eof());
        range.set_pending(false);
        assert!(reader.permits_eof());
        grant.cancel();
        assert!(!reader.permits_eof());
    }

    #[tokio::test]
    async fn a_burst_is_held_until_contiguous_bytes_are_ready_and_preserves_every_byte() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let activity = Activity::default();
        let request = activity.start(100, CancellationToken::new());
        let request_id = request.id;
        request.set_end(109);
        let (source, mut peer) = tokio::io::duplex(16);
        let mut reader = request.observe(source);
        activity.0.lock().unwrap().ranges.get_mut(&request_id).unwrap()
            .reserve(ReserveSizing::new(0, 0, false, 9), 1.0, Instant::now());
        peer.write_all(b"abc").await.unwrap();
        let mut data = [0; 2];
        assert!(tokio::time::timeout(Duration::from_millis(25), reader.read_exact(&mut data)).await.is_err());
        assert_eq!(activity.0.lock().unwrap().ranges[&request_id].reserve.as_ref().unwrap().sample.available, 3);
        peer.write_all(b"defghi").await.unwrap();
        peer.shutdown().await.unwrap();
        reader.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"ab");
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).await.unwrap();
        assert_eq!(&rest, b"cdefghi");
        assert!(activity.0.lock().unwrap().ranges[&request_id].reserve.is_none());
        assert_eq!(ReserveSizing::new(1_000_000, 10_000, false, u64::MAX).target(1.0), 250_000);
        assert_eq!(ReserveSizing::new(1_000_000, 10_000, true, u64::MAX).target(2.0), 1_000_000);
    }

    #[test]
    fn a_seek_snapshot_expires_after_progress_a_new_request_or_revocation() {
        let activity = Activity::default();
        let grant = CancellationToken::new();
        let mut old = activity.start(90, grant.child_token());
        old.set_pending(true);
        let saved = activity.pending_reads();
        assert!(saved.still_waiting());
        let mut new_range = activity.start(90, grant.child_token());
        new_range.set_pending(true);
        assert!(!saved.still_waiting());
        let (retried_offset, since) = activity.current_wait().unwrap();
        assert_eq!(retried_offset, 90);
        assert_eq!(activity.waiting(since), None);
        drop(new_range);
        assert!(saved.still_waiting());
        old.set_pending(false);
        assert!(!saved.still_waiting());
        old.offset += 400;
        old.set_pending(true);
        assert!(!saved.still_waiting());
        let after_progress = activity.pending_reads();
        assert!(after_progress.still_waiting());
        grant.cancel();
        assert!(!after_progress.still_waiting());
        activity.reset();
        let mut after_retry = activity.start(old.offset, CancellationToken::new());
        after_retry.set_pending(true);
        assert!(!saved.still_waiting() && !after_progress.still_waiting());
    }

    #[test]
    fn delayed_index_keeps_its_place_behind_a_newer_seek_and_preserves_its_reserve() {
        let activity = Activity::default();
        let index = activity.arrive(900, CancellationToken::new());
        assert!(activity.0.lock().unwrap().first_request.is_none());
        let mut seek = activity.start(300, CancellationToken::new());
        seek.set_pending(true);
        activity.0.lock().unwrap().ranges.get_mut(&seek.id).unwrap()
            .reserve(ReserveSizing::new(0, 0, false, 9), 1.0, Instant::now());

        let mut late = index.accept().unwrap();
        late.set_pending(true);
        assert_eq!(seek.latest.load(Ordering::Acquire), seek.id);
        assert_eq!(activity.current_wait().unwrap().0, 300);
        assert!(seek.active_reserve(Waker::noop()).is_some());
        drop(seek);
        assert_eq!(late.latest.load(Ordering::Acquire), late.id);
        assert_eq!(activity.current_wait().unwrap().0, 900);
    }

    #[test]
    fn skipped_reset_and_cancelled_index_checks_never_claim_playback() {
        let activity = Activity::default();
        activity.0.lock().unwrap().index = Some(IndexProbe {
            offset: 900, allow_local_fallback: true, skipped: None,
        });
        let stale = activity.arrive(900, CancellationToken::new());
        activity.reset();
        let seek = activity.start(300, CancellationToken::new());
        assert!(!stale.skip_index(false));
        assert!(stale.accept().is_none());

        let cancel = CancellationToken::new();
        let revoked = activity.arrive(900, cancel.clone());
        cancel.cancel();
        assert!(!revoked.skip_index(false));
        assert!(revoked.accept().is_none());
        assert!(activity.0.lock().unwrap().index.as_ref().unwrap().skipped.is_none());

        assert!(activity.arrive(900, CancellationToken::new()).skip_index(false));
        assert_eq!(seek.latest.load(Ordering::Acquire), seek.id);
        assert_eq!(activity.0.lock().unwrap().ranges.len(), 1);
    }

    #[test]
    fn only_a_restored_live_reader_notifies_peers_after_publishing_its_id() {
        use std::sync::atomic::AtomicUsize;

        struct Check {
            activity: Weak<Mutex<Requests>>,
            expected: u64,
            calls: AtomicUsize,
        }

        impl std::task::Wake for Check {
            fn wake(self: Arc<Self>) {
                let activity = self.activity.upgrade().unwrap();
                let state = activity.try_lock().expect("activity lock held while waking peers");
                assert_eq!(state.latest.load(Ordering::Acquire), self.expected);
                self.calls.fetch_add(1, Ordering::Relaxed);
            }
        }

        let activity = Activity::default();
        let begin = || activity.start(100, CancellationToken::new());
        let stale = begin();
        let cancel = CancellationToken::new();
        let read = activity.start(0, cancel.clone());
        let signal = Arc::new(Check {
            activity: Arc::downgrade(&activity.0), expected: read.id, calls: AtomicUsize::new(0),
        });
        read.bind_reader(4096, Some(Waker::from(signal.clone())));
        drop(stale);
        assert_eq!(signal.calls.load(Ordering::Relaxed), 0);

        // A short probe may close even before it obtains a FileStream.
        let middle = begin();
        let newest = begin();
        drop(middle);
        assert_eq!(signal.calls.load(Ordering::Relaxed), 0);
        drop(newest);
        assert_eq!(signal.calls.load(Ordering::Relaxed), 1);
        drop(begin());
        assert_eq!(signal.calls.load(Ordering::Relaxed), 2);

        let probe = begin();
        cancel.cancel();
        drop(probe);
        assert_eq!(signal.calls.load(Ordering::Relaxed), 2);
        activity.reset();
        drop(read);
        assert_eq!(signal.calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_late_drop_cannot_steal_focus_after_a_seek_retry_or_an_independent_open() {
        let activity = Activity::default();
        let sibling = Activity::default();
        let begin = |a: &Activity| a.start(42, CancellationToken::new());
        let current = |read: &RangeRead| read.latest.load(Ordering::Acquire) == read.id;
        let old = begin(&activity);
        let separate = begin(&sibling);
        let next = begin(&activity);
        let probe = begin(&activity);
        assert!(current(&probe) && current(&separate) && !current(&next) && !current(&old));
        drop(probe);
        assert!(current(&next) && !current(&old));
        activity.reset();
        assert!(!current(&next) && !current(&old));
        let retry = begin(&activity);
        drop(old);
        drop(next);
        assert!(current(&retry) && current(&separate));
    }

    #[test]
    fn only_a_polled_missing_piece_is_reported_after_the_debounce() {
        let activity = Activity::default();
        assert!(activity.0.lock().unwrap().first_request.is_none());
        let elapsed = || Instant::now() + Duration::from_secs(2);
        let mut first = activity.start(100, CancellationToken::new());
        let first_request = activity.0.lock().unwrap().first_request.unwrap();
        assert_eq!(activity.waiting(elapsed()), None);
        first.set_pending(true);
        assert_eq!(activity.waiting(Instant::now()), None);
        assert_eq!(activity.waiting(elapsed()), Some(100));
        let mut seek = activity.start(800, CancellationToken::new());
        assert_eq!(activity.0.lock().unwrap().first_request, Some(first_request));
        assert_eq!(activity.waiting(elapsed()), None);
        seek.set_pending(true);
        assert_eq!(activity.waiting(elapsed()), Some(800));
        // The socket may stop polling a healthy body while waiting for the
        // viewer to consume its buffer. A ready read clears the wait immediately.
        seek.set_pending(false);
        assert_eq!(activity.waiting(elapsed()), None);
        drop(seek);
        assert_eq!(activity.waiting(elapsed()), Some(100));
        activity.reset();
        let mut after_retry = activity.start(300, CancellationToken::new());
        after_retry.set_pending(true);
        drop(first);
        assert_eq!(activity.waiting(elapsed()), Some(300));
        drop(after_retry);
        assert_eq!(activity.waiting(elapsed()), None);
    }
}
