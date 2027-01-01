use super::*;
use egui::{Event, Modifiers};

mod viewport;
pub(super) use viewport::{ListViewport, ResultPosition};

#[derive(Clone, Copy)]
pub(super) enum Target {
    Search,
    Row(usize, Entry),
    Results(ResultPosition),
}

impl Target {
    pub(super) fn row(self, rows: &[(Entry, usize)]) -> Option<usize> {
        match self {
            Self::Row(i, entry) if rows.get(i).is_some_and(|row| row.0 == entry) => Some(i),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    target: Option<Target>,
    composing: bool,
    focused_check: Option<egui::Id>,
}

impl Navigation {
    pub(super) fn resume(&mut self, position: ResultPosition) {
        self.target = Some(Target::Results(position));
    }

    pub(super) fn focus_search(&mut self) {
        self.target = Some(Target::Search);
    }

    pub(super) fn take_target(&mut self, ui: &Ui) -> Option<Target> {
        if !ui.is_visible() || ui.is_sizing_pass() {
            return None;
        }
        self.focused_check = None;
        self.target.take().filter(|_| ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx()))
    }

    pub(super) fn from_search(&mut self, ui: &Ui, id: egui::Id) -> bool {
        if egui::Popup::is_any_open(ui.ctx()) {
            self.composing = false;
            return false;
        }
        down_from_search(ui, id, &mut self.composing)
    }

    fn focus(&mut self, ui: &Ui, target: Target) {
        // Resolve after egui has finished directional navigation for this pass.
        // The destination can be thousands of rows outside the current viewport.
        self.target = Some(target);
        ui.ctx().request_discard("reveal the file selection under keyboard focus");
        ui.ctx().request_repaint();
    }

    pub(super) fn row_key(&mut self, ui: &Ui, check: &egui::Response, tree: bool) -> Option<Key> {
        if !check.has_focus() || !check.enabled() || egui::Popup::is_any_open(ui.ctx()) {
            return None;
        }
        self.focused_check = Some(check.id);
        ui.memory_mut(|m| m.set_focus_lock_filter(check.id, egui::EventFilter {
            vertical_arrows: true,
            horizontal_arrows: true,
            ..Default::default()
        }));
        ui.input_mut(|input| {
            let key = input.events.iter().find_map(|event| {
                let Event::Key { key, modifiers, pressed: true, .. } = event else { return None };
                let navigation = matches!(key, Key::ArrowDown | Key::ArrowUp | Key::PageDown | Key::PageUp | Key::Home | Key::End | Key::ArrowRight)
                    || (tree && *key == Key::ArrowLeft);
                (modifiers.matches_exact(Modifiers::NONE) && navigation).then_some(*key)
            })?;
            input.consume_key(Modifiers::NONE, key).then_some(key)
        })
    }
}

pub(super) fn extends_check(ui: &Ui, check: &egui::Response) -> bool {
    let pointer = check.clicked_by(egui::PointerButton::Primary);
    // A quick Shift release can arrive in the same frame as activation.
    // Read the modifiers attached to the gesture that changed the checkbox.
    ui.input(|input| input.events.iter().rev().find_map(|event| match event {
        Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, modifiers, .. }
            if pointer => Some(modifiers.shift),
        Event::Key { key: Key::Space | Key::Enter, pressed: true, modifiers, .. }
            if !pointer => Some(modifiers.shift),
        _ => None,
    }).unwrap_or(input.modifiers.shift))
}

impl Selection {
    pub(super) fn review_cursor(&self, focused: Option<egui::Id>) -> Option<ResultPosition> {
        // Ignore the last visible checkbox if a toolbar control took focus
        // after the list was painted, or the user scrolled that file away.
        if self.review_filter == ReviewFilter::All || focused? != self.navigation.focused_check? {
            return None;
        }
        self.list_viewport?.remember(&self.visible, None, false).filter(|position| position.focused)
    }

    pub(super) fn focus_visible(&mut self, ui: &Ui, row: usize) {
        if let Some(&(entry, _)) = self.visible.get(row) {
            self.navigation.focus(ui, Target::Row(row, entry));
        }
    }

    pub(super) fn navigate(&mut self, ui: &Ui, row: usize, key: Key, page: usize) {
        let entry = self.visible[row].0;
        let last = self.visible.len() - 1;
        let target = match key {
            Key::ArrowUp if row == 0 && self.files.len() > 1 => {
                self.navigation.focus(ui, Target::Search);
                return;
            }
            Key::ArrowUp => row.saturating_sub(1),
            Key::ArrowDown => (row + 1).min(last),
            Key::PageUp => row.saturating_sub(page),
            Key::PageDown => row.saturating_add(page).min(last),
            Key::Home => 0,
            Key::End => last,
            Key::ArrowRight => match entry {
                Entry::Folder(folder) if self.expanded.contains(&folder) => (row + 1).min(last),
                Entry::Folder(folder) => { self.toggle_folder_at(row, folder); row }
                _ => row,
            },
            Key::ArrowLeft => {
                if let Entry::Folder(folder) = entry && self.expanded.contains(&folder) {
                    self.toggle_folder_at(row, folder);
                    row
                } else {
                    let parent = self.tree.parent(entry);
                    if parent == 0 { row } else {
                        self.visible[..row].iter().rposition(|item| item.0 == Entry::Folder(parent)).unwrap_or(row)
                    }
                }
            }
            _ => return,
        };
        self.focus_visible(ui, target);
    }
}

#[cfg(test)]
mod tests;
