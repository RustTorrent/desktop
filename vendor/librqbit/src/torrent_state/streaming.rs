use std::{
    collections::{HashMap, VecDeque},
    io::SeekFrom,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Poll, Waker},
    time::Instant,
};

use anyhow::Context;
use dashmap::DashMap;

use librqbit_core::lengths::{CurrentPiece, Lengths, ValidPieceIndex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek};
use tokio_util::sync::PollSemaphore;
use tracing::{debug, trace};

use crate::{ManagedTorrent, file_info::FileInfo, storage::TorrentStorage};

use super::{ManagedTorrentHandle, TorrentMetadata};

type StreamId = usize;

// 32 mb lookahead by default.
const PER_STREAM_BUF_DEFAULT: u64 = 32 * 1024 * 1024;
// Only the next half MiB of a moving player can justify recovering a stalled
// piece before the player asks for it. Never extend a short HTTP range.
const RECOVERY_WINDOW: u64 = 512 * 1024;
const NOTIFY_STEP: u64 = RECOVERY_WINDOW / 4;

struct StreamState {
    file_id: usize,
    file_len: u64,
    file_abs_offset: u64,
    position: u64,
    // None until a real read, and again after each seek or cancelled read.
    announced_end: Option<u64>,
    waker: Option<Waker>,
    // A verified container header can point beyond the ordinary read window.
    // Keep this speculative work on the originating stream and its seek selector.
    opening: std::ops::Range<u32>,
    // Only ranges on the same observed URL share this selector. Other
    // players, LAN reads and independent probes keep their own place.
    request: Option<(u64, Arc<AtomicU64>)>,
}

impl StreamState {
    fn recovery_end(&self) -> u64 {
        self.position.saturating_add(RECOVERY_WINDOW).min(self.file_len)
    }

    fn recovery_window(&self) -> Option<std::ops::Range<u64>> {
        self.announced_end?;
        if self.waker.is_some() || self.position >= self.file_len { return None; }
        Some(self.file_abs_offset + self.position..self.file_abs_offset + self.recovery_end())
    }

    fn current_request(&self) -> bool {
        self.request.as_ref().is_some_and(|(id, latest)| *id == latest.load(Ordering::Acquire))
    }

    fn advanced(&mut self, piece_bytes: u64) -> bool {
        if self.position >= self.file_len || !self.current_request() {
            // A superseded request may still drain data. Its next read after
            // regaining focus must wake peers even in a short, fixed range.
            self.announced_end = None;
            return false;
        }
        let end = self.recovery_end();
        if let Some(old) = self.announced_end {
            // Avoid waking every idle peer on each small decoder read. One
            // wake covers a group of small pieces, or one new large piece.
            let same_piece = (self.file_abs_offset + old - 1) / piece_bytes
                == (self.file_abs_offset + end - 1) / piece_bytes;
            if same_piece || (end < self.file_len && end.saturating_sub(old) < NOTIFY_STEP) {
                return false;
            }
        }
        self.announced_end = Some(end);
        true
    }

    fn current_piece(&self, lengths: &Lengths) -> Option<CurrentPiece> {
        lengths.compute_current_piece(self.position, self.file_abs_offset)
    }

    fn queue<'a>(&self, lengths: &'a Lengths) -> impl Iterator<Item = ValidPieceIndex> + use<'a> {
        let start = self.file_abs_offset + self.position;
        let end = start
            .saturating_add(PER_STREAM_BUF_DEFAULT)
            .min(self.file_abs_offset + self.file_len);
        let dpl = lengths.default_piece_length();
        let start_id = (start / dpl as u64).try_into().unwrap();
        let end_id = if start < end {
            end.div_ceil(dpl as u64).try_into().unwrap()
        } else {
            start_id
        };
        // Always yield the reader's current piece first. Only this piece
        // can enter the urgent queue when the reader is blocked. Alternate
        // the small opening range with consecutive data, even when the
        // entire file already fits inside the normal read-ahead window.
        let mut opening = if start_id < end_id && start_id < self.opening.start {
            self.opening.clone()
        } else {
            0..0
        };
        let reserved = opening.clone();
        let mut forward = (start_id..end_id).filter(move |i| !reserved.contains(i));
        let mut alternate = false;
        std::iter::from_fn(move || {
            if alternate && !opening.is_empty() {
                alternate = false;
                return opening.next();
            }
            alternate = true;
            forward.next().or_else(|| opening.next())
        }).filter_map(|i| lengths.validate_piece_index(i))
    }
}

#[derive(Default)]
pub(crate) struct TorrentStreams {
    next_stream_id: AtomicUsize,
    streams: DashMap<StreamId, StreamState>,
    pub(crate) reader_blocked: tokio::sync::Notify,
}

impl TorrentStreams {
    pub(super) fn retain_opening_hints(&self, selected: &std::collections::HashSet<usize>) {
        for mut stream in self.streams.iter_mut() {
            if !selected.contains(&stream.file_id) {
                stream.opening = 0..0;
            }
        }
    }

    fn next_id(&self) -> usize {
        self.next_stream_id.fetch_add(1, Ordering::Relaxed)
    }

    fn register(
        &self,
        file_id: usize,
        file_abs_offset: u64,
        position: u64,
        end: u64,
        request: Option<(u64, Arc<AtomicU64>)>,
    ) -> StreamId {
        let id = self.next_id();
        self.streams.insert(
            id,
            StreamState {
                file_id,
                file_abs_offset,
                position,
                announced_end: None,
                file_len: end,
                waker: None,
                opening: 0..0,
                request,
            },
        );
        id
    }

    fn register_waker(&self, stream_id: StreamId, waker: Waker) {
        if let Some(mut s) = self.streams.get_mut(&stream_id) {
            // A player can start waiting after a helper checked its
            // bitfield and went idle. Re-polling the same wait is silent.
            if s.waker.replace(waker).is_none() {
                drop(s);
                self.reader_blocked.notify_waiters();
            }
        }
    }

    // Keep blocked readers first, then the small moving playback windows.
    // The ordinary interleaved lookahead stays lazy and includes index hints.
    pub(crate) fn stream_priorities<'a>(
        &'a self,
        lengths: &'a Lengths,
    ) -> (Vec<ValidPieceIndex>, Vec<std::ops::Range<u64>>, impl Iterator<Item = ValidPieceIndex> + 'a) {
        struct Interleave<I> {
            all: VecDeque<I>,
        }

        impl<I: Iterator<Item = ValidPieceIndex>> Iterator for Interleave<I> {
            type Item = ValidPieceIndex;

            fn next(&mut self) -> Option<Self::Item> {
                while let Some(mut it) = self.all.pop_front() {
                    if let Some(piece) = it.next() {
                        self.all.push_back(it);
                        return Some(piece);
                    }
                }
                None
            }
        }

        let mut all: Vec<_> = self
            .streams
            .iter()
            .map(|s| (s.request.clone(), s.waker.is_some(), s.recovery_window(), s.queue(lengths)))
            .collect();
        // Shuffle across players, not across competing seeks in one player.
        use rand::seq::SliceRandom;
        all.shuffle(&mut rand::rng());
        let mut waiting = Vec::new();
        let mut windows = Vec::new();
        let mut deferred = Vec::new();
        let mut rest = VecDeque::with_capacity(all.len());
        // Read each player's choice once after releasing the stream locks.
        // A range may close while we scan its siblings. All of them must
        // see the same request ID for this scheduling pass.
        let mut choices = HashMap::new();
        for (request, blocked, window, mut pieces) in all {
            let current = request.is_none_or(|(id, latest)| {
                let chosen = choices.entry(Arc::as_ptr(&latest))
                    .or_insert_with(|| latest.load(Ordering::Acquire));
                id == *chosen
            });
            if blocked && let Some(piece) = pieces.next() {
                // Older HTTP requests can still carry useful data. Allow
                // one blocked piece after current waits and their takeovers,
                // but no speculative fetches until the request regains focus.
                if current {
                    waiting.push(piece);
                } else {
                    deferred.push(piece);
                }
            }
            if current {
                if let Some(window) = window { windows.push(window); }
                rest.push_back(pieces);
            }
        }
        (waiting, windows, deferred.into_iter().chain(Interleave { all: rest }))
    }

    pub(crate) fn wake_streams_on_piece_completed(
        &self,
        piece_id: ValidPieceIndex,
        lengths: &Lengths,
        pending_gap: impl Fn(&std::ops::Range<u64>) -> Option<ValidPieceIndex>,
    ) {
        let completed = u64::from(piece_id.get());
        let piece_bytes = u64::from(lengths.default_piece_length());
        let mut recheck = false;
        for mut w in self.streams.iter_mut() {
            if w.value().current_piece(lengths).map(|p| p.id) == Some(piece_id)
                && let Some(waker) = w.value_mut().waker.take()
            {
                debug!(
                    stream_id = *w.key(),
                    piece_id = piece_id.get(),
                    "waking stream"
                );
                waker.wake();
            }
            // A short range may never move its far edge again. Wake idle
            // helpers only if this completion closed the first gap and
            // exposed a later, already assigned piece in the same window.
            if !recheck
                && let Some(window) = w.recovery_window()
                && window.start / piece_bytes <= completed
                && (window.end - 1) / piece_bytes > completed
                && w.current_request()
                && pending_gap(&window).is_some_and(|next| next.get() > piece_id.get())
            {
                recheck = true;
            }
        }
        if recheck {
            self.reader_blocked.notify_waiters();
        }
    }

    fn drop_stream(&self, stream_id: StreamId) -> Option<StreamState> {
        debug!(stream_id, "dropping stream");
        self.streams.remove(&stream_id).map(|s| s.1)
    }

    pub(crate) fn streamed_file_ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.streams.iter().map(|s| s.value().file_id)
    }
}

pub struct FileStream {
    torrent: ManagedTorrentHandle,
    metadata: Arc<TorrentMetadata>,
    streams: Arc<TorrentStreams>,
    stream_id: usize,
    file_id: usize,
    position: u64,

    // file params
    file_len: u64,
    file_torrent_abs_offset: u64,

    read_slots: PollSemaphore,
    waiting_for_piece: bool,
}

struct StartPriority {
    streams: Arc<TorrentStreams>,
    id: StreamId,
}

impl Drop for StartPriority {
    fn drop(&mut self) {
        self.streams.drop_stream(self.id);
    }
}

macro_rules! map_io_err {
    ($e:expr) => {
        $e.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
    };
}

macro_rules! poll_try_io {
    ($e:expr) => {{
        let e = map_io_err!($e);
        match e {
            Ok(r) => r,
            Err(e) => {
                debug!("stream error {e:#}");
                return Poll::Ready(Err(e));
            }
        }
    }};
}

impl AsyncRead for FileStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        tbuf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if tbuf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        self.waiting_for_piece = false;
        if self.position == self.file_len {
            debug!(
                stream_id = self.stream_id,
                file_id = self.file_id,
                "stream completed, EOF"
            );
            return Poll::Ready(Ok(()));
        }

        let current = poll_try_io!(
            self.metadata
                .lengths()
                .compute_current_piece(self.position, self.file_torrent_abs_offset)
                .context("invalid position")
        );

        // if the piece is not there, register to wake when it is
        // check if we have the piece for real
        let have = poll_try_io!(self.torrent.with_chunk_tracker(|ct| {
            let have = ct.get_have_pieces().as_slice()[current.id.get() as usize];
            if !have {
                self.streams
                    .register_waker(self.stream_id, cx.waker().clone());
            }
            have
        }));
        if !have {
            self.waiting_for_piece = true;
            debug!(stream_id = self.stream_id, file_id = self.file_id, piece_id = %current.id, "poll pending, not have");
            return Poll::Pending;
        }

        // Peer writes share these slots. Holding one while waiting for a piece
        // or for the player to drain a previous buffer can stop all progress.
        let Some(permit) = std::task::ready!(self.read_slots.poll_acquire(cx)) else {
            return Poll::Ready(Err(std::io::Error::other("torrent storage closed")));
        };
        let file_remaining = self.file_len - self.position;
        let bytes_to_read: usize = poll_try_io!(
            (tbuf.remaining() as u64)
                .min(current.piece_remaining as u64)
                .min(file_remaining)
                .try_into()
        );

        let buf = tbuf.initialize_unfilled_to(bytes_to_read);

        let start = Instant::now();
        poll_try_io!(poll_try_io!(self.torrent.shared.spawner.block_in_place(
            || {
                self.torrent.with_storage_and_file(
                    self.file_id,
                    |files, _fi| {
                        files.pread_exact(self.file_id, self.position, buf)?;
                        Ok::<_, anyhow::Error>(())
                    },
                    &self.metadata,
                )
            }
        )));
        drop(permit);

        trace!(
            buflen = buf.len(),
            stream_id = self.stream_id,
            file_id = self.file_id,
            read_time = ?start.elapsed(),
            "will write bytes"
        );

        self.as_mut().advance(bytes_to_read as u64);
        tbuf.advance(bytes_to_read);

        Poll::Ready(Ok(()))
    }
}

impl AsyncSeek for FileStream {
    fn start_seek(
        mut self: std::pin::Pin<&mut Self>,
        position: std::io::SeekFrom,
    ) -> std::io::Result<()> {
        let new_pos = match position {
            SeekFrom::Start(s) => Some(s),
            SeekFrom::End(e) => self.file_len.checked_add_signed(e),
            SeekFrom::Current(o) => self.position.checked_add_signed(o),
        }
        .filter(|&p| p <= self.file_len)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid seek"))?;
        self.cancel_pending_disk_read();
        self.waiting_for_piece = false;
        self.as_mut().set_position(new_pos, false);
        debug!(stream_id = self.stream_id, position = self.position, "seek");
        Ok(())
    }

    fn poll_complete(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<u64>> {
        Poll::Ready(Ok(self.position))
    }
}

impl Drop for FileStream {
    fn drop(&mut self) {
        self.streams.drop_stream(self.stream_id);
    }
}

impl ManagedTorrent {
    /// Inspect the piece containing one file-relative byte without opening a reader.
    pub fn file_byte_verified(&self, file_id: usize, offset: u64) -> bool {
        let Some(piece) = self.metadata.load().as_ref().and_then(|m| m.read_piece_at(file_id, offset)) else {
            return false;
        };
        self.with_chunk_tracker(|chunks| chunks.is_piece_have(piece)).unwrap_or(false)
    }

    /// Wait for any of these file bytes to become readable through normal
    /// piece verification. This observer owns no stream, priority or I/O permit.
    pub async fn wait_for_verified_offsets(&self, file_id: usize, offsets: &[u64]) -> anyhow::Result<()> {
        let meta = self.metadata.load_full().context("metadata unavailable")?;
        let file = meta.file_infos.get(file_id).context("invalid file")?;
        let pieces: Vec<_> = offsets.iter().copied().filter(|&offset| offset < file.len)
            .filter_map(|offset| Some(meta.lengths().compute_current_piece(offset, file.offset_in_torrent)?.id))
            .collect();
        anyhow::ensure!(!pieces.is_empty(), "no offsets inside file");
        loop {
            // Subscribe before inspecting the bitfield, including across pause/resume.
            let state_changed = self.state_change_notify.notified();
            tokio::pin!(state_changed);
            state_changed.as_mut().enable();
            let events = self.live().map(|live| live.verified_pieces());
            if self.with_chunk_tracker(|chunks| pieces.iter().any(|&piece| chunks.is_piece_have(piece)))? {
                return Ok(());
            }
            if let Some(mut events) = events {
                tokio::select! {
                    _ = &mut state_changed => {}
                    _ = async {
                        while let Ok(piece) = events.recv().await {
                            if pieces.contains(&piece) { break; }
                        }
                    } => {}
                }
                // A lagged receiver may have missed the announcement. Its bit
                // is authoritative and survives replacing the live state.
            } else {
                state_changed.await;
            }
        }
    }

    /// Check the complete file-relative span without allocating a stream or
    /// fetching pieces. Invalid spans and unavailable trackers are inconclusive.
    pub fn file_range_verified(&self, file_id: usize, offset: u64, length: u64) -> Option<bool> {
        let meta = self.metadata.load_full()?;
        let file = meta.file_infos.get(file_id)?;
        let end = offset.checked_add(length).filter(|&end| end > offset && end <= file.len)?;
        let first = meta.lengths().compute_current_piece(offset, file.offset_in_torrent)?;
        let last = meta.lengths().compute_current_piece(end - 1, file.offset_in_torrent)?;
        self.with_chunk_tracker(|chunks| {
            let span = first.id.get() as usize..=last.id.get() as usize;
            chunks.get_have_pieces().as_slice()[span].all()
        }).ok()
    }

    /// Copy the already verified bytes beginning at a file-relative offset.
    /// A gap ends the read without registering a stream or changing peer priorities.
    pub async fn read_verified_window(
        self: &Arc<Self>, file_id: usize, offset: u64, limit: usize,
    ) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(limit <= 8 * 1024 * 1024, "verified window exceeds 8 MiB");
        let torrent = self.clone();
        let permit = self.shared().spawner.semaphore().acquire_owned().await?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let metadata = torrent.metadata.load_full().context("metadata unavailable")?;
            let file = metadata.file_infos.get(file_id).context("invalid file")?;
            anyhow::ensure!(offset <= file.len, "offset outside file");
            let available = (file.len - offset).min(limit as u64);
            if available == 0 { return Ok(Vec::new()); }
            let lengths = metadata.lengths();
            let first = lengths.compute_current_piece(offset, file.offset_in_torrent).context("invalid first piece")?;
            let last = lengths.compute_current_piece(offset + available - 1, file.offset_in_torrent).context("invalid last piece")?;
            torrent.with_state(|state| {
                let verified = |tracker: &crate::chunk_tracker::ChunkTracker| {
                    let have = tracker.get_have_pieces().as_slice();
                    let start = first.id.get() as usize;
                    let missing = have[start..=last.id.get() as usize].first_zero();
                    missing.map_or(available, |relative| {
                        ((start + relative) as u64 * u64::from(lengths.default_piece_length()))
                            .saturating_sub(file.offset_in_torrent + offset)
                    })
                };
                let (store, count) = match state {
                    crate::ManagedTorrentState::Paused(p) => (&*p.files, verified(&p.chunk_tracker)),
                    crate::ManagedTorrentState::Live(l) => {
                        let count = verified(l.lock_read("verified window").get_chunks().context("missing piece state")?);
                        (&*l.files, count)
                    }
                    _ => anyhow::bail!("torrent is not readable"),
                };
                let mut bytes = vec![0; count as usize];
                if count != 0 { store.pread_exact(file_id, offset, &mut bytes)?; }
                Ok(bytes)
            })
        }).await?
    }

    /// Selection and verified bytes for one file without collecting statistics
    /// for every file or peer in the swarm.
    pub fn stream_file_progress(&self, file_id: usize) -> (bool, Option<u64>) {
        let wanted = self
            .locked
            .read()
            .only_files
            .as_ref()
            .is_none_or(|files| files.contains(&file_id));
        let verified = self
            .with_chunk_tracker(|tracker| tracker.per_file_have_bytes().get(file_id).copied())
            .ok()
            .flatten();
        (wanted, verified)
    }

    fn with_storage_and_file<F, R>(
        &self,
        file_id: usize,
        f: F,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<R>
    where
        F: FnOnce(&dyn TorrentStorage, &FileInfo) -> R,
    {
        self.with_state(|s| {
            let files = match s {
                crate::ManagedTorrentState::Paused(p) => &*p.files,
                crate::ManagedTorrentState::Live(l) => &*l.files,
                s => anyhow::bail!("with_storage_and_file: invalid state: {}", s.name()),
            };
            let fi = metadata.file_infos.get(file_id).context("invalid file")?;
            Ok(f(files, fi))
        })
    }

    fn streams(&self) -> anyhow::Result<Arc<TorrentStreams>> {
        self.with_state(|s| match s {
            crate::ManagedTorrentState::Paused(p) => Ok(p.streams.clone()),
            crate::ManagedTorrentState::Live(l) => Ok(l.streams.clone()),
            s => anyhow::bail!("streams: invalid state {}", s.name()),
        })
    }

    fn maybe_reconnect_needed_peers_for_file(&self, file_id: usize) -> bool {
        // If we have the full file, don't bother.
        if self.is_file_finished(file_id) {
            return false;
        }
        self.with_state(|state| {
            if let crate::ManagedTorrentState::Live(l) = &state {
                l.reconnect_all_not_needed_peers();
            }
        });
        true
    }

    fn is_file_finished(&self, file_id: usize) -> bool {
        let metadata = self.metadata.load();
        let metadata = match metadata.as_ref() {
            Some(r) => r,
            None => return false,
        };
        // TODO: would be nice to remove locking
        self.with_chunk_tracker(|ct| ct.is_file_finished(&metadata.file_infos[file_id]))
            .unwrap_or(false)
    }

    /// Ask connected peers for just the piece containing the first byte while
    /// the decoder is loading. The guard owns no I/O permits and does not read disk.
    pub fn prioritize_stream_start(&self, file_id: usize) -> Option<impl Drop + Send + use<>> {
        self.prioritize_stream_prefix(file_id, 1)
    }

    /// Register bounded read-ahead for a selected file without opening an I/O
    /// stream or changing its saved priority. Dropping the guard removes it.
    pub fn prioritize_stream_prefix(&self, file_id: usize, bytes: u64) -> Option<impl Drop + Send + use<>> {
        let live = self.live()?;
        if self
            .only_files()
            .is_some_and(|files| !files.contains(&file_id))
        {
            return None;
        }
        let metadata = self.metadata.load_full()?;
        let file = metadata.file_infos.get(file_id)?;
        let end = file.len.min(bytes).min(PER_STREAM_BUF_DEFAULT);
        if end == 0 {
            return None;
        }
        let first = metadata
            .lengths()
            .compute_current_piece(0, file.offset_in_torrent)?
            .id;
        let last = metadata.lengths().compute_current_piece(end - 1, file.offset_in_torrent)?.id;
        let complete = self.with_chunk_tracker(|tracker| {
            tracker.get_have_pieces().as_slice()[first.get() as usize..=last.get() as usize].all()
        }).ok()?;
        if complete {
            return None;
        }
        let streams = live.streams.clone();
        let id = streams.register(file_id, file.offset_in_torrent, 0, end, None);
        live.reconnect_all_not_needed_peers();
        Some(StartPriority { streams, id })
    }

    pub async fn stream(self: Arc<Self>, file_id: usize) -> anyhow::Result<FileStream> {
        self.open_file_stream(file_id, None, None).await
    }

    /// Read exactly this file-relative range and limit piece lookahead to its end.
    pub async fn stream_range(
        self: Arc<Self>,
        file_id: usize,
        offset: u64,
        length: u64,
    ) -> anyhow::Result<tokio::io::Take<FileStream>> {
        self.stream_range_with_request(file_id, offset, length, None).await
    }

    /// Register the request before reconnecting peers. Older ranges from
    /// the same player must never appear as independent read-ahead streams.
    pub async fn stream_range_with_request(
        self: Arc<Self>,
        file_id: usize,
        offset: u64,
        length: u64,
        request: Option<(u64, Arc<AtomicU64>)>,
    ) -> anyhow::Result<tokio::io::Take<FileStream>> {
        let end = offset.checked_add(length).context("range overflow")?;
        Ok(self
            .open_file_stream(file_id, Some(offset..end), request)
            .await?
            .take(length))
    }

    async fn open_file_stream(
        self: Arc<Self>,
        file_id: usize,
        range: Option<std::ops::Range<u64>>,
        request: Option<(u64, Arc<AtomicU64>)>,
    ) -> anyhow::Result<FileStream> {
        // Streams need live or paused state, so wait out the initial check
        // of existing data instead of failing while it runs.
        self.wait_until_initialized().await?;
        let metadata = self
            .metadata
            .load_full()
            .context("torrent metadata is not resolved")?;
        let (fd_len, fd_offset) = self.with_storage_and_file(
            file_id,
            |_fd, fi| (fi.len, fi.offset_in_torrent),
            &metadata,
        )?;
        let streams = self.streams()?;
        let range = range.unwrap_or(0..fd_len);
        anyhow::ensure!(range.end <= fd_len, "range exceeds file length");
        let read_slots = PollSemaphore::new(self.shared().spawner.semaphore());
        let stream_id = streams.register(file_id, fd_offset, range.start, range.end, request);
        let s = FileStream {
            stream_id,
            streams: streams.clone(),
            file_id,
            position: range.start,

            file_len: fd_len,
            file_torrent_abs_offset: fd_offset,
            read_slots,
            waiting_for_piece: false,
            torrent: self,
            metadata,
        };
        s.torrent.maybe_reconnect_needed_peers_for_file(file_id);
        debug!(stream_id = s.stream_id, file_id, "started stream");

        Ok(s)
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;

    #[test]
    fn an_inactive_read_preserves_the_first_wake_after_restoring_a_range() {
        let streams = TorrentStreams::default();
        let latest = Arc::new(AtomicU64::new(2));
        let id = streams.register(0, 17, 0, 65536, Some((1, latest.clone())));
        let mut reader = streams.streams.get_mut(&id).unwrap();
        for position in [4096, 16384] {
            latest.store(2, Ordering::Release);
            reader.position = position;
            assert!(!reader.advanced(16384));
            assert!(reader.recovery_window().is_none());
            latest.store(1, Ordering::Release);
            reader.position += 1;
            assert!(reader.advanced(16384));
            assert_eq!(reader.recovery_window(), Some(17 + position + 1..17 + 65536));
            reader.position += 1;
            assert!(!reader.advanced(16384));
        }
    }

    #[test]
    fn completing_the_first_gap_wakes_helpers_for_the_next_owner_in_a_short_range() {
        use futures::FutureExt;

        let lengths = Lengths::new(8 * 16384, 16384).unwrap();
        let piece = |index| lengths.validate_piece_index(index).unwrap();
        let streams = TorrentStreams::default();
        let latest = Arc::new(AtomicU64::new(1));
        let id = streams.register(0, 16384, 0, 4 * 16384, Some((1, latest.clone())));
        let complete = |index, next: Option<u32>| {
            let wake = streams.reader_blocked.notified();
            streams.wake_streams_on_piece_completed(piece(index), &lengths, |window| {
                assert_eq!(window, &(16384 + 4096..5 * 16384));
                next.map(piece)
            });
            wake.now_or_never().is_some()
        };
        assert!(!complete(2, Some(3))); // Unread.
        {
            let mut reader = streams.streams.get_mut(&id).unwrap();
            reader.position = 4096;
            assert!(reader.advanced(16384));
        }
        assert!(!complete(0, Some(2))); // Before the range.
        assert!(!complete(3, Some(2))); // An earlier gap still exists.
        assert!(!complete(4, None)); // Last piece of the range.
        assert!(!complete(2, None)); // No later owner.
        latest.store(2, Ordering::Release);
        assert!(!complete(2, Some(3)));
        latest.store(1, Ordering::Release);
        assert!(complete(2, Some(3)));
    }

    #[test]
    fn a_blocked_seek_precedes_read_ahead_from_other_streams() {
        let lengths = Lengths::new(8 * 16384, 16384).unwrap();
        let streams = TorrentStreams::default();
        let _prefix = streams.register(0, 0, 0, 3 * 16384, None);
        let seek = streams.register(0, 0, 6 * 16384, 8 * 16384, None);
        streams.register_waker(seek, Waker::noop().clone());
        for _ in 0..10 {
            let (waiting, _, ahead) = streams.stream_priorities(&lengths);
            assert_eq!(waiting, [lengths.validate_piece_index(6).unwrap()]);
            let mut ahead: Vec<_> = ahead.map(|p| p.get()).collect();
            ahead.sort_unstable();
            assert_eq!(ahead, [0, 1, 2, 7]);
        }
        streams.drop_stream(seek);
        let (waiting, _, ahead) = streams.stream_priorities(&lengths);
        assert!(waiting.is_empty());
        assert_eq!(ahead.map(|p| p.get()).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn each_player_keeps_one_urgent_range_and_can_restore_an_older_one() {
        let piece = 16_384;
        let lengths = Lengths::new(8 * piece, piece as u32).unwrap();
        let streams = TorrentStreams::default();
        let latest = Arc::new(AtomicU64::new(2));
        for (start, id, selector) in [
            (0, 1, latest.clone()),
            (3, 2, latest.clone()),
            (6, 1, Arc::new(AtomicU64::new(1))),
        ] {
            let stream = streams.register(
                0, 0, start * piece, (start + 2) * piece, Some((id, selector)),
            );
            streams.register_waker(stream, Waker::noop().clone());
        }
        for (id, expected, old) in [(2, [3, 6], 0), (1, [0, 6], 3)] {
            latest.store(id, Ordering::Release);
            let (waiting, _, mut ahead) = streams.stream_priorities(&lengths);
            let mut urgent: Vec<_> = waiting.into_iter().map(|p| p.get()).collect();
            urgent.sort_unstable();
            assert_eq!(urgent, expected);
            assert_eq!(ahead.next().unwrap().get(), old);
            let mut rest: Vec<_> = ahead.map(|p| p.get()).collect();
            rest.sort_unstable();
            assert_eq!(rest, [expected[0] + 1, 7]);
        }
    }

    #[test]
    fn short_requests_prioritize_only_their_intersecting_pieces() {
        let piece = 16 * 1024;
        let file = 64 * 1024 * 1024;
        let lengths = Lengths::new(file, piece).unwrap();
        let mut state = StreamState {
            file_id: 0,
            file_abs_offset: 0,
            position: 0,
            announced_end: None,
            file_len: file,
            waker: None,
            opening: 0..0,
            request: None,
        };
        assert_eq!(state.queue(&lengths).count(), 2048);
        state.file_len = 44;
        assert_eq!(
            state.queue(&lengths).map(|p| p.get()).collect::<Vec<_>>(),
            [0]
        );
        state.position = 44;
        assert_eq!(state.queue(&lengths).count(), 0);
        state.position = 2 * u64::from(piece) - 1;
        state.file_len = state.position + 2;
        assert_eq!(
            state.queue(&lengths).map(|p| p.get()).collect::<Vec<_>>(),
            [1, 2]
        );
        state.position = file - 44;
        state.file_len = file;
        assert_eq!(
            state.queue(&lengths).map(|p| p.get()).collect::<Vec<_>>(),
            [4095]
        );
    }
}

impl FileStream {
    /// Recheck reader priority when an overlapping HTTP request closes.
    /// This signal must not keep a transfer alive or wake a replacement.
    pub fn priority_waker(&self) -> Waker {
        struct Recheck(std::sync::Weak<TorrentStreams>);

        impl std::task::Wake for Recheck {
            fn wake(self: Arc<Self>) {
                if let Some(streams) = self.0.upgrade() {
                    streams.reader_blocked.notify_waiters();
                }
            }
        }

        Waker::from(Arc::new(Recheck(Arc::downgrade(&self.streams))))
    }

    /// Suggest the first bytes after the media payload during a full-file
    /// opening read. No separate reader, blocked wait or saved file priority
    /// is created. The caller must derive the offset from verified bytes.
    pub fn hint_opening_index(&self, offset: u64) {
        if offset < self.position || self.position >= 1024 * 1024 || offset >= self.file_len {
            return;
        }
        let end = offset.saturating_add(256 * 1024).min(self.file_len);
        let lengths = self.metadata.lengths();
        let Some(first) = lengths.compute_current_piece(offset, self.file_torrent_abs_offset) else {
            return;
        };
        let Some(last) = lengths.compute_current_piece(end - 1, self.file_torrent_abs_offset) else {
            return;
        };
        // Serialize selection changes and registration in the same order as
        // apply_file_choices. An excluded file never regains this hint.
        let state = self.torrent.locked.read();
        if state.only_files.as_ref().is_some_and(|ids| !ids.contains(&self.file_id)) {
            return;
        }
        let mut stream = self.streams.streams.get_mut(&self.stream_id).unwrap();
        if stream.file_len == self.file_len && stream.request.is_some() {
            let first = first.id.get();
            let stop = last.id.get().saturating_add(1).min(first.saturating_add(16));
            stream.opening = first..stop;
        }
    }

    /// After a partial buffer is released, a full socket can suspend the
    /// reader indefinitely. A new poll will register a fresh wait if needed.
    pub fn cancel_pending_read(&mut self) {
        self.cancel_pending_disk_read();
        self.waiting_for_piece = false;
        let mut stream = self.streams.streams.get_mut(&self.stream_id).unwrap();
        stream.waker = None;
        stream.announced_end = None;
    }

    /// Abandon a pending disk acquisition when the caller stops polling.
    /// The waiter may already own a permit. Preserve the stream position
    /// and any separate wait for an unverified piece.
    pub fn cancel_pending_disk_read(&mut self) {
        self.read_slots = PollSemaphore::new(self.read_slots.clone_inner());
    }

    /// True only when the last read blocked on an unverified torrent piece.
    /// Contention for the disk is not a request to buffer more data.
    pub fn waiting_for_piece(&self) -> bool {
        self.waiting_for_piece
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    fn advance(&mut self, diff: u64) {
        self.set_position(self.position + diff, true)
    }

    fn set_position(&mut self, new_pos: u64, read: bool) {
        self.position = new_pos;
        let mut stream = self.streams.streams.get_mut(&self.stream_id).unwrap();
        stream.position = new_pos;
        stream.waker = None;
        if !read || new_pos >= 1024 * 1024 {
            stream.opening = 0..0;
        }
        if !read {
            stream.announced_end = None;
        } else if stream.advanced(u64::from(self.metadata.lengths().default_piece_length())) {
            drop(stream);
            self.streams.reader_blocked.notify_waiters();
        }
    }

    pub fn len(&self) -> u64 {
        self.file_len
    }
}
