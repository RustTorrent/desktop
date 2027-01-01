use super::*;
use range::CheckAnchor;

#[derive(Clone, Copy, PartialEq)]
struct Target {
    row: usize,
    include: bool,
}

#[derive(Default)]
pub(super) struct Targets {
    hover: Option<Target>,
    focus: Option<Target>,
    first: Option<egui::Pos2>,
}

impl Targets {
    pub(super) fn observe(&mut self, row: usize, check: &egui::Response, include: bool) {
        self.first.get_or_insert(check.rect.min);
        let target = Target { row, include };
        if check.hovered() {
            self.hover = Some(target);
        }
        if check.has_focus() {
            self.focus = Some(target);
        }
    }
}

struct Estimate {
    anchor: CheckAnchor,
    revision: u64,
    target: Target,
    rows: std::ops::Range<usize>,
    count: usize,
    size: u64,
}

#[derive(Default)]
pub(super) struct Feedback {
    estimate: Option<Estimate>,
    active: bool,
    keyboard: bool,
    committed: bool,
}

impl Feedback {
    pub(super) fn begin(&mut self, ui: &Ui) {
        self.active = false;
        let (shift, moved) = ui.input(|i| (i.modifiers.shift, i.pointer.delta() != egui::Vec2::ZERO));
        if moved {
            self.keyboard = false;
        }
        if !shift || moved {
            self.committed = false;
        }
    }

    pub(super) fn commit(&mut self, extend: bool) {
        self.invalidate();
        // In a review, the next checkbox can slide under the pointer.
        // Keep the confirmed total until the next deliberate gesture.
        self.committed = extend;
    }

    pub(super) fn invalidate(&mut self) {
        self.estimate = None;
        self.active = false;
    }

    pub(super) fn show(&self, ui: &mut Ui) -> bool {
        let Some(change) = self.estimate.as_ref().filter(|_| self.active) else { return false };
        let message = match (change.target.include, change.count) {
            (true, 1) => tf("Incluir 1 archivo · {0}", &[&bytes(change.size)]),
            (false, 1) => tf("Omitir 1 archivo · {0}", &[&bytes(change.size)]),
            (true, _) => tf("Incluir {0} archivos · {1}", &[&change.count, &bytes(change.size)]),
            (false, _) => tf("Omitir {0} archivos · {1}", &[&change.count, &bytes(change.size)]),
        };
        let label = RichText::new(&message).size(12.).strong().color(Palette::of(ui).oxide);
        let response = ui.add(egui::Label::new(label).truncate());
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
        });
        true
    }
}

impl Selection {
    fn delta(&self, entry: Entry, include: bool) -> (usize, u64) {
        match entry {
            Entry::File(pos) => {
                let file = &self.files[pos];
                if self.wanted.contains(&file.index) == include { (0, 0) } else { (1, file.bytes) }
            }
            Entry::Folder(id) => {
                let totals = self.folders[id];
                if include {
                    (self.tree.files(entry).len() - totals.checked, totals.bytes - totals.selected_bytes)
                } else {
                    (totals.checked, totals.selected_bytes)
                }
            }
        }
    }

    fn estimate(&self, target: Target) -> Option<Estimate> {
        let anchor = self.check_anchor?;
        let origin = self.range_origin(target.row)?;
        let first = origin.min(target.row);
        let last = origin.max(target.row);
        let mut next = first;
        let mut count = 0;
        let mut size = 0;
        while next <= last {
            let (changed, bytes) = self.delta(self.visible[next].0, target.include);
            count += changed;
            size += bytes;
            next = self.after_entry(next);
        }
        Some(Estimate {
            anchor, revision: self.wanted_revision, target, rows: first..next, count, size,
        })
    }

    pub(super) fn preview_range(
        &mut self,
        ui: &Ui,
        targets: Targets,
        drawn: std::ops::Range<usize>,
        height: f32,
        navigated: bool,
    ) {
        if navigated {
            self.range_feedback.keyboard = true;
        }
        if self.check_anchor.is_none() || self.range_feedback.committed
            || !ui.input(|i| i.focused && i.modifiers.matches_exact(egui::Modifiers::SHIFT))
            || egui::Popup::is_any_open(ui.ctx())
        {
            return;
        }
        let target = if self.range_feedback.keyboard {
            targets.focus.or(targets.hover)
        } else {
            targets.hover.or(targets.focus)
        };
        let (Some(target), Some(first)) = (target, targets.first) else { return };
        // Only the endpoint, checked files or projection can change the
        // estimate. An idle frame touches just the virtualized rows.
        if !self.range_feedback.estimate.as_ref().is_some_and(|old| {
            old.target == target && Some(old.anchor) == self.check_anchor && old.revision == self.wanted_revision
        }) {
            self.range_feedback.estimate = self.estimate(target);
        }
        let Some(change) = self.range_feedback.estimate.as_ref() else { return };
        self.range_feedback.active = true;
        let color = Palette::of(ui).oxide;
        for (offset, row) in drawn.enumerate() {
            if change.rows.contains(&row) && self.delta(self.visible[row].0, target.include).0 > 0 {
                let top = first + vec2(4., offset as f32 * height + 5.);
                ui.painter().rect_filled(Rect::from_min_size(top, vec2(2., height - 10.)), 1., color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_matches_the_committed_delta_in_both_directions() {
        // Non-contiguous IDs, mixed folders and empty files. The last
        // included folder can extend beyond the last row of the gesture.
        let files: Vec<_> = [("A.mkv", 1), ("B/01.mkv", 0), ("B/02.mkv", 4),
            ("B/Other/C.mkv", 8), ("C.mkv", 16), ("D.txt", 32)]
            .into_iter().enumerate().map(|(n, (path, bytes))| PreviewFile {
                index: 2 * n + 1, path: path.to_owned(), bytes,
            }).collect();
        for filter in [ReviewFilter::All, ReviewFilter::Included, ReviewFilter::Skipped] {
            for search in ["", "*.mkv"] {
                let picker = || {
                    let mut s = Selection::new(files.clone(), BTreeSet::from([1, 5, 9, 11]));
                    s.query = search.to_owned();
                    s.expanded.extend(1..s.tree.folder_count());
                    s.review_filter = filter;
                    s.rebuild();
                    s.sort_by(Column::Size);
                    s
                };
                for anchor in 0..picker().visible.len() {
                    for row in 0..picker().visible.len() {
                        let mut s = picker();
                        let include = s.delta(s.visible[anchor].0, true).0 != 0;
                        s.apply_row_check(anchor, include, false);
                        if row >= s.visible.len() { continue }
                        let include = s.delta(s.visible[row].0, true).0 != 0;
                        let before = (s.wanted.clone(), s.selected_bytes, s.wanted_revision);
                        let estimate = s.estimate(Target { row, include }).unwrap();
                        assert_eq!((s.wanted.clone(), s.selected_bytes, s.wanted_revision), before);
                        s.apply_row_check(row, include, true);
                        assert_eq!(estimate.count, before.0.symmetric_difference(&s.wanted).count());
                        assert_eq!(estimate.size, before.1.abs_diff(s.selected_bytes));
                    }
                }
            }
        }
    }
}
