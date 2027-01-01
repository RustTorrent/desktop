use super::*;

#[derive(Clone, Copy)]
pub(in super::super) struct ListViewport {
    host: egui::ViewportId,
    // Express the offset in rows so it survives a change in row height.
    first_row: f32,
    height: f32,
    row_height: f32,
    focus: Option<Target>,
}

impl ListViewport {
    pub(in super::super) fn capture(
        host: egui::ViewportId,
        offset: f32,
        height: f32,
        row_height: f32,
        focus: Option<Target>,
    ) -> Self {
        let focus = focus.filter(|target| match target {
            Target::Row(i, _) => {
                let top = *i as f32 * row_height;
                top >= offset - 0.5 && top + row_height <= offset + height + 0.5
            }
            Target::Search | Target::Results(_) => false,
        });
        Self {
            host,
            first_row: offset / row_height,
            height,
            row_height,
            focus,
        }
    }

    // A menu or the Review button takes focus before the user opens the
    // other selections. Keep the last visible checkbox across that handoff.
    pub(in super::super) fn remember(
        self,
        rows: &[(Entry, usize)],
        previous: Option<ResultPosition>,
        search: bool,
    ) -> Option<ResultPosition> {
        let focused = self.focus.and_then(|t| t.row(rows)).or_else(|| {
            let old = previous?;
            let top = (old.row as f32 - self.first_row) * self.row_height;
            (old.focused && !search && top >= -0.5 && top + self.row_height <= self.height + 0.5
                && rows.get(old.row)?.0 == old.entry).then_some(old.row)
        });
        let row = focused.unwrap_or(self.first_row as usize);
        Some(ResultPosition {
            entry: rows.get(row)?.0,
            row,
            offset: row as f32 - self.first_row,
            focused: focused.is_some(),
        })
    }

    pub(in super::super) fn transfer(
        self,
        host: egui::ViewportId,
        height: f32,
        row_height: f32,
        rows: &[(Entry, usize)],
    ) -> Option<(f32, Option<usize>)> {
        let resized = (self.height - height).abs() > 0.5 || (self.row_height - row_height).abs() > 0.5;
        let row = self.focus.and_then(|target| target.row(rows));
        if host == self.host && (!resized || row.is_none()) {
            return None;
        }
        let mut offset = self.first_row * row_height;
        if let Some(i) = row {
            let top = i as f32 * row_height;
            offset = offset.min(top).max(top + row_height - height);
        }
        let end = (rows.len() as f32 * row_height - height).max(0.);
        Some((offset.clamp(0., end), row))
    }
}

// One manifest entry and its distance from the top, in fractional rows.
// Reordering or undoing a previous edit may change the entry's row number.
#[derive(Clone, Copy)]
pub(in super::super) struct ResultPosition {
    entry: Entry,
    row: usize,
    offset: f32,
    pub(in super::super) focused: bool,
}

impl ResultPosition {
    pub(in super::super) fn after_review(mut self, selection: &Selection) -> Self {
        let Entry::File(pos) = self.entry else { return self };
        if selection.visible.is_empty() || selection.matched_files[pos] {
            return self;
        }
        // Undo or redo removed the focused file. Its old index may be far
        // below the gap if a whole range left the current review together.
        if let Some(order) = &selection.search_order {
            let preceding = order.iter().take_while(|&&p| p != pos)
                .filter(|&&p| selection.matched_files[p]).count();
            self.row = preceding.min(selection.visible.len() - 1);
            self.entry = selection.visible[self.row].0;
        }
        self
    }

    pub(in super::super) fn restore(
        self,
        rows: &[(Entry, usize)],
        height: f32,
        row_height: f32,
    ) -> Option<(f32, Option<usize>)> {
        let last = rows.len().checked_sub(1)?;
        let row = if rows.get(self.row).is_some_and(|item| item.0 == self.entry) {
            self.row
        } else {
            rows.iter().position(|item| item.0 == self.entry).unwrap_or(self.row.min(last))
        };
        let top = row as f32 * row_height;
        let mut offset = top - self.offset * row_height;
        if self.focused {
            offset = offset.min(top).max(top + row_height - height);
        }
        let end = (rows.len() as f32 * row_height - height).max(0.);
        Some((offset.clamp(0., end), self.focused.then_some(row)))
    }
}
