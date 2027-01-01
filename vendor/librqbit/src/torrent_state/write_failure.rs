use std::{
    collections::HashSet,
    fmt, io,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    chunk_tracker::{HaveNeededSelected, compute_selected_pieces},
    type_aliases::BF,
};

use super::{TorrentMetadata, paused::TorrentStatePaused, stats::TorrentStats};

/// In-memory evidence from the peer writer. A retry still verifies the files
/// from disk. Keeping the bitmap in memory releases the storage and mmap handles.
#[derive(Debug)]
pub(super) struct WriteFailure {
    generation: Option<u64>,
    pub(super) drive_unavailable: bool,
    progress: Option<VerifiedProgress>,
}

#[derive(Debug)]
struct VerifiedProgress {
    have: BF,
    files: Vec<u64>,
    selected: HaveNeededSelected,
}

impl fmt::Display for WriteFailure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("torrent payload write failed")
    }
}

impl WriteFailure {
    pub fn capture(error: &anyhow::Error, paused: Option<TorrentStatePaused>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let full = error
            .chain()
            .filter_map(|cause| cause.downcast_ref::<io::Error>())
            .any(crate::storage::filesystem::insufficient_disk_space);
        Self {
            generation: full.then(|| NEXT.fetch_add(1, Ordering::Relaxed)),
            drive_unavailable: error.is::<crate::file_ops::PayloadWriteTarget>()
                && error.chain().filter_map(|cause| cause.downcast_ref::<io::Error>())
                    .any(crate::storage::filesystem::unavailable_drive),
            progress: paused.map(|paused| {
                let chunks = &paused.chunk_tracker;
                VerifiedProgress {
                    have: chunks
                        .get_have_pieces()
                        .as_slice()
                        .to_bitvec()
                        .into_boxed_bitslice(),
                    files: chunks.per_file_have_bytes().to_owned(),
                    selected: *chunks.get_hns(),
                }
            }),
        }
    }

    pub fn disk_incident(&self) -> Option<(u64, Option<u64>)> {
        Some((
            self.generation?,
            self.progress.as_ref().map(|p| p.selected.needed_bytes),
        ))
    }

    pub(super) fn disk_verified_pieces(&self) -> Option<(u64, BF)> {
        Some((self.generation?, self.progress.as_ref()?.have.clone()))
    }

    pub fn fill_stats(&self, stats: &mut TorrentStats, include_files: bool) {
        if let Some(progress) = &self.progress {
            stats.progress_available = true;
            stats.progress_bytes = progress.selected.progress();
            stats.total_bytes = progress.selected.total();
            if include_files {
                stats.file_progress.clone_from(&progress.files);
            }
        }
    }

    pub fn set_selection(&mut self, metadata: &TorrentMetadata, included: &HashSet<usize>) {
        if let Some(progress) = &mut self.progress {
            let lengths = metadata.lengths();
            let selected =
                compute_selected_pieces(lengths, |id| included.contains(&id), &metadata.file_infos);
            progress.selected = HaveNeededSelected::from_pieces(lengths, &progress.have, &selected);
        }
    }
}
