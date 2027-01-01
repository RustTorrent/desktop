use super::Search;
use eframe::egui::{Event, Id, ImeEvent, Key, Modifiers, Popup, Ui};

impl Search {
    pub(super) fn restore_keyboard_focus(&mut self, ui: &Ui) {
        let Some(id) = self.focus_after_layout.take() else { return };
        // egui resolves directional navigation again at the end of the layout
        // pass. A newly focused row cannot install its arrow lock until its
        // second pass. Keep the explicit destination across that transition.
        if ui.ctx().current_pass_index() == 0 && ui.input(|input| {
            input.pointer.any_pressed() || input.modifiers.any() || input.key_pressed(Key::Tab)
                || input.events.iter().any(|e| matches!(e, Event::AccessKitActionRequest(_)))
        }) {
            return;
        }
        if ui.memory(|m| m.focused() != Some(id) && m.allows_interaction(ui.layer_id())) {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }

    /// Let the input method use arrows and Enter to choose and commit a candidate.
    pub(super) fn editing_composition(&mut self, ui: &Ui) -> bool {
        if !ui.memory(|m| m.has_focus(Self::id())) {
            self.composing = false;
            return false;
        }
        let mut editing = self.composing;
        ui.input(|input| {
            for event in &input.events {
                match event {
                    Event::Ime(ImeEvent::Preedit(text)) => {
                        self.composing = !text.is_empty();
                        editing |= self.composing;
                    }
                    Event::Ime(ImeEvent::Commit(_) | ImeEvent::Disabled) => {
                        self.composing = false;
                        editing = true;
                    }
                    _ => {}
                }
            }
        });
        editing
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    pub(super) focus: Option<Id>,
    pub(super) reveal: Option<usize>,
    pub(super) play: Option<usize>,
}

fn row_key(event: &Event) -> Option<(Key, bool, Modifiers)> {
    match event {
        Event::Key {
            key: key @ (Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::Enter),
            pressed: true, repeat, modifiers, ..
        } => Some((*key, *repeat, *modifiers)),
        _ => None,
    }
}

pub(super) fn navigate(
    ui: &Ui, count: usize, file_id: impl Fn(usize) -> Id,
    has_field: bool, filtered: bool, editing_composition: bool,
) -> Navigation {
    let mut result = Navigation::default();
    if editing_composition || !ui.is_enabled() || Popup::is_any_open(ui.ctx())
        || !ui.input(|i| i.events.iter().any(|e| row_key(e).is_some())) {
        return result;
    }
    if !ui.memory(|m| m.allows_interaction(ui.layer_id())) {
        return result;
    }
    let Some(focus) = ui.memory(|m| m.focused()) else { return result };
    // Only look up the focused file on a navigation event. Its ID is the same
    // after filtering or an edit in the library, even when its row number changes.
    let mut cursor = if has_field && focus == Search::id() {
        None
    } else if let Some(row) = (0..count).find(|&r| file_id(r) == focus) {
        Some(row)
    } else {
        return result;
    };
    let last = count.checked_sub(1);
    let mut vertical = false;
    ui.input_mut(|input| input.events.retain(|event| {
        let Some((key, repeat, mods)) = row_key(event) else { return true };
        if !mods.matches_exact(Modifiers::NONE) {
            // egui activates a focused button on any Enter, including Alt+Enter.
            return cursor.is_none() || key != Key::Enter;
        }
        match (cursor, key) {
            (None, Key::ArrowDown) => cursor = last.map(|_| 0),
            (Some(0), Key::ArrowUp) if has_field => cursor = None,
            (Some(row), Key::ArrowUp) => cursor = Some(row.saturating_sub(1)),
            (Some(row), Key::ArrowDown) => cursor = last.map(|last| (row + 1).min(last)),
            (Some(_), Key::Home) => cursor = Some(0),
            (Some(_), Key::End) => cursor = last,
            (_, Key::Enter) => {
                if !repeat {
                    if cursor.is_none() && filtered && last.is_some() {
                        cursor = Some(0);
                    }
                    result.play = cursor;
                }
            }
            _ => return true, // Home, End and Left/Right still edit the query.
        }
        vertical |= matches!(key, Key::ArrowUp | Key::ArrowDown);
        false
    }));
    let target = cursor.map_or_else(Search::id, &file_id);
    if target != focus || vertical {
        ui.memory_mut(|m| m.request_focus(target));
        result.focus = Some(target);
        result.reveal = cursor;
        ui.ctx().request_discard("place keyboard focus on the playlist result");
        ui.ctx().request_repaint();
    }
    result
}
