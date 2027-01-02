//! Coordinates piece download state by wrapping ChunkTracker with inflight piece tracking.
//!
//! This module provides the [`PieceTracker`] type which encapsulates the relationship between
//! queued pieces (in ChunkTracker) and pieces being downloaded or verified.
//!
//! The key invariant maintained is: a piece is in exactly one state at any time:
//! - HAVE (completed)
//! - QUEUED (available to download)
//! - IN_FLIGHT (currently being downloaded)
//! - VERIFYING (all chunks received, awaiting the hash result)
//! - NOT_NEEDED (not selected for download)

use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};

use buffers::ByteBuf;
use librqbit_core::lengths::ValidPieceIndex;
use peer_binary_protocol::Piece;

use crate::{
    chunk_tracker::{ChunkMarkingResult, ChunkTracker},
    type_aliases::{FileInfos, FilePriorities, PeerHandle},
};

const SLOW_PEER_FACTOR: u32 = 10;
// A very short piece or a sub-millisecond sample can round the peer average
// down to zero. Give the owner time to deliver before preempting read-ahead.
const MIN_STREAM_TAKEOVER: Duration = Duration::from_millis(450);

// A new source may only have the one piece the player needs. It cannot
// establish a throughput average by downloading some other piece first.
const UNANSWERED_STREAM_REQUEST: Duration = Duration::from_secs(2);

/// Per-reservation wire progress. The writer and reader report successful
/// writes and accepted replies independently under shared torrent locks.
#[derive(Debug, Default)]
struct BlockProgress {
    // A reply can race the callback for its own request, so signed counts
    // are intentional. Only a positive balance can start a network timeout.
    unanswered: i32,
    writing: u32,
    accepted_any: bool,
    waiting_since: Option<Instant>,
}

impl BlockProgress {
    fn request_sent(&mut self) {
        self.unanswered += 1;
        if self.unanswered == 1 && self.writing == 0 {
            self.waiting_since = Some(Instant::now());
        }
    }

    fn accepted(&mut self) {
        self.unanswered -= 1;
        self.writing += 1;
        self.accepted_any = true;
        self.waiting_since = None;
    }

    fn stored(&mut self) {
        self.writing -= 1;
        if self.writing == 0 && self.unanswered > 0 {
            self.waiting_since = Some(Instant::now());
        }
    }

    fn remaining(&self, timeout: Duration) -> Duration {
        let elapsed = self.waiting_since.map(|start| start.elapsed()).unwrap_or_default();
        timeout.saturating_sub(elapsed)
    }
}

// An unmeasured peer must not bounce a request back to the displaced
// connection. Once that connection closes, another source may help, but
// the current owner keeps its full progress timeout.
#[derive(Debug, PartialEq, Eq)]
enum PreviousOwner {
    None,
    Connected(PeerHandle),
    Disconnected,
}

#[derive(Default)]
pub(crate) struct PeerDeparture {
    pub released: usize,
    pub retry_changed: bool,
}

/// Tracks a piece currently being downloaded.
#[derive(Debug)]
pub struct InflightPiece {
    pub peer: PeerHandle,
    pub started: Instant,
    progress: Mutex<BlockProgress>,
    previous: PreviousOwner,
    // Keep total timing across a handoff without charging the last peer
    // for a piece that several sources contributed to.
    inherited_start: Option<Instant>,
}

impl InflightPiece {
    pub(crate) fn request_sent(&self, peer: PeerHandle) {
        if self.peer == peer {
            self.progress.lock().unwrap().request_sent();
        }
    }

    pub(crate) fn block_received(&self, peer: PeerHandle) -> bool {
        if self.peer != peer {
            return false;
        }
        self.progress.lock().unwrap().accepted();
        true
    }

    fn measured_delay(&self, limit: Duration, clean_retry: bool) -> Duration {
        let progress = self.progress.lock().unwrap();
        if progress.accepted_any {
            // Keep the whole-piece estimate and protect recent progress.
            return limit.saturating_sub(self.started.elapsed())
                .max(progress.remaining(UNANSWERED_STREAM_REQUEST));
        }
        // A blocked reader can inherit a reservation held by a local limiter.
        // Start even the fast helper's deadline at the first request on the wire.
        let timeout = if clean_retry || self.previous != PreviousOwner::None || self.inherited_start.is_some() {
            limit.max(UNANSWERED_STREAM_REQUEST)
        } else {
            limit
        };
        progress.remaining(timeout)
    }

    fn retry_after(&self, average: Option<Duration>, factor: u32, clean_retry: bool) -> Option<Duration> {
        if let Some(average) = average {
            let limit = average.saturating_mul(factor).max(MIN_STREAM_TAKEOVER);
            return Some(self.measured_delay(limit, clean_retry));
        }
        (!matches!(self.previous, PreviousOwner::Connected(_)))
            .then(|| self.progress.lock().unwrap().remaining(UNANSWERED_STREAM_REQUEST))
    }
}

// A hash check still owns the bytes on disk. It has no peer to disconnect,
// receive late writes from, or steal work from.
enum ActivePiece {
    Downloading(InflightPiece),
    Verifying { mixed: bool },
}

impl ActivePiece {
    fn download(&self) -> Option<&InflightPiece> {
        match self {
            Self::Downloading(info) => Some(info),
            Self::Verifying { .. } => None,
        }
    }
}

/// Result of attempting to acquire a piece.
#[derive(Debug)]
pub enum AcquireResult {
    /// A new piece was reserved from the queue.
    Reserved(ValidPieceIndex),
    /// A piece was stolen from a slower peer.
    Stolen {
        piece: ValidPieceIndex,
        from_peer: PeerHandle,
    },
    /// This idle peer can help a blocked reader after this delay.
    RetryAfter(Duration),
    /// No pieces are available for this peer.
    NoneAvailable,
}

/// Parameters for acquiring a piece.
pub struct AcquireRequest<'a, I, P, S>
where
    I: Iterator<Item = ValidPieceIndex>,
    P: Fn(ValidPieceIndex) -> bool,
    S: Fn(ValidPieceIndex) -> bool,
{
    /// The peer requesting a piece.
    pub peer: PeerHandle,
    /// The peer's average piece download time (for steal calculations).
    pub peer_avg_time: Option<Duration>,
    /// Current missing pieces of readers that have actually blocked.
    pub waiting_pieces: &'a [ValidPieceIndex],
    /// Speculative reads in round-robin stream order.
    pub read_ahead: I,
    /// Missing pieces of the next file, considered after active reads and slow-peer recovery.
    pub upcoming_pieces: &'a [ValidPieceIndex],
    /// File download priority ordering.
    pub file_priorities: &'a FilePriorities,
    /// File metadata for iterating pieces.
    pub file_infos: &'a FileInfos,
    /// Returns true if the peer has the given piece.
    pub peer_has_piece: P,
    /// Returns true if the piece can be stolen (e.g., not locked for writing).
    pub can_steal: S,
}

/// Coordinates piece download state.
///
/// Wraps a [`ChunkTracker`] with tracking of which pieces are currently being downloaded
/// (in-flight) and by which peer. This ensures that:
///
/// - A piece is only assigned to one peer at a time (unless stolen)
/// - Pieces are properly requeued when a peer dies
/// - State transitions maintain invariants
pub struct PieceTracker {
    chunks: ChunkTracker,
    active: HashMap<ValidPieceIndex, ActivePiece>,
    // A queued piece can still have blocks from a disconnected source.
    // Keep only its original start time. The block map lives in ChunkTracker.
    interrupted: HashMap<ValidPieceIndex, Instant>,
    // A failed checksum cannot identify which of several peers sent bad
    // bytes. Require a single source for that piece until a clean check.
    single_source: HashSet<ValidPieceIndex>,
}

impl PieceTracker {
    // === CONSTRUCTION ===

    /// Create a new PieceTracker wrapping the given ChunkTracker.
    pub fn new(chunks: ChunkTracker) -> Self {
        Self {
            chunks,
            active: HashMap::new(),
            interrupted: HashMap::new(),
            single_source: HashSet::new(),
        }
    }

    /// Read-only access to the underlying ChunkTracker.
    pub fn chunks(&self) -> &ChunkTracker {
        &self.chunks
    }

    /// A paused torrent cannot accept results from the old live state. Requeue
    /// both incomplete downloads and pieces still awaiting verification.
    pub fn into_chunks(mut self) -> ChunkTracker {
        for piece in self.active.into_keys().chain(self.interrupted.into_keys()) {
            self.chunks.mark_piece_broken_if_not_have(piece);
        }
        self.chunks
    }

    // === PIECE ACQUISITION ===

    /// Attempt to acquire a piece for the requesting peer.
    ///
    /// Serve blocked reads before speculative reads. Ordinary downloads keep
    /// their slow-peer checks on either side of the file queue.
    ///
    /// If `Stolen` is returned, the caller MUST call `peers.on_steal()` to notify
    /// the old peer and update counters.
    pub(crate) fn acquire_for_playback<I, P, S>(
        &mut self,
        mut req: AcquireRequest<I, P, S>,
        windows: &[std::ops::Range<u64>],
    ) -> AcquireResult
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        // Never cancel an existing download when this peer can unblock a
        // different reader by starting a fresh piece.
        for &piece in req.waiting_pieces {
            if self.available_to_stream(piece) && (req.peer_has_piece)(piece) {
                return self.reserve_piece(piece, req.peer);
            }
        }

        // A stalled owner could otherwise keep the reader waiting for the
        // entire lookahead window. Only inspect the blocked pieces here.
        let mut retry: Option<Duration> = None;
        if let Some(result) = self.try_waiting(&req, SLOW_PEER_FACTOR, &mut retry) {
            return result;
        }

        // Only rescue the first gap ahead of each moving reader. A healthy
        // owner or a piece awaiting verification closes this window. Skip
        // distant holes even when the helper advertises only those pieces.
        let mut protected = Vec::new();
        for window in windows {
            let Some(piece) = self.first_gap(window) else { continue };
            if req.waiting_pieces.contains(&piece) { continue; }
            // A measured peer can also take the ordinary slow-owner path
            // below. Do not let a reservation held by a local rate limit
            // count as time on the wire via that second path.
            if req.peer_avg_time.is_some() {
                protected.push(piece);
            }
            if let Some(result) = self.try_reader_piece(&req, piece, None, SLOW_PEER_FACTOR, &mut retry) {
                return result;
            }
        }

        for piece in &mut req.read_ahead {
            if self.available_to_stream(piece) && (req.peer_has_piece)(piece) {
                return self.reserve_piece(piece, req.peer);
            }
        }

        if let Some(result) = self.try_steal(&req, SLOW_PEER_FACTOR, &protected) {
            return result;
        }

        // Stop at the first piece this peer can send, without allocating an
        // entire torrent's worth of candidate pieces for each new request.
        let next = self
            .chunks
            .iter_queued_pieces(req.upcoming_pieces, req.file_priorities, req.file_infos)
            .find(|&piece| (req.peer_has_piece)(piece));
        if let Some(piece) = next {
            return self.reserve_piece(piece, req.peer);
        }

        // At the end of the queue, a measured peer can help sooner.
        if req.peer_avg_time.is_some()
            && let Some(result) = self.try_waiting(&req, 3, &mut retry)
        {
            return result;
        }
        if let Some(result) = self.try_steal(&req, 3, &protected) {
            return result;
        }

        retry.map_or(AcquireResult::NoneAvailable, AcquireResult::RetryAfter)
    }

    #[cfg(test)]
    fn acquire_piece<I, P, S>(&mut self, req: AcquireRequest<I, P, S>) -> AcquireResult
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        self.acquire_for_playback(req, &[])
    }

    pub(crate) fn first_gap(&self, window: &std::ops::Range<u64>) -> Option<ValidPieceIndex> {
        if window.is_empty() { return None; }
        let lengths = self.chunks.get_lengths();
        let piece = u64::from(lengths.default_piece_length());
        let first = usize::try_from(window.start / piece).ok()?;
        let end = usize::try_from(window.end.div_ceil(piece)).ok()?;
        let have = self.chunks.get_have_pieces().as_slice();
        let missing = have.get(first..end)?.first_zero()?;
        lengths.validate_piece_index((first + missing).try_into().ok()?)
    }

    fn available_to_stream(&self, piece: ValidPieceIndex) -> bool {
        !self.chunks.is_piece_have(piece) && !self.active.contains_key(&piece)
    }

    /// Reserve a piece: remove from queue, add to inflight.
    fn reserve_piece(&mut self, piece: ValidPieceIndex, peer: PeerHandle) -> AcquireResult {
        debug_assert!(!self.active.contains_key(&piece));
        self.chunks.reserve_needed_piece(piece);
        self.active.insert(
            piece,
            ActivePiece::Downloading(InflightPiece {
                peer,
                started: Instant::now(),
                progress: Mutex::default(),
                previous: PreviousOwner::None,
                inherited_start: self.interrupted.remove(&piece),
            }),
        );
        AcquireResult::Reserved(piece)
    }

    fn try_waiting<I, P, S>(
        &mut self,
        req: &AcquireRequest<I, P, S>,
        factor: u32,
        retry: &mut Option<Duration>,
    ) -> Option<AcquireResult>
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        for &piece in req.waiting_pieces {
            if let Some(result) = self.try_reader_piece(req, piece, req.peer_avg_time, factor, retry) {
                return Some(result);
            }
        }
        None
    }

    fn try_reader_piece<I, P, S>(
        &mut self,
        req: &AcquireRequest<I, P, S>,
        piece: ValidPieceIndex,
        average: Option<Duration>,
        factor: u32,
        retry: &mut Option<Duration>,
    ) -> Option<AcquireResult>
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        let owner = self.get_inflight(piece)?;
        if owner.peer == req.peer || !(req.peer_has_piece)(piece) { return None; }
        // Before a real wait, ignore the helper's average. Only an unanswered
        // network request can justify a switch, never a local limit or write.
        let mut delay = owner.retry_after(average, factor, self.single_source.contains(&piece))?;
        if delay.is_zero() {
            if let Some(result) = self.take_over(piece, req.peer, &req.can_steal) {
                return Some(result);
            }
            delay = MIN_STREAM_TAKEOVER;
        }
        *retry = Some(retry.map_or(delay, |old| old.min(delay)));
        None
    }

    /// Try to steal a piece from a slower peer.
    fn try_steal<I, P, S>(
        &mut self,
        req: &AcquireRequest<I, P, S>,
        threshold: u32,
        protected: &[ValidPieceIndex],
    ) -> Option<AcquireResult>
    where
        I: Iterator<Item = ValidPieceIndex>,
        P: Fn(ValidPieceIndex) -> bool,
        S: Fn(ValidPieceIndex) -> bool,
    {
        let min_elapsed = req.peer_avg_time?.saturating_mul(threshold);

        // Find the slowest piece from another peer that exceeds threshold
        // and that the stealing peer actually has (can download)
        let (piece, _) = self
            .active
            .iter()
            .filter_map(|(piece, state)| Some((piece, state.download()?)))
            // A generic end-of-queue steal must not bypass the reader's
            // timing rule or immediately reclaim a newly reassigned piece.
            .filter(|(p, info)| info.peer != req.peer && !req.waiting_pieces.contains(p) && !protected.contains(p))
            .filter(|(p, info)| info.started.elapsed() >= min_elapsed && (req.peer_has_piece)(**p))
            .filter(|(p, info)| info.measured_delay(Duration::ZERO, self.single_source.contains(p)).is_zero())
            .map(|(p, info)| (*p, info.started.elapsed()))
            .max_by_key(|(_, elapsed)| *elapsed)?;

        self.take_over(piece, req.peer, &req.can_steal)
    }

    fn take_over(
        &mut self,
        piece: ValidPieceIndex,
        peer: PeerHandle,
        can_steal: &impl Fn(ValidPieceIndex) -> bool,
    ) -> Option<AcquireResult> {
        if !can_steal(piece) {
            return None;
        }

        // Update ownership (piece stays in inflight, just changes owner)
        let ActivePiece::Downloading(info) = self.active.get_mut(&piece)? else {
            return None;
        };
        // A block may be waiting for the disk semaphore before it can
        // acquire the write guard. Do not request those bytes a second time.
        let progress = info.progress.get_mut().unwrap();
        if progress.writing != 0 {
            return None;
        }
        if self.single_source.contains(&piece) {
            self.chunks.discard_partial_piece(piece);
            info.inherited_start = None;
        } else if self.chunks.has_stored_chunks(piece) {
            info.inherited_start.get_or_insert(info.started);
        }
        let old_peer = std::mem::replace(&mut info.peer, peer);
        info.started = Instant::now();
        info.previous = PreviousOwner::Connected(old_peer);
        *progress = BlockProgress::default();

        Some(AcquireResult::Stolen {
            piece,
            from_peer: old_peer,
        })
    }

    // === PIECE COMPLETION ===

    /// Called under the same lock as the final chunk. A stream can request
    /// pieces outside the ordinary queue, so clearing the queue bit alone is
    /// insufficient while the checksum runs without the lock.
    pub fn begin_verification(&mut self, piece: ValidPieceIndex) -> Option<(Duration, bool)> {
        let state = self.active.get_mut(&piece)?;
        let owner = state.download()?;
        let mixed = owner.inherited_start.is_some();
        let duration = owner.inherited_start.unwrap_or(owner.started).elapsed();
        *state = ActivePiece::Verifying { mixed };
        Some((duration, mixed))
    }

    pub(crate) fn block_stored(&mut self, piece: ValidPieceIndex) {
        if let Some(ActivePiece::Downloading(owner)) = self.active.get_mut(&piece) {
            owner.progress.get_mut().unwrap().stored();
        }
    }

    /// Publish a verified piece or release it for retry, including on disk
    /// read errors. Preserve the original error for the caller.
    pub fn finish_verification(
        &mut self,
        piece: ValidPieceIndex,
        files: &FileInfos,
        result: anyhow::Result<bool>,
    ) -> anyhow::Result<bool> {
        let Some(&ActivePiece::Verifying { mixed }) = self.active.get(&piece) else {
            anyhow::bail!("piece {piece} has no pending hash check");
        };
        self.active.remove(&piece);
        if matches!(result, Ok(true)) {
            self.single_source.remove(&piece);
            self.chunks.mark_piece_downloaded(piece, files);
        } else {
            if mixed && matches!(result, Ok(false)) {
                self.single_source.insert(piece);
            }
            self.chunks.mark_piece_broken_if_not_have(piece);
        }
        result
    }

    /// Release all pieces owned by a peer (on peer death).
    ///
    /// Moves all pieces owned by the peer from IN_FLIGHT back to QUEUED.
    /// A displaced source can leave without owning any work. Wake idle
    /// helpers in that case too, so they can start tracking the deadline.
    pub(crate) fn release_pieces_owned_by(&mut self, peer: PeerHandle) -> PeerDeparture {
        let mut departure = PeerDeparture::default();
        self.active.retain(|&piece, state| {
            let ActivePiece::Downloading(owner) = state else {
                return true;
            };
            if owner.peer != peer {
                if owner.previous == PreviousOwner::Connected(peer) {
                    owner.previous = PreviousOwner::Disconnected;
                    departure.retry_changed = true;
                }
                return true;
            }
            departure.released += 1;

            // Only completed disk writes set a bit. Requests still in transit
            // or waiting for the disk semaphore must be sent again. A failed
            // mixed checksum requires a whole piece from a single source.
            if self.chunks.requeue_if_selected(piece)
                && !self.single_source.contains(&piece)
                && self.chunks.has_stored_chunks(piece)
            {
                self.interrupted
                    .insert(piece, owner.inherited_start.unwrap_or(owner.started));
            } else {
                self.chunks.discard_partial_piece(piece);
            }
            false
        });
        departure
    }

    // === QUERIES ===

    /// Get the inflight info for a piece, if it's currently being downloaded.
    pub fn get_inflight(&self, piece: ValidPieceIndex) -> Option<&InflightPiece> {
        self.active.get(&piece)?.download()
    }

    /// A pending hash check has no owner and cannot accept more requests.
    pub(crate) fn owns_download(&self, piece: ValidPieceIndex, peer: PeerHandle) -> bool {
        self.get_inflight(piece).is_some_and(|owner| owner.peer == peer)
    }

    /// Check if a piece is currently in-flight.
    #[allow(dead_code)]
    pub fn is_inflight(&self, piece: ValidPieceIndex) -> bool {
        self.get_inflight(piece).is_some()
    }

    /// Get the number of pieces currently in-flight.
    #[allow(dead_code)]
    pub fn inflight_count(&self) -> usize {
        self.active
            .values()
            .filter_map(ActivePiece::download)
            .count()
    }

    // === PASS-THROUGH METHODS ===

    /// Mark a chunk as downloaded. Returns the result indicating if the piece is complete.
    pub fn mark_chunk_downloaded(
        &mut self,
        piece: &Piece<ByteBuf<'_>>,
    ) -> Option<ChunkMarkingResult> {
        self.chunks.mark_chunk_downloaded(piece)
    }

    /// Update which files are selected for download.
    pub fn update_only_files(
        &mut self,
        file_infos: &FileInfos,
        new_only_files: &HashSet<usize>,
    ) -> anyhow::Result<crate::chunk_tracker::HaveNeededSelected> {
        let selection = self.chunks.update_only_files_with_active(
            file_infos,
            new_only_files,
            |piece| self.active.contains_key(&piece),
        )?;
        self.interrupted.retain(|&piece, _| {
            if self.chunks.get_selected_pieces()[piece.get_usize()] {
                return true;
            }
            self.chunks.discard_partial_piece(piece);
            false
        });
        Ok(selection)
    }

    /// Flush the have pieces bitfield to disk.
    pub fn flush_have_pieces(&mut self, flush_async: bool) -> anyhow::Result<()> {
        self.chunks.get_have_pieces_mut().flush(flush_async)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bitv::BitV as BitVTrait, type_aliases::BF};
    use librqbit_core::{constants::CHUNK_SIZE, lengths::Lengths};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    include!("piece_tracker/approach_tests.rs");

    fn peer(id: u8) -> PeerHandle {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, id)), 6881)
    }

    /// Create a simple ChunkTracker for testing.
    /// Creates a torrent with the specified number of pieces, all selected.
    fn make_test_chunk_tracker(num_pieces: u32) -> ChunkTracker {
        // Create a simple single-file torrent
        let piece_length = 16384u32; // 16KB pieces
        let total_length = piece_length as u64 * num_pieces as u64;

        let lengths = Lengths::new(total_length, piece_length).unwrap();

        let bf_len = lengths.piece_bitfield_bytes();

        // No pieces downloaded yet (empty have)
        let have = BF::from_boxed_slice(vec![0u8; bf_len].into_boxed_slice());

        // All pieces selected
        let mut selected = BF::from_boxed_slice(vec![0u8; bf_len].into_boxed_slice());
        for i in 0..num_pieces as usize {
            selected.set(i, true);
        }

        // Single file spanning all pieces
        let file_infos = vec![crate::file_info::FileInfo {
            relative_filename: "test.dat".into(),
            offset_in_torrent: 0,
            len: total_length,
            piece_range: 0..num_pieces,
            attrs: Default::default(),
        }];

        ChunkTracker::new(have.into_dyn(), selected, lengths, &file_infos).unwrap()
    }

    fn make_test_file_infos(num_pieces: u32) -> FileInfos {
        let piece_length = 16384u64;
        vec![crate::file_info::FileInfo {
            relative_filename: "test.dat".into(),
            offset_in_torrent: 0,
            len: piece_length * num_pieces as u64,
            piece_range: 0..num_pieces,
            attrs: Default::default(),
        }]
    }

    fn make_default_file_priorities(file_infos: &FileInfos) -> FilePriorities {
        (0..file_infos.len()).collect()
    }

    #[test]
    fn test_new_piece_tracker() {
        let chunks = make_test_chunk_tracker(10);
        let tracker = PieceTracker::new(chunks);
        assert_eq!(tracker.inflight_count(), 0);
    }

    #[test]
    fn test_reserve_piece_from_queue() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true, // Peer has all pieces
            can_steal: |_| true,
        });

        // Should reserve piece 0 (first in queue)
        match result {
            AcquireResult::Reserved(piece) => {
                assert_eq!(piece.get(), 0);
                assert!(tracker.is_inflight(piece));
                assert_eq!(tracker.inflight_count(), 1);
            }
            _ => panic!("Expected Reserved, got {:?}", result),
        }
    }

    #[test]
    fn test_reserve_filters_by_peer_has_piece() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Peer only has piece 2 and later
        // Note: iter_queued_pieces iterates in order: first, last, middle
        // So for 0..5: 0, 4, 1, 2, 3
        // With filter >= 2, we get 4 first (skips 0, takes 4)
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |p| p.get() >= 2,
            can_steal: |_| true,
        });

        match result {
            AcquireResult::Reserved(piece) => {
                // Got piece 4 (first one peer has in iteration order)
                assert!(piece.get() >= 2, "Should have gotten a piece >= 2");
            }
            _ => panic!("Expected Reserved, got {:?}", result),
        }
    }

    #[test]
    fn test_complete_piece() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Reserve a piece first
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        let piece = match result {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        let duration = tracker.begin_verification(piece);
        assert!(duration.is_some());
        assert!(!tracker.is_inflight(piece));
        // Simulate successful hash check
        assert!(
            tracker
                .finish_verification(piece, &file_infos, Ok(true))
                .unwrap()
        );
        assert!(tracker.chunks().is_piece_have(piece));
    }

    #[test]
    fn test_fail_piece_requeues() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Reserve piece 0
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        let piece = match result {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        assert!(tracker.is_inflight(piece));

        let duration = tracker.begin_verification(piece);
        assert!(duration.is_some());
        // Simulate failed hash check
        assert!(
            !tracker
                .finish_verification(piece, &file_infos, Ok(false))
                .unwrap()
        );
        assert_eq!(tracker.chunks().per_file_have_bytes(), &[0]);

        // Should no longer be in-flight
        assert!(!tracker.is_inflight(piece));
        // Should not be in have
        assert!(!tracker.chunks().is_piece_have(piece));
        // Should be back in queue - verify by trying to reserve it again
        let result2 = tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |p| p == piece, // Only has the failed piece
            can_steal: |_| true,
        });

        match result2 {
            AcquireResult::Reserved(p) => assert_eq!(p, piece),
            _ => panic!("Expected piece to be re-reservable after fail"),
        }
    }

    #[test]
    fn test_release_pieces_owned_by_peer() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        let peer_a = peer(1);
        let peer_b = peer(2);

        // Peer A reserves first two pieces (order: 0, 4, 1, 2, 3)
        // So peer A gets pieces 0 and 4
        let piece_a1 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };
        let piece_a2 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        // Peer B reserves next piece
        let piece_b = match tracker.acquire_piece(AcquireRequest {
            peer: peer_b,
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => p,
            _ => panic!("Expected Reserved"),
        };

        assert_eq!(tracker.inflight_count(), 3);
        assert!(tracker.is_inflight(piece_a1));
        assert!(tracker.is_inflight(piece_a2));
        assert!(tracker.is_inflight(piece_b));

        // Peer A dies
        let departure = tracker.release_pieces_owned_by(peer_a);
        assert_eq!(departure.released, 2);
        assert_eq!(tracker.inflight_count(), 1); // Only peer B's piece remains

        // Verify peer B's piece is still in-flight
        assert!(tracker.is_inflight(piece_b));
        // Verify peer A's pieces are no longer in-flight
        assert!(!tracker.is_inflight(piece_a1));
        assert!(!tracker.is_inflight(piece_a2));
    }

    #[test]
    fn test_into_chunks_requeues_inflight() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Reserve pieces 0 and 1
        tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });
        tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        assert_eq!(tracker.inflight_count(), 2);

        // Convert back to chunks (simulates pause)
        let chunks = tracker.into_chunks();

        // Create a new tracker and verify pieces are back in queue
        let mut new_tracker = PieceTracker::new(chunks);
        let result = new_tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        // Should get piece 0 again (was requeued)
        match result {
            AcquireResult::Reserved(p) => assert_eq!(p.get(), 0),
            _ => panic!("Expected to reserve piece 0 after into_chunks"),
        }
    }

    #[test]
    fn test_priority_pieces_checked_first() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Priority pieces: piece 3, then piece 2
        let piece3 = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(3)
            .unwrap();
        let piece2 = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(2)
            .unwrap();
        let priority = vec![piece3, piece2];

        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: priority.into_iter(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        });

        // Should get piece 3 (first priority piece)
        match result {
            AcquireResult::Reserved(p) => assert_eq!(p.get(), 3),
            _ => panic!("Expected Reserved(3), got {:?}", result),
        }
    }

    fn slow_stream() -> (PieceTracker, [ValidPieceIndex; 3], FileInfos) {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(3));
        let lengths = tracker.chunks().get_lengths();
        let pieces = [0, 1, 2].map(|i| lengths.validate_piece_index(i).unwrap());
        tracker.reserve_piece(pieces[0], peer(1));
        let ActivePiece::Downloading(owner) = tracker.active.get_mut(&pieces[0]).unwrap() else {
            unreachable!()
        };
        owner.started -= Duration::from_secs(3);
        (tracker, pieces, make_test_file_infos(3))
    }

    fn slow_stream_on_wire() -> (PieceTracker, [ValidPieceIndex; 3], FileInfos) {
        let (tracker, pieces, files) = slow_stream();
        let owner = tracker.get_inflight(pieces[0]).unwrap();
        owner.request_sent(peer(1));
        owner.progress.lock().unwrap().waiting_since = Some(owner.started);
        (tracker, pieces, files)
    }

    fn only_source_for_wait(
        tracker: &mut PieceTracker, files: &FileInfos, piece: ValidPieceIndex,
        candidate: PeerHandle, average: Option<Duration>, can_write: bool,
    ) -> AcquireResult {
        tracker.acquire_piece(AcquireRequest {
            peer: candidate,
            peer_avg_time: average,
            waiting_pieces: &[piece],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &make_default_file_priorities(files),
            file_infos: files,
            peer_has_piece: |id| id == piece,
            can_steal: |id| id == piece && can_write,
        })
    }

    #[test]
    fn stalled_peer_timer_counts_from_dispatch_and_cannot_bounce_between_sources() {
        let (mut tracker, [piece, ..], files) = slow_stream();
        // Reservation is already three seconds old. Nothing has gone out.
        let owner = tracker.get_inflight(piece).unwrap();
        owner.request_sent(peer(3));
        assert_eq!(owner.progress.lock().unwrap().unanswered, 0);
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
            AcquireResult::RetryAfter(wait) if wait == UNANSWERED_STREAM_REQUEST
        ));
        let owner = tracker.get_inflight(piece).unwrap();
        owner.request_sent(peer(1));
        owner.block_received(peer(3));
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
            AcquireResult::RetryAfter(wait) if !wait.is_zero() && wait <= UNANSWERED_STREAM_REQUEST
        ));
        let ActivePiece::Downloading(owner) = tracker.active.get_mut(&piece).unwrap() else { unreachable!() };
        *owner.progress.get_mut().unwrap().waiting_since.as_mut().unwrap() -= UNANSWERED_STREAM_REQUEST;
        owner.request_sent(peer(1)); // A later request must not restart the clock.
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), None, false),
            AcquireResult::RetryAfter(wait) if wait == MIN_STREAM_TAKEOVER
        ));
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
            AcquireResult::Stolen { piece: id, from_peer } if id == piece && from_peer == peer(1)
        ));
        // Neither of the two ordinary queue checks may steal it back.
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(1), Some(Duration::ZERO), true),
            AcquireResult::RetryAfter(_)
        ));
        let ActivePiece::Downloading(owner) = tracker.active.get_mut(&piece).unwrap() else { unreachable!() };
        owner.started -= Duration::from_secs(20);
        assert!(!owner.block_received(peer(1)));
        assert_eq!(owner.progress.lock().unwrap().writing, 0);
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(1), Some(Duration::ZERO), true),
            AcquireResult::RetryAfter(wait) if wait == UNANSWERED_STREAM_REQUEST
        ));
        let owner = tracker.get_inflight(piece).unwrap();
        owner.request_sent(peer(2));
        assert!(owner.block_received(peer(2)));
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(1), Some(Duration::ZERO), true),
            AcquireResult::RetryAfter(wait) if !wait.is_zero()
        ));
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(3), None, true),
            AcquireResult::NoneAvailable
        ));
        assert!(tracker.owns_download(piece, peer(2)));
    }

    #[test]
    fn stalled_peer_disconnect_after_handoff_wakes_a_third_source_without_resetting_time() {
        let (mut tracker, [piece, ..], files) = slow_stream();
        tracker.take_over(piece, peer(2), &|_| true).unwrap();
        let owner = tracker.get_inflight(piece).unwrap();
        owner.request_sent(peer(2));
        *owner.progress.lock().unwrap().waiting_since.as_mut().unwrap() -= Duration::from_secs(1);
        let probe = |tracker: &mut PieceTracker| {
            only_source_for_wait(tracker, &files, piece, peer(3), None, true)
        };
        assert!(matches!(probe(&mut tracker), AcquireResult::NoneAvailable));
        assert!(!tracker.release_pieces_owned_by(peer(4)).retry_changed);
        let departure = tracker.release_pieces_owned_by(peer(1));
        assert_eq!(departure.released, 0);
        assert!(departure.retry_changed);
        assert!(tracker.owns_download(piece, peer(2)));
        assert!(matches!(probe(&mut tracker),
            AcquireResult::RetryAfter(delay) if delay <= Duration::from_secs(1) && !delay.is_zero()
        ));
        let owner = tracker.get_inflight(piece).unwrap();
        *owner.progress.lock().unwrap().waiting_since.as_mut().unwrap() -= Duration::from_secs(1);
        assert!(matches!(probe(&mut tracker),
            AcquireResult::Stolen { from_peer, .. } if from_peer == peer(2)
        ));
        assert!(tracker.owns_download(piece, peer(3)));
    }

    #[test]
    fn stalled_peer_end_of_queue_keeps_the_shorter_measured_threshold() {
        let (mut tracker, [piece, ..], files) = slow_stream_on_wire();
        let average = Some(Duration::from_secs(2));
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), average, true),
            AcquireResult::RetryAfter(wait) if wait <= Duration::from_secs(3)
        ));
        let ActivePiece::Downloading(owner) = tracker.active.get_mut(&piece).unwrap() else { unreachable!() };
        owner.started -= Duration::from_secs(3);
        owner.progress.get_mut().unwrap().waiting_since = Some(owner.started);
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), average, true),
            AcquireResult::Stolen { from_peer, .. } if from_peer == peer(1)
        ));
    }

    #[test]
    fn stalled_peer_local_writes_and_unsent_requests_cannot_consume_the_deadline() {
        for received_first in [false, true] {
            let (mut tracker, [piece, ..], files) = slow_stream();
            let owner = tracker.get_inflight(piece).unwrap();
            if received_first {
                assert!(owner.block_received(peer(1)));
            }
            owner.request_sent(peer(1));
            if !received_first {
                assert!(owner.block_received(peer(1)));
            }
            // Even a fast measured peer cannot steal data waiting to be written.
            assert!(tracker.take_over(piece, peer(2), &|_| true).is_none());
            assert!(matches!(
                only_source_for_wait(&mut tracker, &files, piece, peer(2), Some(Duration::ZERO), true),
                AcquireResult::RetryAfter(wait) if wait == UNANSWERED_STREAM_REQUEST
            ));
            tracker.block_stored(piece);
            // Waiting for a local rate limit or the next window slot is free.
            assert!(matches!(
                only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
                AcquireResult::RetryAfter(wait) if wait == UNANSWERED_STREAM_REQUEST
            ));
            let owner = tracker.get_inflight(piece).unwrap();
            owner.request_sent(peer(1));
            assert!(matches!(
                only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
                AcquireResult::RetryAfter(wait) if !wait.is_zero()
            ));
        }
    }

    fn irregular_piece() -> (PieceTracker, ValidPieceIndex, FileInfos) {
        let mut files = make_test_file_infos(1);
        let size = 2 * CHUNK_SIZE + 11;
        files[0].len = u64::from(size);
        let lengths = Lengths::new(u64::from(size), 4 * CHUNK_SIZE).unwrap();
        let piece = lengths.validate_piece_index(0).unwrap();
        let have = BF::from_boxed_slice(vec![0; lengths.piece_bitfield_bytes()].into_boxed_slice());
        let mut selected = have.clone();
        selected.set(0, true);
        let chunks = ChunkTracker::new(have.into_dyn(), selected, lengths, &files).unwrap();
        (PieceTracker::new(chunks), piece, files)
    }

    #[test]
    fn stalled_peer_disconnect_keeps_written_blocks_across_multiple_sources() {
        let (mut tracker, piece, files) = irregular_piece();
        let chunks: Vec<_> = tracker.chunks().get_lengths().iter_chunk_infos(piece).collect();
        tracker.reserve_piece(piece, peer(1));
        let start = tracker.get_inflight(piece).unwrap().started;
        let block = [7; CHUNK_SIZE as usize];
        for (id, offset, bytes) in [(1, CHUNK_SIZE, &block[..]), (2, 2 * CHUNK_SIZE, &block[..11])] {
            let source = peer(id);
            let owner = tracker.get_inflight(piece).unwrap();
            owner.request_sent(source);
            owner.request_sent(source);
            assert!(owner.block_received(source));
            tracker.mark_chunk_downloaded(&Piece::from_data(0, offset, bytes));
            tracker.block_stored(piece);
            // The first block never made it through the storage semaphore.
            assert!(tracker.get_inflight(piece).unwrap().block_received(source));
            assert_eq!(tracker.release_pieces_owned_by(source).released, 1);
            assert_eq!(tracker.release_pieces_owned_by(source).released, 0);
            assert_eq!(tracker.interrupted.get(&piece), Some(&start));
            assert!(!tracker.chunks().is_chunk_stored(&chunks[0]));
            assert!(tracker.chunks().is_chunk_stored(&chunks[1]));
            assert_eq!(tracker.chunks().is_chunk_stored(&chunks[2]), id == 2);
            assert!(!tracker.chunks().is_chunk_ready_to_upload(&chunks[1]));
            assert!(matches!(
                only_source_for_wait(&mut tracker, &files, piece, peer(id + 1), None, true),
                AcquireResult::Reserved(p) if p == piece
            ));
            assert!(tracker.interrupted.is_empty());
            assert_eq!(tracker.get_inflight(piece).unwrap().inherited_start, Some(start));
        }
        tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block));
        assert!(matches!(tracker.begin_verification(piece), Some((_, true))));
        assert_eq!(tracker.release_pieces_owned_by(peer(3)).released, 0);
        assert!(!tracker.finish_verification(piece, &files, Ok(false)).unwrap());

        // A clean retry may never inherit suspect data from an interrupted retry.
        tracker.reserve_piece(piece, peer(4));
        tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block));
        assert_eq!(tracker.release_pieces_owned_by(peer(4)).released, 1);
        assert!(!tracker.chunks().has_stored_chunks(piece));
        tracker.reserve_piece(piece, peer(5));
        assert!(tracker.get_inflight(piece).unwrap().inherited_start.is_none());
    }

    #[test]
    fn stalled_peer_disconnect_forgets_partial_data_on_pause_or_deselection() {
        for deselect in [true, false] {
            let (mut tracker, piece, files) = irregular_piece();
            tracker.reserve_piece(piece, peer(1));
            tracker.mark_chunk_downloaded(&Piece::from_data(0, 2 * CHUNK_SIZE, &[7; 11]));
            assert_eq!(tracker.release_pieces_owned_by(peer(1)).released, 1);
            assert!(tracker.chunks().has_stored_chunks(piece));
            let queued = |tracker: &PieceTracker| tracker.chunks()
                .iter_queued_pieces(&[], &make_default_file_priorities(&files), &files)
                .any(|p| p == piece);
            assert!(queued(&tracker));
            if deselect {
                tracker.update_only_files(&files, &HashSet::new()).unwrap();
                assert!(!queued(&tracker));
                assert!(tracker.interrupted.is_empty());
                assert!(!tracker.chunks().has_stored_chunks(piece));
                tracker.update_only_files(&files, &HashSet::from([0])).unwrap();
            } else {
                tracker = PieceTracker::new(tracker.into_chunks());
            }
            assert!(queued(&tracker));
            assert!(!tracker.chunks().has_stored_chunks(piece));
            tracker.reserve_piece(piece, peer(2));
            assert!(tracker.get_inflight(piece).unwrap().inherited_start.is_none());
        }
    }

    #[test]
    fn stalled_peer_pipelined_blocks_restart_only_on_progress_and_retry_cleanly() {
        let (mut tracker, piece, files) = irregular_piece();
        let chunks: Vec<_> = tracker.chunks().get_lengths().iter_chunk_infos(piece).collect();
        assert_eq!(chunks.len(), 3);
        tracker.reserve_piece(piece, peer(1));
        let owner = tracker.get_inflight(piece).unwrap();
        owner.request_sent(peer(1));
        owner.request_sent(peer(1));
        owner.request_sent(peer(1));
        // The middle block arrives out of order while two other requests
        // are on the wire. A delayed write is local work, not a silent peer.
        owner.progress.lock().unwrap().waiting_since = Some(Instant::now() - UNANSWERED_STREAM_REQUEST);
        assert!(owner.block_received(peer(1)));
        assert!(tracker.take_over(piece, peer(2), &|_| true).is_none());
        let block = [7; CHUNK_SIZE as usize];
        assert!(matches!(tracker.mark_chunk_downloaded(&Piece::from_data(0, CHUNK_SIZE, &block)),
            Some(ChunkMarkingResult::NotCompleted)));
        tracker.block_stored(piece);
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
            AcquireResult::RetryAfter(wait) if !wait.is_zero()
        ));
        let owner = tracker.get_inflight(piece).unwrap();
        *owner.progress.lock().unwrap().waiting_since.as_mut().unwrap() -= UNANSWERED_STREAM_REQUEST;
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(2), None, true),
            AcquireResult::Stolen { .. }
        ));
        for (index, chunk) in chunks.iter().enumerate() {
            assert_eq!(tracker.chunks().is_chunk_stored(chunk), index == 1);
            assert!(!tracker.chunks().is_chunk_ready_to_upload(chunk));
        }
        tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block));
        assert!(matches!(tracker.mark_chunk_downloaded(&Piece::from_data(0, 2 * CHUNK_SIZE, &[7; 11])),
            Some(ChunkMarkingResult::Completed)));
        assert!(matches!(tracker.begin_verification(piece), Some((_, true))));
        assert!(!tracker.finish_verification(piece, &files, Ok(false)).unwrap());
        assert!(!tracker.chunks().has_stored_chunks(piece));
        tracker.reserve_piece(piece, peer(1));
        let ActivePiece::Downloading(owner) = tracker.active.get_mut(&piece).unwrap() else { unreachable!() };
        owner.started -= Duration::from_secs(20);
        owner.request_sent(peer(1));
        owner.request_sent(peer(1));
        assert!(owner.block_received(peer(1)));
        tracker.mark_chunk_downloaded(&Piece::from_data(0, CHUNK_SIZE, &block));
        tracker.block_stored(piece);
        for helper in [peer(2), peer(3)] {
            assert!(matches!(
                only_source_for_wait(&mut tracker, &files, piece, helper, Some(Duration::ZERO), true),
                AcquireResult::RetryAfter(wait) if !wait.is_zero()
            ));
            assert!(matches!(tracker.acquire_piece(AcquireRequest {
                peer: helper,
                peer_avg_time: Some(Duration::ZERO),
                waiting_pieces: &[],
                read_ahead: std::iter::empty(),
                upcoming_pieces: &[],
                file_priorities: &make_default_file_priorities(&files),
                file_infos: &files,
                peer_has_piece: |_| true,
                can_steal: |_| true,
            }), AcquireResult::NoneAvailable));
        }
        assert!(tracker.chunks().is_chunk_stored(&chunks[1]));
        let owner = tracker.get_inflight(piece).unwrap();
        *owner.progress.lock().unwrap().waiting_since.as_mut().unwrap() -= UNANSWERED_STREAM_REQUEST;
        assert!(matches!(
            only_source_for_wait(&mut tracker, &files, piece, peer(3), Some(Duration::ZERO), true),
            AcquireResult::Stolen { .. }
        ));
        assert!(!tracker.chunks().has_stored_chunks(piece));
        assert!(tracker.get_inflight(piece).unwrap().inherited_start.is_none());
    }

    #[test]
    fn overdue_read_changes_owner_before_any_speculative_reads() {
        let (mut tracker, [blocked, ahead, background], files) = slow_stream_on_wire();
        tracker.reserve_piece(background, peer(3));
        assert!(tracker.owns_download(blocked, peer(1)));
        assert!(!tracker.owns_download(blocked, peer(2)));
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: Some(Duration::from_millis(100)),
            waiting_pieces: &[blocked],
            read_ahead: std::iter::once(ahead),
            upcoming_pieces: &[],
            file_priorities: &make_default_file_priorities(&files),
            file_infos: &files,
            peer_has_piece: |piece| {
                assert_eq!(piece, blocked, "only check the blocked reader");
                true
            },
            can_steal: |piece| piece == blocked,
        });
        assert!(matches!(result, AcquireResult::Stolen { piece, from_peer }
            if piece == blocked && from_peer == peer(1)));
        assert_eq!(tracker.get_inflight(blocked).unwrap().peer, peer(2));
        assert_eq!(tracker.get_inflight(background).unwrap().peer, peer(3));
        assert_eq!(tracker.release_pieces_owned_by(peer(1)).released, 0);
        assert!(!tracker.owns_download(blocked, peer(1)));
        assert!(tracker.owns_download(blocked, peer(2)));

        // Millisecond counters can report zero. A new owner still gets a
        // chance to finish while other read-ahead work is available.
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(4),
            peer_avg_time: Some(Duration::ZERO),
            waiting_pieces: &[blocked],
            read_ahead: std::iter::once(ahead),
            upcoming_pieces: &[],
            file_priorities: &make_default_file_priorities(&files),
            file_infos: &files,
            peer_has_piece: |_| true,
            can_steal: |_| panic!("immediate repeat takeover"),
        });
        assert!(matches!(result, AcquireResult::Reserved(piece) if piece == ahead));
        assert!(tracker.owns_download(blocked, peer(2)));
        assert!(tracker.begin_verification(blocked).is_some());
        assert!(!tracker.owns_download(blocked, peer(2)));
    }

    #[test]
    fn another_free_waiting_read_precedes_an_overdue_owner() {
        let (mut tracker, [blocked, ahead, free], files) = slow_stream_on_wire();
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: Some(Duration::from_millis(100)),
            waiting_pieces: &[blocked, free],
            read_ahead: std::iter::once(ahead),
            upcoming_pieces: &[],
            file_priorities: &make_default_file_priorities(&files),
            file_infos: &files,
            peer_has_piece: |_| true,
            can_steal: |_| panic!("a free read takes precedence"),
        });
        assert!(matches!(result, AcquireResult::Reserved(piece) if piece == free));
        assert_eq!(tracker.get_inflight(blocked).unwrap().peer, peer(1));
    }

    #[test]
    fn early_takeover_requires_a_blocked_reader_and_an_eligible_peer() {
        let fast = Some(Duration::from_millis(100));
        for (case, waiting, requester, average, has, unlocked) in [
            ("speculative", false, peer(2), fast, true, true),
            ("owner", true, peer(1), fast, true, true),
            ("missing piece", true, peer(2), fast, false, true),
            ("writing", true, peer(2), fast, true, false),
            ("no samples", true, peer(2), None, true, true),
            ("under threshold", true, peer(2), Some(Duration::from_secs(1)), true, true),
        ] {
            let (mut tracker, [blocked, ahead, _], files) = if average.is_some() {
                slow_stream_on_wire()
            } else {
                slow_stream()
            };
            let head = [blocked];
            let checked = std::cell::Cell::new(false);
            let result = tracker.acquire_piece(AcquireRequest {
                peer: requester,
                peer_avg_time: average,
                waiting_pieces: if waiting { &head } else { &[] },
                read_ahead: [blocked, ahead].into_iter(),
                upcoming_pieces: &[],
                file_priorities: &make_default_file_priorities(&files),
                file_infos: &files,
                peer_has_piece: |piece| piece != blocked || has,
                can_steal: |piece| {
                    assert_eq!(piece, blocked);
                    checked.set(true);
                    unlocked
                },
            });
            assert_eq!(checked.get(), !unlocked, "{case}");
            assert!(matches!(result, AcquireResult::Reserved(piece) if piece == ahead), "{case}");
            assert_eq!(tracker.get_inflight(blocked).unwrap().peer, peer(1), "{case}");
        }
    }

    #[test]
    fn test_none_available_when_no_pieces() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        // Peer has no pieces
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer(1),
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| false, // Peer has nothing
            can_steal: |_| true,
        });

        match result {
            AcquireResult::NoneAvailable => {}
            _ => panic!("Expected NoneAvailable, got {:?}", result),
        }
    }

    #[test]
    fn test_begin_verification_without_owner_returns_none() {
        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);
        let piece = tracker
            .chunks()
            .get_lengths()
            .validate_piece_index(0)
            .unwrap();

        let result = tracker.begin_verification(piece);
        assert!(result.is_none());
    }

    // Stop at the point where write_to_disk drops the torrent lock to hash the piece.
    fn checking_first_piece(count: u32) -> (PieceTracker, ValidPieceIndex, FileInfos) {
        let mut tracker = PieceTracker::new(make_test_chunk_tracker(count));
        let p = tracker.chunks().get_lengths().validate_piece_index(0).unwrap();
        tracker.reserve_piece(p, peer(1));
        let block = [0; CHUNK_SIZE as usize];
        assert!(matches!(
            tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block)),
            Some(ChunkMarkingResult::Completed)
        ));
        assert!(tracker.begin_verification(p).is_some());
        (tracker, p, make_test_file_infos(count))
    }

    fn second_peer_request(
        tracker: &mut PieceTracker,
        files: &FileInfos,
        priority: &[ValidPieceIndex],
    ) -> AcquireResult {
        tracker.acquire_piece(AcquireRequest {
            peer: peer(2),
            peer_avg_time: Some(Duration::ZERO), // Make ordinary slow-peer checks immediate.
            waiting_pieces: priority,
            read_ahead: priority.iter().copied(),
            upcoming_pieces: priority,
            file_priorities: &make_default_file_priorities(files),
            file_infos: files,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        })
    }

    #[test]
    fn verification_excludes_stream_requests_steals_and_reselection() {
        let (mut tracker, p, files) = checking_first_piece(1);
        assert!(tracker.get_inflight(p).is_none()); // A late write has no owner.
        assert!(tracker.begin_verification(p).is_none());
        assert_eq!(tracker.release_pieces_owned_by(peer(1)).released, 0);
        assert!(matches!(
            second_peer_request(&mut tracker, &files, &[p]),
            AcquireResult::NoneAvailable
        ));

        tracker.update_only_files(&files, &HashSet::new()).unwrap();
        tracker.update_only_files(&files, &HashSet::from([0])).unwrap();
        assert!(!tracker.chunks().is_piece_have(p));
        assert!(matches!(
            second_peer_request(&mut tracker, &files, &[]),
            AcquireResult::NoneAvailable
        ));
        assert!(tracker.finish_verification(p, &files, Ok(true)).unwrap());
        assert_eq!(tracker.chunks().get_remaining_bytes(), 0);
        assert!(matches!(
            second_peer_request(&mut tracker, &files, &[p]),
            AcquireResult::NoneAvailable
        ));
    }

    #[test]
    fn verification_keeps_the_next_stream_read_ahead_of_background_work() {
        let (mut tracker, p, files) = checking_first_piece(4);
        let next = tracker.chunks().get_lengths().validate_piece_index(2).unwrap();
        assert!(matches!(
            second_peer_request(&mut tracker, &files, &[p, next]),
            AcquireResult::Reserved(id) if id == next
        ));
    }

    #[test]
    fn verification_read_error_releases_chunks_and_preserves_the_retry_owner() {
        let (mut tracker, p, files) = checking_first_piece(1);
        let err = tracker
            .finish_verification(p, &files, Err(anyhow::anyhow!("read failed")))
            .unwrap_err();
        assert_eq!(err.to_string(), "read failed");
        assert!(matches!(
            second_peer_request(&mut tracker, &files, &[]),
            AcquireResult::Reserved(id) if id == p
        ));
        assert!(tracker.finish_verification(p, &files, Ok(true)).is_err());
        assert!(!tracker.chunks().is_piece_have(p));
        assert_eq!(tracker.chunks().per_file_have_bytes(), &[0]);
        assert_eq!(tracker.get_inflight(p).unwrap().peer, peer(2));
        let block = [0; CHUNK_SIZE as usize];
        assert!(matches!(
            tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block)),
            Some(ChunkMarkingResult::Completed)
        ));
    }

    #[test]
    fn verification_interrupted_by_pause_requeues_only_selected_pieces() {
        for selected in [false, true] {
            let (mut tracker, p, files) = checking_first_piece(1);
            if !selected {
                tracker.update_only_files(&files, &HashSet::new()).unwrap();
            }
            let mut resumed = PieceTracker::new(tracker.into_chunks());
            assert!(!resumed.chunks().is_piece_have(p));
            if !selected {
                assert!(matches!(
                    second_peer_request(&mut resumed, &files, &[]),
                    AcquireResult::NoneAvailable
                ));
                resumed.update_only_files(&files, &HashSet::from([0])).unwrap();
            }
            assert!(matches!(
                second_peer_request(&mut resumed, &files, &[]),
                AcquireResult::Reserved(id) if id == p
            ));
        }
    }

    #[test]
    fn reselecting_an_active_download_preserves_received_chunks() {
        let mut files = make_test_file_infos(1);
        let mut tail = files[0].clone();
        tail.offset_in_torrent = files[0].len;
        tail.relative_filename = "tail.dat".into();
        files.push(tail);
        let lengths = Lengths::new(2 * u64::from(CHUNK_SIZE), 2 * CHUNK_SIZE).unwrap();
        let p = lengths.validate_piece_index(0).unwrap();
        let have = BF::from_boxed_slice(vec![0; lengths.piece_bitfield_bytes()].into_boxed_slice());
        let mut selected = have.clone();
        selected.set(0, true);
        let chunks = ChunkTracker::new(have.into_dyn(), selected, lengths, &files).unwrap();
        let mut tracker = PieceTracker::new(chunks);
        tracker.reserve_piece(p, peer(1));
        let block = [0; CHUNK_SIZE as usize];
        assert!(matches!(
            tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block)),
            Some(ChunkMarkingResult::NotCompleted)
        ));
        tracker.update_only_files(&files, &HashSet::new()).unwrap();
        tracker.update_only_files(&files, &HashSet::from([0])).unwrap();
        assert!(
            tracker
                .chunks()
                .iter_queued_pieces(&[], &make_default_file_priorities(&files), &files)
                .next()
                .is_none()
        );
        assert!(matches!(
            tracker.mark_chunk_downloaded(&Piece::from_data(0, CHUNK_SIZE, &block)),
            Some(ChunkMarkingResult::Completed)
        ));
        assert!(tracker.begin_verification(p).is_some());
        assert!(tracker.finish_verification(p, &files, Ok(true)).unwrap());
        // Pause before the storage callback. Both files share the piece, even
        // though the user only selected the first one.
        let paused = tracker.into_chunks();
        assert!(paused.is_piece_have(p));
        assert_eq!(paused.per_file_have_bytes(), &[u64::from(CHUNK_SIZE); 2]);
    }

    #[test]
    fn test_steal_only_pieces_peer_has() {
        // This test verifies the fix for a bug where try_steal didn't check
        // if the stealing peer actually has the piece in their bitfield.
        // Without this check, a peer could "steal" a piece they can't download,
        // leaving it stuck in inflight forever.

        let chunks = make_test_chunk_tracker(5);
        let mut tracker = PieceTracker::new(chunks);

        let file_infos = make_test_file_infos(5);
        let file_priorities = make_default_file_priorities(&file_infos);

        let peer_a = peer(1);
        let peer_b = peer(2);

        // Peer A reserves pieces 0 and 4 (first two in iteration order)
        let piece_0 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => {
                assert_eq!(p.get(), 0);
                p
            }
            _ => panic!("Expected Reserved"),
        };

        let piece_4 = match tracker.acquire_piece(AcquireRequest {
            peer: peer_a,
            peer_avg_time: None,
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |_| true,
            can_steal: |_| true,
        }) {
            AcquireResult::Reserved(p) => {
                assert_eq!(p.get(), 4);
                p
            }
            _ => panic!("Expected Reserved"),
        };

        // Sleep briefly so pieces become stealable
        std::thread::sleep(Duration::from_millis(5));

        // Peer B tries to acquire with:
        // - Very short avg_time (1ms) so 3x threshold = 3ms < 5ms elapsed
        // - peer_has_piece returns true ONLY for piece 4, NOT piece 0
        let result = tracker.acquire_piece(AcquireRequest {
            peer: peer_b,
            peer_avg_time: Some(Duration::from_millis(1)),
            waiting_pieces: &[],
            read_ahead: std::iter::empty(),
            upcoming_pieces: &[],
            file_priorities: &file_priorities,
            file_infos: &file_infos,
            peer_has_piece: |p| p.get() == 4, // Peer B only has piece 4
            can_steal: |_| true,
        });

        // Should steal piece 4 (which peer B has), NOT piece 0 (which peer B doesn't have)
        match result {
            AcquireResult::Stolen { piece, from_peer } => {
                assert_eq!(piece, piece_4, "Should steal piece 4 (the one peer B has)");
                assert_eq!(from_peer, peer_a);
                // Verify piece 0 is still owned by peer A (wasn't stolen)
                assert_eq!(tracker.get_inflight(piece_0).unwrap().peer, peer_a);
            }
            _ => panic!("Expected Stolen, got {:?}", result),
        }
    }
}
