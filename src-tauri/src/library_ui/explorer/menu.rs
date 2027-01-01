use super::*;
use transfer_menu::{branch, command};

#[derive(Clone, Copy)]
pub(super) enum Field {
    Name,
    Path,
}

impl FileTarget<'_> {
    pub(super) fn copy(self, tree: &Manifest, entries: &[Entry], field: Field) -> Option<Action> {
        let value = |entry| match field {
            Field::Name => tree.name(entry),
            Field::Path => tree.path(entry),
        };
        let (text, count) = match self {
            Self::One(entry) => {
                if !entries.contains(&entry) { return None; }
                (value(entry).to_owned(), 1)
            }
            Self::Group(rows) => {
                // Walk the sorted view, including rows outside the viewport.
                // A selected folder contributes its own path once.
                let mut text = String::new();
                let mut count = 0;
                for &entry in entries {
                    if rows.contains(entry) {
                        if count != 0 { text.push('\n'); }
                        text.push_str(value(entry));
                        count += 1;
                    }
                }
                if count != rows.len() { return None; }
                (text, count)
            }
        };
        if text.is_empty() { return None; }
        let notice = match field {
            Field::Name => CopyNotice::Names(count),
            Field::Path => CopyNotice::RelativePaths(count),
        };
        Some(Action::CopyEntries(text, notice))
    }

    pub(super) fn copy_buttons(self, ui: &mut Ui, tree: &Manifest, entries: &[Entry]) -> Option<Action> {
        let (name, path) = match self {
            Self::One(_) => (tr("Copiar nombre"), tr("Copiar ruta relativa")),
            Self::Group(_) => (tr("Copiar nombres"), tr("Copiar rutas relativas")),
        };
        let names = command(ui, Icon::Document, true, name, None);
        let paths = command(ui, Icon::Copy, true, path, Some("Ctrl+C"));
        if names.clicked() {
            self.copy(tree, entries, Field::Name)
        } else if paths.clicked() {
            self.copy(tree, entries, Field::Path)
        } else {
            None
        }
    }
}

pub(super) fn copy_shortcut(ui: &Ui) -> bool {
    // The Windows integration converts Ctrl+C to Copy. Other integrations
    // may also send a key event for the same gesture.
    let copy = ui.input(|i| i.events.iter().any(|event| matches!(event, egui::Event::Copy)));
    command_key(ui, Key::C) || copy
}

pub(super) enum Choice {
    Act(Action),
    Enter(usize),
    Reveal,
    Search(String),
}

pub(super) struct FileMenu<'a> {
    pub entry: Entry,
    pub target: FileTarget<'a>,
    pub tree: &'a Manifest,
    pub entries: &'a [Entry],
    pub detail: &'a Detail,
    pub searching: bool,
    pub folder_available: bool,
    pub can_play: bool,
    pub verify: Option<bool>,
    pub total_wanted: usize,
}

impl FileMenu<'_> {
    pub(super) fn show(&self, ui: &mut Ui, focus_first: bool, totals: &impl Fn(Entry) -> Totals) -> Option<Choice> {
        let Self { entry, target, tree, entries, detail, searching, folder_available, can_play, verify, total_wanted } = *self;
        transfer_menu::layout(ui);
        let single = matches!(target, FileTarget::One(_));
        let file = match entry {
            Entry::File(i) if single => Some(&detail.files[i]),
            _ => None,
        };
        if let FileTarget::Group(rows) = target {
            transfer_menu::summary(ui, tf("{0} elementos seleccionados", &[&rows.len()]));
        }
        let start = ui.cursor().top();
        if focus_first {
            let first = ui.next_auto_id();
            ui.memory_mut(|m| m.request_focus(first));
        }
        if let FileTarget::One(Entry::Folder(dir)) = target {
            if command(ui, Icon::Folder, true, tr("Entrar en la carpeta"), None).clicked() {
                return Some(Choice::Enter(dir));
            }
        } else if let Some(f) = file.filter(|_| can_play)
            && command(ui, Icon::Video, true, tr("Reproducir"), None).clicked()
        {
            return Some(Choice::Act(Action::Play(f.index)));
        }
        // Navigation out of a search is reversible. Alt+Left restores the
        // whole selection, even when we visited just the focused result.
        if searching && command(ui, Icon::Open, true, tr("Ir a la carpeta"), None).clicked() {
            return Some(Choice::Reveal);
        }
        if single && let Some(query) = suffix_search(ui, tree, Some(entry)) {
            return Some(Choice::Search(query));
        }
        if ui.cursor().top() > start { ui.separator(); }
        if let Some(chosen) = branch(ui, Icon::Reorder, tr("Prioridad de descarga"), |ui| {
            target.choices(ui, tree, detail, totals)
        }).inner.flatten() {
            return Some(Choice::Act(chosen));
        }
        if let Some(chosen) = wanted_choices(ui, Some(target), tree, detail, total_wanted, totals) {
            return Some(Choice::Act(chosen));
        }
        if let Some(f) = file {
            if command(ui, Icon::Pieces, true, tr("Ver piezas del archivo"), None).clicked() {
                return Some(Choice::Act(Action::Inspect(Tab::Pieces(Some(f.index)))));
            }
            if let Some(enabled) = verify
                && recover_file_button(ui, f, enabled && folder_available, 0.)
            {
                return Some(Choice::Act(Action::RecoverFromFile(f.index)));
            }
        }
        ui.separator();
        #[cfg(windows)]
        if let Some(f) = file {
            let ready = folder_available && f.progress_bytes == Some(f.bytes);
            if command(ui, Icon::Open, ready, tr("Mostrar en el Explorador"), None)
                .on_disabled_hover_text(tr("Disponible al completar la descarga del archivo.")).clicked()
            {
                return Some(Choice::Act(Action::Reveal(f.index)));
            }
        }
        if single && command(ui, Icon::Folder, folder_available, tr("Abrir carpeta en el sistema"), None).clicked() {
            let dir = if file.is_some() { Entry::Folder(tree.parent(entry)) } else { entry };
            return Some(Choice::Act(Action::Folder(tree.path(dir).to_owned())));
        }
        target.copy_buttons(ui, tree, entries).map(Choice::Act)
    }
}
