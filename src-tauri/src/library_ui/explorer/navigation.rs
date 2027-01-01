use super::*;

/// File identities survive a live progress sort. The fractional offset keeps a
/// partially visible first row in place when the inspector changes density.
pub(super) struct ListView {
    selection: Rows,
    focus: Option<Entry>,
    top: Option<(Entry, f32)>,
    column: SortColumn,
    descending: bool,
}

pub(super) struct ResultVisit {
    query: String,
    origin_folder: usize,
    origin_view: Option<ListView>,
    results: ListView,
}

impl Explorer {
    fn take_view(&mut self) -> ListView {
        ListView {
            selection: std::mem::take(&mut self.selected),
            focus: self.focused_entry,
            top: self.top_row,
            column: self.order.column,
            descending: self.order.descending,
        }
    }

    fn restore_view(&mut self, view: ListView, detail: &Detail, focus_row: bool) {
        let Some(tree) = &self.tree else { return };
        let searching = !self.query.trim().is_empty();
        let source = if searching { &self.results } else { tree.children(self.folder) };
        self.order.column = view.column;
        self.order.descending = view.descending;
        self.order.invalidate();
        self.order.prepare(source, searching, tree, &|entry| Totals::for_entry(entry, detail, &self.totals));
        let entries = self.order.rows(source, searching);
        self.scroll_to = Some(view.top.and_then(|(top, fraction)| {
            entries.iter().position(|&entry| entry == top).map(|i| i as f32 + fraction)
        }).unwrap_or(0.));
        self.selected = view.selection;
        self.focused_entry = view.focus;
        self.focus_next = view.focus.filter(|_| focus_row);
    }

    pub(super) fn change_query(&mut self, was_searching: bool, detail: &Detail, focus_row: bool) {
        let searching = !self.query.trim().is_empty();
        if !was_searching && !searching { return; }
        if !was_searching {
            // This is a new search from the current folder, including after a visit.
            self.result_visit = None;
            self.folder_before_search = Some(self.take_view());
        }
        self.refresh_search();
        if !searching && let Some(folder) = self.folder_before_search.take() {
            self.restore_view(folder, detail, focus_row);
        }
    }

    pub(super) fn remember_results(&mut self, entry: Entry) {
        let mut results = self.take_view();
        results.focus = Some(entry);
        self.result_visit = Some(ResultVisit {
            query: std::mem::take(&mut self.query),
            origin_folder: self.folder,
            origin_view: self.folder_before_search.take(),
            results,
        });
    }

    pub(super) fn restore_results(&mut self, detail: &Detail) {
        let Some(visit) = self.result_visit.take() else { return };
        self.query = visit.query;
        self.folder = visit.origin_folder;
        self.folder_before_search = visit.origin_view;
        self.refresh_search();
        self.restore_view(visit.results, detail, true);
    }
}
