use super::{Action, *};
use crate::library_ui::manifest::{Entry, Manifest};
use crate::library_ui::file_priority as priority;
use std::borrow::Cow;
use std::collections::HashMap;

#[path = "explorer/menu.rs"]
mod menu;
#[path = "explorer/selection.rs"]
mod selection;
use selection::Rows;
#[path = "explorer/sorting.rs"]
mod sorting;
use sorting::{FileOrder, SortColumn};
#[path = "explorer/navigation.rs"]
mod navigation;
use navigation::{ListView, ResultVisit};

#[cfg(test)]
#[path = "explorer/batch_tests.rs"]
mod batch_tests;
#[cfg(test)]
#[path = "explorer/viewport_tests.rs"]
mod viewport_tests;

#[derive(Clone, Copy, Default)]
struct Totals {
    all: usize,
    wanted: usize,
    size: u64,
    wanted_size: u64,
    done: u64,
    unknown: bool,
    priority: Option<FilePriority>,
}

impl Totals {
    fn for_entry(entry: Entry, detail: &Detail, folders: &HashMap<usize, Self>) -> Self {
        match entry {
            Entry::File(position) => Self::file(&detail.files[position]),
            Entry::Folder(id) => folders.get(&id).copied().unwrap_or_default(),
        }
    }

    fn file(file: &FileRow) -> Self {
        Self {
            all: 1,
            wanted: usize::from(file.wanted),
            size: file.bytes,
            wanted_size: if file.wanted { file.bytes } else { 0 },
            done: if file.wanted {
                file.progress_bytes.unwrap_or(0).min(file.bytes)
            } else {
                0
            },
            unknown: file.wanted && file.progress_bytes.is_none(),
            priority: Some(file.priority),
        }
    }

    fn add(&mut self, other: Self) {
        if self.all == 0 {
            self.priority = other.priority;
        } else if other.all > 0 && self.priority != other.priority {
            self.priority = None;
        }
        self.all += other.all;
        self.wanted += other.wanted;
        self.size = self.size.saturating_add(other.size);
        self.wanted_size = self.wanted_size.saturating_add(other.wanted_size);
        self.done = self.done.saturating_add(other.done);
        self.unknown |= other.unknown;
    }

    fn fraction(self) -> Option<f64> {
        (self.wanted != 0 && !self.unknown).then(|| {
            if self.wanted_size == 0 {
                1.
            } else {
                self.done as f64 / self.wanted_size as f64
            }
        })
    }
}

#[derive(Clone, Copy)]
enum FileTarget<'a> {
    One(Entry),
    Group(&'a Rows),
}

impl<'a> FileTarget<'a> {
    fn selected(rows: &'a Rows, folder: Option<Entry>) -> Option<Self> {
        match rows.len() {
            0 if rows.uses_folder_default() => folder.map(Self::One),
            0 => None,
            1 => rows.single().map(Self::One),
            _ => Some(Self::Group(rows)),
        }
    }

    fn name<'m>(self, tree: &'m Manifest) -> Cow<'m, str> {
        match self {
            Self::One(Entry::Folder(0)) => tr("Contenido del torrent").into(),
            Self::One(entry) => tree.path(entry).into(),
            Self::Group(rows) => tf("{0} elementos seleccionados", &[&rows.len()]).into(),
        }
    }

    fn for_each(self, mut visit: impl FnMut(Entry)) {
        match self {
            Self::One(entry) => visit(entry),
            Self::Group(rows) => rows.iter().for_each(visit),
        }
    }

    fn totals(self, for_entry: &impl Fn(Entry) -> Totals) -> Totals {
        // Rows in one view are either siblings or file-only search results.
        let mut totals = Totals::default();
        self.for_each(|entry| totals.add(for_entry(entry)));
        totals
    }

    fn indices(self, tree: &Manifest, detail: &Detail) -> Vec<usize> {
        let mut indices = Vec::new();
        self.for_each(|entry| indices.extend(tree.files(entry).iter().map(|&i| detail.files[i].index)));
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    fn action(self, tree: &Manifest, detail: &Detail, level: FilePriority) -> Action {
        Action::FilePriority(self.indices(tree, detail), level)
    }

    fn choices(self, ui: &mut Ui, tree: &Manifest, detail: &Detail, for_entry: &impl Fn(Entry) -> Totals) -> Option<Action> {
        let totals = self.totals(for_entry);
        priority::choices(ui, &self.name(tree), totals.priority, totals.wanted, totals.all)
            .map(|level| self.action(tree, detail, level))
    }
}

fn wanted_choices(
    ui: &mut Ui, target: Option<FileTarget<'_>>, tree: &Manifest, detail: &Detail,
    total_wanted: usize, for_entry: &impl Fn(Entry) -> Totals,
) -> Option<Action> {
    let totals = target.map_or_else(Totals::default, |target| target.totals(for_entry));
    let include = transfer_menu::command(ui, Icon::Download, totals.wanted < totals.all, tr("Incluir en la descarga"), None);
    let last = totals.wanted > 0 && totals.wanted == total_wanted;
    let skip = transfer_menu::command(ui, Icon::Close, totals.wanted > 0 && !last, tr("Omitir de la descarga"), None);
    if last {
        let reason = tr("Debe quedar al menos un archivo incluido en la descarga.");
        ui.ctx().accesskit_node_builder(skip.id, |node| node.set_description(reason));
        skip.clone().on_disabled_hover_text(reason);
    }
    if include.clicked() || skip.clicked() {
        return Some(Action::FilesWanted(target?.indices(tree, detail), include.clicked()));
    }
    None
}

fn suffix_search(ui: &mut Ui, tree: &Manifest, entry: Option<Entry>) -> Option<String> {
    let file @ Entry::File(_) = entry? else { return None };
    let query = crate::path_search::file_suffix_filter(tree.name(file))?;
    let label = tf("Buscar archivos {0}", &[&query]);
    transfer_menu::extension_search(ui, &label).clicked().then_some(query)
}

fn command_modifier(keys: egui::Modifiers) -> bool {
    keys.command || (keys.ctrl && !cfg!(target_os = "macos"))
}

impl Detail {
    fn file_row_id(&self, entry: Entry) -> egui::Id {
        egui::Id::new(("elemento-torrent", &self.hash, self.source.as_ptr(), entry))
    }
}

fn command_key(ui: &Ui, key: Key) -> bool {
    ui.input_mut(|input| {
        input.consume_key(egui::Modifiers::COMMAND, key)
            || (!cfg!(target_os = "macos") && input.consume_key(egui::Modifiers::CTRL, key))
    })
}

fn row_activation_modifiers(ui: &Ui, row: &egui::Response) -> egui::Modifiers {
    if !row.clicked() { return egui::Modifiers::NONE; }
    let pointer = row.clicked_by(egui::PointerButton::Primary);
    ui.input(|input| {
        if !pointer && input.has_accesskit_action_request(row.id, egui::accesskit::Action::Click) {
            // Invoke has no modifier payload. A reader may hold Ctrl to add a row.
            return input.modifiers;
        }
        // A modifier can change after the click or key press, before repaint.
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, modifiers, .. }
                if pointer => Some(*modifiers),
            egui::Event::Key { key: Key::Space | Key::Enter, pressed: true, modifiers, .. }
                if !pointer => Some(*modifiers),
            _ => None,
        }).unwrap_or(egui::Modifiers::NONE)
    })
}

fn row_navigation(ui: &Ui, position: usize, last: usize, page: usize) -> Option<(usize, egui::Modifiers)> {
    ui.input_mut(|input| {
        let (key, keys, target) = input.events.iter().find_map(|event| {
            let egui::Event::Key { key, modifiers, pressed: true, .. } = event else { return None };
            if modifiers.alt { return None; }
            let target = match key {
                Key::ArrowUp => position.saturating_sub(1),
                Key::ArrowDown => (position + 1).min(last),
                Key::PageUp => position.saturating_sub(page),
                Key::PageDown => (position + page).min(last),
                Key::Home => 0,
                Key::End => last,
                _ => return None,
            };
            Some((*key, *modifiers, target))
        })?;
        input.consume_key(keys, key).then_some((target, keys))
    })
}

#[derive(Default)]
pub(in crate::library_ui) struct Explorer {
    tree: Option<Manifest>,
    hash: String,
    source: std::sync::Weak<librqbit::ManagedTorrent>,
    file_count: usize,
    has_media: bool,
    folders: Vec<usize>,
    totals: HashMap<usize, Totals>,
    folder: usize,
    query: String,
    search_composing: bool,
    results: Vec<Entry>,
    order: FileOrder,
    selected: Rows,
    focused_entry: Option<Entry>,
    focus_next: Option<Entry>,
    scroll_to: Option<f32>,
    top_row: Option<(Entry, f32)>,
    folder_before_search: Option<ListView>,
    result_visit: Option<ResultVisit>,
    rendered: std::ops::Range<usize>,
}

impl Explorer {
    pub(in crate::library_ui) fn has_media(&self, hash: &str) -> bool {
        self.hash == hash && self.has_media
    }
    pub(super) fn file_search_index(&self, hash: &str) -> Option<&crate::path_search::PathIndex> {
        self.tree.as_ref().filter(|_| self.hash == hash).map(Manifest::path_index)
    }

    /// Selected bytes and, when all selected files have a verified count, remaining bytes.
    pub(super) fn selected_bytes(&self, hash: &str) -> Option<(u64, Option<u64>)> {
        let total = self.totals.get(&0)?;
        (self.hash == hash && total.wanted > 0).then(|| {
            (total.wanted_size, (!total.unknown).then(|| total.wanted_size.saturating_sub(total.done)))
        })
    }

    pub(in crate::library_ui) fn ordered_files(&self) -> &[usize] {
        self.tree
            .as_ref()
            .map_or(&[], |tree| tree.files(Entry::Folder(0)))
    }

    fn matches_detail(&self, detail: &Detail) -> bool {
        self.hash == detail.hash && self.file_count == detail.files.len() && self.source.ptr_eq(&detail.source)
    }

    pub(in crate::library_ui) fn update(&mut self, detail: &Detail) {
        if self.tree.is_none() || !self.matches_detail(detail) {
            let tree = Manifest::new(detail.files.iter().map(|f| f.path.as_str()));
            let mut folders = vec![0];
            let mut next = 0;
            while next < folders.len() {
                let folder = folders[next];
                folders.extend(
                    tree.children(folder)
                        .iter()
                        .filter_map(|entry| match *entry {
                            Entry::Folder(id) => Some(id),
                            Entry::File(_) => None,
                        }),
                );
                next += 1;
            }
            *self = Self {
                tree: Some(tree),
                hash: detail.hash.clone(),
                source: detail.source.clone(),
                file_count: detail.files.len(),
                has_media: detail.files.iter().any(|file| file.playable && file.bytes > 0),
                folders,
                scroll_to: Some(0.),
                ..Self::default()
            };
        }
        let Some(tree) = self.tree.as_ref() else {
            return;
        };
        self.totals.clear();
        for (index, file) in detail.files.iter().enumerate() {
            let parent = tree.parent(Entry::File(index));
            self.totals
                .entry(parent)
                .or_default()
                .add(Totals::file(file));
        }
        for &folder in self.folders.iter().rev().filter(|id| **id != 0) {
            let sum = self.totals.get(&folder).copied().unwrap_or_default();
            self.totals
                .entry(tree.parent(Entry::Folder(folder)))
                .or_default()
                .add(sum);
        }
        self.order.progress_snapshot();
    }

    fn refresh_search(&mut self) {
        self.results = match self.tree.as_ref() {
            Some(tree) if !self.query.trim().is_empty() => tree.search(0, self.query.trim()),
            _ => Vec::new(),
        };
        self.order.invalidate();
        self.scroll_to = Some(0.);
        self.selected.clear();
        self.focused_entry = None;
        self.focus_next = None;
    }

    pub(in crate::library_ui) fn reveal_file(&mut self, detail: &Detail, metainfo_index: usize) -> bool {
        if !self.matches_detail(detail) {
            return false;
        }
        let Some(tree) = &self.tree else { return false };
        // Padding entries in the metainfo have no corresponding explorer row.
        let Ok(position) = detail.files.binary_search_by_key(&metainfo_index, |file| file.index) else {
            return false;
        };
        let entry = Entry::File(position);
        let parent = tree.parent(entry);
        self.folder_before_search = None;
        self.result_visit = None;
        self.open_folder(detail, parent, Some(entry), true);
        true
    }

    fn open_folder(&mut self, detail: &Detail, folder: usize, reveal: Option<Entry>, keyboard_navigation: bool) {
        let Some(tree) = &self.tree else { return };
        self.order.invalidate();
        let source = tree.children(folder);
        self.order.prepare(source, false, tree, &|entry| Totals::for_entry(entry, detail, &self.totals));
        let children = self.order.rows(source, false);
        let previous = Entry::Folder(self.folder);
        let going_up = folder != self.folder && tree.parent(previous) == folder;
        let anchor = reveal.or(going_up.then_some(previous))
            .and_then(|entry| children.iter().position(|&child| child == entry))
            .unwrap_or(0);
        self.scroll_to = Some(anchor as f32);
        self.focus_next = if reveal.is_some() || keyboard_navigation { children.get(anchor).copied() } else { None };
        self.folder = folder;
        self.query.clear();
        self.search_composing = false;
        self.results.clear();
        self.selected.clear();
        if let Some(target) = reveal {
            self.selected.replace(target);
        }
        self.focused_entry = None;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, detail: &Detail, compact: bool, folder_available: bool,
        verify: Option<bool>, find: &mut bool) -> Option<Action> {
        let colors = Palette::of(ui);
        let was_searching = !self.query.trim().is_empty();
        let mut return_to_results = self.result_visit.is_some() && ui.is_enabled()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowLeft));
        let tree = self.tree.as_ref()?;
        let mut action = None;
        let mut navigate = None;
        let mut reveal = None;
        let mut find_suffix = None;
        let keyboard_navigation = ui.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        let mut query_changed = false;
        let search_id = egui::Id::new(("buscar-en-torrent", &detail.hash));
        super::focus_search_if_requested(ui, find, search_id, &self.query);
        let focus_results = !egui::Popup::is_any_open(ui.ctx())
            && down_from_search(ui, search_id, &mut self.search_composing);
        if ui.is_enabled()
            && ui.memory(|m| m.has_focus(search_id) || m.had_focus_last_frame(search_id))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.query.clear();
            query_changed = true;
        }
        if ui.is_enabled()
            && (self.folder != 0 || !self.query.trim().is_empty())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowUp))
        {
            if self.query.trim().is_empty() {
                navigate = Some(tree.parent(Entry::Folder(self.folder)));
            } else {
                self.query.clear();
                query_changed = true;
                ui.memory_mut(|m| m.request_focus(search_id));
            }
        }
        let scope_rect = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            let search_width = (ui.available_width() * 0.21).clamp(132., 225.);
            let font = egui::TextStyle::Button.resolve(ui.style());
            let labels_width: f32 = [tr("Ubicación"), tr("Elegir archivos…")].iter()
                .map(|&label| ui.painter().layout_no_wrap(label.to_owned(), font.clone(), colors.ink).size().x)
                .sum();
            let controls = labels_width + 4. * ui.spacing().button_padding.x + 18. + 4. * ui.spacing().item_spacing.x;
            let crumb_width = (ui.available_width() - search_width - controls).max(40.);
            let (scope_rect, _) = ui.allocate_exact_size(vec2(crumb_width, CONTROL_HEIGHT), Sense::hover());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                menu_control(ui, tr("Ubicación"), |ui| {
                    ui.set_max_width(390.);
                    let location = detail.folder.path.display().to_string();
                    ui.add(
                        egui::Label::new(RichText::new(&location).small().color(colors.secondary))
                            .truncate(),
                    )
                    .on_hover_text(&location);
                    ui.separator();
                    if ui.add_enabled(folder_available, egui::Button::new(tr("Abrir carpeta de descarga"))).clicked() {
                        action = Some(Action::Folder(String::new()));
                        ui.close();
                    }
                    if ui.button(tr("Copiar ubicación")).clicked() {
                        ui.ctx().copy_text(location);
                        ui.close();
                    }
                    if detail.folder.pending_path.is_none()
                        && ui.add_enabled(folder_available, egui::Button::new(tr("Mover…"))).clicked() {
                        action = Some(Action::Move);
                        ui.close();
                    }
                });
                let choose = ui.add(egui::Button::new(tr("Elegir archivos…")).min_size(vec2(0., CONTROL_HEIGHT)));
                crate::guide::mark(ui.ctx(), crate::guide::Spot::Selection, choose.rect);
                if choose.clicked() {
                    let file = self.selected.single().and_then(|entry| match entry {
                        Entry::File(position) => detail.files.get(position).map(|f| f.index),
                        Entry::Folder(_) => None,
                    });
                    action = Some(Action::EditFiles(file));
                }
                ui.add_space(3.);
                let edit = search_field(ui, search_id, &mut self.query, search_width, tr("Buscar en el torrent"));
                query_changed |= edit.changed();
                crate::library_ui::file_search_hint(edit, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4. (Ctrl+F)"));
            });
            scope_rect
        }).inner;
        if query_changed {
            self.change_query(was_searching, detail, false);
        }
        let tree = self.tree.as_ref()?;
        let searching = !self.query.trim().is_empty();
        let mut scope = ui.new_child(egui::UiBuilder::new().id_salt("ambito-archivos")
            .max_rect(scope_rect).layout(Layout::left_to_right(Align::Center)));
        if searching {
            search_scope(&mut scope, self.results.len());
        } else if self.result_visit.is_some() {
            let back = glyph_button(&mut scope, Icon::ChevronBack, tr("Volver a los resultados (Alt+←)"), true);
            ui.ctx().accesskit_node_builder(back.id, |node| node.set_label(tr("Volver a los resultados")));
            return_to_results |= back.clicked();
            if scope.available_width() >= 2. * CONTROL_HEIGHT {
                navigate = breadcrumbs(&mut scope, tree, self.folder).or(navigate);
            }
        } else {
            navigate = breadcrumbs(&mut scope, tree, self.folder).or(navigate);
        }
        if detail.folder.pending_relink.is_none() && let Some(pending) = &detail.folder.pending_path {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                if ui.button(tr("Reiniciar y trasladar")).clicked() { action = Some(Action::RestartMove); }
                if ui.button(tr("Cancelar traslado")).clicked() { action = Some(Action::CancelMove); }
            });
            ui.add(egui::Label::new(tf("Al reiniciar → {0}", &[&pending.display()])).truncate())
                .on_hover_text(pending.display().to_string());
        }
        if detail.folder.pending_relink.is_none() && let Some(error) = &detail.folder.move_error {
            crate::library_ui::notifications::action_error(ui, error);
        }
        if let Some(folder) = &detail.folder.recovery_folder {
            if detail.folder.move_error.is_none() {
                ui.label(tr("Se conservó la carpeta del traslado anterior."));
            }
            let location = folder.to_string_lossy();
            let open = ui.add(egui::Button::new(tr("Abrir carpeta de recuperación")).min_size(vec2(0., CONTROL_HEIGHT)));
            ui.ctx().accesskit_node_builder(open.id, |node| node.set_description(location.as_ref()));
            if open.on_hover_text(location.as_ref()).clicked() {
                action = Some(Action::MoveRecoveryFolder(folder.clone()));
            }
        }
        let source = if searching {
            &self.results[..]
        } else {
            tree.children(self.folder)
        };
        let row_height = match (searching, compact) {
            (true, true) => 34.,
            (true, false) => 40.,
            (false, true) => 25.,
            (false, false) => 32.,
        };
        let width = ui.available_width();
        let columns = Columns::new(width);
        let (header, _) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::hover());
        let selection_label = selection_menu_label(self.selected.len());
        let (name_sort, selection_bounds, short_menu) = columns.name_header(ui, header, &selection_label, self.selected.len());
        let sort = columns.header(ui, header, name_sort, &mut self.order, source.len() > 1);
        let total_wanted = self.totals.get(&0).map_or(0, |total| total.wanted);
        let entry_totals = |entry| Totals::for_entry(entry, detail, &self.totals);
        let reordered = self.order.prepare(source, searching, tree, &entry_totals);
        let entries = self.order.rows(source, searching);
        if focus_results && let Some(&first) = entries.first() {
            self.selected.replace(first);
            self.focused_entry = Some(first);
            self.focus_next = Some(first);
            self.scroll_to = Some(0.);
        } else if sort.is_some() {
            // Leave a single active selection in view after an explicit header click.
            let anchor = self.focused_entry.filter(|e| self.selected.contains(*e))
                .or_else(|| self.selected.single())
                .and_then(|entry| entries.iter().position(|&row| row == entry));
            if !anchor.is_some_and(|position| self.rendered.contains(&position)) {
                self.scroll_to = Some(anchor.unwrap_or(0) as f32);
            }
        } else if reordered && let Some(entry) = self.focused_entry
            && ui.memory(|m| m.has_focus(detail.file_row_id(entry)))
            && let Some(position) = entries.iter().position(|&row| row == entry)
            && !self.rendered.contains(&position)
        {
            // Virtualized rows must stay rendered for keyboard focus to survive a live reorder.
            self.scroll_to = Some(position as f32);
        }
        columns.selection_menu(ui, selection_bounds, short_menu, entries, &mut self.selected, self.focused_entry, |ui, rows| {
            if let Some(query) = suffix_search(ui, tree, rows.single()) {
                find_suffix = Some(query);
                return true;
            }
            let selected = FileTarget::selected(rows, None);
            if let Some(chosen) = wanted_choices(ui, selected, tree, detail, total_wanted, &entry_totals) {
                action = Some(chosen);
                return true;
            }
            if let Some(target) = selected {
                ui.separator();
                if let Some(copy) = target.copy_buttons(ui, tree, entries) {
                    action = Some(copy);
                    return true;
                }
            }
            false
        });
        let target = FileTarget::selected(&self.selected, (!searching).then_some(Entry::Folder(self.folder)))
            .filter(|_| !entries.is_empty());
        let popover = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(columns.split(header)[4])
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add_enabled_ui(target.is_some(), |ui| {
                    menu_control(ui, tr("Prioridad"), |ui| {
                        if let Some(chosen) = target.and_then(|t| t.choices(ui, tree, detail, &entry_totals)) {
                            action = Some(chosen);
                        }
                    })
                }).inner
            }
        ).inner;
        let hint = if let Some(target) = target {
            tf("Cambiar la prioridad de {0}", &[&target.name(tree)])
        } else if searching {
            tr("Selecciona un resultado para cambiar su prioridad.").to_owned()
        } else if !entries.is_empty() {
            tr("Selecciona un archivo o una carpeta para cambiar su prioridad.").to_owned()
        } else {
            tr("Sin archivos disponibles.").to_owned()
        };
        ui.ctx().accesskit_node_builder(popover.id, |node| {
            node.set_label(tr("Prioridad de descarga"));
            node.set_description(hint.as_str());
        });
        if popover.enabled() {
            crate::guide::mark(ui.ctx(), crate::guide::Spot::FilePriority, popover.rect);
        }
        popover.on_hover_text(&hint).on_disabled_hover_text(&hint);
        if entries.is_empty() {
            ui.add_space(6.);
            let message = if searching {
                tr("No hay archivos que coincidan.")
            } else {
                tr("Sin archivos disponibles.")
            };
            ui.label(RichText::new(message).color(colors.secondary));
        }
        // A mouse press may share a frame with movement from the previous row.
        // Drag-scrolling that delta would move the pressed row out of view before release.
        let drag_contents = ui.input(|input| {
            (!input.pointer.any_down() && !input.pointer.any_released())
                || input.any_touches()
                || input.events.iter().any(|e| matches!(e, egui::Event::Touch { .. }))
        });
        // The split can leave less than egui's minimum scroll height after the
        // toolbar and header. Give the scroll bar exactly the space we paint.
        // Round the viewport, never the offset of a wheel or touch gesture.
        let origin = ui.next_widget_position();
        let room = ui.available_height().min(ui.clip_rect().bottom() - origin.y).max(0.);
        let capacity = (room / row_height).floor().max(1.);
        let height = (capacity * row_height).min(room);
        let viewport = Rect::from_min_size(origin, vec2(ui.available_width(), height));
        let mut scroll = ScrollArea::vertical()
            .id_salt(("contenido-torrent", &detail.hash))
            .scroll_source(egui::scroll_area::ScrollSource { drag: drag_contents, ..Default::default() })
            .min_scrolled_height(0.)
            .max_height(height)
            .auto_shrink([false, false]);
        // Shrinking the inspector can remove the focused file from the next
        // accessibility tree. Keep the old top unless that would hide the file.
        if self.scroll_to.is_none() && self.rendered.len() > capacity as usize
            && let Some(entry) = self.focused_entry
            && ui.memory(|m| m.has_focus(detail.file_row_id(entry)))
        {
            self.scroll_to = Some(self.rendered.start as f32);
            self.focus_next = Some(entry);
        }
        if let Some(mut top) = self.scroll_to.take() {
            if let Some(focus) = self.focus_next
                && let Some(index) = entries.iter().position(|&entry| entry == focus)
            {
                top = top.min(index as f32).max(index as f32 + 1. - capacity);
            }
            scroll = scroll.vertical_scroll_offset(top.clamp(0., (entries.len() as f32 - capacity).max(0.)) * row_height);
        }
        let mut next_focus = None;
        let pointer_active = ui.input(|input| input.pointer.any_down() || input.pointer.any_released());
        ui.spacing_mut().item_spacing.y = 0.;
        let scroll_output = scroll.show_rows(ui, row_height, entries.len(), |ui, range| {
            ui.shrink_clip_rect(viewport);
            // show_rows preloads neighbours. A preloaded row is not a visible
            // destination for a sort, focus change or keyboard action.
            self.rendered = 0..0;
            for position in range {
                let entry = entries[position];
                let file = match entry {
                    Entry::File(i) => Some(&detail.files[i]),
                    _ => None,
                };
                let totals = entry_totals(entry);
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), row_height));
                if rect.top() >= viewport.top() - 0.5 && rect.bottom() <= viewport.bottom() + 0.5 {
                    if self.rendered.is_empty() { self.rendered.start = position; }
                    self.rendered.end = position + 1;
                }
                let id = detail.file_row_id(entry);
                let can_play = folder_available && file.is_some_and(playable);
                let row_rect = if can_play {
                    Rect {
                        max: pos2(rect.right() - columns.action, rect.bottom()),
                        ..rect
                    }
                } else {
                    rect
                };
                let row = ui.interact(row_rect, id, Sense::click());
                if self.focus_next == Some(entry) {
                    row.request_focus();
                    self.focus_next = None;
                }
                let path = tree.path(entry);
                let label = tree.name(entry);
                row.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), path)
                });
                // A key can arrive at the focused UIA row before native activation.
                let focused = ui.memory(|m| m.has_focus(id));
                let modifiers = row_activation_modifiers(ui, &row);
                let additive = command_modifier(modifiers);
                let modified = additive || modifiers.shift;
                let enter = !modified && focused
                    && ui.is_enabled()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                let toggle_key = focused && ui.is_enabled() && command_key(ui, Key::Space);
                let activate = row.clicked() && !modified && !toggle_key;
                if row.secondary_clicked() {
                    if !self.selected.contains(entry) {
                        self.selected.replace(entry);
                    }
                    self.focused_entry = Some(entry);
                } else if toggle_key || row.clicked() {
                    if !toggle_key && modifiers.shift {
                        self.selected.range(entries, position, additive);
                    } else if toggle_key || additive {
                        self.selected.toggle(entry);
                    } else {
                        self.selected.replace(entry);
                    }
                    self.focused_entry = Some(entry);
                    row.request_focus();
                } else if !pointer_active && self.focused_entry != Some(entry) && focused {
                    // Accessibility clients can focus a row even in an inactive window.
                    // Leave the group intact when focus returns to a selected row.
                    let selecting = ui.input(|i| i.modifiers.shift || command_modifier(i.modifiers));
                    // A reader can focus the target before sending a modified Invoke.
                    // Keep both the group and its anchor until that action arrives.
                    if !selecting && self.selected.follows_focus() && !self.selected.contains(entry) {
                        self.selected.replace(entry);
                    }
                    self.focused_entry = Some(entry);
                }
                if let Entry::Folder(dir) = entry {
                    let right = focused
                        && ui.is_enabled()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight));
                    if activate || enter || right {
                        navigate = Some(dir);
                    }
                } else if let Some(f) = file.filter(|_| can_play && ((!modified && row.double_clicked()) || enter))
                {
                    action = Some(Action::Play(f.index));
                }
                if focused && ui.is_enabled() {
                    if !query_changed && row.has_focus() && !egui::Popup::is_any_open(ui.ctx())
                        && let Some(target) = FileTarget::selected(&self.selected, None)
                        && menu::copy_shortcut(ui)
                    {
                        action = target.copy(tree, entries, menu::Field::Path);
                    }
                    if searching && !egui::Popup::is_any_open(ui.ctx())
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight))
                    {
                        navigate = Some(tree.parent(entry));
                        reveal = Some(entry);
                    }
                    if command_key(ui, Key::A) {
                        self.selected.select_all(entries, Some(entry));
                    }
                    if let Some(level) = priority::shortcut(ui)
                        && let Some(target) = FileTarget::selected(&self.selected, None)
                        && target.totals(&entry_totals).priority != Some(level)
                    {
                        action = Some(target.action(tree, detail, level));
                    }
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            id,
                            egui::EventFilter {
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                ..Default::default()
                            },
                        )
                    });
                    if let Some((target, keys)) = row_navigation(ui, position, entries.len() - 1, capacity as usize) {
                        next_focus = Some((target, keys));
                    }
                    if (self.folder != 0 || searching)
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft))
                    {
                        navigate = Some(if searching { self.folder } else { tree.parent(Entry::Folder(self.folder)) });
                    }
                }
                let selected = self.selected.contains(entry);
                if selected {
                    ui.painter().rect_filled(rect, 0., colors.selected);
                } else if row.hovered() {
                    ui.painter().rect_filled(rect, 0., colors.toolbar);
                }
                if row.has_focus() {
                    ui.painter().rect_stroke(rect.shrink(1.), 2., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
                }
                let description = match file {
                    Some(f) => file_type(f),
                    None if totals.wanted > 0 && totals.wanted < totals.all => {
                        tf("{0} de {1} incluidos", &[&totals.wanted, &totals.all])
                    }
                    None if totals.all == 1 => tr("1 archivo").to_owned(),
                    None => tf("{0} archivos", &[&totals.all]),
                };
                ui.ctx().accesskit_node_builder(row.id, |node| {
                    // A Button with the selected property loses its Windows UIA Invoke pattern.
                    // Keep the row's activation available and announce selection in its description.
                    node.add_action(egui::accesskit::Action::ShowContextMenu);
                    let selection = if selected { tr("Fila seleccionada") } else { tr("Fila no seleccionada") };
                    let state = match totals.fraction() {
                        Some(done) => tf("{0} % descargado", &[&((100. * done).floor() as u64)]),
                        None if totals.wanted == 0 => tr("Omitido").to_owned(),
                        None => tr("Sin verificar").to_owned(),
                    };
                    node.set_description(format!("{selection}, {description}, {}, {state}, {}", bytes(totals.size), priority::description(totals.priority)));
                });
                let kind = if file.is_some() {
                    file_icon(path)
                } else {
                    Icon::Folder
                };
                let tint = if file.is_none() {
                    colors.oxide
                } else if totals.wanted == 0 {
                    colors.secondary
                } else {
                    colors.ink
                };
                let parent = tree.path(Entry::Folder(tree.parent(entry)));
                columns.row(
                    ui,
                    rect,
                    kind,
                    tint,
                    label,
                    searching.then_some(if parent.is_empty() {
                        tr("Contenido")
                    } else {
                        parent
                    }),
                    &description,
                    totals,
                );
                if file.is_none() {
                    icon(
                        ui,
                        Rect::from_center_size(
                            pos2(rect.right() - columns.action * 0.5, rect.center().y),
                            vec2(16., 16.),
                        ),
                        Icon::Chevron,
                        colors.secondary,
                    );
                } else if let Some(f) = file.filter(|_| can_play) {
                    let bounds = Rect::from_min_max(
                        pos2(row_rect.right(), rect.top() + 2.),
                        rect.right_bottom() - vec2(1., 2.),
                    );
                    let button = ui.interact(bounds, id.with("play"), Sense::click());
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            ui.is_enabled(),
                            tr("Reproducir"),
                        )
                    });
                    paint_glyph(ui, &button, Icon::Play, colors.oxide);
                    if ui.is_rect_visible(button.rect) {
                        crate::guide::mark(
                            ui.ctx(),
                            crate::guide::Spot::PlayFile,
                            button.rect.intersect(ui.clip_rect()),
                        );
                    }
                    if button.clicked() {
                        action = Some(Action::Play(f.index));
                    }
                    button.on_hover_text(tf("Reproducir {0}", &[&label]));
                }
                let popup_id = egui::Popup::default_response_id(&row);
                let keyboard_menu = row.enabled() && !egui::Popup::is_any_open(ui.ctx())
                    && ((focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10)))
                        || ui.input(|i| i.has_accesskit_action_request(id, egui::accesskit::Action::ShowContextMenu)));
                if keyboard_menu {
                    egui::Popup::open_id(ui.ctx(), popup_id);
                    if !self.selected.contains(entry) { self.selected.replace(entry); }
                    self.focused_entry = Some(entry);
                }
                let anchored = !row.secondary_clicked() && egui::Popup::is_id_open(ui.ctx(), popup_id)
                    && egui::Popup::position_of_id(ui.ctx(), popup_id).is_none();
                let mut popup = egui::Popup::context_menu(&row);
                if anchored { popup = popup.at_position(row.rect.left_bottom()); }
                let escape = anchored && ui.input(|i| i.key_pressed(Key::Escape));
                let focus_first = anchored && !escape && (keyboard_menu || ui.memory(|m| m.has_focus(id) || m.focused().is_none()));
                popup.show(|ui| {
                    let target = if self.selected.len() > 1 && self.selected.contains(entry) {
                        FileTarget::Group(&self.selected)
                    } else {
                        FileTarget::One(entry)
                    };
                    let choice = menu::FileMenu {
                        entry, target, tree, entries, detail, searching, folder_available, can_play,
                        verify, total_wanted,
                    }.show(ui, focus_first, &entry_totals);
                    if let Some(choice) = choice {
                        match choice {
                            menu::Choice::Act(chosen) => action = Some(chosen),
                            menu::Choice::Enter(dir) => navigate = Some(dir),
                            menu::Choice::Reveal => {
                                navigate = Some(tree.parent(entry));
                                reveal = Some(entry);
                            }
                            menu::Choice::Search(query) => find_suffix = Some(query),
                        }
                        row.request_focus();
                        ui.close();
                    }
                });
                if escape { row.request_focus(); }
                row.on_hover_ui(|ui| {
                    ui.label(path);
                    ui.label(priority::description(totals.priority));
                    if file.is_none() {
                        ui.label(tf(
                            "{0} de {1} archivos incluidos",
                            &[&totals.wanted, &totals.all],
                        ));
                    }
                    if totals.wanted != 0 && !totals.unknown {
                        ui.label(tf(
                            "{0} de {1} descargados",
                            &[&bytes(totals.done), &bytes(totals.wanted_size)],
                        ));
                    }
                });
            }
        });
        let top = (scroll_output.state.offset.y / row_height).max(0.);
        self.top_row = entries.get(top.floor() as usize).map(|&entry| (entry, top.fract()));
        if let Some((position, keys)) = next_focus {
            let target = entries[position];
            let mut state = scroll_output.state;
            let top = position as f32 * row_height;
            state.offset.y = state
                .offset
                .y
                .min(top)
                .max(top + row_height - scroll_output.inner_rect.height())
                .max(0.);
            state.store(ui.ctx(), scroll_output.id);
            // Offscreen entries have no accessible node until the next frame.
            // The pending focus below is consumed by the rendered row.
            if self.rendered.contains(&position) {
                ui.memory_mut(|m| m.request_focus(detail.file_row_id(target)));
            }
            if keys.shift {
                self.selected.range(entries, position, command_modifier(keys));
            } else if !command_modifier(keys) {
                self.selected.replace(target);
            }
            self.focused_entry = Some(target);
            self.focus_next = Some(target);
            ui.ctx().request_repaint();
        }
        if return_to_results {
            self.restore_results(detail);
            ui.ctx().request_discard("restore the focused file in search results");
        } else if let Some(folder) = navigate {
            if let Some(entry) = reveal.filter(|_| searching) {
                self.remember_results(entry);
            } else if searching {
                self.query.clear();
                self.change_query(true, detail, keyboard_navigation);
                ui.ctx().request_repaint();
                return action;
            }
            self.open_folder(detail, folder, reveal, keyboard_navigation);
            ui.ctx().request_repaint();
        }
        if let Some(query) = find_suffix {
            self.query = query;
            self.change_query(searching, detail, false);
            let mut state = egui::TextEdit::load_state(ui.ctx(), search_id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.query.chars().count());
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), search_id);
            ui.memory_mut(|m| m.request_focus(search_id));
            ui.ctx().request_repaint();
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn file(index: usize, path: &str, size: u64, progress: Option<u64>, wanted: bool) -> FileRow {
        FileRow {
            index,
            path: path.into(),
            bytes: size,
            progress_bytes: progress,
            wanted,
            priority: FilePriority::Normal,
            mime: "video/mp4".into(),
            playable: true,
        }
    }

    pub(super) fn detail() -> Detail {
        Detail {
            source: Default::default(),
            id: 8,
            loaded_tab: Tab::Files,
            hash: "ejemplo".into(),
            failed_file_index: None,
            files: vec![
                file(3, "Temporada/02.mp4", 90, Some(40), true),
                file(7, "Temporada/01.mp4", 10, Some(10), true),
                file(9, "Extras/avance.mp4", 400, None, false),
            ],
            folder: FolderStatus {
                path: "ejemplo".into(),
                pending_token: None,
                pending_path: None,
                pending_relink: None,
                move_error: None,
                recovery_folder: None,
            },
            trackers: TrackerList {
                urls: Vec::new(),
                private: false,
            },
            swarm: None,
            pieces: None,
        }
    }

    #[test]
    fn a_folder_its_child_and_an_unrelated_file_emit_unique_engine_indices() {
        let detail = detail();
        let mut view = Explorer::default();
        view.update(&detail);
        let tree = view.tree.as_ref().unwrap();
        let mut rows = Rows::default();
        rows.replace(Entry::Folder(tree.parent(Entry::File(1))));
        rows.toggle(Entry::File(1));
        rows.toggle(Entry::File(2));
        let action = FileTarget::Group(&rows).action(tree, &detail, FilePriority::High);
        assert!(matches!(action, Action::FilePriority(indices, FilePriority::High) if indices == [3, 7, 9]));
    }

    #[test]
    fn grouped_priority_includes_skipped_files_and_detects_a_uniform_level() {
        let mut detail = detail();
        let mut view = Explorer::default();
        view.update(&detail);
        view.selected.replace(Entry::File(0));
        view.selected.toggle(Entry::File(2));
        let target = FileTarget::selected(&view.selected, None).unwrap();
        let summary = |detail: &Detail| target.totals(&|entry| match entry {
            Entry::File(i) => Totals::file(&detail.files[i]),
            Entry::Folder(_) => unreachable!(),
        });
        let totals = summary(&detail);
        assert_eq!((totals.all, totals.wanted, totals.priority), (2, 1, Some(FilePriority::Normal)));
        detail.files[2].priority = FilePriority::Low;
        assert_eq!(summary(&detail).priority, None);
    }

    #[test]
    fn folder_progress_weights_selected_bytes_and_preserves_navigation_after_refresh() {
        let mut detail = detail();
        let mut view = Explorer::default();
        view.update(&detail);
        let root = view.totals[&0];
        assert_eq!((root.size, root.all, root.wanted), (500, 3, 2));
        assert_eq!(root.fraction(), Some(0.5));
        let tree = view.tree.as_ref().unwrap();
        let extras = tree.parent(Entry::File(2));
        assert_eq!(view.totals[&extras].fraction(), None);
        let episodes = tree.parent(Entry::File(0));
        view.folder = episodes;
        detail.files[1].progress_bytes = None;
        view.update(&detail);
        assert_eq!(view.folder, episodes);
        assert_eq!(view.totals[&episodes].fraction(), None);
        detail.hash = "otro".into();
        view.update(&detail);
        assert_eq!(view.folder, 0);
    }

    fn key(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    pub(super) fn frame(
        ctx: &Context,
        detail: &Detail,
        explorer: &mut Explorer,
        events: Vec<egui::Event>,
    ) -> Option<Action> {
        let raw = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 350.))),
            ..Default::default()
        };
        let mut action = None;
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = explorer.show(ui, detail, false, true, Some(true), &mut false);
            });
        });
        action
    }

    #[test]
    fn keyboard_opens_a_folder_plays_the_sorted_file_and_clears_search() {
        let detail = detail();
        let ctx = Context::default();
        let mut explorer = Explorer::default();
        explorer.update(&detail);
        frame(&ctx, &detail, &mut explorer, vec![]);
        let episodes = explorer.tree.as_ref().unwrap().parent(Entry::File(0));
        let row_id = detail.file_row_id(Entry::Folder(episodes));
        ctx.memory_mut(|m| m.request_focus(row_id));
        frame(&ctx, &detail, &mut explorer, vec![key(Key::Enter)]);
        assert_eq!(explorer.folder, episodes);
        frame(&ctx, &detail, &mut explorer, vec![]);
        assert_eq!(explorer.selected.single(), Some(Entry::File(1)));
        let play = frame(&ctx, &detail, &mut explorer, vec![key(Key::Enter)]);
        assert!(matches!(play, Some(Action::Play(7))));
        frame(&ctx, &detail, &mut explorer, vec![key(Key::End)]);
        frame(&ctx, &detail, &mut explorer, vec![]);
        assert_eq!(explorer.selected.single(), Some(Entry::File(0)));
        frame(&ctx, &detail, &mut explorer, vec![key(Key::ArrowLeft)]);
        assert_eq!(explorer.folder, 0);
        frame(&ctx, &detail, &mut explorer, vec![]);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new(("buscar-en-torrent", &detail.hash))));
        frame(
            &ctx,
            &detail,
            &mut explorer,
            vec![egui::Event::Text("avance".into())],
        );
        assert_eq!(explorer.results, [Entry::File(2)]);
        frame(&ctx, &detail, &mut explorer, vec![key(Key::Escape)]);
        assert!(explorer.query.is_empty());
    }

    #[test]
    fn revealing_a_metainfo_index_finds_a_nested_offscreen_row_in_the_current_sort_order() {
        let mut detail = detail();
        detail.files = (1..=180).map(|number| {
            file(number * 3, &format!("Serie/Temporada/Episodio {number}.mp4"), number as u64, Some(0), true)
        }).collect();
        let mut explorer = Explorer::default();
        explorer.update(&detail);
        let ctx = Context::default();
        frame(&ctx, &detail, &mut explorer, vec![]);
        explorer.order.toggle(SortColumn::Size);
        explorer.query = "Episodio 178".into();
        explorer.refresh_search();
        let old = Entry::File(177);
        explorer.selected.replace(old);
        frame(&ctx, &detail, &mut explorer, vec![]);
        assert!(!explorer.reveal_file(&detail, 16));
        assert_eq!(explorer.selected.single(), Some(old));
        assert_eq!(explorer.query, "Episodio 178");

        assert!(explorer.reveal_file(&detail, 15));
        let target = Entry::File(4);
        assert!(explorer.query.is_empty());
        assert_eq!(explorer.selected.single(), Some(target));
        assert_eq!(explorer.folder, explorer.tree.as_ref().unwrap().parent(target));
        assert_eq!(explorer.scroll_to, Some(175.));
        frame(&ctx, &detail, &mut explorer, vec![]);
        assert!(explorer.rendered.contains(&175));
        assert!(ctx.memory(|m| m.has_focus(detail.file_row_id(target))));
        assert!(matches!(frame(&ctx, &detail, &mut explorer, vec![key(Key::Enter)]), Some(Action::Play(15))));
    }

    #[test]
    fn go_to_folder_reveals_the_exact_search_result_and_keeps_priority_on_that_file() {
        let mut detail = detail();
        detail.files = (1..=200).rev().map(|number| {
            file(number * 3, &format!("Serie/Temporada/Episodio {number}.mp4"), number as u64, Some(0), true)
        }).collect();
        let path = "Serie/Temporada/Episodio 199.mp4";
        let entry = Entry::File(1);
        let mut explorer = Explorer::default();
        explorer.update(&detail);
        explorer.order.toggle(SortColumn::Size);
        let folder = explorer.tree.as_ref().unwrap().parent(entry);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |view: &mut Explorer, events| {
            let mut action = None;
            let output = ctx.run(egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 350.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = view.show(ui, &detail, false, true, Some(true), &mut false);
                });
            });
            (action, output.platform_output.accesskit_update.unwrap())
        };
        render(&mut explorer, vec![]);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new(("buscar-en-torrent", &detail.hash))));
        let (_, found) = render(&mut explorer, vec![egui::Event::Text("Episodio 199".into())]);
        let row = found.nodes.iter().find(|(_, n)| n.label() == Some(path)).unwrap().1.bounds().unwrap();
        let pos = pos2((row.x0 + row.x1) as f32 * 0.5, (row.y0 + row.y1) as f32 * 0.5);
        for pressed in [true, false] {
            render(&mut explorer, vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() },
            ]);
        }
        let (_, menu) = render(&mut explorer, vec![]);
        let go = menu.nodes.iter().find(|(_, n)| n.label() == Some("Ir a la carpeta")).unwrap().0;
        render(&mut explorer, vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: go, action: egui::accesskit::Action::Click, data: None,
        })]);
        assert_eq!(explorer.folder, folder);
        assert!(explorer.query.is_empty());
        let (_, opened) = render(&mut explorer, vec![]);
        assert_eq!(explorer.selected.single(), Some(entry));
        assert!(ctx.memory(|m| m.has_focus(detail.file_row_id(entry))));
        let visible = opened.nodes.iter().find(|(_, n)| n.label() == Some(path)).unwrap().1.bounds().unwrap();
        assert!(visible.y0 >= 0. && visible.y1 <= 350., "{visible:?}");
        let priority = egui::Event::Key {
            key: Key::Num3, physical_key: Some(Key::Num3), pressed: true, repeat: false,
            modifiers: egui::Modifiers::ALT,
        };
        let (action, _) = render(&mut explorer, vec![priority]);
        assert!(matches!(action, Some(Action::FilePriority(ids, FilePriority::High)) if ids == [597]));
    }

    #[test]
    fn priority_menu_and_shortcuts_use_the_exact_folder_or_search_result() {
        let mut detail = detail();
        detail.files[1].wanted = false;
        detail.files[1].priority = FilePriority::Low;
        let mut explorer = Explorer::default();
        explorer.update(&detail);
        let folder = explorer.tree.as_ref().unwrap().parent(Entry::File(1));
        let ctx = Context::default();
        ctx.enable_accesskit();
        let foreground = std::cell::Cell::new(true);
        let render = |view: &mut Explorer, events| {
            let mut action = None;
            let tree = ctx.run(
                egui::RawInput {
                    events,
                    focused: foreground.get(),
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 350.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = view.show(ui, &detail, true, true, Some(true), &mut false);
                    });
                },
            ).platform_output.accesskit_update.unwrap();
            (action, tree)
        };
        let click = |tree: &egui::accesskit::TreeUpdate, name: &str| {
            let node = tree.nodes.iter().find(|(_, n)| n.label() == Some(name)).unwrap();
            egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                target: node.0, action: egui::accesskit::Action::Click, data: None,
            })
        };
        let high = || egui::Event::Key {
            key: Key::Num3, physical_key: Some(Key::Num3), pressed: true, repeat: false,
            modifiers: egui::Modifiers::ALT,
        };
        let focus = |entry| ctx.memory_mut(|m| m.request_focus(detail.file_row_id(entry)));
        let header = "Prioridad de descarga";
        let (_, tree) = render(&mut explorer, vec![]);
        let folder_node = &tree.nodes.iter().find(|(_, n)| n.label() == Some("Temporada")).unwrap().1;
        assert_eq!(folder_node.role(), egui::accesskit::Role::Button);
        assert_eq!(folder_node.is_selected(), None);
        assert!(folder_node.supports_action(egui::accesskit::Action::Click));
        let description = folder_node.description().unwrap();
        assert!(description.contains(tr("Fila no seleccionada")));
        assert!(description.contains("Prioridad mixta") && description.contains("1 de 2 incluidos"));
        let button = tree.nodes.iter().find(|(_, n)| n.label() == Some(header)).unwrap().1.bounds().unwrap();
        assert!((button.y1 - button.y0 - CONTROL_HEIGHT as f64).abs() < 1.);
        focus(Entry::Folder(folder));
        let (action, _) = render(&mut explorer, vec![high()]);
        let Some(Action::FilePriority(mut indices, FilePriority::High)) = action else { panic!("Falta el cambio de carpeta") };
        indices.sort_unstable();
        assert_eq!(indices, [3, 7]);

        ctx.memory_mut(|m| m.request_focus(egui::Id::new(("buscar-en-torrent", &detail.hash))));
        let (_, search) = render(&mut explorer, vec![egui::Event::Text("Temporada/01".into())]);
        assert_eq!(explorer.results, [Entry::File(1)]);
        assert!(search.nodes.iter().any(|(_, n)| n.label() == Some(header) && n.is_disabled()));
        assert!(render(&mut explorer, vec![high()]).0.is_none());
        let file_node = search.nodes.iter().find(|(_, n)| n.label() == Some("Temporada/01.mp4")).unwrap().0;
        foreground.set(false);
        render(&mut explorer, vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: file_node, action: egui::accesskit::Action::Focus, data: None,
        })]);
        assert_eq!(explorer.selected.single(), Some(Entry::File(1)));
        let (_, result) = render(&mut explorer, vec![]);
        let file = result.nodes.iter().find(|(_, n)| n.label() == Some("Temporada/01.mp4")).unwrap();
        assert_eq!(file.1.role(), egui::accesskit::Role::Button);
        assert_eq!(file.1.is_selected(), None);
        assert!(file.1.supports_action(egui::accesskit::Action::Click));
        let description = file.1.description().unwrap();
        assert!(description.contains("Omitido") && description.contains(tr("Fila seleccionada")));
        render(&mut explorer, vec![click(&result, header)]);
        let (_, options) = render(&mut explorer, vec![]);
        let (action, _) = render(&mut explorer, vec![click(&options, "Alta")]);
        assert!(matches!(action, Some(Action::FilePriority(ids, FilePriority::High)) if ids == [7]));
    }
}

fn file_type(file: &FileRow) -> String {
    let ext = file
        .path
        .rsplit('/')
        .next()
        .unwrap_or("")
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_uppercase())
        .unwrap_or_default();
    let kind = if file.mime.starts_with("video/") {
        tr("Vídeo")
    } else if file.mime.starts_with("audio/") {
        tr("Audio")
    } else if file.mime.starts_with("image/") {
        tr("Imagen")
    } else if matches!(ext.as_str(), "SRT" | "ASS" | "SSA" | "VTT" | "SUB") {
        tr("Subtítulos")
    } else if file.mime.starts_with("text/") {
        tr("Texto")
    } else if ext == "PDF" {
        tr("Documento")
    } else {
        tr("Archivo")
    };
    if ext.is_empty() || ext.len() > 8 {
        kind.to_owned()
    } else {
        format!("{kind} {ext}")
    }
}

fn fitted(ui: &Ui, bounds: Rect, label: &str, size: f32, color: Color32) {
    if bounds.width() < 3. {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(),
        FontId::proportional(size),
        color,
    );
    job.wrap.max_width = bounds.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let text = ui.painter().layout_job(job);
    let top = bounds.center().y - text.size().y * 0.5;
    ui.painter()
        .with_clip_rect(bounds.intersect(ui.clip_rect()))
        .galley(pos2(bounds.left(), top), text, color);
}

fn paint_glyph(ui: &Ui, r: &egui::Response, kind: Icon, color: Color32) {
    let colors = Palette::of(ui);
    if r.hovered() || r.has_focus() {
        ui.painter()
            .rect_filled(r.rect.shrink(2.), 3., colors.selected);
    }
    if r.has_focus() {
        ui.painter().rect_stroke(
            r.rect.shrink(1.),
            3.,
            Stroke::new(1., colors.oxide),
            egui::StrokeKind::Inside,
        );
    }
    icon(ui, r.rect, kind, color);
}

pub(in crate::library_ui) fn glyph_button(ui: &mut Ui, kind: Icon, label: &str, enabled: bool) -> egui::Response {
    let colors = Palette::of(ui);
    let (_, rect) = ui.allocate_space(vec2(CONTROL_HEIGHT, CONTROL_HEIGHT));
    let button = ui.interact(
        rect,
        ui.make_persistent_id(label),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled() && enabled, label)
    });
    paint_glyph(
        ui,
        &button,
        kind,
        if enabled { colors.ink } else { colors.line },
    );
    button.on_hover_text(label)
}

fn search_scope(ui: &mut Ui, matches: usize) {
    let scope = tr("Torrent completo");
    let count = if matches == 1 { tr("1 coincidencia").to_owned() } else { tf("{0} coincidencias", &[&matches]) };
    let full = format!("{scope} · {count}");
    let colors = Palette::of(ui);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = ui.painter().layout_no_wrap(full.clone(), font, colors.secondary).size().x;
    let visible = if width <= ui.available_width() { &full } else { scope };
    let response = ui.add(egui::Label::new(RichText::new(visible).color(colors.secondary)).truncate());
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(full.as_str()));
    response.on_hover_text(full);
}

fn breadcrumbs(ui: &mut Ui, tree: &Manifest, folder: usize) -> Option<usize> {
    let colors = Palette::of(ui);
    let mut target = None;
    if glyph_button(ui, Icon::Up, tr("Subir un nivel"), folder != 0).clicked() && folder != 0 {
        target = Some(tree.parent(Entry::Folder(folder)));
    }
    ui.spacing_mut().item_spacing.x = 2.;
    let mut ids = vec![folder];
    while ids.last().copied() != Some(0) {
        ids.push(tree.parent(Entry::Folder(*ids.last().unwrap())));
    }
    ids.reverse();
    let label = |id| {
        if id == 0 {
            tr("Contenido")
        } else {
            tree.name(Entry::Folder(id))
        }
    };
    let measured = |id| {
        9. + ui
            .painter()
            .layout_no_wrap(label(id).to_owned(), FontId::proportional(13.), colors.ink)
            .size()
            .x
    };
    let widths: Vec<_> = ids.iter().map(|&id| measured(id)).collect();
    let available = ui.available_width();
    let full = widths.iter().sum::<f32>() + (ids.len().saturating_sub(1) as f32 * 15.);
    let needs_menu = ids.len() > 2 && full > available;
    for (i, &id) in ids.iter().enumerate() {
        if needs_menu && i > 0 && i < ids.len() - 1 {
            if i == 1 {
                crumb_divider(ui);
                ui.menu_button("…", |ui| {
                    ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                        for &parent in &ids[1..ids.len() - 1] {
                            if ui.button(label(parent)).clicked() {
                                target = Some(parent);
                                ui.close();
                            }
                        }
                    });
                })
                .response
                .on_hover_text(tr("Carpetas superiores"));
            }
            continue;
        }
        if i > 0 {
            crumb_divider(ui);
        }
        let w = widths[i].min(ui.available_width().max(8.));
        let (rect, _) = ui.allocate_exact_size(vec2(w, 25.), Sense::hover());
        let response = ui.interact(rect, ui.make_persistent_id(("ruta", id)), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label(id))
        });
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect, 3., colors.toolbar);
        }
        fitted(
            ui,
            rect.shrink2(vec2(3., 0.)),
            label(id),
            13.,
            if id == folder {
                colors.ink
            } else {
                colors.secondary
            },
        );
        if response.clicked() {
            target = Some(id);
        }
        response.on_hover_text(if id == 0 {
            tr("Contenido del torrent")
        } else {
            tree.path(Entry::Folder(id))
        });
    }
    target
}

fn crumb_divider(ui: &mut Ui) {
    let colors = Palette::of(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(10., 13.), Sense::hover());
    let c = rect.center();
    ui.painter().add(egui::Shape::line(
        vec![c + vec2(-2., -3.), c + vec2(1., 0.), c + vec2(-2., 3.)],
        Stroke::new(1., colors.secondary),
    ));
}

struct Columns {
    action: f32,
    priority: f32,
    progress: f32,
    size: f32,
    kind: f32,
}

fn selection_menu_label(selected: usize) -> String {
    match selected {
        0 => tr("Seleccionar").to_owned(),
        1 => tr("1 elemento seleccionado").to_owned(),
        n => tf("{0} elementos seleccionados", &[&n]),
    }
}

impl Columns {
    fn new(width: f32) -> Self {
        Self {
            action: 34.,
            priority: 88.,
            progress: if width >= 585. { 125. } else { 84. },
            size: 79.,
            kind: if width >= 755. {
                (width * 0.16).clamp(99., 200.)
            } else {
                0.
            },
        }
    }

    fn split(&self, rect: Rect) -> [Rect; 5] {
        let end = rect.right() - self.action;
        let priority = end - self.priority;
        let progress = priority - self.progress;
        let size = progress - self.size;
        let kind = size - self.kind;
        let slot = |from, to| Rect::from_min_max(pos2(from, rect.top()), pos2(to, rect.bottom()));
        [
            slot(rect.left(), kind),
            slot(kind, size),
            slot(size, progress),
            slot(progress, priority),
            slot(priority, end),
        ]
    }

    fn name_header(&self, ui: &Ui, rect: Rect, label: &str, selected: usize) -> (Rect, Rect, bool) {
        let name = self.split(rect)[0];
        let measure = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), FontId::proportional(12.), Palette::of(ui).ink).size().x;
        let available = (name.width() - 75.).max(25.).min(name.width().max(0.));
        let full = measure(label) + 30.;
        let compact = full > available;
        let width = if compact {
            if selected == 0 { 36. } else { measure(&selected.to_string()) + 28. }
        } else { full }.min(available);
        let split = name.right() - width;
        (Rect::from_min_max(name.min, pos2(split, name.bottom())),
         Rect::from_min_max(pos2(split, name.top()), name.max), compact)
    }

    fn header(&self, ui: &Ui, rect: Rect, name: Rect, order: &mut FileOrder, sortable: bool) -> Option<SortColumn> {
        let colors = Palette::of(ui);
        ui.painter().rect_filled(rect, 0., colors.toolbar);
        ui.painter()
            .hline(rect.x_range(), rect.bottom(), Stroke::new(1., colors.line));
        let [_, kind, size, progress, _] = self.split(rect);
        if self.kind > 0. {
            cell(ui, kind, tr("Tipo"), colors.secondary, 12., false);
        }
        let buttons = [(SortColumn::Name, name), (SortColumn::Size, size), (SortColumn::Download, progress)].map(|(column, bounds)| {
            let response = sortable.then(|| ui.interact(bounds, ui.make_persistent_id(("orden-archivos", column)), Sense::click()));
            (column, bounds, response)
        });
        let clicked = buttons.iter().find_map(|(column, _, response)| {
            response.as_ref().is_some_and(egui::Response::clicked).then_some(*column)
        });
        if let Some(column) = clicked {
            order.toggle(column);
        }
        for (column, bounds, response) in buttons {
            let right = column == SortColumn::Size;
            let active = column == order.column && sortable;
            let color = if active { colors.oxide } else { colors.secondary };
            let mut text = bounds;
            if active {
                if right { text.min.x += 8.; } else { text.max.x -= 8.; }
            }
            let label = cell(ui, text, column.label(), color, 12., right);
            let Some(response) = response else { continue };
            if active {
                let x = if right { label.left() - 6. } else { label.right() + 6. };
                let y = rect.center().y;
                let dy = if order.descending { 2. } else { -2. };
                ui.painter().with_clip_rect(bounds.intersect(ui.clip_rect())).add(egui::Shape::convex_polygon(
                    vec![pos2(x - 3., y - dy), pos2(x + 3., y - dy), pos2(x, y + dy)], color, Stroke::NONE,
                ));
            }
            response.widget_info(|| egui::WidgetInfo::labeled(
                egui::WidgetType::Button, ui.is_enabled(), tf("Ordenar por {0}", &[&column.label()]),
            ));
            if active {
                use egui::accesskit::SortDirection;
                ui.ctx().accesskit_node_builder(response.id, |n| n.set_sort_direction(
                    if order.descending { SortDirection::Descending } else { SortDirection::Ascending }
                ));
            }
            if response.has_focus() {
                ui.painter().rect_stroke(bounds.shrink(1.), 2., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
            }
            response.on_hover_text(tf("Ordenar por {0}", &[&column.label()]))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        clicked
    }

    fn selection_menu(
        &self, ui: &mut Ui, bounds: Rect, compact: bool, entries: &[Entry], rows: &mut Rows, focus: Option<Entry>,
        file_actions: impl FnOnce(&mut Ui, &Rows) -> bool,
    ) {
        let colors = Palette::of(ui);
        let mut changed = false;
        let response = ui.scope_builder(
            egui::UiBuilder::new().max_rect(bounds).layout(Layout::left_to_right(Align::Center)),
            |ui| ui.add_enabled_ui(!entries.is_empty(), |ui| {
                let button = egui::Button::new("").min_size(bounds.size()).frame_when_inactive(false);
                let response = ui.add(button);
                // Open beside the filenames. Popup retains its usual edge-of-window fallbacks.
                egui::Popup::menu(&response).align(egui::emath::RectAlign {
                    parent: egui::Align2::RIGHT_BOTTOM, child: egui::Align2::LEFT_TOP,
                }).show(|ui| {
                    transfer_menu::layout(ui);
                    if transfer_menu::command(ui, Icon::Check, rows.len() < entries.len(), tr("Seleccionar todo"), None).clicked() {
                        rows.select_all(entries, focus);
                    } else if transfer_menu::command(ui, Icon::Reorder, true, tr("Invertir selección"), None).clicked() {
                        rows.invert(entries, focus);
                    } else if transfer_menu::command(ui, Icon::Close, rows.len() > 0, tr("Quitar selección"), None).clicked() {
                        rows.deselect(focus);
                    } else {
                        ui.separator();
                        if !file_actions(ui, rows) {
                            return;
                        }
                    }
                    changed = true;
                    ui.close();
                });
                response
            }).inner,
        ).inner;
        if changed {
            response.request_focus();
        }
        let count = match rows.len() {
            1 => tr("1 elemento seleccionado").to_owned(),
            n => tf("{0} elementos seleccionados", &[&n]),
        };
        let ink = if response.enabled() { colors.ink } else { colors.secondary };
        let text_rect = Rect::from_min_max(bounds.left_top() + vec2(8., 0.), bounds.right_bottom() - vec2(19., 0.));
        if compact && rows.len() == 0 {
            if bounds.width() >= 32. {
                icon(ui, Rect::from_center_size(pos2(bounds.left() + 12., bounds.center().y), vec2(14., 14.)), Icon::Library, ink);
            }
        } else {
            let label = if compact { rows.len().to_string() } else { selection_menu_label(rows.len()) };
            fitted(ui, text_rect, &label, 12., ink);
        }
        let chevron = pos2(bounds.right() - 9., bounds.center().y);
        ui.painter().add(egui::Shape::line(vec![chevron - vec2(3.5, 1.5), chevron + vec2(0., 2.), chevron + vec2(3.5, -1.5)], Stroke::new(1.3, ink)));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_label(tr("Selección de archivos"));
            node.set_description(count);
        });
        response.on_hover_text(tr("Selección de archivos"));
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        ui: &Ui,
        rect: Rect,
        kind: Icon,
        tint: Color32,
        name: &str,
        parent: Option<&str>,
        description: &str,
        totals: Totals,
    ) {
        let colors = Palette::of(ui);
        let [name_rect, type_rect, size_rect, progress_rect, priority_rect] = self.split(rect);
        let file_name = Rect::from_min_max(
            name_rect.left_top() + vec2(29., 0.),
            name_rect.right_bottom() - vec2(6., 0.),
        );
        icon(
            ui,
            Rect::from_center_size(
                pos2(name_rect.left() + 13., rect.center().y),
                vec2(18., 18.),
            ),
            kind,
            tint,
        );
        if let Some(path) = parent {
            let bottom = file_name.bottom();
            let y = file_name.center().y + 2.;
            fitted(
                ui,
                Rect::from_min_max(file_name.min, pos2(file_name.right(), y)),
                name,
                13.,
                if totals.wanted == 0 {
                    colors.secondary
                } else {
                    colors.ink
                },
            );
            fitted(
                ui,
                Rect::from_min_max(
                    pos2(file_name.left(), y - 2.),
                    pos2(file_name.right(), bottom - 2.),
                ),
                path,
                11.,
                colors.secondary,
            );
        } else {
            fitted(
                ui,
                file_name,
                name,
                13.5,
                if totals.wanted == 0 {
                    colors.secondary
                } else {
                    colors.ink
                },
            );
        }
        if self.kind > 0. {
            fitted(
                ui,
                type_rect.shrink2(vec2(8., 0.)),
                description,
                12.,
                colors.secondary,
            );
        }
        cell(ui, size_rect, &bytes(totals.size), colors.ink, 12.5, true);
        cell(ui, priority_rect, priority::label(totals.priority), colors.secondary, 12.5, false);
        let progress = progress_rect.shrink2(vec2(13., 0.));
        if let Some(fraction) = totals.fraction() {
            let percent = progress_label(totals.done, totals.wanted_size, true);
            ui.painter().text(
                progress.right_center(),
                Align2::RIGHT_CENTER,
                percent,
                FontId::proportional(12.),
                colors.secondary,
            );
            if progress.width() > 68. {
                let track = Rect::from_center_size(
                    pos2(
                        (progress.left() + progress.right() - 42.) * 0.5,
                        progress.center().y,
                    ),
                    vec2(progress.width() - 42., 4.),
                );
                ui.painter().rect_filled(track, 2., colors.line);
                if fraction > 0. {
                    let fill = Rect::from_min_size(
                        track.min,
                        vec2((track.width() * fraction as f32).max(1.), track.height()),
                    );
                    ui.painter().rect_filled(
                        fill,
                        2.,
                        if fraction >= 1. {
                            colors.complete
                        } else {
                            colors.oxide
                        },
                    );
                }
            }
        } else {
            let status = if totals.wanted == 0 && matches!(kind, Icon::Folder) {
                tr("Omitida")
            } else if totals.wanted == 0 {
                tr("Omitido")
            } else {
                tr("Sin verificar")
            };
            fitted(ui, progress, status, 12., colors.secondary);
        }
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            Stroke::new(1., colors.toolbar),
        );
    }
}
