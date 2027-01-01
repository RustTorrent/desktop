use std::{borrow::Cow, collections::{HashMap, HashSet}, sync::{Arc, Weak}};

use eframe::egui::{self, RichText, Ui};

use super::controls::{self, MUTED, TEXT};
use super::decoder::{FileProgress, StartingPoint};
use crate::{WatchFile, engine::FileRow, i18n::{tf, tr}, path_search::PathIndex};

mod keyboard;
#[cfg(test)]
mod keyboard_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod next_tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueueAction {
    Play(usize),
    PlayFrom(usize, StartingPoint),
    Forget(usize),
    // A library edit can move the file to a different row while its menu is open.
    ChooseNext(usize),
    ClearNext(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LibraryStart {
    Resume(i64),
    Scene(i64),
}

pub(crate) struct Queue {
    pub(super) source: Weak<librqbit::ManagedTorrent>,
    // Keep the manifest order even for media that may be selected later.
    catalog: Vec<Arc<WatchFile>>,
    pub(super) subtitles: super::subtitles::SubtitleCatalog,
    pub(super) items: Vec<Arc<WatchFile>>,
    pub(super) current: usize,
    pub(super) current_excluded: bool,
    // Position in items, remapped by torrent file index whenever the selection changes.
    next_choice: Option<usize>,
    selection_revision: Option<u64>,
    pub(crate) start: Option<LibraryStart>,
}

impl Queue {
    pub(crate) fn for_transfer(
        transfer: &Arc<librqbit::ManagedTorrent>, files: &[FileRow], order: &[usize], requested: Option<usize>,
    ) -> Option<Self> {
        let mut queue = Self::from_files(transfer.id(), &transfer.info_hash().as_string(), files, order, requested)?;
        queue.source = Arc::downgrade(transfer);
        Some(queue)
    }

    pub(crate) fn is_current(&self, engine: &crate::engine::Engine) -> bool {
        engine.handle(self.items[self.current].id).is_ok_and(|live| self.source.ptr_eq(&Arc::downgrade(&live)))
    }

    pub(super) fn transfer_target(&self, file: &WatchFile) -> crate::engine::TransferTarget {
        crate::engine::TransferTarget { id: file.id, hash: file.hash.clone(), source: self.source.clone() }
    }

    pub(crate) fn start_at_scene(&mut self, at_ms: i64) {
        self.start = Some(LibraryStart::Scene(at_ms));
    }

    pub(crate) fn starts_with(&self, file: &WatchFile) -> bool {
        let start = &self.items[self.current];
        start.id == file.id && start.hash == file.hash && start.index == file.index
    }

    pub(crate) fn from_files(
        id: usize,
        hash: &str,
        files: &[FileRow],
        order: &[usize],
        requested: Option<usize>,
    ) -> Option<Self> {
        let mut catalog = Vec::new();
        let mut items = Vec::new();
        let mut current_excluded = false;
        for file in order.iter().filter_map(|&pos| files.get(pos)) {
            if !file.playable || file.bytes == 0 {
                continue;
            }
            let media = Arc::new(WatchFile {
                id,
                hash: hash.into(),
                index: file.index,
                name: file.path.clone(),
                audio_only: file.mime.starts_with("audio/"),
            });
            let explicit = requested == Some(file.index) && file.available_for_playback();
            if file.wanted || explicit {
                items.push(media.clone());
                current_excluded |= !file.wanted;
            }
            catalog.push(media);
        }
        let current = match requested {
            Some(index) => items.iter().position(|f| f.index == index)?,
            None if !items.is_empty() => 0,
            None => return None,
        };
        Some(Self {
            source: Weak::new(),
            catalog,
            subtitles: super::subtitles::SubtitleCatalog::new(files),
            items,
            current,
            current_excluded,
            next_choice: None,
            selection_revision: None,
            start: None,
        })
    }

    pub(super) fn refresh(&mut self, engine: &crate::engine::Engine) -> bool {
        let revision = engine.selection_revision();
        if self.selection_revision == Some(revision) {
            return false;
        }
        let current = &self.items[self.current];
        let wanted = match engine.checked_handle(current.id, &current.hash) {
            Ok(handle) => handle.only_files().map(|files| files.into_iter().collect()),
            Err(_) => Some(HashSet::new()),
        };
        self.selection_revision = Some(revision);
        self.apply_selection(wanted.as_ref())
    }

    fn apply_selection(&mut self, wanted: Option<&HashSet<usize>>) -> bool {
        let index = self.items[self.current].index;
        let includes = |file: usize| wanted.is_none_or(|set| set.contains(&file));
        self.current_excluded = !includes(index);
        let selected = self.catalog.iter().filter(|file| file.index == index || includes(file.index));
        if selected.clone().map(|f| f.index).eq(self.items.iter().map(|f| f.index)) {
            return false;
        }
        let chosen_file = self.next_file_choice();
        self.items = selected.cloned().collect();
        self.current = self.items.iter().position(|f| f.index == index)
            .expect("the current file is always retained");
        self.next_choice = chosen_file.and_then(|index| self.items.iter().position(|f| f.index == index));
        true
    }

    /// Once the user leaves an excluded file it no longer participates in navigation.
    pub(super) fn select(&mut self, pos: usize) -> bool {
        if pos == self.current {
            return false;
        }
        self.next_choice = None;
        let removed = self.current_excluded;
        if removed {
            self.items.remove(self.current);
            self.current = if pos > self.current { pos - 1 } else { pos };
            self.current_excluded = false;
        } else {
            self.current = pos;
        }
        removed
    }

    pub(super) fn next(&self) -> Option<usize> {
        self.next_choice.or_else(|| (self.current + 1 < self.items.len()).then_some(self.current + 1))
    }

    pub(super) fn next_file_choice(&self) -> Option<usize> {
        self.next_choice.map(|pos| self.items[pos].index)
    }

    pub(super) fn set_next_file(&mut self, index: usize) -> bool {
        let Some(pos) = self.items.iter().position(|file| file.index == index) else {
            return false;
        };
        if pos == self.current || self.next_choice == Some(pos) {
            return false;
        }
        self.next_choice = Some(pos);
        true
    }

    pub(super) fn clear_next_file(&mut self) -> bool {
        self.next_choice.take().is_some()
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        search: &mut Search,
        reveal_current: bool,
        progress: &HashMap<usize, FileProgress>,
    ) -> Option<QueueAction> {
        search.restore_keyboard_focus(ui);
        let has_field = search.visible(self.items.len());
        let editing_composition = search.editing_composition(ui);
        let edited = if has_field {
            search.field(ui)
        } else {
            false
        };
        search.refresh(&self.items);
        let filtered = !search.text.trim().is_empty();
        let count = if filtered {
            search.matches.len()
        } else {
            self.items.len()
        };
        let position = |row: usize| if filtered { search.matches[row] } else { row };
        let list = ui.make_persistent_id("playlist-files");
        let file_id = |row| list.with(self.items[position(row)].index);
        let navigation = keyboard::navigate(ui, count, file_id, has_field, filtered, editing_composition);
        search.focus_after_layout = navigation.focus;
        if count == 0 {
            ui.weak(crate::i18n::tr("Ningún resultado para esta búsqueda."));
            return None;
        }
        let mut action = navigation.play.map(position)
            .filter(|&pos| pos != self.current)
            .map(QueueAction::Play);
        let row_height = 48. + ui.spacing().item_spacing.y;
        let scroll_salt = "archivos-de-reproducción";
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(scroll_salt)
            .auto_shrink([false, true]);
        if let Some(row) = navigation.reveal {
            let scroll_id = ui.make_persistent_id(egui::Id::new(scroll_salt));
            let offset = egui::scroll_area::State::load(ui.ctx(), scroll_id)
                .map_or(0., |state| state.offset.y);
            let top = row as f32 * row_height;
            let bottom = top + 48.;
            scroll = scroll.vertical_scroll_offset(offset.min(top).max(bottom - ui.available_height()).max(0.));
        } else if edited && filtered {
            scroll = scroll.vertical_scroll_offset(0.);
        } else if reveal_current || edited {
            let current_row = if filtered {
                search
                    .matches
                    .iter()
                    .position(|&pos| pos == self.current)
                    .unwrap_or(0)
            } else {
                self.current
            };
            let offset = current_row as f32 * row_height - (ui.available_height() - row_height) * 0.5;
            scroll = scroll.vertical_scroll_offset(offset.max(0.));
        }
        scroll.show_rows(ui, 48., count, |ui, range| {
            for row in range {
                let pos = position(row);
                let f = &self.items[pos];
                let (folder, name) = f.name.rsplit_once('/').unwrap_or(("", &f.name));
                let current = pos == self.current;
                let history = progress.get(&f.index);
                let has_options = !current || history.is_some();
                let chosen_next = self.next_file_choice() == Some(f.index);
                let stamp = match history {
                    Some(FileProgress::Resume(ms)) => Some(controls::time(*ms)),
                    _ => None,
                };
                let status = match &stamp {
                    Some(time) => Some(tf("Continuar desde {0}", &[time])),
                    None => history.map(|_| tr("Reproducción finalizada").to_owned()),
                };
                let caption = match &status {
                    Some(status) if current => {
                        Cow::Owned(format!("{} · {} · {status}", f.name, tr("Archivo actual")))
                    }
                    Some(status) => Cow::Owned(format!("{} · {status}", f.name)),
                    None => Cow::Borrowed(f.name.as_str()),
                };
                let caption = if chosen_next {
                    Cow::Owned(format!("{caption} · {}", tr("A continuación")))
                } else {
                    caption
                };
                let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 48.));
                let mut content = rect;
                if has_options {
                    content.set_right((rect.right() - crate::CONTROL_HEIGHT - 4.).max(rect.left()));
                }
                let id = file_id(row);
                let r = ui.interact(content, id, egui::Sense::click());
                if r.has_focus() {
                    ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    }));
                }
                r.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        true,
                        current,
                        caption.as_ref(),
                    )
                });
                ui.ctx().accesskit_node_builder(id, |node| {
                    if current && history.is_none() {
                        node.set_description(tr("Archivo actual"));
                    }
                    if has_options {
                        node.add_action(egui::accesskit::Action::ShowContextMenu);
                    }
                });
                let bg = if current {
                    egui::Color32::from_rgb(73, 48, 36)
                } else if r.hovered() || r.has_focus() {
                    ui.visuals().widgets.hovered.weak_bg_fill
                } else {
                    controls::PANEL
                };
                ui.painter().rect_filled(rect, 3., bg);
                if r.has_focus() {
                    ui.painter().rect_stroke(
                        content,
                        3.,
                        egui::Stroke::new(1., MUTED),
                        egui::StrokeKind::Inside,
                    );
                }
                let left = rect.left() + 35.;
                if current || chosen_next {
                    let center = egui::pos2(rect.left() + 17., rect.center().y);
                    let offset = if chosen_next { 2. } else { 0. };
                    controls::icon(
                        ui,
                        egui::Rect::from_center_size(center - egui::vec2(offset, 0.), egui::Vec2::splat(12.)),
                        controls::Icon::Play,
                        TEXT,
                    );
                    if chosen_next {
                        ui.painter().vline(center.x + 5., center.y - 5.0..=center.y + 5.0, egui::Stroke::new(1.5, TEXT));
                    }
                } else {
                    ui.painter().text(
                        egui::pos2(rect.left() + 17., rect.center().y),
                        egui::Align2::CENTER_CENTER,
                        pos + 1,
                        egui::FontId::proportional(12.),
                        MUTED,
                    );
                }
                let right = content.right() - 5.;
                let folder_right = if history.is_some() {
                    paint_progress(ui, content, stamp.as_deref()).min(right)
                } else {
                    right
                };
                let mut row = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("título", f.index))
                        .max_rect(egui::Rect::from_min_max(
                            egui::pos2(left, rect.top() + 4.),
                            content.right_bottom() - egui::vec2(5., 3.),
                        ))
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                row.spacing_mut().item_spacing.y = 1.;
                if folder.is_empty() && history.is_none() && !chosen_next {
                    row.add_space(8.);
                }
                row.add(
                    egui::Label::new(RichText::new(name).color(TEXT).size(14.))
                        .truncate()
                        .selectable(false)
                        .sense(egui::Sense::hover()),
                );
                if (!folder.is_empty() || chosen_next) && folder_right > left {
                    let subtitle = match (chosen_next, folder.is_empty()) {
                        (true, false) => Cow::Owned(format!("{folder} · {}", tr("A continuación"))),
                        (true, true) => Cow::Borrowed(tr("A continuación")),
                        _ => Cow::Borrowed(folder),
                    };
                    row.allocate_ui_with_layout(
                        egui::vec2(folder_right - left, 15.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| ui.add(
                            egui::Label::new(RichText::new(subtitle.as_ref()).color(MUTED).size(12.))
                                .truncate()
                                .selectable(false)
                                .sense(egui::Sense::hover()),
                        ),
                    );
                }
                if r.clicked() && !current && !egui::Popup::is_any_open(ui.ctx()) {
                    action = Some(QueueAction::Play(pos));
                }
                if has_options {
                    let commands = [
                        status.as_deref().filter(|_| stamp.is_some() && !current)
                            .map(|label| (label, QueueAction::PlayFrom(pos, StartingPoint::Saved))),
                        history.map(|_| (tr("Desde el principio"), QueueAction::PlayFrom(pos, StartingPoint::Beginning))),
                        (!current).then(|| if chosen_next {
                            (tr("Restablecer el orden de la lista"), QueueAction::ClearNext(f.index))
                        } else {
                            (tr("Reproducir a continuación"), QueueAction::ChooseNext(f.index))
                        }),
                        history.map(|_| (tr("Olvidar el progreso"), QueueAction::Forget(pos))),
                    ];
                    let options = options_button(ui, &r, rect, &f.name);
                    if let Some(chosen) = file_menu(ui, &r, &options, commands) {
                        action = Some(chosen);
                    }
                }
                r.on_hover_text(caption.as_ref());
            }
        });
        action
    }
}

/// Draw the status beside the folder, leaving the entire first line for the filename.
fn paint_progress(ui: &Ui, rect: egui::Rect, stamp: Option<&str>) -> f32 {
    let at = egui::pos2(rect.right() - 7., rect.bottom() - 13.);
    let content = egui::Rect::from_min_max(rect.left_top() + egui::vec2(35., 0.), rect.right_bottom());
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(content));
    if let Some(stamp) = stamp {
        let clock = painter.text(at, egui::Align2::RIGHT_CENTER, stamp, egui::FontId::proportional(12.), MUTED);
        let center = egui::pos2(clock.left() - 9., at.y);
        let stroke = egui::Stroke::new(1.2, MUTED);
        painter.circle_stroke(center, 4.5, stroke);
        painter.line_segment([center - egui::vec2(0., 3.), center], stroke);
        painter.line_segment([center, center + egui::vec2(2., 1.)], stroke);
        center.x - 10.
    } else {
        painter.add(egui::Shape::line(
            vec![at + egui::vec2(-12., 0.), at + egui::vec2(-8., 4.), at + egui::vec2(0., -5.)],
            egui::Stroke::new(1.8, TEXT),
        ));
        at.x - 19.
    }
}

fn options_button(ui: &Ui, row: &egui::Response, rect: egui::Rect, filename: &str) -> egui::Response {
    let size = crate::CONTROL_HEIGHT;
    let center = egui::pos2(rect.right() - size * 0.5 - 2., rect.center().y);
    let bounds = egui::Rect::from_center_size(center, egui::Vec2::splat(size));
    let button = ui.interact(bounds, row.id.with("opciones"), egui::Sense::click());
    let label = tf("Opciones de {0}", &[&filename]);
    button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if button.hovered() || button.has_focus() {
        ui.painter().rect_filled(bounds, 4., ui.visuals().widgets.hovered.weak_bg_fill);
    }
    if button.has_focus() {
        ui.painter().rect_stroke(bounds, 4., egui::Stroke::new(1., MUTED), egui::StrokeKind::Inside);
    }
    for dx in [-5., 0., 5.] {
        ui.painter().circle_filled(center + egui::vec2(dx, 0.), 1.5, MUTED);
    }
    button.on_hover_text(label)
}

fn file_menu(
    ui: &Ui,
    row: &egui::Response,
    options: &egui::Response,
    commands: [Option<(&str, QueueAction)>; 4],
) -> Option<QueueAction> {
    let ctx = ui.ctx();
    let popup_id = egui::Popup::default_response_id(row);
    let keyboard = (row.has_focus() || options.has_focus())
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    let accessible = ui.input(|input| {
        input.has_accesskit_action_request(row.id, egui::accesskit::Action::ShowContextMenu)
    });
    let trigger_id = popup_id.with("disparador");
    let clicked = options.clicked();
    if clicked && egui::Popup::is_id_open(ctx, popup_id) {
        egui::Popup::close_id(ctx, popup_id);
        options.request_focus();
        return None;
    }
    let from_options = clicked || options.secondary_clicked() || (keyboard && options.has_focus());
    if row.secondary_clicked() || keyboard || accessible || from_options {
        ui.data_mut(|d| d.insert_temp(trigger_id, from_options));
    }
    if keyboard || accessible || from_options {
        egui::Popup::open_id(ctx, popup_id);
    }
    let anchored = !row.secondary_clicked() && egui::Popup::is_id_open(ctx, popup_id)
        && egui::Popup::position_of_id(ctx, popup_id).is_none();
    let mut popup = egui::Popup::context_menu(row);
    let from_button = anchored && ui.data(|d| d.get_temp::<bool>(trigger_id).unwrap_or(false));
    let trigger = if from_button { options } else { row };
    if anchored { popup = popup.at_position(trigger.rect.left_bottom()); }
    let escape = anchored && ui.input(|input| input.key_pressed(egui::Key::Escape));
    let mut focus_first = anchored && !escape
        && (keyboard || accessible || from_options
            || ui.memory(|m| m.has_focus(trigger.id) || m.focused().is_none()));
    let mut chosen = None;
    popup.show(|ui| {
        for command in commands {
            let Some((label, action)) = command else {
                // Keep a focused command's widget ID when another option disappears.
                ui.skip_ahead_auto_ids(1);
                continue;
            };
            let button = ui.button(label);
            if focus_first {
                button.request_focus();
                focus_first = false;
            }
            if button.clicked() {
                chosen = Some(action);
                ui.close();
            }
        }
    });
    if matches!(chosen, Some(QueueAction::Forget(_))) {
        row.request_focus();
    } else if escape || chosen.is_some() {
        trigger.request_focus();
    }
    chosen
}

#[derive(Default)]
pub(super) struct Search {
    text: String,
    matches: Vec<usize>,
    paths: Option<PathIndex>,
    dirty: bool,
    composing: bool,
    focus_after_layout: Option<egui::Id>,
}

impl Search {
    pub(super) fn visible(&self, files: usize) -> bool {
        files >= 8 || !self.text.is_empty()
    }

    pub(super) fn id() -> egui::Id {
        egui::Id::new("buscar-en-la-lista-de-reproducción")
    }

    pub(super) fn invalidate(&mut self) {
        self.paths = None;
        self.dirty = true;
        self.focus_after_layout = None;
    }

    pub(super) fn clear(&mut self) -> bool {
        let had_text = !self.text.is_empty();
        self.text.clear();
        self.matches.clear();
        self.dirty = false;
        self.composing = false;
        self.focus_after_layout = None;
        had_text
    }

    fn field(&mut self, ui: &mut Ui) -> bool {
        let label = crate::i18n::tr("Buscar en los archivos");
        ui.horizontal(|ui| {
            let has_text = !self.text.is_empty();
            let clear_width = if has_text { 32. + ui.spacing().item_spacing.x } else { 0. };
            let width = (ui.available_width() - clear_width).max(1.);
            let input = ui.add_sized(
                egui::vec2(width, 30.),
                egui::TextEdit::singleline(&mut self.text)
                    .id(Self::id())
                    .return_key(None)
                    .desired_width(width)
                    .char_limit(256)
                    .hint_text(label),
            );
            ui.ctx()
                .accesskit_node_builder(input.id, |node| node.set_label(label));
            let input = crate::library_ui::file_search_hint(input, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4."));
            let edited = input.changed();
            if edited {
                self.dirty = true;
            }
            if has_text && controls::button(
                ui,
                controls::Icon::Dismiss,
                crate::i18n::tr("Borrar búsqueda"),
                false,
            ).clicked() {
                self.clear();
                input.request_focus();
                return true;
            }
            edited
        })
        .inner
    }

    fn refresh(&mut self, items: &[Arc<WatchFile>]) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        self.matches.clear();
        let query = self.text.trim();
        if query.is_empty() {
            return;
        }
        let index = self
            .paths
            .get_or_insert_with(|| PathIndex::new(items.iter().map(|file| file.name.as_str())));
        self.matches.extend(index.search(query, 0..items.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtering_in_the_player_selects_a_file_in_the_original_queue() {
        let files: Vec<_> = (0..20).map(|pos| FileRow {
            index: 100 + pos,
            priority: Default::default(),
            wanted: true,
            playable: true,
            path: match pos {
                7 => "Série/Temporada 2/17/Ep 7.webm".into(),
                _ => format!("Série/Temporada 2/Ep {pos}.mkv"),
            },
            bytes: 42,
            mime: "video/webm".into(),
            progress_bytes: Some(42),
        }).collect();
        let order: Vec<_> = (0..files.len()).collect();
        let queue = Queue::from_files(2, "hash", &files, &order, Some(101)).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut search = Search::default();
        let render = |search: &mut Search, events| {
            let mut selected = None;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(212., 250.))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(QueueAction::Play(pos)) = queue.show(ui, search, false, &HashMap::new()) {
                        selected = Some(pos);
                    }
                });
            });
            (selected, output.platform_output.accesskit_update.unwrap())
        };
        render(&mut search, vec![]);
        ctx.memory_mut(|m| m.request_focus(Search::id()));
        let (choice, tree) = render(&mut search, vec![egui::Event::Text("17  SERIE\\TEMPORADA *.MKV *.mp4".into())]);
        assert_eq!(choice, None);
        assert_eq!(queue.current, 1);
        assert_eq!(queue.next(), Some(2));
        assert_eq!(search.matches, [17]);
        let (item, _) = tree.nodes.iter().find(|(_, n)| {
            n.label() == Some("Série/Temporada 2/Ep 17.mkv")
        }).expect("filtered episode in the native accessibility tree");
        let clicks = vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: *item,
            action: egui::accesskit::Action::Click,
            data: None,
        })];
        let (choice, _) = render(&mut search, clicks);
        assert_eq!(queue.items[choice.unwrap()].index, 117);
        assert!(search.clear());
        assert!(search.matches.is_empty());
        assert_eq!(queue.next(), Some(2));
    }

    #[test]
    fn plays_in_explorer_order_and_respects_excluded_files() {
        let file = |index, wanted, done, playable| FileRow {
            index,
            priority: Default::default(),
            wanted,
            playable,
            path: format!("{index}.mkv"),
            bytes: 42,
            mime: "video/webm".into(),
            progress_bytes: if done { Some(42) } else { None },
        };
        let files = [
            file(8, true, false, true),
            file(3, false, true, true),
            file(5, true, true, false),
            file(4, true, true, true),
            file(6, false, false, true),
        ];
        let order = [3, 0, 1, 2, 4];
        let mut q = Queue::from_files(2, "hash", &files, &order, None).unwrap();
        assert_eq!(q.items.iter().map(|f| f.index).collect::<Vec<_>>(), [4, 8]);
        q.current = q.next().unwrap();
        assert!(q.next().is_none());
        let q = Queue::from_files(2, "hash", &files, &order, Some(3)).unwrap();
        assert_eq!(q.items[q.current].index, 3);
        assert!(Queue::from_files(2, "hash", &files, &order, Some(6)).is_none());
    }

    #[test]
    fn a_live_selection_keeps_the_playing_file_and_drops_it_after_leaving_if_excluded() {
        let files = [10, 2, 1, 3].map(|index| FileRow {
            index, path: format!("S1/Episode {index}.mkv"), bytes: 42, mime: "video/webm".into(),
            wanted: index != 10, playable: true, progress_bytes: Some(42), priority: Default::default(),
        });
        let mut queue = Queue::from_files(7, "season", &files, &[2, 1, 3, 0], Some(2)).unwrap();
        let playing = queue.items[queue.current].clone();
        let mut search = Search { text: "3".into(), dirty: true, ..Default::default() };
        search.refresh(&queue.items);
        assert_eq!(search.matches, [2]);
        let new_selection = HashSet::from([3, 10]);
        assert!(queue.apply_selection(Some(&new_selection)));
        search.invalidate();
        search.refresh(&queue.items);
        assert_eq!(search.matches, [1]);
        assert!(Arc::ptr_eq(&playing, &queue.items[queue.current]));
        assert!(!queue.apply_selection(Some(&new_selection)));
        assert_eq!(queue.items.iter().map(|f| f.index).collect::<Vec<_>>(), [2, 3, 10]);
        assert!(queue.select(queue.next().unwrap()));
        assert_eq!(queue.items[queue.current].index, 3);
        assert_eq!(queue.items.iter().map(|f| f.index).collect::<Vec<_>>(), [3, 10]);
        assert!(queue.apply_selection(None));
        assert_eq!(queue.items[queue.current].index, 3);
        assert_eq!(queue.items[queue.next().unwrap()].index, 10);
    }
}
