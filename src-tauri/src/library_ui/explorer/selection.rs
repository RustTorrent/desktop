use crate::library_ui::manifest::Entry;

#[derive(Default, PartialEq)]
enum SelectionOrigin {
    #[default]
    Folder,
    Row,
    Bulk,
}

#[derive(Default)]
pub(super) struct Rows {
    entries: std::collections::HashSet<Entry>,
    anchor: Option<Entry>,
    origin: SelectionOrigin,
}

impl Rows {
    pub(super) fn contains(&self, entry: Entry) -> bool {
        self.entries.contains(&entry)
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn single(&self) -> Option<Entry> {
        if self.len() == 1 { self.iter().next() } else { None }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Entry> + '_ {
        self.entries.iter().copied()
    }

    pub(super) fn uses_folder_default(&self) -> bool {
        self.origin == SelectionOrigin::Folder
    }

    pub(super) fn follows_focus(&self) -> bool {
        self.origin != SelectionOrigin::Bulk
    }

    /// Begin a new view with the current folder as the implicit priority target.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn replace(&mut self, entry: Entry) {
        self.entries = [entry].into();
        self.anchor = Some(entry);
        self.origin = SelectionOrigin::Row;
    }

    pub(super) fn toggle(&mut self, entry: Entry) {
        if !self.entries.remove(&entry) {
            self.entries.insert(entry);
        }
        self.anchor = Some(entry);
        self.origin = SelectionOrigin::Row;
    }

    pub(super) fn range(&mut self, entries: &[Entry], clicked: usize, extend: bool) {
        let Some(&target) = entries.get(clicked) else {
            return;
        };
        let anchor = self.anchor.and_then(|anchor| entries.iter().position(|&e| e == anchor));
        let first = anchor.unwrap_or(clicked);
        if anchor.is_none() {
            self.anchor = Some(target);
        }
        if !extend {
            self.entries.clear();
        }
        self.entries.extend(&entries[first.min(clicked)..=first.max(clicked)]);
        self.origin = SelectionOrigin::Row;
    }

    pub(super) fn select_all(&mut self, entries: &[Entry], focus: Option<Entry>) {
        self.entries = entries.iter().copied().collect();
        self.anchor = focus.filter(|entry| self.entries.contains(entry)).or_else(|| entries.first().copied());
        self.origin = SelectionOrigin::Bulk;
    }

    pub(super) fn invert(&mut self, entries: &[Entry], focus: Option<Entry>) {
        let remaining = entries.iter().copied().filter(|entry| !self.entries.contains(entry)).collect();
        self.entries = remaining;
        self.anchor = focus.filter(|entry| entries.contains(entry)).or_else(|| entries.first().copied());
        self.origin = SelectionOrigin::Bulk;
    }

    pub(super) fn deselect(&mut self, focus: Option<Entry>) {
        self.entries = Default::default();
        self.anchor = focus;
        self.origin = SelectionOrigin::Bulk;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Entry::{File, Folder};

    #[test]
    fn toggling_the_last_row_off_does_not_target_the_whole_folder() {
        let mut rows = Rows::default();
        assert!(rows.uses_folder_default());
        rows.replace(File(7));
        rows.toggle(Folder(7));
        assert!(rows.contains(File(7)) && rows.contains(Folder(7)));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.single(), None);
        rows.toggle(File(7));
        assert_eq!(rows.single(), Some(Folder(7)));
        rows.toggle(Folder(7));
        assert_eq!(rows.len(), 0);
        assert!(!rows.uses_folder_default());
        rows.clear();
        assert!(rows.uses_folder_default());
        rows.select_all(&[], Some(File(7)));
        assert!(!rows.uses_folder_default());
        assert_eq!(rows.len(), 0);
    }

    #[test]
    fn ranges_follow_visible_order_and_keep_the_original_anchor_in_both_directions() {
        let visible = [File(70), File(4), Folder(8), File(3), File(21)];
        let mut rows = Rows::default();
        rows.replace(Folder(8));
        rows.range(&visible, 4, false);
        assert_eq!(rows.entries, [Folder(8), File(3), File(21)].into());
        rows.range(&visible, 0, false);
        assert_eq!(rows.entries, [Folder(8), File(4), File(70)].into());
        rows.range(&visible, 3, true);
        assert_eq!(rows.entries, [Folder(8), File(3), File(4), File(70)].into());
        rows.replace(File(21));
        assert_eq!(rows.single(), Some(File(21)));
    }

    #[test]
    fn ctrl_shift_extends_a_disjoint_selection_from_the_last_ctrl_clicked_row() {
        let visible = [File(8), File(2), File(6), File(4), File(9)];
        let mut rows = Rows::default();
        rows.replace(File(8));
        rows.toggle(File(4));
        rows.range(&visible, 4, true);
        assert_eq!(rows.entries, [File(4), File(8), File(9)].into());
        rows.range(&visible, 2, false);
        assert_eq!(rows.entries, [File(4), File(6)].into());
    }

    #[test]
    fn select_all_anchors_at_focus_and_a_new_scope_discards_the_old_anchor() {
        let mut rows = Rows::default();
        let visible = [File(9), File(1), File(8), File(8), File(4)];
        rows.select_all(&visible, Some(File(8)));
        assert_eq!(rows.len(), 4);
        rows.range(&visible, 4, false);
        assert_eq!(rows.entries, [File(4), File(8)].into());
        rows.clear();
        rows.range(&[File(8), File(3)], 1, false);
        assert_eq!(rows.single(), Some(File(3)));
        rows.range(&[File(8), File(3)], 2, false);
        assert_eq!(rows.single(), Some(File(3)));
    }
}
