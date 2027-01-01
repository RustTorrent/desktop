use super::*;
use crate::library_ui::inspector::glyph_button;
use egui::{Event, Modifiers};
use std::collections::VecDeque;

// One gesture can cover an entire season, or a single checkbox. Keep the
// immutable file positions, never a second manifest or a copy of its paths.
const MAX_EDITS: usize = 50;
const MAX_CHANGES: usize = 262_144;

enum Change {
    Check(usize),
    Priority(usize, FilePriority),
}

type Edit = Box<[Change]>;

#[derive(Default)]
pub(super) struct History {
    recording: Option<Vec<Change>>,
    undo: VecDeque<Edit>,
    redo: Vec<Edit>,
}

impl History {
    pub(super) fn record_check(&mut self, pos: usize) {
        if let Some(changes) = &mut self.recording {
            changes.push(Change::Check(pos));
        }
    }

    pub(super) fn record_priority(&mut self, pos: usize, previous: FilePriority) {
        if let Some(changes) = &mut self.recording {
            changes.push(Change::Priority(pos, previous));
        }
    }

    fn finish(&mut self) {
        let changes = self.recording.take().unwrap();
        if changes.is_empty() {
            return;
        }
        self.redo.clear();
        self.undo.push_back(changes.into_boxed_slice());
        // Always retain the last gesture in full, even for an unusually large torrent.
        let mut count: usize = self.undo.iter().map(|edit| edit.len()).sum();
        while self.undo.len() > MAX_EDITS || (count > MAX_CHANGES && self.undo.len() > 1) {
            count -= self.undo.pop_front().unwrap().len();
        }
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Undo,
    Redo,
}

impl Selection {
    // A Shift range may contain whole folders alongside individual rows.
    // Only the outermost gesture owns the history boundary.
    pub(super) fn record_edit<T>(&mut self, action: impl FnOnce(&mut Self) -> T) -> T {
        if self.history.recording.is_some() {
            return action(self);
        }
        self.history.recording = Some(Vec::new());
        let result = action(self);
        self.history.finish();
        result
    }

    fn replay(&mut self, direction: Direction) -> bool {
        let edit = match direction {
            Direction::Undo => self.history.undo.pop_back(),
            Direction::Redo => self.history.redo.pop(),
        };
        let Some(mut edit) = edit else { return false };

        // Use the normal mutation path to keep disk estimates, the playback
        // list and the delta submitted by a detached editor in sync. A large
        // batch can total shared ancestors once instead of once per descendant.
        let bulk = edit.len() > 64 && edit.len() >= self.files.len() / 4;
        let revision = self.wanted_revision;
        for change in edit.iter_mut().rev() {
            let (pos, choice) = match change {
                Change::Check(pos) => (*pos, Choice::Check(!self.wanted.contains(&self.files[*pos].index))),
                Change::Priority(pos, level) => {
                    let current = self.priorities.get(&self.files[*pos].index).copied().unwrap_or_default();
                    (*pos, Choice::Priority(std::mem::replace(level, current)))
                }
            };
            if bulk {
                self.edit_file(pos, choice);
            } else {
                self.edit_one(pos, choice);
            }
        }
        if bulk {
            self.folders.fill(FolderTotals::default());
            for pos in 0..self.files.len() {
                let totals = self.file_totals(pos);
                self.folders[self.tree.parent(Entry::File(pos))].add(totals);
            }
            for (child, parent) in self.tree.folders_bottom_up() {
                let totals = self.folders[child];
                self.folders[parent].add(totals);
            }
        }
        edit.reverse();
        match direction {
            Direction::Undo => self.history.redo.push(edit),
            Direction::Redo => self.history.undo.push_back(edit),
        }
        if revision != self.wanted_revision {
            self.check_anchor = None;
            if self.review_filter != ReviewFilter::All {
                self.rebuild();
            }
        }
        true
    }

    pub(super) fn history_shortcuts(&mut self, ui: &Ui) {
        let ctx = ui.ctx();
        if !ui.is_enabled() || !ui.is_visible() || ui.is_sizing_pass() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let focused = ctx.memory(|m| m.focused());
        if focused.is_some_and(|id| id == Self::search_id(ctx) || egui::TextEdit::load_state(ctx, id).is_some()) {
            return;
        }
        let mut commands = Vec::new();
        ui.input_mut(|input| {
            input.events.retain(|event| {
                // egui synthesizes a click on every key-down. In a review,
                // holding the key would also check the next surviving file.
                if matches!(event, Event::Key {
                    key: Key::Space | Key::Enter, pressed: true, repeat: true, ..
                }) {
                    return false;
                }
                let Event::Key { key: Key::Z | Key::Y, pressed: true, modifiers, .. } = event else { return true };
                if !modifiers.matches_logically(Modifiers::COMMAND | Modifiers::SHIFT)
                    && !modifiers.matches_logically(Modifiers::COMMAND)
                {
                    return true;
                }
                let y = matches!(event, Event::Key { key: Key::Y, .. });
                if y && modifiers.shift {
                    return true;
                }
                commands.push(if y || modifiers.shift { Direction::Redo } else { Direction::Undo });
                false
            });
        });
        if commands.is_empty() {
            return;
        }
        let cursor = self.review_cursor(focused);
        let revision = self.wanted_revision;
        for command in commands {
            self.replay(command);
        }
        if self.wanted_revision != revision && let Some(cursor) = cursor {
            self.navigation.resume(cursor.after_review(self));
        }
    }

    // Toolbars are laid out right to left. Both hit targets stay in place
    // when either stack becomes empty.
    pub(super) fn history_buttons(&mut self, ui: &mut Ui) {
        let redo = !self.history.redo.is_empty();
        let undo = !self.history.undo.is_empty();
        for (direction, icon, label, shortcut, enabled) in [
            (Direction::Redo, Icon::Redo, tr("Rehacer selección"), "Ctrl+Y", redo),
            (Direction::Undo, Icon::Undo, tr("Deshacer selección"), "Ctrl+Z", undo),
        ] {
            let button = glyph_button(ui, icon, label, enabled).on_hover_text(shortcut);
            ui.ctx().accesskit_node_builder(button.id, |node| {
                node.set_keyboard_shortcut(shortcut);
            });
            if enabled && button.clicked() && self.replay(direction) {
                ui.ctx().request_discard("refresh selection history and totals");
            }
        }
    }
}

#[cfg(test)]
mod tests;
