use super::*;
use crate::engine::{FilePriority, MediaKind, media_kind};
use crate::library_ui::file_priority;
use crate::library_ui::manifest::{Entry, Manifest};
use crate::library_ui::view::InitialContent;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

mod history;
mod outside;
mod preview;
mod range;
mod review;
mod sorting;
mod navigation;
mod location;
mod playback;
mod menu;
mod tree_rows;
mod space;
use review::ReviewFilter;
use sorting::{Column, FileOrder};

fn media_slot(kind: MediaKind) -> usize {
    match kind {
        MediaKind::Video => 0,
        MediaKind::Audio => 1,
    }
}

#[derive(Clone, Copy)]
enum Choice<'a> {
    Check(bool),
    Only(MediaKind),
    Positions(&'a HashSet<usize>),
    Initial,
    Priority(FilePriority),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct FolderTotals {
    bytes: u64,
    selected_bytes: u64,
    checked: usize,
    high: usize,
    low: usize,
}

impl FolderTotals {
    fn file(bytes: u64, checked: bool, priority: FilePriority) -> Self {
        Self {
            bytes, selected_bytes: if checked { bytes } else { 0 }, checked: usize::from(checked),
            high: usize::from(priority == FilePriority::High), low: usize::from(priority == FilePriority::Low),
        }
    }

    fn add(&mut self, other: Self) {
        self.bytes += other.bytes;
        self.selected_bytes += other.selected_bytes;
        self.checked += other.checked;
        self.high += other.high;
        self.low += other.low;
    }

    fn replace_selection(&mut self, before: Self, after: Self) {
        self.selected_bytes = self.selected_bytes - before.selected_bytes + after.selected_bytes;
        self.checked = self.checked - before.checked + after.checked;
        self.high = self.high - before.high + after.high;
        self.low = self.low - before.low + after.low;
    }
}

pub(crate) struct Selection {
    pub(in crate::library_ui) bookmark: Option<Box<crate::library_ui::continue_watching::BookmarkReview>>,
    files: Vec<PreviewFile>,
    tree: Manifest,
    folders: Vec<FolderTotals>,
    expanded: HashSet<usize>,
    order: FileOrder,
    ordered_children: HashMap<usize, Vec<Entry>>,
    search_order: Option<Vec<usize>>,
    visible: Vec<(Entry, usize)>,
    review_filter: ReviewFilter,
    query: String,
    searching: bool,
    matched_checked: usize,
    matched_bytes: u64,
    matched_files: Vec<bool>,
    outside_sample: std::sync::OnceLock<Vec<usize>>,
    selected_bytes: u64,
    wanted_revision: u64,
    changed_positions: BTreeSet<usize>,
    history: Box<history::History>,
    space_preview: Option<Box<space::DraftSpace>>,
    reset_scroll: bool,
    list_viewport: Option<navigation::ListViewport>,
    result_position: Option<navigation::ResultPosition>,
    // File position, not torrent index. Padding files aren't rows in this editor.
    pending_reveal: Option<usize>,
    search_return: Option<location::SearchReturn>,
    navigation: navigation::Navigation,
    check_anchor: Option<range::CheckAnchor>,
    range_feedback: Box<preview::Feedback>,
    initial: Vec<bool>,
    kinds: Vec<Option<MediaKind>>,
    // Positions in natural tree order. The playback menu can iterate only the
    // selected media, even when the torrent has thousands of unrelated files.
    selected_media: BTreeSet<usize>,
    // The manifest is immutable for the life of this draft. Rank subtitles
    // only for the video whose context menu has actually opened.
    video_subtitles: Option<(usize, Vec<usize>)>,
    // A menu may stay open for many frames. Match the whole series only once.
    series_subtitles: Option<Vec<usize>>,
    all_kind_counts: [usize; 2],
    scope_kind_counts: [usize; 2],
    pub(super) wanted: BTreeSet<usize>,
    pub(super) priorities: BTreeMap<usize, FilePriority>,
    initial_priorities: BTreeMap<usize, FilePriority>,
    importing: bool,
}

impl Selection {
    #[cfg(test)]
    fn new(files: Vec<PreviewFile>, wanted: BTreeSet<usize>) -> Self {
        Self::build(files, false, BTreeMap::new(), |_, _| wanted)
    }

    pub(super) fn for_import(files: Vec<PreviewFile>, policy: InitialContent) -> Self {
        let mut series_subtitles = None;
        let mut draft = Self::build(files, true, BTreeMap::new(), |files, kinds| {
            if let Some(kind) = policy.media_kind() {
                let mut matching: BTreeSet<_> = files
                    .iter()
                    .zip(kinds)
                    .filter(|(_, found)| **found == Some(kind))
                    .map(|(file, _)| file.index)
                    .collect();
                if !matching.is_empty() {
                    if policy == InitialContent::VideoSubtitles {
                        let subtitles = crate::subtitle_match::companions_for_all_videos(files);
                        matching.extend(subtitles.iter().map(|&pos| files[pos].index));
                        series_subtitles = Some(subtitles);
                    }
                    return matching;
                }
            }
            files.iter().map(|file| file.index).collect()
        });
        draft.series_subtitles = series_subtitles;
        draft
    }

    fn build(
        files: Vec<PreviewFile>,
        importing: bool,
        priorities: BTreeMap<usize, FilePriority>,
        wanted_for: impl FnOnce(&[PreviewFile], &[Option<MediaKind>]) -> BTreeSet<usize>,
    ) -> Self {
        // An empty file can still be checked manually, but it is not a
        // playable target for a media preset, a bulk selection or the queue.
        let kinds: Vec<_> = files
            .iter()
            .map(|f| if f.bytes == 0 { None } else { media_kind(Path::new(&f.path)) })
            .collect();
        let wanted = wanted_for(&files, &kinds);
        let tree = Manifest::new(files.iter().map(|f| f.path.as_str()));
        let mut folders = vec![FolderTotals::default(); tree.folder_count()];
        let mut selected_bytes = 0;
        let mut initial = Vec::with_capacity(files.len());
        let mut selected_media = BTreeSet::new();
        let mut all_kind_counts = [0; 2];
        for (pos, file) in files.iter().enumerate() {
            let checked = wanted.contains(&file.index);
            let priority = priorities.get(&file.index).copied().unwrap_or_default();
            initial.push(checked);
            let kind = kinds[pos];
            if let Some(kind) = kind {
                all_kind_counts[media_slot(kind)] += 1;
            }
            if checked && kind.is_some() {
                selected_media.insert(tree.file_order(pos));
            }
            if checked {
                selected_bytes += file.bytes;
            }
            folders[tree.parent(Entry::File(pos))].add(FolderTotals::file(file.bytes, checked, priority));
        }
        for (child, parent) in tree.folders_bottom_up() {
            let subtotal = folders[child];
            folders[parent].add(subtotal);
        }
        let mut this = Self {
            importing,
            bookmark: None,
            initial_priorities: priorities.clone(),
            priorities,
            files,
            tree,
            folders,
            expanded: HashSet::new(),
            order: FileOrder::default(),
            ordered_children: HashMap::new(),
            search_order: None,
            visible: Vec::new(),
            review_filter: ReviewFilter::All,
            query: String::new(),
            searching: false,
            matched_checked: 0,
            matched_bytes: 0,
            matched_files: Vec::new(),
            outside_sample: Default::default(),
            selected_bytes,
            wanted_revision: 0,
            changed_positions: BTreeSet::new(),
            history: Box::default(),
            space_preview: None,
            reset_scroll: false,
            list_viewport: None,
            result_position: None,
            pending_reveal: None,
            search_return: None,
            navigation: Default::default(),
            check_anchor: None,
            range_feedback: Box::default(),
            initial,
            kinds,
            selected_media,
            video_subtitles: None,
            series_subtitles: None,
            all_kind_counts,
            scope_kind_counts: all_kind_counts,
            wanted,
        };
        this.rebuild();
        this
    }

    pub(crate) fn from_files(files: &[FileRow]) -> Self {
        Self::build(
            files
                .iter()
                .map(|f| PreviewFile {
                    index: f.index,
                    path: f.path.clone(),
                    bytes: f.bytes,
                })
                .collect(),
            false,
            files
                .iter()
                .filter(|f| f.priority != FilePriority::Normal)
                .map(|f| (f.index, f.priority))
                .collect(),
            |_, _| files.iter().filter(|f| f.wanted).map(|f| f.index).collect(),
        )
    }

    pub(in crate::library_ui) fn reveal_file(&mut self, index: usize) -> bool {
        let Some(pos) = self.files.iter().position(|file| file.index == index) else {
            return false;
        };
        self.clear_search_return();
        self.reveal_position(pos);
        true
    }

    pub(super) fn reveal_from(&mut self, incoming: &Self) {
        if let Some(pos) = incoming.pending_reveal {
            self.reveal_file(incoming.files[pos].index);
        }
        self.bookmark.clone_from(&incoming.bookmark);
    }

    fn show_priorities(&self) -> bool {
        !self.importing || self.files.len() > 1
    }

    pub(super) fn changed_priorities(&self) -> BTreeMap<usize, FilePriority> {
        let mut changes: BTreeMap<_, _> = self
            .priorities
            .iter()
            .filter_map(|(&index, &level)| {
                (self.initial_priorities.get(&index) != Some(&level)).then_some((index, level))
            })
            .collect();
        for &index in self.initial_priorities.keys() {
            if !self.priorities.contains_key(&index) {
                changes.insert(index, FilePriority::Normal);
            }
        }
        changes
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    pub(super) fn changed_files(&self) -> (Vec<usize>, Vec<usize>) {
        let mut include = Vec::new();
        let mut skip = Vec::new();
        // Preserve manifest order when a sorted or filtered view changes just a few rows.
        for &pos in &self.changed_positions {
            let index = self.files[pos].index;
            if self.initial[pos] {
                skip.push(index);
            } else {
                include.push(index);
            }
        }
        (include, skip)
    }

    pub(super) fn visible_rows(&self) -> usize {
        self.visible.len()
    }

    pub(super) fn row_height(&self, compact: bool) -> f32 {
        let height: f32 = match (self.flat_view(), compact) {
            (true, true) => 35.,
            (true, false) => 41.,
            (false, true) => 24.,
            (false, false) => 29.,
        };
        if self.show_priorities() { height.max(CONTROL_HEIGHT) } else { height }
    }

    pub(super) fn selected_bytes(&self) -> u64 {
        self.selected_bytes
    }

    pub(super) fn wanted_revision(&self) -> u64 {
        self.wanted_revision
    }

    fn search_id(ctx: &Context) -> egui::Id {
        egui::Id::new(("buscar-en-seleccion", ctx.viewport_id()))
    }

    pub(super) fn escape_search(&mut self, ctx: &Context, repeat: bool) -> bool {
        let id = Self::search_id(ctx);
        if repeat {
            // egui releases focus before widgets see Escape, including key repeats.
            ctx.memory_mut(|m| {
                if m.had_focus_last_frame(id) {
                    m.request_focus(id);
                }
            });
            return true;
        }
        if self.leave_outside() {
            return true;
        }
        if !self.query.is_empty() {
            self.query.clear();
            self.clear_search_return();
            self.rebuild();
            self.reset_scroll = true;
            ctx.memory_mut(|m| m.request_focus(id));
            return true;
        }
        self.set_review_filter(ReviewFilter::All) || self.return_to_results()
    }

    pub(super) fn wanted_media(&self) -> impl ExactSizeIterator<Item = &PreviewFile> {
        self.wanted_media_positions().map(|pos| &self.files[pos])
    }

    fn wanted_media_positions(&self) -> impl ExactSizeIterator<Item = usize> {
        let order = self.tree.files(Entry::Folder(0));
        self.selected_media.iter().map(|rank| order[*rank])
    }

    pub(super) fn matching_media(&self, query: &str, results: &mut Vec<usize>) {
        results.clear();
        let positions = self.wanted_media_positions();
        if query.trim().is_empty() {
            results.extend(positions);
        } else {
            results.extend(self.tree.path_index().search(query, positions));
        }
    }

    pub(super) fn preview_file(&self, position: usize) -> &PreviewFile {
        &self.files[position]
    }

    fn check_file(&mut self, pos: usize, checked: bool) -> bool {
        let file = &self.files[pos];
        let changed = if checked {
            self.wanted.insert(file.index)
        } else {
            self.wanted.remove(&file.index)
        };
        if !changed {
            return false;
        }
        self.history.record_check(pos);
        // Only a change outside the current results can invalidate this
        // preview. Visible checkbox edits stay independent of library size.
        if self.searching && self.matched_files.get(pos) != Some(&true) {
            self.outside_sample.take();
        }
        if checked == self.initial[pos] {
            self.changed_positions.remove(&pos);
        } else {
            self.changed_positions.insert(pos);
        }
        self.wanted_revision += 1;
        if self.kinds[pos].is_some() && file.bytes > 0 {
            let rank = self.tree.file_order(pos);
            if checked {
                self.selected_media.insert(rank);
            } else {
                self.selected_media.remove(&rank);
            }
        }
        if checked {
            self.selected_bytes += file.bytes;
        } else {
            self.selected_bytes -= file.bytes;
        }
        // A checked row leaves Skipped immediately, so its subtotal stays zero.
        if self.flat_view() && self.review_filter != ReviewFilter::Skipped
            && self.matched_files.get(pos) == Some(&true)
        {
            if checked {
                self.matched_checked += 1;
                self.matched_bytes += file.bytes;
            } else {
                self.matched_checked -= 1;
                self.matched_bytes -= file.bytes;
            }
        }
        true
    }

    fn file_totals(&self, pos: usize) -> FolderTotals {
        let file = &self.files[pos];
        FolderTotals::file(file.bytes, self.wanted.contains(&file.index), self.priorities.get(&file.index).copied().unwrap_or_default())
    }

    fn edit_file(&mut self, pos: usize, choice: Choice<'_>) -> bool {
        let checked = match choice {
            Choice::Check(checked) => checked,
            Choice::Only(kind) => self.kinds[pos] == Some(kind),
            Choice::Positions(positions) => positions.contains(&pos),
            Choice::Initial => self.initial[pos],
            Choice::Priority(level) => return self.change_file_priority(pos, level),
        };
        self.check_file(pos, checked)
    }

    fn update_ancestor_totals(&mut self, mut entry: Entry, before: FolderTotals, after: FolderTotals) {
        while entry != Entry::Folder(0) {
            let parent = self.tree.parent(entry);
            self.folders[parent].replace_selection(before, after);
            entry = Entry::Folder(parent);
        }
    }

    fn edit_one(&mut self, pos: usize, choice: Choice<'_>) {
        let before = self.file_totals(pos);
        if self.edit_file(pos, choice) {
            self.update_ancestor_totals(Entry::File(pos), before, self.file_totals(pos));
        }
    }

    fn set_file(&mut self, pos: usize, checked: bool) {
        self.record_edit(|draft| draft.edit_one(pos, Choice::Check(checked)));
    }

    fn edit_tree(&mut self, entry: Entry, choice: Choice<'_>) {
        self.record_edit(|draft| draft.apply_tree(entry, choice));
    }

    fn apply_tree(&mut self, entry: Entry, choice: Choice<'_>) {
        let root = match entry {
            Entry::Folder(id) => id,
            Entry::File(pos) => return self.edit_one(pos, choice),
        };
        let before = self.folders[root];
        let count = self.tree.files(entry).len();
        let unchanged = match choice {
            Choice::Check(true) => before.checked == count,
            Choice::Check(false) => before.checked == 0,
            Choice::Priority(level) => self.priority(entry) == Some(level),
            Choice::Initial => self.changed_positions.is_empty(),
            Choice::Only(_) | Choice::Positions(_) => false,
        };
        if unchanged { return; }

        // Retotal each folder once. Walking back to the root for every edited file
        // makes changing a shared, deeply nested folder expensive on the UI thread.
        let mut folders = vec![root];
        let mut next = 0;
        while next < folders.len() {
            let folder = folders[next];
            next += 1;
            let mut direct = FolderTotals::default();
            for index in 0..self.tree.children(folder).len() {
                match self.tree.children(folder)[index] {
                    Entry::Folder(child) => folders.push(child),
                    Entry::File(pos) => {
                        self.edit_file(pos, choice);
                        direct.add(self.file_totals(pos));
                    }
                }
            }
            self.folders[folder] = direct;
        }
        for &child in folders[1..].iter().rev() {
            let subtotal = self.folders[child];
            self.folders[self.tree.parent(Entry::Folder(child))].add(subtotal);
        }
        self.update_ancestor_totals(entry, before, self.folders[root]);
    }

    fn set_entry(&mut self, entry: Entry, checked: bool) {
        let revision = self.wanted_revision;
        self.edit_tree(entry, Choice::Check(checked));
        if self.review_filter != ReviewFilter::All && self.wanted_revision != revision {
            if self.review_filter.accepts(checked) {
                // A previously hidden item can join this view after a folder edit.
                self.rebuild();
            } else {
                self.retain_review_files();
            }
        }
    }

    fn set_scope(&mut self, choice: Choice<'_>) {
        self.check_anchor = None;
        let revision = self.wanted_revision;
        if !self.flat_view() {
            self.edit_tree(Entry::Folder(0), choice);
            return;
        }
        // Keep the current projection fixed until every matching file has been edited.
        self.record_edit(|draft| {
            for i in 0..draft.visible.len() {
                let (Entry::File(pos), _) = draft.visible[i] else { continue };
                draft.edit_one(pos, choice);
            }
        });
        if self.review_filter != ReviewFilter::All && self.wanted_revision != revision {
            self.retain_review_files();
        }
    }

    fn priority(&self, entry: Entry) -> Option<FilePriority> {
        match entry {
            Entry::File(pos) => Some(
                self.priorities
                    .get(&self.files[pos].index)
                    .copied()
                    .unwrap_or_default(),
            ),
            Entry::Folder(id) => {
                let totals = &self.folders[id];
                let count = self.tree.files(entry).len();
                if totals.high == count {
                    Some(FilePriority::High)
                } else if totals.low == count {
                    Some(FilePriority::Low)
                } else if totals.high + totals.low == 0 {
                    Some(FilePriority::Normal)
                } else {
                    None
                }
            }
        }
    }

    fn set_priority(&mut self, entry: Entry, level: FilePriority) {
        self.edit_tree(entry, Choice::Priority(level));
    }

    fn change_file_priority(&mut self, pos: usize, level: FilePriority) -> bool {
        let index = self.files[pos].index;
        let previous = if level == FilePriority::Normal {
            self.priorities.remove(&index)
        } else {
            self.priorities.insert(index, level)
        }
        .unwrap_or_default();
        if level != previous {
            self.history.record_priority(pos, previous);
        }
        level != previous
    }

    fn scope_label(&self) -> &'static str {
        if self.review_filter != ReviewFilter::All {
            tr("Seleccionar archivos visibles")
        } else if self.searching {
            tr("Seleccionar resultados de búsqueda")
        } else {
            tr("Seleccionar todos los archivos")
        }
    }


    fn toolbar(&mut self, ui: &mut Ui) {
        let find = ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F));
        let id = Self::search_id(ui.ctx());
        ui.horizontal(|ui| {
            if matches!(self.review_filter, ReviewFilter::Outside { .. }) {
                self.outside_toolbar(ui, find);
                return;
            }
            if self.has_search_return() {
                self.location_toolbar(ui, find);
                return;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.selection_menu(ui);
                self.history_buttons(ui);
                let width = ui.available_width();
                if find {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                let enter_list = self.navigation.from_search(ui, id);
                let edit =
                    search_field(ui, id, &mut self.query, width, tr("Buscar en los archivos"));
                if edit.changed() {
                    self.clear_search_return();
                    self.rebuild();
                    self.reset_scroll = true;
                }
                if enter_list {
                    self.focus_visible(ui, 0);
                }
                crate::library_ui::file_search_hint(edit, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4. (Ctrl+F)"));
            });
        });
    }

    #[cfg(test)]
    pub(super) fn show(&mut self, ui: &mut Ui, compact: bool) {
        let bottom = ui.max_rect().bottom() - CONTROL_HEIGHT - 4. - ui.spacing().item_spacing.y;
        let focus_filter = self.show_table(ui, compact, bottom);
        ui.add_space(4.);
        self.show_count(ui, focus_filter);
    }

    pub(super) fn show_table(&mut self, ui: &mut Ui, compact: bool, bottom: f32) -> bool {
        self.show_import_table(ui, compact, bottom, false).0
    }

    /// The final value is the height that can be removed while keeping the
    /// folder and its first file available in a detached import review.
    pub(super) fn show_import_table(&mut self, ui: &mut Ui, compact: bool, bottom: f32, can_play: bool) -> (bool, Option<usize>, f32) {
        let colors = Palette::of(ui);
        self.range_feedback.begin(ui);
        self.history_shortcuts(ui);
        let keyboard_target = self.navigation.take_target(ui);
        let returning = match keyboard_target {
            Some(navigation::Target::Results(position)) => Some(position),
            _ => None,
        };
        if matches!(keyboard_target, Some(navigation::Target::Search))
            || returning.is_some_and(|position| !position.focused || self.visible.is_empty())
        {
            let id = Self::search_id(ui.ctx());
            ui.memory_mut(|m| m.request_focus(id));
        }
        let mut focus_filter = false;
        let mut play_file = None;
        let mut spare_height = 0.;
        if self.files.len() > 1 {
            self.toolbar(ui);
            ui.add_space(5.);
        }
        Frame::new()
            .fill(colors.field)
            .stroke(Stroke::new(1., colors.line))
            .corner_radius(3)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                focus_filter = self.header(ui);
                if self.visible.is_empty() {
                    ui.add_space(12.);
                    ui.horizontal(|ui| {
                        ui.add_space(10.);
                        let message = match (self.searching, self.review_filter) {
                            (_, ReviewFilter::Outside { .. }) => tr("No quedan otros archivos incluidos."),
                            (false, ReviewFilter::Included) => tr("No hay archivos incluidos."),
                            (false, ReviewFilter::Skipped) => tr("No hay archivos omitidos."),
                            _ => tr("Ningún archivo coincide."),
                        };
                        ui.label(RichText::new(message).color(colors.secondary));
                        if self.flat_view() && ui.button(tr("Ver todos los archivos")).clicked() {
                            self.query.clear();
                            if !self.set_review_filter(ReviewFilter::All) {
                                self.rebuild();
                                self.reset_scroll = true;
                            }
                            focus_filter = true;
                        }
                    });
                    ui.add_space(12.);
                    return;
                }
                let row_height = self.row_height(compact);
                let viewport = ui.ctx().screen_rect().height();
                let available = (bottom - ui.next_widget_position().y - 1.).max(row_height);
                let max_height = if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
                    available.min((viewport * 0.30).clamp(72., 330.))
                } else { available };
                let table_height = (self.visible.len() as f32 * row_height)
                    .min(max_height)
                    .min(ui.clip_rect().height().max(row_height));
                let mut scroll = ScrollArea::vertical()
                    .id_salt("contenido-seleccion")
                    .min_scrolled_height(table_height)
                    .max_height(table_height)
                    .auto_shrink([false, true]);
                let host = ui.ctx().viewport_id();
                let painting = ui.is_visible() && !ui.is_sizing_pass();
                let transfer = if let Some(position) = returning {
                    position.restore(&self.visible, table_height, row_height)
                } else {
                    self.list_viewport
                        .filter(|_| !self.reset_scroll && self.pending_reveal.is_none() && keyboard_target.is_none())
                        .and_then(|saved| saved.transfer(host, table_height, row_height, &self.visible))
                };
                if let Some((offset, _)) = transfer {
                    scroll = scroll.vertical_scroll_offset(offset);
                }
                if self.reset_scroll {
                    scroll = scroll.vertical_scroll_offset(0.);
                    if painting {
                        if self.searching && !matches!(self.review_filter, ReviewFilter::Outside { .. }) {
                            self.result_position = None;
                        }
                        self.reset_scroll = false;
                    }
                }
                let keyboard_row = keyboard_target.and_then(|target| target.row(&self.visible));
                if let Some(row) = keyboard_row {
                    let id = ui.make_persistent_id(egui::Id::new("contenido-seleccion"));
                    let offset = egui::scroll_area::State::load(ui.ctx(), id).map_or(0., |state| state.offset.y);
                    let top = row as f32 * row_height;
                    scroll = scroll.vertical_scroll_offset(offset.min(top).max(top + row_height - table_height).max(0.));
                }
                if let Some(pos) = self.pending_reveal
                    && let Some(row) = self.visible.iter().position(|&(entry, _)| entry == Entry::File(pos))
                {
                    let centered = (row as f32 + 0.5) * row_height - table_height * 0.5;
                    let end = (self.visible.len() as f32 * row_height - table_height).max(0.);
                    scroll = scroll.vertical_scroll_offset(centered.clamp(0., end));
                }
                let focus_row = keyboard_row.or_else(|| transfer.and_then(|(_, row)| row));
                let output = scroll.show_rows(ui, row_height, self.visible.len(), |ui, range| {
                    let mut edit = None;
                    let focused = ui.memory(|m| m.focused());
                    let mut focus = None;
                    let mut visited = None;
                    let mut targets = preview::Targets::default();
                    for i in range.clone() {
                        let entry = self.visible[i].0;
                        let id = ui.make_persistent_id(("archivo-elegible", entry)).with("marcar");
                        if focus_row == Some(i) && painting && ui.is_enabled() {
                            ui.memory_mut(|m| m.request_focus(id));
                        }
                        if focused == Some(id) || focus_row == Some(i) {
                            focus = Some(navigation::Target::Row(i, entry));
                        }
                        if self.search_return.as_ref().is_some_and(|s| entry == Entry::File(s.position)) {
                            visited = Some(navigation::Target::Row(i, entry));
                        }
                        if let Some(action) = self.row(ui, i, row_height, can_play, &mut targets) {
                            edit = Some((i, action));
                        }
                    }
                    if edit.is_none() && painting && ui.is_enabled() {
                        self.preview_range(ui, targets, range, row_height, keyboard_row.is_some());
                    }
                    // A checkbox can remove its own row from a filtered result.
                    // Finish laying out this projection before changing its length.
                    match edit {
                        Some((i, RowAction::Check { wanted, focused, extend })) => {
                            self.range_feedback.commit(extend);
                            let next = self.apply_row_check(i, wanted, extend);
                            // The virtualized rows above were painted using the old selection.
                            // Present their new checkmarks together with the updated footer.
                            ui.ctx().request_discard("paint the updated file selection");
                            if focused && self.review_filter != ReviewFilter::All {
                                if self.visible.is_empty() {
                                    focus_filter = true;
                                } else {
                                    self.focus_visible(ui, next.min(self.visible.len() - 1));
                                }
                            }
                        }
                        Some((i, RowAction::Navigate(key))) => {
                            let page = (table_height / row_height).floor().max(1.) as usize;
                            self.navigate(ui, i, key, page);
                        }
                        Some((_, RowAction::ShowInFolder(pos))) => {
                            self.show_in_folder(pos);
                            ui.ctx().request_discard("show the file in the torrent tree");
                        }
                        Some((i, RowAction::Expand(folder))) => self.toggle_folder_at(i, folder),
                        Some((_, RowAction::Play(index))) => play_file = Some(index),
                        Some((row, RowAction::OnlyVideo(video))) => {
                            self.select_only_video(video);
                            if self.visible.is_empty() {
                                focus_filter = true;
                            } else {
                                let next = self.visible.iter().position(|&(entry, _)| entry == Entry::File(video))
                                    .unwrap_or_else(|| row.min(self.visible.len() - 1));
                                self.focus_visible(ui, next);
                            }
                            ui.ctx().request_discard("paint the video and subtitle selection together");
                        }
                        None => {}
                    }
                    focus.or(visited)
                });
                if painting {
                    spare_height = output.inner_rect.height() - self.files.len().min(2) as f32 * row_height;
                    let viewport = navigation::ListViewport::capture(
                        host, output.state.offset.y, output.inner_rect.height(), row_height, output.inner,
                    );
                    self.list_viewport = Some(viewport);
                    if self.outside_summary().is_some() {
                        let id = Self::search_id(ui.ctx());
                        let search = ui.memory(|m| m.has_focus(id));
                        self.result_position = viewport.remember(&self.visible, self.result_position, search);
                    }
                }
            });
        (focus_filter, play_file, spare_height)
    }

    pub(super) fn show_count(&mut self, ui: &mut Ui, focus_filter: bool) {
        let colors = Palette::of(ui);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.files.len() > 1 {
                    let filter = self.review_control(ui);
                    if focus_filter {
                        filter.request_focus();
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if self.range_feedback.show(ui) {
                        return;
                    }
                    let selected = match self.files.len() {
                        1 if self.wanted.is_empty() => tr("Ningún archivo seleccionado").to_owned(),
                        1 => tr("1 archivo seleccionado").to_owned(),
                        total => tf("{0} de {1} archivos seleccionados", &[&self.wanted.len(), &total]),
                    };
                    ui.label(RichText::new(selected).size(12.).color(colors.secondary));
                    ui.label(RichText::new("·").color(colors.secondary));
                    ui.label(RichText::new(bytes(self.selected_bytes)).size(12.).strong().color(colors.ink));
                });
            });
        });
    }

    fn review_control(&mut self, ui: &mut Ui) -> egui::Response {
        let label = match self.review_filter {
            ReviewFilter::All => tr("Todos los archivos"),
            ReviewFilter::Included => tr("Archivos incluidos"),
            ReviewFilter::Skipped => tr("Archivos omitidos"),
            ReviewFilter::Outside { .. } => tr("Otros incluidos"),
        };
        let original_ink = ui.visuals().override_text_color;
        ui.push_id("file-review", |ui| {
            if self.review_filter != ReviewFilter::All {
                ui.visuals_mut().override_text_color = Some(Palette::of(ui).oxide);
            }
            menu_control(ui, label, |ui| {
                ui.visuals_mut().override_text_color = original_ink;
                if self.outside_summary().is_some()
                    && ui.selectable_label(false, tr("Incluidos fuera de la búsqueda")).clicked()
                {
                    self.review_outside();
                    ui.close();
                    ui.ctx().request_discard("review files outside the search");
                    return;
                }
                for (filter, choice) in [
                    (ReviewFilter::All, tr("Todos")),
                    (ReviewFilter::Included, tr("Incluidos")),
                    (ReviewFilter::Skipped, tr("Omitidos")),
                ] {
                    if ui.selectable_label(self.review_filter == filter, choice).clicked() {
                        self.set_review_filter(filter);
                        ui.close();
                    }
                }
            })
        }).inner
    }

    fn header(&mut self, ui: &mut Ui) -> bool {
        let colors = Palette::of(ui);
        let mut focus_filter = false;
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 26.));
        ui.painter().rect_filled(rect, 0., colors.toolbar);
        ui.painter()
            .hline(rect.x_range(), rect.bottom(), Stroke::new(1., colors.line));
        let name = self.scope_label();
        let (on, total) = if self.flat_view() {
            (self.matched_checked, self.visible.len())
        } else {
            (self.wanted.len(), self.files.len())
        };
        let glyph = pos2(rect.left() + 16., rect.center().y);
        if total > 0 && self.files.len() > 1 {
            let hit = Rect::from_min_max(rect.min, pos2(rect.left() + 32., rect.bottom()));
            let response = ui.interact(
                hit,
                ui.make_persistent_id("marcar-conjunto"),
                Sense::click(),
            );
            selection_box(ui, &response, glyph, on, total, name);
            let response = if self.flat_view() {
                let summary = self.filtered_selection_description();
                ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(summary.as_str()));
                response.on_hover_text(format!("{name}\n{summary}"))
            } else {
                response.on_hover_text(name)
            };
            if response.clicked() {
                self.set_scope(Choice::Check(on != total));
                focus_filter = response.has_focus() && self.visible.is_empty();
            }
        }
        let size_left = priority_cell(rect).right();
        let name_end = if self.show_priorities() { priority_cell(rect).left() } else { size_left };
        let name_rect = Rect::from_min_max(pos2(rect.left() + 32., rect.top()), pos2(name_end, rect.bottom()));
        let size_rect = Rect::from_min_max(pos2(size_left, rect.top()), rect.max);
        if self.sort_header(ui, name_rect, Column::Name, name_rect.left() + self.name_offset()) {
            self.sort_by(Column::Name);
        }
        if self.show_priorities() {
            ui.painter().text(
                pos2(priority_cell(rect).left() + 6., glyph.y),
                Align2::LEFT_CENTER,
                tr("Prioridad"),
                FontId::proportional(12.),
                colors.secondary,
            );
        }
        if self.sort_header(ui, size_rect, Column::Size, size_rect.right() - 13.) {
            self.sort_by(Column::Size);
        }
        focus_filter
    }

    fn name_offset(&self) -> f32 {
        if !self.flat_view() && matches!(self.tree.children(0).first(), Some(Entry::Folder(_))) {
            42.
        } else {
            25.
        }
    }

    fn row(&mut self, ui: &mut Ui, index: usize, height: f32, can_play: bool, targets: &mut preview::Targets) -> Option<RowAction> {
        let (entry, depth) = self.visible[index];
        let colors = Palette::of(ui);
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
        let path = self.tree.path(entry);
        let name = self.tree.name(entry);
        let folder = if let Entry::Folder(id) = entry {
            Some(id)
        } else {
            None
        };
        let (on, total, size) = match entry {
            Entry::File(i) => (
                usize::from(self.wanted.contains(&self.files[i].index)),
                1,
                self.files[i].bytes,
            ),
            Entry::Folder(i) => (
                self.folders[i].checked,
                self.tree.files(entry).len(),
                self.folders[i].bytes,
            ),
        };
        let folder_description = folder.map(|f| tf("{0} de {1} archivos seleccionados · {2} de {3}",
            &[&on, &total, &bytes(self.folders[f].selected_bytes), &bytes(size)]));
        let with_file_hint = |response: egui::Response| {
            if let Some(description) = &folder_description {
                ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(description.as_str()));
                response.on_hover_ui(|ui| {
                    ui.label(path);
                    ui.label(description.as_str());
                })
            } else {
                response.on_hover_text(path)
            }
        };
        let id = ui.make_persistent_id(("archivo-elegible", entry));
        let split = rect.left() + 32.;
        let name_end = if self.show_priorities() {
            priority_cell(rect).left()
        } else {
            rect.right()
        };
        let with_location = self.flat_view() && folder.is_none();
        let text_end = if with_location { name_end - CONTROL_HEIGHT } else { name_end };
        let check_rect = if folder.is_some() {
            Rect::from_min_max(rect.min, pos2(split, rect.bottom()))
        } else {
            Rect::from_min_max(rect.min, pos2(text_end, rect.bottom()))
        };
        let check = ui.interact(check_rect, id.with("marcar"), Sense::click());
        if let Entry::File(pos) = entry
            && self.pending_reveal == Some(pos)
            && ui.is_enabled() && ui.is_visible() && !ui.is_sizing_pass()
        {
            check.request_focus();
            self.pending_reveal = None;
        }
        targets.observe(index, &check, on != total);
        let expand = folder.map(|f| {
            let hit = Rect::from_min_max(pos2(split, rect.top()), pos2(name_end, rect.bottom()));
            let r = ui.interact(hit, id.with("abrir"), Sense::click());
            let verb = if self.expanded.contains(&f) {
                tr("Contraer")
            } else {
                tr("Expandir")
            };
            r.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    ui.is_enabled(),
                    format!("{verb} {path}"),
                )
            });
            with_file_hint(r)
        });
        // Keep the destination visible when switching between a detached picker
        // and the library. The native keyboard outline follows window activation.
        let row_focus = ui.memory(|m| m.focused()).is_some_and(|id| {
            id == check.id || expand.as_ref().is_some_and(|r| r.id == id)
        });
        if row_focus {
            ui.painter().rect_filled(rect, 0., colors.selected);
        } else if check.hovered() || expand.as_ref().is_some_and(|r| r.hovered()) {
            ui.painter().rect_filled(rect, 0., colors.toolbar);
        }
        if row_focus && ui.input(|i| i.focused) {
            ui.painter().rect_stroke(
                rect.shrink(1.),
                2.,
                Stroke::new(1., colors.oxide),
                egui::StrokeKind::Inside,
            );
        }
        let center = rect.center().y;
        selection_box(
            ui,
            &check,
            pos2(rect.left() + 16., center),
            on,
            total,
            &tf("Seleccionar {0}", &[&path]),
        );
        let check = with_file_hint(check);
        let menu_action = if let Entry::File(pos) = entry {
            let play = (self.importing && can_play && on > 0 && size > 0 && self.kinds[pos].is_some())
                .then_some(self.files[pos].index);
            let video = (size > 0 && self.files.len() > 1 && self.kinds[pos] == Some(MediaKind::Video))
                .then_some(pos);
            playback::row_menu(ui, &check, path, play, video, |video| {
                playback::subtitles_for(&mut self.video_subtitles, &self.files, video).len()
            })
        } else { None };
        let left = split + (depth as f32 * 15.).min(rect.width() * 0.26);
        if let Some(f) = folder {
            let x = left + 6.;
            let pts = if self.expanded.contains(&f) {
                vec![
                    pos2(x - 3.5, center - 2.),
                    pos2(x, center + 1.5),
                    pos2(x + 3.5, center - 2.),
                ]
            } else {
                vec![
                    pos2(x - 1.5, center - 3.5),
                    pos2(x + 2., center),
                    pos2(x - 1.5, center + 3.5),
                ]
            };
            ui.painter()
                .add(egui::Shape::line(pts, Stroke::new(1.3, colors.secondary)));
        }
        let kind = match entry {
            Entry::Folder(_) => Icon::Folder,
            Entry::File(pos) => match self.kinds[pos] {
                Some(MediaKind::Audio) => Icon::Audio,
                Some(MediaKind::Video) => Icon::Video,
                None => file_icon(path),
            },
        };
        let color = if folder.is_some() || (on > 0 && matches!(kind, Icon::Video | Icon::Audio)) {
            colors.oxide
        } else {
            colors.secondary
        };
        let name_x = left + self.name_offset();
        icon(
            ui,
            Rect::from_center_size(pos2(name_x - 17., center), vec2(18., 18.)),
            kind,
            color,
        );
        let size_x = rect.right() - 13.;
        let label_end = if self.show_priorities() {
            text_end - 8.
        } else {
            size_x - 80.
        };
        let name_space = label_end - name_x;
        let count_label = (folder.is_some() && name_space >= 200.).then(|| {
            let label = if on > 0 && on < total {
                tf("{0} de {1} incluidos", &[&on, &total])
            } else if total == 1 {
                tr("1 archivo").to_owned()
            } else {
                tf("{0} archivos", &[&total])
            };
            ui.painter().layout_no_wrap(label, FontId::proportional(11.5), colors.secondary)
        }).filter(|label| name_space - label.size().x >= 150.);
        let name_width = (name_space - count_label.as_ref().map_or(0., |label| label.size().x + 10.)).max(10.);
        let parent = self.tree.path(Entry::Folder(self.tree.parent(entry)));
        let show_parent = self.flat_view() && !parent.is_empty();
        draw_text(
            ui,
            name_x,
            if show_parent { center - 7. } else { center },
            name_width,
            name,
            13.5,
            if on == 0 {
                colors.secondary
            } else {
                colors.ink
            },
        );
        if show_parent {
            draw_text(
                ui,
                name_x,
                center + 9.,
                name_width,
                parent,
                11.,
                colors.secondary,
            );
        }
        if let Some(label) = count_label {
            let origin = pos2(label_end - label.size().x, center - label.size().y / 2.);
            ui.painter().galley(origin, label, colors.secondary);
        }
        ui.painter().text(
            pos2(size_x, center),
            Align2::RIGHT_CENTER,
            bytes(size),
            FontId::proportional(12.5),
            colors.secondary,
        );
        if menu_action.is_some() { return menu_action; }
        if with_location && let Entry::File(pos) = entry {
            let cell = Rect::from_min_max(pos2(text_end, rect.top()), pos2(name_end, rect.bottom()));
            let mut cell_ui = ui.new_child(egui::UiBuilder::new().id_salt(id.with("file-location"))
                .max_rect(cell).layout(Layout::left_to_right(Align::Center)));
            let label = tf("Mostrar {0} en su carpeta", &[&path]);
            if crate::library_ui::inspector::glyph_button(&mut cell_ui, Icon::Open, &label, true).clicked() {
                return Some(RowAction::ShowInFolder(pos));
            }
        }
        if self.show_priorities()
            && let Some(level) =
                priority_picker(ui, id, rect, path, self.priority(entry), on, total)
        {
            self.set_priority(entry, level);
        }
        if let Some(key) = self.navigation.row_key(ui, &check, !self.flat_view()) {
            if with_location && key == Key::ArrowRight && let Entry::File(pos) = entry {
                return Some(RowAction::ShowInFolder(pos));
            }
            return Some(RowAction::Navigate(key));
        }
        if check.clicked() {
            let extend = navigation::extends_check(ui, &check);
            return Some(RowAction::Check { wanted: on != total, focused: check.has_focus(), extend });
        }
        folder.filter(|f| {
            expand.is_some_and(|r| {
                r.clicked()
                    || (r.has_focus()
                        && ui.input_mut(|i| {
                            i.consume_key(
                                egui::Modifiers::NONE,
                                if self.expanded.contains(f) {
                                    Key::ArrowLeft
                                } else {
                                    Key::ArrowRight
                                },
                            )
                        }))
            })
        }).map(RowAction::Expand)
    }
}

enum RowAction {
    Check { wanted: bool, focused: bool, extend: bool },
    Expand(usize),
    Navigate(Key),
    ShowInFolder(usize),
    Play(usize),
    OnlyVideo(usize),
}

#[cfg(test)]
mod review_ui_tests;

fn priority_cell(row: Rect) -> Rect {
    Rect::from_min_max(
        pos2(row.right() - 167., row.top()),
        pos2(row.right() - 81., row.bottom()),
    )
}

fn priority_picker(
    ui: &mut Ui,
    id: egui::Id,
    row: Rect,
    path: &str,
    current: Option<FilePriority>,
    included: usize,
    total: usize,
) -> Option<FilePriority> {
    let colors = Palette::of(ui);
    let cell = priority_cell(row);
    let center = cell.center().y;
    let response = ui.interact(cell, id.with("prioridad"), Sense::click());
    let label = format!("{} · {path}", file_priority::description(current));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label.as_str())
    });
    let menu = egui::Popup::menu(&response);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        // Expose an invocable menu button. AccessKit's Windows bridge omits
        // InvokePattern on expand/collapse nodes in this version.
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
    });
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(cell.shrink(1.), 3., colors.toolbar);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            cell.shrink(1.),
            3.,
            Stroke::new(1., colors.oxide),
            egui::StrokeKind::Inside,
        );
    }
    ui.painter().text(
        pos2(cell.left() + 6., center),
        Align2::LEFT_CENTER,
        file_priority::label(current),
        FontId::proportional(12.5),
        colors.ink,
    );
    let arrow = pos2(cell.right() - 9., center);
    ui.painter().add(egui::Shape::line(
        vec![
            arrow + vec2(-3., -1.5),
            arrow + vec2(0., 1.5),
            arrow + vec2(3., -1.5),
        ],
        Stroke::new(1.2, colors.secondary),
    ));
    let chosen = menu
        .show(|ui| file_priority::choices(ui, path, current, included, total))
        .and_then(|popup| popup.inner);
    chosen.or_else(|| {
        if response.has_focus() {
            file_priority::shortcut(ui)
        } else {
            None
        }
    })
}

fn selection_box(
    ui: &Ui,
    r: &egui::Response,
    center: egui::Pos2,
    on: usize,
    total: usize,
    name: &str,
) {
    let colors = Palette::of(ui);
    let mixed = on > 0 && on < total;
    r.widget_info(|| {
        if mixed {
            egui::WidgetInfo::labeled(egui::WidgetType::Checkbox, ui.is_enabled(), name)
        } else {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on > 0, name)
        }
    });
    if mixed {
        ui.ctx().accesskit_node_builder(r.id, |node| node.set_toggled(egui::accesskit::Toggled::Mixed));
    }
    let rect = Rect::from_center_size(center, vec2(14., 14.));
    ui.painter().rect(
        rect,
        2.,
        if on > 0 { colors.action } else { colors.field },
        Stroke::new(
            1.,
            if on > 0 || r.has_focus() {
                colors.oxide
            } else {
                colors.secondary
            },
        ),
        egui::StrokeKind::Inside,
    );
    if mixed {
        ui.painter().hline(
            (center.x - 3.)..=(center.x + 3.),
            center.y,
            Stroke::new(1.6, colors.on_accent),
        );
    } else if on > 0 {
        ui.painter().add(egui::Shape::line(
            vec![
                center + vec2(-3.8, 0.),
                center + vec2(-1., 2.8),
                center + vec2(4., -3.),
            ],
            Stroke::new(1.6, colors.on_accent),
        ));
    }
}

fn draw_text(ui: &Ui, x: f32, y: f32, width: f32, value: &str, size: f32, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        value.to_owned(),
        FontId::proportional(size),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let top = y - galley.size().y / 2.;
    ui.painter().galley(pos2(x, top), galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Selection {
        let files = [
            (2, "Audio/Guía.txt", 11),
            (5, "Vídeo/Extras/Guía.txt", 17),
            (9, "Vídeo/Película.mkv", 41),
        ]
        .into_iter()
        .map(|(index, path, bytes)| PreviewFile {
            index,
            path: path.into(),
            bytes,
        })
        .collect();
        Selection::new(files, BTreeSet::from([5]))
    }

    #[test]
    fn a_detached_editor_reports_only_its_changes_using_the_original_file_indices() {
        let mut selection = example();
        assert_eq!(selection.changed_files(), (vec![], vec![]));
        selection.set_file(0, true);
        selection.set_file(1, false);
        selection.set_file(2, true);
        selection.set_file(2, false);
        assert_eq!(selection.changed_files(), (vec![2], vec![5]));
        selection.set_scope(Choice::Initial);
        assert_eq!(selection.changed_files(), (vec![], vec![]));
    }

    #[test]
    fn selecting_a_mixed_folder_updates_ancestors_bytes_and_real_manifest_indices() {
        let mut selection = example();
        let video = selection.tree.parent(Entry::File(2));
        assert_eq!(selection.folders[video].checked, 1);
        selection.set_entry(Entry::Folder(video), true);
        assert_eq!(selection.selected_bytes, 58);
        assert_eq!(selection.folders[0].checked, 2);
        assert_eq!(selection.wanted, BTreeSet::from([5, 9]));
        selection.set_entry(Entry::Folder(video), false);
        assert!(selection.wanted.is_empty());
        assert_eq!(selection.selected_bytes, 0);
    }

    #[test]
    fn priority_changes_follow_manifest_indices_and_leave_selection_untouched() {
        let mut selection = example();
        let folder = Entry::Folder(selection.tree.parent(Entry::File(2)));
        let root = Entry::Folder(0);
        selection.set_priority(folder, FilePriority::High);
        assert_eq!(selection.priority(folder), Some(FilePriority::High));
        assert_eq!(selection.priority(root), None);
        assert_eq!(
            selection.priorities.keys().copied().collect::<Vec<_>>(),
            [5, 9]
        );
        selection.query = "Guía".into();
        selection.rebuild();
        let entry = selection
            .visible
            .iter()
            .map(|(entry, _)| *entry)
            .find(|&entry| selection.tree.path(entry) == "Vídeo/Extras/Guía.txt")
            .unwrap();
        selection.set_priority(entry, FilePriority::Low);
        assert_eq!(selection.priority(folder), None);
        assert_eq!(selection.wanted, BTreeSet::from([5]));
        assert_eq!(selection.selected_bytes, 17);
        selection.set_priority(root, FilePriority::Normal);
        assert!(selection.priorities.is_empty());
        assert_eq!(selection.priority(root), Some(FilePriority::Normal));
    }

    #[test]
    fn editing_saved_priorities_preserves_skipped_files_and_reports_only_final_changes() {
        use FilePriority::{High, Low, Normal};
        let rows = [
            (37, "Serie/Episodio 10.mkv", true, High),
            (2, "Serie/Episodio 2.mkv", false, Low),
            (81, "Extras/Episodio 1.mkv", false, Normal),
            (11, "Extras/Notas.txt", true, Low),
        ]
        .map(|(index, path, wanted, priority)| FileRow {
            index,
            path: path.into(),
            bytes: 10,
            progress_bytes: Some(0),
            mime: String::new(),
            playable: false,
            wanted,
            priority,
        });
        let mut picker = Selection::from_files(&rows);
        let series = Entry::Folder(picker.tree.parent(Entry::File(0)));
        assert_eq!(picker.priority(series), None);
        assert_eq!(picker.priority(Entry::File(1)), Some(Low));
        assert!(picker.changed_priorities().is_empty());

        picker.query = "episodio".into();
        picker.rebuild();
        picker.sort_by(Column::Size);
        picker.set_scope(Choice::Priority(High));
        assert_eq!(picker.priority(series), Some(High));
        assert_eq!(picker.changed_priorities(), BTreeMap::from([(2, High), (81, High)]));
        assert_eq!(picker.wanted, BTreeSet::from([11, 37]));
        assert_eq!(picker.matched_checked, 1);
        assert_eq!(picker.selected_bytes(), 20);
        assert_eq!(picker.wanted_revision(), 0);

        picker.query = "missing".into();
        picker.rebuild();
        picker.set_scope(Choice::Priority(Normal));
        assert_eq!(picker.priority(series), Some(High));
        picker.query.clear();
        picker.rebuild();
        picker.set_scope(Choice::Priority(Normal));
        // Normal is a real edit for previously customized files. File 81 was
        // returned to its original priority, so its temporary edit disappears.
        assert_eq!(
            picker.changed_priorities(),
            BTreeMap::from([(2, Normal), (11, Normal), (37, Normal)])
        );
        assert!(picker.priorities.is_empty());
        assert_eq!(picker.changed_files(), (vec![], vec![]));
        picker.set_priority(series, Low);
        assert_eq!(picker.priority(series), Some(Low));
        assert_eq!(picker.changed_priorities(), BTreeMap::from([(11, Normal), (37, Low)]));
    }

    #[test]
    fn search_scopes_bulk_actions_and_preserves_expanded_folders() {
        let mut selection = example();
        let video = selection.tree.parent(Entry::File(2));
        selection.toggle_folder(video);
        let before = selection.visible.clone();
        selection.set_scope(Choice::Check(true));
        selection.query = "Guía".into();
        selection.rebuild();
        assert_eq!(selection.matched_checked, 2);
        selection.set_scope(Choice::Check(false));
        assert_eq!(selection.selected_bytes, 41);
        assert_eq!(selection.wanted, BTreeSet::from([9]));
        selection.query.clear();
        selection.rebuild();
        assert_eq!(selection.visible, before);
    }

    #[test]
    fn initial_policy_ignores_empty_media_and_restore_recovers_the_default_selection() {
        let files = [
            (8, "Intro.MP3", 32),
            (11, "vídeo.mkv", 50),
            (13, "vacío.flac", 0),
            (15, "nota.txt", 5),
        ]
        .into_iter()
        .map(|(index, path, bytes)| PreviewFile {
            index,
            path: path.into(),
            bytes,
        })
        .collect();
        let mut selection = Selection::for_import(files, InitialContent::Audio);
        assert_eq!(selection.wanted, BTreeSet::from([8]));
        selection.set_scope(Choice::Check(true));
        assert_eq!(selection.wanted.len(), 4);
        selection.set_scope(Choice::Initial);
        assert_eq!(selection.wanted, BTreeSet::from([8]));
    }

    #[test]
    fn video_subtitles_preset_restores_matched_files_by_torrent_index() {
        let files: Vec<_> = [
            (17, "Coast.es.srt", 3),
            (51, "Coast.mkv", 20),
            (12, "Coast.fr.srt", 0),
            (13, "Elsewhere.srt", 4),
            (22, "River.mkv", 42),
            (34, "River.mp4", 34),
            (28, "River.srt", 2),
            (75, "Audio.flac", 18),
        ]
        .into_iter()
        .map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes })
        .collect();
        let video = Selection::for_import(files.clone(), InitialContent::Video);
        assert_eq!(video.wanted, BTreeSet::from([51, 22, 34]));
        let mut picker = Selection::for_import(files, InitialContent::VideoSubtitles);
        let wanted = BTreeSet::from([17, 51, 22, 34]);
        assert_eq!(picker.wanted, wanted);
        assert_eq!(picker.wanted_media().count(), 3);
        assert_eq!(picker.selected_bytes(), 99);
        picker.set_scope(Choice::Check(false));
        assert!(picker.wanted.is_empty());
        picker.set_scope(Choice::Initial);
        assert_eq!(picker.wanted, wanted);
        assert_eq!(picker.selected_bytes(), 99);
    }

    #[test]
    fn video_subtitles_preset_without_playable_video_keeps_all_files() {
        let files = [
            (9, "Coast.srt", 3),
            (6, "Coast.mp4", 0),
            (1, "Readme.txt", 5),
        ]
        .into_iter()
        .map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes })
        .collect();
        let picker = Selection::for_import(files, InitialContent::VideoSubtitles);
        assert_eq!(picker.wanted, BTreeSet::from([1, 6, 9]));
        assert_eq!(picker.selected_bytes(), 8);
        assert_eq!(picker.wanted_media().count(), 0);
    }

    #[test]
    fn media_presets_and_restore_change_only_the_search_results() {
        let files = [
            (30, "Disco 10/Final.mkv", 12),
            (14, "Disco 2/Inicio.HEVC", 8),
            (7, "Disco 2/Enlace.url", 1),
            (6, "Disco 2/Sonido.FLAC", 3),
            (4, "Disco 2/Vacío.mp4", 0),
        ]
        .into_iter()
        .map(|(index, path, bytes)| PreviewFile {
            index,
            path: path.into(),
            bytes,
        })
        .collect();
        let initial = BTreeSet::from([30, 7, 6]);
        let mut selection = Selection::new(files, initial.clone());
        selection.query = "Disco 2/".into();
        selection.rebuild();
        selection.set_scope(Choice::Only(MediaKind::Video));
        assert_eq!(selection.wanted, BTreeSet::from([30, 14]));
        assert_eq!((selection.matched_checked, selection.matched_bytes), (1, 8));
        assert_eq!(selection.selected_bytes, 20);
        assert_eq!(
            selection
                .wanted_media()
                .map(|f| f.index)
                .collect::<Vec<_>>(),
            [14, 30]
        );
        selection.set_scope(Choice::Only(MediaKind::Audio));
        assert_eq!(selection.wanted, BTreeSet::from([6, 30]));
        assert_eq!((selection.matched_checked, selection.matched_bytes), (1, 3));
        selection.set_scope(Choice::Initial);
        assert_eq!(selection.wanted, initial);
        selection.query = "Enlace.url".into();
        selection.rebuild();
        assert_eq!(selection.scope_kind_counts, [0, 0]);
        selection.query.clear();
        selection.rebuild();
        selection.set_scope(Choice::Check(false));
        assert!(selection.wanted_media().next().is_none());
        selection.set_scope(Choice::Initial);
        assert_eq!(selection.wanted, initial);
        assert_eq!(selection.folders[0].checked, initial.len());
        assert_eq!(selection.selected_bytes, 16);
    }
}
