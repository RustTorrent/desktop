use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CheckAnchor {
    Row(Entry),
    // A checkbox in Included or Skipped left the projection. The next
    // range starts on the clicked side of this gap between surviving rows.
    Gap(usize),
}

impl Selection {
    pub(super) fn apply_row_check(&mut self, row: usize, checked: bool, extend: bool) -> usize {
        self.record_edit(|draft| draft.check_range(row, checked, extend))
    }

    pub(super) fn range_origin(&self, row: usize) -> Option<usize> {
        match self.check_anchor? {
            CheckAnchor::Row(entry) => self.visible.iter().position(|item| item.0 == entry),
            CheckAnchor::Gap(gap) if gap <= self.visible.len() => {
                Some(if row < gap { gap - 1 } else { gap })
            }
            _ => None,
        }
    }

    // Both the estimate and the edit include every descendant of a folder,
    // even if the end of the gesture is inside that folder.
    pub(super) fn after_entry(&self, row: usize) -> usize {
        let (entry, depth) = self.visible[row];
        let mut next = row + 1;
        if matches!(entry, Entry::Folder(_)) {
            while self.visible.get(next).is_some_and(|item| item.1 > depth) {
                next += 1;
            }
        }
        next
    }

    fn check_range(&mut self, row: usize, checked: bool, extend: bool) -> usize {
        let Some(&(target, _)) = self.visible.get(row) else { return self.visible.len() };
        let anchor_row = if extend { self.range_origin(row) } else { None };
        if anchor_row.is_none() {
            self.check_anchor = Some(CheckAnchor::Row(target));
        }
        let origin = anchor_row.unwrap_or(row);
        let first = origin.min(row);
        let last = origin.max(row);
        let removes = self.review_filter != ReviewFilter::All && !self.review_filter.accepts(checked);
        if removes {
            self.check_anchor = Some(CheckAnchor::Gap(first));
        }
        if first == last {
            self.set_visible_entry(row, checked);
            return row;
        }

        let mut index = first;
        while index <= last {
            match self.visible[index].0 {
                Entry::File(pos) => self.set_file(pos, checked),
                folder => self.set_entry(folder, checked),
            }
            index = self.after_entry(index);
        }
        // Status views contain only files. Their old projection must remain
        // stable until the last checkbox in the range has been updated.
        if removes {
            self.retain_review_files();
        }
        if removes { first } else { row }
    }
}

#[cfg(test)]
mod tests;
