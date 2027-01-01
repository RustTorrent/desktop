use super::*;

impl Selection {
    pub(super) fn rebuild(&mut self) {
        self.range_feedback.invalidate();
        if matches!(self.check_anchor, Some(super::range::CheckAnchor::Gap(_))) {
            self.check_anchor = None;
        }
        self.searching = !self.query.trim().is_empty();
        self.outside_sample.take();
        self.visible.clear();
        if self.flat_view() {
            self.rebuild_flat();
        } else {
            self.scope_kind_counts = self.all_kind_counts;
            self.append_folder_rows(0, 0);
        }
    }

    fn append_folder_rows(&mut self, folder: usize, child_depth: usize) {
        let mut pending: Vec<_> = self.children_in_order(folder).iter().rev()
            .map(|&entry| (entry, child_depth)).collect();
        while let Some((entry, depth)) = pending.pop() {
            self.visible.push((entry, depth));
            if let Entry::Folder(child) = entry && self.expanded.contains(&child) {
                pending.extend(self.children_in_order(child).iter().rev()
                    .map(|&entry| (entry, depth + 1)));
            }
        }
    }

    pub(super) fn toggle_folder_at(&mut self, row: usize, folder: usize) {
        self.range_feedback.invalidate();
        let (entry, depth) = self.visible[row];
        debug_assert_eq!(entry, Entry::Folder(folder));
        let start = row + 1;
        if self.expanded.remove(&folder) {
            let count = self.visible[start..].iter().take_while(|item| item.1 > depth).count();
            self.visible.drain(start..start + count);
        } else {
            self.expanded.insert(folder);
            let old_len = self.visible.len();
            self.append_folder_rows(folder, depth + 1);
            // Insert the new descendants after their parent. The remainder is
            // already sorted and can move in place without walking its folders.
            if old_len > start {
                let added = self.visible.len() - old_len;
                self.visible[start..].rotate_right(added);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn toggle_folder(&mut self, folder: usize) {
        let row = self.visible.iter().position(|item| item.0 == Entry::Folder(folder)).unwrap();
        self.toggle_folder_at(row, folder);
    }
}

#[cfg(test)]
mod tests;
