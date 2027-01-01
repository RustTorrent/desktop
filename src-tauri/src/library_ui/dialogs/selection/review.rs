use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReviewFilter {
    All,
    Included,
    Skipped,
    Outside { included_only: bool },
}

impl ReviewFilter {
    pub(super) fn accepts(self, checked: bool) -> bool {
        match self {
            Self::All => true,
            Self::Included | Self::Outside { .. } => checked,
            Self::Skipped => !checked,
        }
    }
}

impl Selection {
    pub(super) fn flat_view(&self) -> bool {
        self.searching || self.review_filter != ReviewFilter::All
    }

    pub(super) fn set_review_filter(&mut self, filter: ReviewFilter) -> bool {
        if self.review_filter == filter {
            return false;
        }
        self.clear_search_return();
        self.review_filter = filter;
        self.rebuild();
        self.reset_scroll = true;
        true
    }

    pub(super) fn set_visible_entry(&mut self, row: usize, checked: bool) {
        let entry = self.visible[row].0;
        if self.review_filter == ReviewFilter::All || self.review_filter.accepts(checked) {
            self.set_entry(entry, checked);
            return;
        }
        let Entry::File(pos) = entry else { unreachable!("status views contain only files") };
        self.set_file(pos, checked);
        // Only this row leaves the filter. Preserve the existing sort order
        // and move the suffix in-place without rechecking every other file.
        self.visible.remove(row);
        self.matched_files[pos] = false;
        if let Some(kind) = self.kinds[pos] {
            self.scope_kind_counts[media_slot(kind)] -= 1;
        }
    }

    pub(super) fn rebuild_flat(&mut self) {
        if (matches!(self.review_filter, ReviewFilter::Included | ReviewFilter::Outside { .. })
            && self.wanted.is_empty())
            || (self.review_filter == ReviewFilter::Skipped && self.wanted.len() == self.files.len())
        {
            self.matched_files.clear();
            self.matched_checked = 0;
            self.matched_bytes = 0;
            self.scope_kind_counts = [0; 2];
            return;
        }
        let order = self
            .search_order
            .get_or_insert_with(|| self.order.search_positions(&self.tree, &self.files));
        if self.searching {
            let matches = self.tree.path_index().search(self.query.trim(), order.iter().copied());
            if matches!(self.review_filter, ReviewFilter::Outside { .. }) {
                // Use precisely the same path tokens, suffixes, and sort as
                // the search. Reuse the match bitmap before retotalling.
                self.matched_files.clear();
                self.matched_files.resize(self.files.len(), false);
                for pos in matches {
                    self.matched_files[pos] = true;
                }
                self.visible.extend(order.iter().copied()
                    .filter(|&pos| !self.matched_files[pos])
                    .map(|pos| (Entry::File(pos), 0)));
            } else {
                self.visible.extend(matches.map(|pos| (Entry::File(pos), 0)));
            }
        } else {
            self.visible
                .extend(order.iter().map(|&pos| (Entry::File(pos), 0)));
        }
        self.matched_files.clear();
        self.matched_files.resize(self.files.len(), false);
        self.retain_review_files();
    }

    // The rows already match the text and sort order. Checking files in a review
    // can only remove rows, so a batch needs one pass over those results.
    pub(super) fn retain_review_files(&mut self) {
        self.scope_kind_counts = [0; 2];
        self.matched_checked = 0;
        self.matched_bytes = 0;
        self.visible.retain(|&(entry, _)| {
            let Entry::File(pos) = entry else { return false };
            let checked = self.wanted.contains(&self.files[pos].index);
            let visible = self.review_filter.accepts(checked);
            self.matched_files[pos] = visible;
            if visible {
                if checked {
                    self.matched_checked += 1;
                    self.matched_bytes += self.files[pos].bytes;
                }
                if let Some(kind) = self.kinds[pos] {
                    self.scope_kind_counts[media_slot(kind)] += 1;
                }
            }
            visible
        });
    }
}

#[cfg(test)]
mod tests;
