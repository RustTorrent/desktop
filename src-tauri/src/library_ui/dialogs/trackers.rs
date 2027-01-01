use super::*;
use crate::library_ui::inspector::glyph_button;

mod history;

fn command(ui: &mut Ui, icon: Icon, label: &str, caption: bool, enabled: bool) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        if caption {
            tool(ui, icon, label, false, enabled)
        } else {
            glyph_button(ui, icon, label, enabled)
        }
    }).inner
}
use super::line_editor::line_selection;
use crate::trackers::editor::{DraftEdit as Edit, DraftIssue, TrackerDraft};
use egui::text::{CCursor, CCursorRange};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod validation_tests;

enum Review {
    Unchecked,
    Edited,
    Valid,
    AlreadyPresent,
    Errors { issues: Vec<DraftIssue>, current: usize },
}

// TextEditState clones share the undo stack. Keep one handle with the
// owner so closing a window also releases the text retained by egui.
#[derive(Default)]
struct TextHistory(egui::text_edit::TextEditState);

impl Drop for TextHistory {
    fn drop(&mut self) {
        self.0.clear_undoer();
    }
}

struct Form {
    edit: Edit,
    text: String,
    field: Option<egui::Id>,
    history: TextHistory,
    review: Review,
}

impl Form {
    fn cleanup_review(&self, draft: &TrackerDraft) -> Review {
        if self.edit == Edit::Add && self.text.trim().is_empty() {
            Review::AlreadyPresent
        } else {
            match draft.check(self.edit, &self.text) {
                Ok(()) => Review::Valid,
                Err(error) => Review::Errors { issues: error.issues, current: 0 },
            }
        }
    }

    fn remove_duplicates(&mut self, draft: &TrackerDraft, ctx: &Context, field: egui::Id) {
        let Some(cleaned) = draft.without_duplicates(self.edit, &self.text) else { return };
        let mut state = egui::TextEdit::load_state(ctx, field).unwrap_or_default();
        let before = std::mem::replace(&mut self.text, cleaned);
        self.review = self.cleanup_review(draft);
        let cursor = self.issue().and_then(|issue| line_selection(&self.text, issue.line?))
            .unwrap_or_else(|| CCursorRange::one(CCursor::new(0)));
        let mut undoer = state.undoer();
        undoer.add_undo(&(state.cursor.char_range().unwrap_or_default(), before));
        // A correction typed immediately after cleanup must undo independently.
        undoer.add_undo(&(cursor, self.text.clone()));
        state.set_undoer(undoer);
        state.cursor.set_char_range(Some(cursor));
        state.store(ctx, field);
    }

    fn issue(&self) -> Option<&DraftIssue> {
        match &self.review {
            Review::Errors { issues, current } => issues.get(*current),
            _ => None,
        }
    }

    fn review_from_cursor(&mut self, draft: &TrackerDraft, forward: bool, cursor: usize) {
        match &mut self.review {
            Review::Edited => {
                self.review = match draft.check(self.edit, &self.text) {
                    Ok(()) => Review::Valid,
                    Err(error) => {
                        let line = self.text.chars().take(cursor).filter(|&c| c == '\n').count() + 1;
                        let issues = error.issues;
                        let current = if forward {
                            issues.iter().position(|i| i.line.is_some_and(|n| n >= line)).unwrap_or(0)
                        } else {
                            issues.iter().rposition(|i| i.line.is_some_and(|n| n <= line)).unwrap_or(issues.len() - 1)
                        };
                        Review::Errors { issues, current }
                    }
                };
            }
            Review::Errors { current, issues } => {
                *current = if forward { (*current + 1).min(issues.len() - 1) } else { current.saturating_sub(1) };
            }
            _ => {}
        }
    }
}

pub(in crate::library_ui) struct TrackerEditor {
    draft: TrackerDraft,
    private: bool,
    selected: Option<usize>,
    search: String,
    search_history: TextHistory,
    form: Option<Form>,
    form_id: u64,
    retired_field: Option<egui::Id>,
    list_rows: usize,
    focus_field: bool,
    reveal: bool,
    focus_row: bool,
}

impl TrackerEditor {
    pub(in crate::library_ui) fn new(trackers: &TrackerList, index: Option<usize>) -> Self {
        let draft = TrackerDraft::new(&trackers.urls);
        let selected = index
            .and_then(|i| draft.entries().get(i))
            .map(|entry| entry.id);
        Self {
            draft,
            private: trackers.private,
            selected,
            search: String::new(),
            search_history: TextHistory::default(),
            form: None,
            form_id: 0,
            retired_field: None,
            list_rows: trackers.urls.len().clamp(1, 7),
            focus_field: false,
            reveal: selected.is_some(),
            focus_row: selected.is_some(),
        }
    }

    pub(in crate::library_ui) fn begin_add(&mut self) {
        self.begin(Edit::Add);
    }

    pub(super) fn initial_height(&self) -> f32 {
        if self.form.is_some() {
            350.
        } else {
            200. + 34. * self.list_rows as f32
        }
    }

    fn begin(&mut self, edit: Edit) {
        let text = match edit {
            Edit::Add => String::new(),
            Edit::One(id) => {
                let Some(url) = self.draft.url(id) else {
                    return;
                };
                url.to_owned()
            }
            Edit::All => self.draft.text(),
        };
        self.form = Some(Form {
            edit,
            text,
            field: None,
            history: TextHistory::default(),
            review: Review::Unchecked,
        });
        // A deferred cleanup in a detached editor must never retire the
        // field of another transfer which has reused the attached window.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_FORM: AtomicU64 = AtomicU64::new(1);
        self.form_id = NEXT_FORM.fetch_add(1, Ordering::Relaxed);
        self.focus_field = true;
    }

    pub(super) fn reveal_from(&mut self, incoming: &Self) {
        if self.form.is_some() {
            return;
        }
        if incoming
            .form
            .as_ref()
            .is_some_and(|form| form.edit == Edit::Add)
        {
            self.begin_add();
            return;
        }
        let Some(id) = incoming.selected else { return };
        let Some(url) = incoming.draft.url(id) else {
            return;
        };
        let matching_id =
            if self.draft.original() == incoming.draft.original() && self.draft.url(id).is_some() {
                Some(id)
            } else {
                self.draft.id_for_url(url)
            };
        if let Some(entry) = self
            .draft
            .entries()
            .iter()
            .find(|entry| Some(entry.id) == matching_id)
        {
            if !entry.matches(&self.search) {
                self.search.clear();
            }
            self.selected = Some(entry.id);
            self.reveal = true;
            self.focus_row = true;
        }
    }

    fn apply(&mut self) -> bool {
        let Some(form) = &mut self.form else { return true };
        if matches!(form.review, Review::AlreadyPresent) { return false; }
        self.draft.set_selection(self.selected);
        let previous_count = self.draft.entries().len();
        let result = match form.edit {
            Edit::Add => self.draft.add(&form.text),
            Edit::One(id) => self.draft.edit(id, &form.text),
            Edit::All => self.draft.replace_text(&form.text),
        };
        if let Err(error) = result {
            form.review = Review::Errors { issues: error.issues, current: 0 };
            self.focus_field = true;
            return false;
        }
        if form.edit == Edit::Add {
            self.selected = self
                .draft
                .entries()
                .get(previous_count)
                .map(|entry| entry.id);
        } else if self.selected.is_some_and(|id| self.draft.url(id).is_none()) {
            self.selected = None;
        }
        if self
            .draft
            .entries()
            .iter()
            .any(|entry| Some(entry.id) == self.selected && !entry.matches(&self.search))
        {
            self.search.clear();
        }
        self.retired_field = form.field;
        self.form = None;
        self.reveal = self.selected.is_some();
        self.focus_row = self.reveal;
        true
    }

    pub(super) fn save(&mut self) -> Option<(Vec<String>, Vec<String>)> {
        self.apply()
            .then(|| (self.draft.original().to_vec(), self.draft.lines()))
    }

    pub(super) fn escape(&mut self) -> bool {
        if let Some(form) = self.form.take() {
            self.retired_field = form.field;
            self.reveal = self.selected.is_some();
            self.focus_row = self.reveal;
            true
        } else if !self.search.is_empty() {
            self.search.clear();
            true
        } else {
            false
        }
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, opening: bool, height: f32) -> bool {
        if let Some(old) = self.retired_field.take() {
            ui.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(old));
        }
        if self.form.is_some() {
            self.edit_form(ui, opening, height);
        } else {
            // An attached dialog is centred on its content. Reserve the largest
            // list shown this session so a removal, filter or undo cannot move
            // the next action under the pointer. Long lists still scroll.
            let top = ui.next_widget_position().y;
            self.list_rows = self.list_rows.max(self.draft.entries().len().min(7));
            self.list(ui, opening, height);
            let rows = self.list_rows as f32 * (28. + ui.spacing().item_spacing.y);
            let room = (94. + rows).min(height) - (ui.next_widget_position().y - top);
            if room > 0. { ui.add_space(room); }
        }
        self.form.as_ref().map_or_else(|| self.draft.changed(), |form| !matches!(form.review, Review::AlreadyPresent))
    }

    fn edit_form(&mut self, ui: &mut Ui, opening: bool, height: f32) {
        let top = ui.next_widget_position().y;
        let form = self.form.as_mut().unwrap();
        let label = match form.edit {
            Edit::Add => tr("Direcciones de trackers"),
            Edit::One(_) => tr("Dirección del tracker"),
            Edit::All => tr("Lista completa de trackers"),
        };
        let single = matches!(form.edit, Edit::One(_));
        let mut direction = None;
        ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            ui.strong(label);
            match &form.review {
                Review::Edited => {
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("Revisar cambios")).on_hover_text("F8").clicked() {
                            direction = Some(true);
                        }
                    });
                }
                Review::Errors { issues, current } if issues.len() > 1 => {
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    for (forward, arrow, caption, modifiers) in [
                        (true, "↓", tr("Error siguiente"), egui::Modifiers::NONE),
                        (false, "↑", tr("Error anterior"), egui::Modifiers::SHIFT),
                    ] {
                        let enabled = if forward { current + 1 < issues.len() } else { *current > 0 };
                        let button = ui.add_enabled(
                            enabled,
                            egui::Button::new(arrow).min_size(vec2(CONTROL_HEIGHT, CONTROL_HEIGHT)),
                        );
                        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(caption));
                        let shortcut = egui::KeyboardShortcut::new(modifiers, Key::F8);
                        let hint = format!("{caption} ({})", ui.ctx().format_shortcut(&shortcut));
                        if button.on_hover_text(hint).clicked() {
                            direction = Some(forward);
                        }
                    }
                    ui.weak(tf("Error {0} de {1}", &[&(current + 1), &issues.len()]));
                });
                }
                _ => {}
            }
        });
        let issue = form.issue();
        let line = issue.and_then(|issue| issue.line);
        let message = issue.map(|issue| crate::i18n::message(&issue.message));
        let mut clean = false;
        if let Some(message) = &message {
            let can_clean = !single && matches!(&form.review, Review::Errors { issues, .. } if issues.iter().any(|issue| issue.duplicate));
            let color = Palette::of(ui).oxide;
            let notice = if can_clean {
                let caption = tr("Quitar repetidos");
                let help = tr("Quita las líneas marcadas como repetidas. Puedes deshacer el cambio.");
                let width = ui.painter().layout_no_wrap(caption.into(), egui::TextStyle::Button.resolve(ui.style()), color).size().x.ceil()
                    + 2. * ui.spacing().button_padding.x;
                ui.horizontal(|ui| {
                    let remaining = (ui.available_width() - width - ui.spacing().item_spacing.x).max(1.);
                    let label = ui.allocate_ui_with_layout(vec2(remaining, 0.), Layout::top_down(egui::Align::Min), |ui| {
                        ui.colored_label(color, message)
                    }).inner;
                    let button = ui.add_sized(vec2(width, CONTROL_HEIGHT), egui::Button::new(caption));
                    ui.ctx().accesskit_node_builder(button.id, |node| node.set_description(help));
                    clean = button.on_hover_text(help).clicked();
                    label
                }).inner
            } else {
                ui.colored_label(color, message)
            };
            ui.ctx().accesskit_node_builder(notice.id, |node| node.set_live(egui::accesskit::Live::Polite));
        } else if matches!(form.review, Review::Valid | Review::AlreadyPresent) {
            let note = if matches!(form.review, Review::AlreadyPresent) { "Todos estos trackers ya están en la transferencia." } else { "Lista válida" };
            let notice = ui.weak(tr(note));
            ui.ctx().accesskit_node_builder(notice.id, |node| node.set_live(egui::accesskit::Live::Polite));
        } else if !single {
            ui.weak(tr("Una dirección HTTP, HTTPS o UDP por línea"));
        }
        let id = ui.make_persistent_id(("direccion-tracker", self.form_id));
        if form.field != Some(id) {
            // Docking changes the widget ID. Move only this form's history; a
            // new form must never inherit URLs from someone else's editor.
            let state = form.field.replace(id).and_then(|old| {
                let state = egui::TextEdit::load_state(ui.ctx(), old);
                ui.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(old));
                state
            }).unwrap_or_else(|| form.history.0.clone());
            state.store(ui.ctx(), id);
            self.focus_field = true;
        }
        let focus = std::mem::take(&mut self.focus_field) || opening;
        let selection = if focus {
            ui.memory_mut(|memory| memory.request_focus(id));
            line.and_then(|number| line_selection(&form.text, number))
        } else {
            None
        };
        if let Some(range) = selection {
            line_editor::select(ui, id, range);
        }
        let redo = ui.memory(|memory| memory.has_focus(id)) && ui.input(|i| i.events.iter().any(|event| {
            matches!(event, egui::Event::Key { pressed: true, key, modifiers, .. }
                if (*key == Key::Y && modifiers.matches_logically(egui::Modifiers::COMMAND))
                || (*key == Key::Z && modifiers.matches_logically(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)))
        }));
        let redo_cleanup = if redo { self.draft.without_duplicates(form.edit, &form.text) } else { None };
        let field = if single {
            ui.add(
                egui::TextEdit::singleline(&mut form.text)
                    .id(id)
                    .min_size(vec2(0., CONTROL_HEIGHT))
                    .desired_width(f32::INFINITY),
            )
        } else {
            let used_height = ui.next_widget_position().y - top;
            let footer = CONTROL_HEIGHT + 2. * ui.spacing().item_spacing.y + 4.;
            let row = ui.text_style_height(&egui::TextStyle::Body);
            let (panel_height, inset) = line_editor::viewport(height - used_height - footer, row, (300. / row).floor());
            Frame::new()
                .fill(Palette::of(ui).field)
                .stroke(Stroke::new(1., Palette::of(ui).line))
                .corner_radius(4.)
                .inner_margin(inset)
                .show(ui, |ui| {
                    ui.visuals_mut().clip_rect_margin = 0.;
                    ScrollArea::vertical()
                        .id_salt(("direcciones", self.form_id))
                        .animated(false)
                        .max_height(panel_height)
                        .min_scrolled_height(panel_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let output = egui::TextEdit::multiline(&mut form.text)
                                .id(id)
                                .frame(false)
                                .margin(egui::Margin::symmetric(4, 0))
                                .desired_width(f32::INFINITY)
                                .min_size(vec2(0., panel_height))
                                .desired_rows(1)
                                .show(ui);
                            if let Some(range) = selection {
                                line_editor::reveal(ui, &output, range);
                            }
                            output.response
                        })
                        .inner
                })
                .inner
        };
        ui.ctx().accesskit_node_builder(field.id, |node| {
            node.set_label(label);
            if let Some(message) = message {
                node.set_description(message);
                node.set_invalid(egui::accesskit::Invalid::True);
            }
        });
        if field.changed() {
            let was_edited = matches!(form.review, Review::Edited);
            if redo_cleanup.as_ref() == Some(&form.text) {
                form.review = form.cleanup_review(&self.draft);
            } else {
                form.review = Review::Edited;
            }
            if !was_edited || !matches!(form.review, Review::Edited) {
                ui.ctx().request_discard("refresh tracker validation after editing");
                ui.ctx().request_repaint();
            }
        }
        if clean {
            form.remove_duplicates(&self.draft, ui.ctx(), id);
            self.focus_field = true;
            ui.ctx().request_discard("show the cleaned tracker text and its first issue");
            ui.ctx().request_repaint();
        } else if matches!(form.review, Review::Edited | Review::Errors { .. }) && ui.is_enabled() {
            ui.input_mut(|input| {
                if input.consume_key(egui::Modifiers::SHIFT, Key::F8) {
                    direction = Some(false);
                } else if input.consume_key(egui::Modifiers::NONE, Key::F8) {
                    direction = Some(true);
                }
            });
            if let Some(forward) = direction {
                let cursor = egui::TextEdit::load_state(ui.ctx(), id)
                    .and_then(|state| state.cursor.char_range())
                    .map_or(0, |range| range.primary.index);
                form.review_from_cursor(&self.draft, forward, cursor);
                self.focus_field = true;
                ui.ctx().request_repaint();
            }
        }
        let mut apply = single && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let can_apply = !matches!(form.review, Review::AlreadyPresent);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            apply |= ui.add_enabled(can_apply, egui::Button::new(tr("Aplicar a la lista"))).clicked();
            if ui.button(tr("Volver a la lista")).clicked() {
                self.escape();
            }
        });
        if apply {
            self.apply();
        }
    }

    fn list(&mut self, ui: &mut Ui, opening: bool, height: f32) {
        let top = ui.next_widget_position().y;
        if self.list_header(ui, opening) {
            self.begin(Edit::All);
            return;
        }

        let filter = self.search.trim().to_lowercase();
        let visible: Vec<_> = self
            .draft
            .entries()
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.matches_normalized(&filter))
            .map(|(i, entry)| (i, entry.id))
            .collect();
        let position = self
            .selected
            .and_then(|id| visible.iter().position(|(_, current)| *current == id));
        if position.is_none() {
            self.selected = None;
        }
        let mut edit = None;
        let mut remove = false;
        let mut key_position = None;
        let mut movement = None;
        let mut promote = false;
        let revision = self.draft.revision();
        ui.push_id(("tracker-commands", revision, self.selected, &filter), |ui| ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            // Budget one square for each command first. Restore whole
            // captions by priority, independently of the selected row.
            let count = if self.private { 6. } else { 5. };
            let mut room = ui.available_width() - count * CONTROL_HEIGHT
                - (count - 1.) * ui.spacing().item_spacing.x;
            let mut caption = |label| {
                let extra = tool_width(ui, label) - CONTROL_HEIGHT;
                if room < extra { return false; }
                room -= extra;
                true
            };
            let add = tr("Añadir trackers");
            let change = tr("Editar dirección");
            let delete = tr("Quitar");
            let primary = tr("Usar como principal");
            let show_add = caption(add);
            let show_primary = self.private && caption(primary);
            let show_edit = caption(change);
            let show_remove = caption(delete);
            if command(ui, Icon::Plus, add, show_add, true).clicked() {
                edit = Some(Edit::Add);
            }
            if command(ui, Icon::Edit, change, show_edit, position.is_some()).clicked() {
                edit = self.selected.map(Edit::One);
            }
            remove = command(ui, Icon::Remove, delete, show_remove, position.is_some()).clicked();
            for (up, icon, label, enabled) in [
                (true, Icon::Up, tr("Subir un puesto"), position.is_some_and(|p| p > 0)),
                (false, Icon::Down, tr("Bajar un puesto"), position.is_some_and(|p| p + 1 < visible.len())),
            ] {
                if command(ui, icon, label, false, enabled).clicked() {
                    movement = Some(up);
                }
            }
            if self.private {
                let available = position.is_some_and(|pos| visible[pos].0 != 0);
                promote = command(ui, Icon::Primary, primary, show_primary, available).clicked();
            }
        }));
        if let Some(edit) = edit {
            self.begin(edit);
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if self.search.is_empty() {
                ui.weak(tf("{0} trackers", &[&visible.len()]));
            } else {
                ui.weak(tf(
                    "{0} de {1} trackers",
                    &[&visible.len(), &self.draft.entries().len()],
                ));
            }
            if self.private {
                ui.weak(tr("Torrent privado · se consulta el primer tracker"));
            }
        });
        if visible.is_empty() {
            ui.label(if self.search.is_empty() {
                tr("No hay trackers")
            } else {
                tr("Ningún tracker coincide")
            });
            return;
        }
        let row_height = 28.;
        let list_height = (height - (ui.next_widget_position().y - top) - 5.).max(row_height);
        let mut scroll = ScrollArea::vertical()
            .id_salt("lista-de-trackers-editables")
            .min_scrolled_height(row_height)
            .max_height(list_height)
            .auto_shrink([false, true]);
        if std::mem::take(&mut self.reveal)
            && let Some(position) = position
        {
            let step = row_height + ui.spacing().item_spacing.y;
            scroll = scroll.vertical_scroll_offset(
                (position as f32 * step - (list_height - step) * 0.5).max(0.),
            );
        }
        let focus_row = std::mem::take(&mut self.focus_row);
        let mut next = None;
        let colors = Palette::of(ui);
        let total = self.draft.entries().len();
        scroll.show_rows(ui, row_height, visible.len(), |ui, range| {
            for pos in range {
                let (index, id) = visible[pos];
                let entry = &self.draft.entries()[index];
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), row_height));
                let row = ui.interact(
                    rect,
                    ui.make_persistent_id(("tracker-editable", id)),
                    Sense::click(),
                );
                let selected = self.selected == Some(id);
                if focus_row && selected {
                    row.request_focus();
                }
                let number = index + 1;
                let primary = self.private && index == 0;
                row.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        selected,
                        &entry.endpoint,
                    )
                });
                ui.ctx().accesskit_node_builder(row.id, |node| {
                    let mut description = tf("Puesto {0} de {1}", &[&number, &total]);
                    if primary {
                        description.push_str(&format!(" · {}", tr("Principal")));
                    }
                    node.set_description(description);
                });
                if selected || row.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        3.,
                        if selected {
                            colors.selected
                        } else {
                            colors.hover
                        },
                    );
                }
                if row.has_focus() {
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        3.,
                        Stroke::new(1., colors.oxide),
                        egui::StrokeKind::Inside,
                    );
                }
                let y = rect.center().y;
                ui.painter().text(
                    pos2(rect.left() + 5., y),
                    Align2::LEFT_CENTER,
                    number.to_string(),
                    FontId::proportional(12.),
                    colors.secondary,
                );
                let right = if primary {
                    ui.painter()
                        .text(
                            pos2(rect.right() - 5., y),
                            Align2::RIGHT_CENTER,
                            tr("Principal"),
                            FontId::proportional(12.),
                            colors.oxide,
                        )
                        .left()
                        - 7.
                } else {
                    rect.right() - 5.
                };
                let origin = Rect::from_min_max(
                    pos2(rect.left() + 39., rect.top()),
                    pos2(right, rect.bottom()),
                );
                cell(ui, origin, &entry.endpoint, colors.ink, 13., false);
                ui.painter()
                    .hline(rect.x_range(), rect.bottom(), Stroke::new(0.6, colors.line));
                if row.has_focus() && ui.is_enabled() {
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            row.id,
                            egui::EventFilter {
                                vertical_arrows: true,
                                ..Default::default()
                            },
                        )
                    });
                    ui.input_mut(|i| {
                        if i.consume_key(egui::Modifiers::ALT, Key::ArrowUp) {
                            key_position = Some(pos);
                            movement = Some(true);
                        } else if i.consume_key(egui::Modifiers::ALT, Key::ArrowDown) {
                            key_position = Some(pos);
                            movement = Some(false);
                        } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                            next = Some(pos.saturating_sub(1));
                        } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                            next = Some((pos + 1).min(visible.len() - 1));
                        } else if i.consume_key(egui::Modifiers::NONE, Key::Home) {
                            next = Some(0);
                        } else if i.consume_key(egui::Modifiers::NONE, Key::End) {
                            next = Some(visible.len() - 1);
                        } else if i.consume_key(egui::Modifiers::NONE, Key::Delete) {
                            remove = true;
                            key_position = Some(pos);
                        } else if i.consume_key(egui::Modifiers::NONE, Key::Enter) {
                            edit = Some(Edit::One(id));
                        }
                    });
                }
                if row.clicked() || row.gained_focus() {
                    self.selected = Some(id);
                }
                if row.clicked() {
                    row.request_focus();
                }
            }
        });
        if let Some(edit) = edit {
            self.begin(edit);
        } else if let Some(pos) = next {
            self.selected = Some(visible[pos].1);
            self.reveal = true;
            self.focus_row = true;
        } else if (remove || promote || movement.is_some()) && let Some(pos) = key_position.or(position) {
            let id = visible[pos].1;
            self.selected = Some(id);
            self.draft.set_selection(Some(id));
            if remove && self.draft.remove(id) {
                self.selected = visible
                    .get(pos + 1)
                    .or_else(|| pos.checked_sub(1).map(|p| &visible[p]))
                    .map(|(_, id)| *id);
                self.reveal = self.selected.is_some();
                self.focus_row = self.reveal && key_position.is_some();
            } else if promote {
                let first = self.draft.entries()[0].id;
                self.reveal = self.draft.move_before(id, first);
                self.focus_row = self.reveal;
            } else if let Some(up) = movement {
                let moved = if up {
                    pos.checked_sub(1)
                        .is_some_and(|p| self.draft.move_before(id, visible[p].1))
                } else {
                    visible
                        .get(pos + 1)
                        .is_some_and(|next| self.draft.move_after(id, next.1))
                };
                self.reveal = moved;
                self.focus_row = moved;
            }
        }
    }
}
