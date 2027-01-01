use super::*;

pub(super) struct SearchReturn {
    query: String,
    filter: ReviewFilter,
    order: FileOrder,
    expanded: HashSet<usize>,
    pub(super) position: usize,
    result_row: usize,
}

impl Selection {
    pub(super) fn has_search_return(&self) -> bool {
        self.search_return.is_some()
    }

    fn result_folder(&self) -> Option<&str> {
        let position = self.search_return.as_ref()?.position;
        let parent = self.tree.parent(Entry::File(position));
        Some(if parent == 0 { tr("Raíz del torrent") } else { self.tree.path(Entry::Folder(parent)) })
    }

    pub(super) fn location_toolbar(&mut self, ui: &mut Ui, find: bool) {
        let back = tool(ui, Icon::ChevronBack, tr("Volver a los resultados"), false, true)
            .on_hover_text(tr("Volver a los resultados (Alt+←)"));
        let shortcut = ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowLeft));
        if back.clicked() || shortcut {
            self.return_to_results();
            ui.ctx().request_discard("restore the file results and focused row");
            return;
        }
        ui.separator();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            self.selection_menu(ui);
            self.history_buttons(ui);
            let search = crate::library_ui::inspector::glyph_button(ui, Icon::Search, tr("Buscar en los archivos"), true);
            if find || search.clicked() {
                self.clear_search_return();
                let id = Self::search_id(ui.ctx());
                ui.memory_mut(|m| m.request_focus(id));
                ui.ctx().request_discard("focus a new search in the file picker");
                return;
            }
            if let Some(path) = self.result_folder() {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let color = Palette::of(ui).secondary;
                    let width = ui.available_width();
                    let visible = compact_path(Path::new(path), |candidate| {
                        ui.painter().layout_no_wrap(candidate.to_owned(), font.clone(), color).size().x <= width
                    }).replace(std::path::MAIN_SEPARATOR, "/");
                    let label = ui.add(egui::Label::new(RichText::new(visible).color(color)).truncate());
                    ui.ctx().accesskit_node_builder(label.id, |node| {
                        node.set_label(path);
                        node.set_value(path);
                        node.set_description(tr("Carpeta del resultado"));
                    });
                    label.on_hover_text(path);
                });
            }
        });
    }

    pub(super) fn clear_search_return(&mut self) {
        self.search_return = None;
        self.pending_reveal = None;
    }

    pub(super) fn show_in_folder(&mut self, position: usize) -> bool {
        if !self.flat_view() {
            return false;
        }
        let Some(result_row) = self.visible.iter().position(|&(entry, _)| entry == Entry::File(position)) else {
            return false;
        };
        self.search_return = Some(SearchReturn {
            query: std::mem::take(&mut self.query),
            filter: self.review_filter,
            order: self.order,
            expanded: std::mem::take(&mut self.expanded),
            position,
            result_row,
        });
        self.reveal_position(position);
        true
    }

    pub(super) fn reveal_position(&mut self, position: usize) {
        self.query.clear();
        self.review_filter = ReviewFilter::All;
        let mut parent = self.tree.parent(Entry::File(position));
        while parent != 0 {
            self.expanded.insert(parent);
            parent = self.tree.parent(Entry::Folder(parent));
        }
        self.check_anchor = None;
        self.navigation = Default::default();
        self.rebuild();
        self.pending_reveal = Some(position);
    }

    pub(super) fn return_to_results(&mut self) -> bool {
        let Some(saved) = self.search_return.take() else { return false };
        self.query = saved.query;
        self.review_filter = saved.filter;
        self.expanded = saved.expanded;
        if self.order != saved.order {
            self.order = saved.order;
            self.ordered_children.clear();
            self.search_order = None;
        }
        self.check_anchor = None;
        self.navigation = Default::default();
        self.rebuild();

        // An inclusion edit in the folder can remove this file from the saved filter.
        self.pending_reveal = if self.matched_files.get(saved.position) == Some(&true) {
            Some(saved.position)
        } else {
            self.visible.get(saved.result_row.min(self.visible.len().saturating_sub(1)))
                .and_then(|&(entry, _)| match entry {
                    Entry::File(pos) => Some(pos),
                    Entry::Folder(_) => None,
                })
        };
        if self.pending_reveal.is_none() {
            self.reset_scroll = true;
            self.navigation.focus_search();
        }
        true
    }
}

#[cfg(test)]
mod tests;
