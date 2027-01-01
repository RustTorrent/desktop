use crate::{engine::FileRow, library_ui::natural_cmp, path_search::PathIndex};
use crate::subtitle_match::{eligible_subtitle, playback_owners, split};
use std::collections::HashMap;

mod picker;
pub(super) use picker::SubtitlePicker;
#[cfg(test)]
mod tests;

use crate::engine::{SubtitleAvailability, SubtitleDownloadState, SubtitleProgress};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubtitleAction {
    Use(usize),
    Include(usize),
    CancelPending,
    Close,
}

struct Entry {
    index: usize,
    path: String,
    owner: Option<(usize, u8)>,
}

pub(super) struct SubtitleCatalog {
    entries: Vec<Entry>,
    by_index: HashMap<usize, usize>,
    search: PathIndex,
}

impl SubtitleCatalog {
    pub(super) fn new(files: &[FileRow]) -> Self {
        let mut sorted = files
            .iter()
            .filter(|f| eligible_subtitle(&f.path, f.bytes))
            .map(|f| (f.path.replace('\\', "/").to_lowercase(), f))
            .collect::<Vec<_>>();
        sorted.sort_by(|(a, fa), (b, fb)| natural_cmp(a, b).then(fa.index.cmp(&fb.index)));
        let owners = playback_owners(files, sorted.iter().map(|(path, _)| path.as_str()));
        let entries: Vec<_> = sorted
            .into_iter()
            .zip(owners)
            .map(|((_, f), owner)| Entry {
                index: f.index,
                path: f.path.replace('\\', "/"),
                owner,
            })
            .collect();
        let by_index = entries
            .iter()
            .enumerate()
            .map(|(pos, entry)| (entry.index, pos))
            .collect();
        let search = PathIndex::new(entries.iter().map(|e| e.path.as_str()));
        Self { entries, by_index, search }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub(super) fn path(&self, index: usize) -> Option<&str> {
        self.by_index
            .get(&index)
            .map(|&pos| self.entries[pos].path.as_str())
    }

    // Stable sort preserves the natural file order within each match tier.
    fn ranked(&self, media: usize) -> (Vec<usize>, Vec<u8>) {
        let scores: Vec<_> = self.entries.iter()
            .map(|entry| match entry.owner {
                Some((index, score)) if index == media => score,
                _ => u8::MAX,
            })
            .collect();
        let mut order: Vec<_> = (0..self.entries.len()).collect();
        order.sort_by_key(|&pos| scores[pos]);
        (order, scores)
    }
}
