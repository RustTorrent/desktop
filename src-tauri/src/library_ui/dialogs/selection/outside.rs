use super::*;

mod preview;

impl Selection {
    // Only describe files excluded by the query itself. In Skipped the
    // status filter hides every selection, including paths matching the query.
    pub(super) fn outside_summary(&self) -> Option<(usize, u64)> {
        if !self.searching || !matches!(self.review_filter, ReviewFilter::All | ReviewFilter::Included) {
            return None;
        }
        let count = self.wanted.len() - self.matched_checked;
        (count != 0).then(|| (count, self.selected_bytes - self.matched_bytes))
    }

    pub(super) fn outside_rows(&self) -> &[usize] {
        self.outside_sample.get_or_init(|| {
            self.search_order.iter().flatten().copied().filter(|&pos| {
                !self.matched_files[pos] && self.wanted.contains(&self.files[pos].index)
            }).take(3).collect()
        })
    }

    pub(super) fn review_outside(&mut self) {
        if self.outside_summary().is_none() {
            return;
        }
        let included_only = self.review_filter == ReviewFilter::Included;
        if self.visible.is_empty() || self.reset_scroll {
            self.result_position = None;
        }
        self.check_anchor = None;
        self.set_review_filter(ReviewFilter::Outside { included_only });
        self.navigation.focus_search();
    }

    pub(super) fn leave_outside(&mut self) -> bool {
        let ReviewFilter::Outside { included_only } = self.review_filter else {
            return false;
        };
        self.check_anchor = None;
        self.set_review_filter(if included_only { ReviewFilter::Included } else { ReviewFilter::All });
        if let Some(position) = self.result_position.take().filter(|_| !self.visible.is_empty()) {
            self.reset_scroll = false;
            self.navigation.resume(position);
        } else {
            self.navigation.focus_search();
        }
        true
    }

    // Replace the editor with an explicit breadcrumb. A negative search
    // must never look like an ordinary query when applying a bulk change.
    pub(super) fn outside_toolbar(&mut self, ui: &mut Ui, find: bool) {
        let back = tool(ui, Icon::ChevronBack, tr("Volver a los resultados"), false, true)
            .on_hover_text(tr("Volver a los resultados (Alt+←)"));
        let back_key = ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::ALT, Key::ArrowLeft));
        if find || back.clicked() || back_key {
            if find && let Some(position) = &mut self.result_position {
                position.focused = false;
            }
            self.leave_outside();
            ui.ctx().request_discard("restore the search after reviewing other selections");
            return;
        }
        if ui.memory(|m| m.has_focus(Self::search_id(ui.ctx()))) {
            back.request_focus();
        }
        ui.separator();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            self.selection_menu(ui);
            self.history_buttons(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let label = tf("Fuera de «{0}»", &[&self.query.trim()]);
                let text = RichText::new(&label).color(Palette::of(ui).secondary);
                ui.add(egui::Label::new(text).truncate()).on_hover_text(label);
            });
        });
    }
}

#[cfg(test)]
mod tests;
