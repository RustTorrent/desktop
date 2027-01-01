use std::sync::{Arc, Weak};

use librqbit_core::lengths::ValidPieceIndex;

use super::TorrentStateLive;
use crate::ManagedTorrent;

const PREFIX_BYTES: u64 = 1024 * 1024;
const MAX_PREFIX_PIECES: u32 = 64;
const MAX_TAIL_PIECES: u32 = 16;

pub(super) struct NextFile {
    owner: Arc<()>,
    pub(super) file_id: usize,
    total: u32,
    pub(super) missing: Vec<ValidPieceIndex>,
}

/// A temporary preference for the beginning of the next selected file.
/// Dropping this guard restores the ordinary ordering of future requests.
pub struct NextFilePreparation {
    live: Weak<TorrentStateLive>,
    owner: Arc<()>,
}

impl NextFilePreparation {
    /// Verified and total unique pieces, or None if the torrent stopped, the
    /// file was excluded, or another preparation replaced this one.
    pub fn progress(&self) -> Option<(u32, u32)> {
        let live = self.live.upgrade()?;
        if live.cancellation_token.is_cancelled() {
            return None;
        }
        let state = live.lock_read("next file progress");
        let next = state.next_file.as_ref()?;
        Arc::ptr_eq(&self.owner, &next.owner)
            .then(|| (next.total - next.missing.len() as u32, next.total))
    }
}

impl Drop for NextFilePreparation {
    fn drop(&mut self) {
        if let Some(live) = self.live.upgrade() {
            let mut state = live.lock_write("cancel next file preparation");
            if state.next_file.as_ref().is_some_and(|next| Arc::ptr_eq(&self.owner, &next.owner)) {
                state.next_file = None;
            }
        }
    }
}

impl ManagedTorrent {
    /// Give the first MiB of a selected file (up to 64 pieces) and optionally
    /// its last piece preference over ordinary downloads. Active streams and
    /// their lookahead keep priority. Registers no reader and opens no files.
    pub fn prepare_next_file(&self, file_id: usize, include_tail: bool) -> Option<NextFilePreparation> {
        self.prepare_next_file_with_tail(file_id, u64::from(include_tail))
    }

    /// Reserve the prefix and up to 16 pieces covering the requested suffix.
    /// Zero skips the suffix. A single byte selects just the final piece.
    pub fn prepare_next_file_with_tail(
        &self,
        file_id: usize,
        tail_bytes: u64,
    ) -> Option<NextFilePreparation> {
        let live = self.live()?;
        let file = live.metadata.file_infos.get(file_id)?;
        let mut state = live.lock_write("prepare next file");
        if live.cancellation_token.is_cancelled() || !state.file_priorities.contains(&file_id) {
            return None;
        }
        let chunks = state.get_chunks().ok()?;
        let lengths = &live.lengths;
        let end_byte = file.len.min(PREFIX_BYTES).checked_sub(1)?;
        let end = lengths.compute_current_piece(end_byte, file.offset_in_torrent)?.id.get();
        let start = file.piece_range.start;
        let end = end.min(start.saturating_add(MAX_PREFIX_PIECES - 1));
        // Compute in file bytes before rounding to torrent pieces. Neither
        // boundary need be aligned, and short files can fit in the prefix.
        let stop = file.piece_range.end;
        let tail_start = if tail_bytes == 0 {
            stop
        } else {
            let offset = file.len.saturating_sub(tail_bytes);
            let first = lengths.compute_current_piece(offset, file.offset_in_torrent)?.id.get();
            first.max(stop.saturating_sub(MAX_TAIL_PIECES)).max(end + 1)
        };
        let wanted = (start..=end).chain((tail_start..stop).rev());
        let mut missing = Vec::new();
        let mut total = 0;
        let mut prefix_missing = 0;
        for index in wanted {
            let piece = lengths.validate_piece_index(index)?;
            total += 1;
            if !chunks.is_piece_have(piece) {
                prefix_missing += usize::from(index <= end);
                missing.push(piece);
            }
        }
        // A demuxer can need the container index as soon as it has read the
        // header. Ask for both ends even when only two request slots remain.
        if prefix_missing > 1 && prefix_missing < missing.len() {
            missing[1..=prefix_missing].rotate_right(1);
        }
        let owner = Arc::new(());
        state.next_file = Some(NextFile { owner: owner.clone(), file_id, total, missing });
        Some(NextFilePreparation { live: Arc::downgrade(&live), owner })
    }
}
