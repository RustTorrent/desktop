use super::*;
use crate::library_ui::manifest::natural_cmp;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum SortColumn {
    #[default]
    Name,
    Size,
    Download,
}

impl SortColumn {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Name => tr("Nombre"),
            Self::Size => tr("Tamaño"),
            Self::Download => tr("Descarga"),
        }
    }
}

#[derive(Default)]
pub(super) struct FileOrder {
    pub(super) column: SortColumn,
    pub(super) descending: bool,
    sorted: Vec<Entry>,
    valid: bool,
    fresh_progress: bool,
}

impl FileOrder {
    pub(super) fn toggle(&mut self, column: SortColumn) {
        self.descending = if self.column == column { !self.descending } else { column != SortColumn::Name };
        self.column = column;
        self.invalidate();
    }

    pub(super) fn invalidate(&mut self) {
        self.valid = false;
    }

    pub(super) fn progress_snapshot(&mut self) {
        self.fresh_progress = true;
    }

    fn uses_manifest_order(&self, searching: bool) -> bool {
        self.column == SortColumn::Name && !self.descending && !searching
    }

    pub(super) fn rows<'a>(&'a self, source: &'a [Entry], searching: bool) -> &'a [Entry] {
        if self.uses_manifest_order(searching) { source } else { &self.sorted }
    }

    /// Rebuild only on a scope or order change. A fresh download snapshot usually
    /// preserves the current order, so check adjacent rows before sorting again.
    pub(super) fn prepare(
        &mut self, source: &[Entry], searching: bool, tree: &Manifest,
        totals: &impl Fn(Entry) -> Totals,
    ) -> bool {
        if self.uses_manifest_order(searching) {
            return false;
        }
        let check = self.column == SortColumn::Download && self.fresh_progress;
        if self.valid && !check {
            return false;
        }
        self.fresh_progress = false;
        let rebuilding = !self.valid;
        self.valid = true;
        let direction = |cmp: Ordering| if self.descending { cmp.reverse() } else { cmp };
        let group = |entry: Entry| matches!(entry, Entry::File(_));
        if self.column == SortColumn::Name {
            // Cache each case-folded basename once. Equal names retain natural path order.
            let mut names: Vec<_> = source.iter().map(|&entry| (entry, tree.name(entry).to_lowercase())).collect();
            names.sort_by(|(a, an), (b, bn)| group(*a).cmp(&group(*b))
                .then_with(|| direction(natural_cmp(an, bn))));
            self.sorted.clear();
            self.sorted.extend(names.into_iter().map(|(entry, _)| entry));
        } else {
            if rebuilding {
                self.sorted.clear();
                self.sorted.extend_from_slice(source);
            }
            let natural_position = |entry| tree.file_order(tree.files(entry)[0]);
            let compare = |a: &Entry, b: &Entry| {
                group(*a).cmp(&group(*b)).then_with(|| {
                    let (a, b) = (totals(*a), totals(*b));
                    if self.column == SortColumn::Size {
                        direction(a.size.cmp(&b.size))
                    } else {
                        compare_progress(a, b, self.descending)
                    }
                }).then_with(|| natural_position(*a).cmp(&natural_position(*b)))
            };
            if !rebuilding && self.sorted.is_sorted_by(|a, b| !compare(a, b).is_gt()) {
                return false;
            }
            self.sorted.sort_unstable_by(compare);
        }
        true
    }
}

fn compare_progress(a: Totals, b: Totals, descending: bool) -> Ordering {
    // Verified progress, unverified included files, then skipped files.
    let status = |t: Totals| if t.wanted == 0 { 2 } else if t.unknown { 1 } else { 0 };
    let (sa, sb) = (status(a), status(b));
    if sa != sb || sa != 0 {
        return sa.cmp(&sb);
    }
    // A verified empty file is complete. Compare exact ratios even for multi-TiB files.
    let ratio = |t: Totals| if t.wanted_size == 0 { (1, 1) } else { (u128::from(t.done), u128::from(t.wanted_size)) };
    let ((an, ad), (bn, bd)) = (ratio(a), ratio(b));
    let cmp = (an * bd).cmp(&(bn * ad));
    if descending { cmp.reverse() } else { cmp }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Entry::File;

    #[test]
    fn progress_compares_exact_ratios_then_unverified_then_skipped_in_either_direction() {
        let verified = |bytes, done| Totals { all: 1, wanted: 1, wanted_size: bytes, done, ..Default::default() };
        let close_to_full = verified(u64::MAX, u64::MAX - 1);
        let full = verified(u64::MAX, u64::MAX);
        let empty = verified(0, 0);
        let unknown = Totals { unknown: true, ..full };
        let skipped = Totals { wanted: 0, ..full };
        for desc in [true, false] {
            assert_eq!(compare_progress(empty, full, desc), Ordering::Equal);
            assert_eq!(compare_progress(close_to_full, full, desc).is_lt(), !desc);
            assert!(compare_progress(verified(11, 0), unknown, desc).is_lt());
            assert!(compare_progress(unknown, skipped, desc).is_lt());
            assert_eq!(compare_progress(verified(60, 30), verified(2, 1), desc), Ordering::Equal);
        }
    }

    #[test]
    fn search_ties_follow_natural_paths_and_a_paint_without_updates_does_not_read_progress() {
        let tree = Manifest::new(["Season 10/part2.avi", "Season 2/part10.avi", "Season 2/part2.avi"]);
        let source = tree.search(0, "part");
        let mut order = FileOrder::default();
        let unused = |_| -> Totals { panic!("unnecessary progress lookup") };
        order.prepare(&source, true, &tree, &unused);
        assert_eq!(order.rows(&source, true), [File(2), File(0), File(1)]);
        order.toggle(SortColumn::Name);
        order.prepare(&source, true, &tree, &unused);
        assert_eq!(order.rows(&source, true), [File(1), File(2), File(0)]);

        order.toggle(SortColumn::Download);
        let values = std::cell::Cell::new([2, 1, 2]);
        let totals = |entry| {
            let File(i) = entry else { panic!() };
            Totals { wanted: 1, wanted_size: 4, done: values.get()[i], ..Default::default() }
        };
        assert!(order.prepare(&source, true, &tree, &totals));
        assert_eq!(order.rows(&source, true), [File(2), File(0), File(1)]);
        assert!(!order.prepare(&source, true, &tree, &unused));
        values.set([3, 2, 4]); // More data, same visible order.
        order.progress_snapshot();
        assert!(!order.prepare(&source, true, &tree, &totals));
        values.set([3, 4, 4]);
        order.progress_snapshot();
        assert!(order.prepare(&source, true, &tree, &totals));
        assert_eq!(order.rows(&source, true), [File(2), File(1), File(0)]);
    }
}
