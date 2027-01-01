use super::*;
use egui::{Event, Modifiers};

#[derive(Clone, Copy)]
enum Direction {
    Undo,
    Redo,
}

impl TrackerEditor {
    fn replay(&mut self, direction: Direction) -> bool {
        self.draft.set_selection(self.selected);
        let changed = match direction {
            Direction::Undo => self.draft.undo(),
            Direction::Redo => self.draft.redo(),
        };
        if changed {
            // Keep the live search. Never reinterpret a filtered position
            // as an index into a different revision of the list.
            self.selected = self.draft.selection();
            self.reveal = self.selected.is_some();
            self.focus_row = self.reveal;
        }
        changed
    }

    fn list_shortcuts(&mut self, ui: &Ui, search: egui::Id) {
        if !ui.is_enabled() || !ui.is_visible() || ui.is_sizing_pass()
            || egui::Popup::is_any_open(ui.ctx())
        {
            return;
        }
        let focused = ui.memory(|m| m.focused());
        if focused.is_some_and(|id| {
            id == search || egui::TextEdit::load_state(ui.ctx(), id).is_some()
        }) {
            return;
        }
        let mut actions = Vec::new();
        ui.input_mut(|input| {
            input.events.retain(|event| {
                if matches!(event, Event::Key {
                    key: Key::Space | Key::Enter | Key::Delete, pressed: true, repeat: true, ..
                }) {
                    return false;
                }
                let Event::Key { key: key @ (Key::Z | Key::Y), pressed: true, repeat, modifiers, .. } = event
                else { return true };
                let expected = if modifiers.shift {
                    Modifiers::COMMAND | Modifiers::SHIFT
                } else {
                    Modifiers::COMMAND
                };
                if !modifiers.matches_logically(expected) || *key == Key::Y && modifiers.shift {
                    return true;
                }
                if !repeat {
                    actions.push(if *key == Key::Y || modifiers.shift {
                        Direction::Redo
                    } else {
                        Direction::Undo
                    });
                }
                false
            });
        });
        for action in actions {
            self.replay(action);
        }
    }

    /// The search, both history buttons and the full-text command keep the
    /// same slots throughout an edit, even for an empty list.
    pub(super) fn list_header(&mut self, ui: &mut Ui, opening: bool) -> bool {
        let search = ui.make_persistent_id("buscar-tracker-en-editor");
        // A different transfer can reuse the attached window while this
        // editor is detached in full-text mode. Restore only our own state.
        self.search_history.0.clone().store(ui.ctx(), search);
        if !opening {
            self.list_shortcuts(ui, search);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let label = tr("Texto completo…");
            let full_width = tool_width(ui, label);
            let remaining = ui.available_width() - 2. * CONTROL_HEIGHT - 3. * ui.spacing().item_spacing.x;
            let caption = remaining >= full_width + 150.;
            let width = remaining - if caption { full_width } else { CONTROL_HEIGHT };
            let field = search_field(ui, search, &mut self.search, width, tr("Buscar un tracker"));
            if let Some(state) = egui::TextEdit::load_state(ui.ctx(), search) {
                self.search_history.0 = state;
            }
            if (opening && self.selected.is_none())
                || ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
            {
                field.request_focus();
            }
            for (action, icon, name, key, enabled) in [
                (Direction::Undo, Icon::Undo, tr("Deshacer cambio de trackers"), "Ctrl+Z", self.draft.can_undo()),
                (Direction::Redo, Icon::Redo, tr("Rehacer cambio de trackers"), "Ctrl+Y", self.draft.can_redo()),
            ] {
                let button = ui.push_id((name, self.draft.revision()), |ui| {
                    command(ui, icon, name, false, enabled)
                }).inner.on_hover_text(key);
                ui.ctx().accesskit_node_builder(button.id, |n| n.set_keyboard_shortcut(key));
                if enabled && button.clicked() && self.replay(action) {
                    // The restored row receives focus below. Enter must not
                    // also open its private URL or Delete remove it again.
                    ui.input_mut(|i| i.events.retain(|event| !matches!(event, Event::Key {
                        key: Key::Space | Key::Enter | Key::Delete, pressed: true, ..
                    })));
                    ui.ctx().request_discard("refresh tracker history and selection");
                }
            }
            command(ui, Icon::Document, label, caption, true).clicked()
        }).inner
    }
}
