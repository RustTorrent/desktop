use super::*;

pub(super) fn tracker_popup(ui: &mut Ui, row: &impl GridRow, index: usize, keyboard: bool) -> Option<RowAction> {
    let width = (ui.ctx().screen_rect().width() - 32.).clamp(165., 310.);
    ui.set_width(width);
    let detail = row.detail(TableView::Trackers);
    for (column, value) in &detail {
        if *column == Column::Tracker {
            ui.add(egui::Label::new(RichText::new(value).strong()).wrap());
        }
    }
    ui.add_space(3.);
    egui::Grid::new(("tracker-report", row.id())).num_columns(2)
        .spacing(vec2(14., 4.)).max_col_width((width - 18.) * 0.64).show(ui, |ui| {
            for (column, value) in detail {
                if column == Column::Tracker { continue; }
                ui.weak(column.label());
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            }
        });
    ui.separator();
    let retry = row.manual_retry();
    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
    ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
        if let Some(at) = retry {
            let button = ui.button(tr("Reintentar anuncio"));
            if keyboard { button.request_focus(); }
            if button.clicked() {
                ui.close();
                return Some(RowAction::RetryTracker(index, at));
            }
        }
        let edit = ui.button(tr("Gestionar este tracker…"));
        if keyboard && retry.is_none() { edit.request_focus(); }
        if edit.clicked() {
            ui.close();
            return Some(RowAction::EditTracker(index));
        }
        if ui.button(tr("Copiar servidor del tracker")).clicked() {
            ui.ctx().copy_text(row.address().to_owned());
            ui.close();
        }
        None
    }).inner
}

impl NetworkDetail {
    pub(super) fn filter_trackers(&mut self) {
        let errors_only = self.errors_only;
        self.tracker_sheet.rebuild_filtered(&self.trackers, |row| !errors_only || row.failed);
    }

    fn error_filter(&mut self, ui: &mut Ui, label: &str) {
        let hint = tr("Mostrar los trackers cuyo último anuncio falló.");
        let response = ui.add(egui::Button::new(label).selected(self.errors_only)
            .min_size(vec2(0., CONTROL_HEIGHT)));
        if response.clicked() {
            self.errors_only = !self.errors_only;
            self.filter_trackers();
        }
        ui.ctx().accesskit_node_builder(response.id, |node| {
            use egui::accesskit::Toggled;
            node.set_toggled(if self.errors_only { Toggled::True } else { Toggled::False });
            node.set_description(hint);
        });
        response.on_hover_text(hint);
    }

    fn tracker_search(&mut self, ui: &mut Ui, id: egui::Id, width: f32, find: &mut bool) {
        crate::library_ui::focus_search_if_requested(ui, find, id, &self.tracker_sheet.query);
        if search_field(ui, id, &mut self.tracker_sheet.query, width, tr("Buscar un tracker")).changed() {
            self.filter_trackers();
        }
    }

    fn tracker_toolbar(&mut self, ui: &mut Ui, private: bool, find: &mut bool) -> bool {
        let title = match self.trackers.len() {
            1 => tr("1 tracker").to_owned(),
            count => tf("{0} trackers", &[&count]),
        };
        let error_label = (self.tracker_errors > 0 || self.errors_only)
            .then(|| format!("{} ({})", tr("Con errores"), self.tracker_errors));
        let search = !self.trackers.is_empty() || !self.tracker_sheet.query.is_empty();
        let search_id = ui.make_persistent_id("tracker-address-search");
        let edit_label = tr("Editar trackers…");
        let note = tr("Torrent privado · se consulta el primer tracker");
        let text_width = |s: &str| {
            ui.painter().layout_no_wrap(s.into(), egui::TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color()).size().x
        };
        // Keep enough room to read and edit a server name. On smaller panes the
        // filter shares the second line with the search. The edit action stays put.
        let gap = ui.spacing().item_spacing.x;
        let button_space = 2. * ui.spacing().button_padding.x + gap;
        let min_row = text_width(&title) + 14. + gap
            + error_label.as_deref().map_or(0., |s| text_width(s) + button_space)
            + text_width(edit_label) + button_space + 158.;
        let width = ui.available_width();
        let two_lines = search && width < min_row;
        let inline_note = private && width > min_row + text_width(note) + gap + 40.;
        let edit = ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            let heading = ui.label(RichText::new(&title).text_style(egui::TextStyle::Button).strong());
            ui.ctx().accesskit_node_builder(heading.id, |node| {
                node.set_label(title.as_str());
                if private { node.set_description(note); }
            });
            if private {
                if inline_note { ui.weak(note); } else { heading.on_hover_text(note); }
            }
            if !two_lines && let Some(label) = &error_label {
                self.error_filter(ui, label);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let edit = ui.add(egui::Button::new(edit_label).min_size(vec2(0., CONTROL_HEIGHT))).clicked();
                if search && !two_lines {
                    self.tracker_search(ui, search_id, ui.available_width().min(195.), find);
                }
                edit
            }).inner
        }).inner;
        if two_lines {
            ui.horizontal(|ui| {
                if let Some(label) = &error_label {
                    self.error_filter(ui, label);
                }
                self.tracker_search(ui, search_id, ui.available_width(), find);
            });
        }
        edit
    }

    pub(in crate::library_ui::inspector) fn trackers(&mut self, ui: &mut Ui, detail: &Detail, find: &mut bool) -> Option<Action> {
        if !self.matches_transfer(detail) || self.loaded != Some(Tab::Trackers) {
            return None;
        }
        let edit = self.tracker_toolbar(ui, detail.trackers.private, find);
        let recovered = self.errors_only && self.tracker_errors == 0;
        let filtered = self.errors_only || !self.tracker_sheet.query.trim().is_empty();
        let empty = if self.trackers.is_empty() {
            tr("Sin trackers.")
        } else if recovered {
            tr("Ningún tracker tiene un error en su último anuncio.")
        } else {
            tr("Ningún resultado para esta búsqueda.")
        };
        let mut clear = false;
        let selected = self.tracker_sheet.show(ui, &self.trackers, TableView::Trackers, |ui| {
            let action = filtered.then(|| tr(if recovered { "Ver todos los trackers" } else { "Quitar filtros" }));
            clear = empty_filter_row(ui, empty, action);
        });
        if clear {
            self.errors_only = false;
            self.tracker_sheet.query.clear();
            self.filter_trackers();
            ui.ctx().request_repaint();
        }
        if edit { return Some(Action::EditTrackers(None)); }
        match selected? {
            RowAction::EditTracker(index) => Some(Action::EditTrackers(Some(index))),
            RowAction::RetryTracker(index, at) => {
                let url = detail.trackers.urls.get(index)?;
                Some(Action::RetryTracker(url.clone(), at))
            }
            RowAction::FollowPeer(_) => None,
        }
    }
}
