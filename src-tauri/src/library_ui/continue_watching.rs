use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::SystemTime,
};

use eframe::egui::{self, Context, CursorIcon, Rect, Sense, Ui, pos2, vec2};

use super::{
    Change, Dialog, Icon, LibraryUi, Palette, Selection, cell, check_playback, icon,
    appearance::middle_ellipsis,
    dialogs::FolderLabels,
    manifest::{Entry, Manifest},
};
use crate::{
    Desktop,
    engine::{Engine, FilePriority, FileRow, TorrentRow, TransferTarget, media_kind, scenes::Scene},
    i18n::{tf, tr},
    watch::{LibraryStart, Queue, forget_saved_position, playback_time, playback_timestamp, saved_positions},
};

mod menu;
pub(super) use menu::ContinueMenu;

#[derive(Default)]
pub(super) struct Markers {
    stamp: Option<(SystemTime, u64)>,
    positions: Vec<(String, usize, i64)>,
}

#[derive(Clone, Debug)]
pub(super) struct Media {
    pub(super) id: usize,
    source: std::sync::Weak<librqbit::ManagedTorrent>,
    pub(super) hash: String,
    pub(super) index: usize,
    torrent: String,
    path: String,
    at: i64,
    playable: bool,
}

#[derive(Clone)]
pub(in crate::library_ui) struct BookmarkReview {
    source: BookmarkSource,
    available: bool,
}

// A named scene can be at 0:00, can be subsecond and need not have a
// viewing-history entry. Only a history request follows a new resume time.
#[derive(Clone)]
enum BookmarkSource {
    History(Media),
    Scene { target: TransferTarget, index: usize, path: String, scene: Scene },
}

#[derive(Debug)]
pub(in crate::library_ui) struct BookmarkGone;

impl std::fmt::Display for BookmarkGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Este archivo ya no tiene una posición guardada.")
    }
}

impl std::error::Error for BookmarkGone {}

impl BookmarkReview {
    pub(super) fn for_scene(target: TransferTarget, file: &FileRow, scene: Scene) -> Self {
        Self {
            source: BookmarkSource::Scene { target, index: file.index, path: file.path.clone(), scene },
            available: true,
        }
    }

    fn target(&self) -> TransferTarget {
        match &self.source {
            BookmarkSource::History(media) => media.target(),
            BookmarkSource::Scene { target, .. } => target.clone(),
        }
    }

    pub(in crate::library_ui) fn index(&self) -> usize {
        match &self.source {
            BookmarkSource::History(media) => media.index,
            BookmarkSource::Scene { index, .. } => *index,
        }
    }

    pub(in crate::library_ui) fn path(&self) -> &str {
        match &self.source {
            BookmarkSource::History(media) => &media.path,
            BookmarkSource::Scene { path, .. } => path,
        }
    }

    pub(in crate::library_ui) fn scene(&self) -> Option<&Scene> {
        match &self.source {
            BookmarkSource::History(_) => None,
            BookmarkSource::Scene { scene, .. } => Some(scene),
        }
    }

    pub(in crate::library_ui) fn time_label(&self) -> String {
        match &self.source {
            BookmarkSource::History(media) => playback_time(media.at),
            BookmarkSource::Scene { scene, .. } => playback_timestamp(scene.at_ms, true),
        }
    }
    pub(in crate::library_ui) fn available(&self) -> bool { self.available }
    pub(in crate::library_ui) fn mark_forgotten(&mut self) { self.available = false; }

    pub(in crate::library_ui) fn same_instance(&self, other: &Self) -> bool {
        self.index() == other.index() && self.scene() == other.scene() && self.target().same_instance(&other.target())
    }

    pub(in crate::library_ui) async fn save(
        &self, engine: &Engine, dir: &Path, include: Vec<usize>, skip: Vec<usize>,
        priorities: BTreeMap<usize, FilePriority>, resume: bool,
    ) -> anyhow::Result<Option<Result<Queue, String>>> {
        let target = self.target();
        if !resume {
            engine.edit_target_file_choices(&target, include, skip, priorities).await?;
            return Ok(None);
        }
        if !self.available { return Err(BookmarkGone.into()); }
        let media = match &self.source {
            BookmarkSource::Scene { index, scene, .. } => {
                let (index, at) = (*index, scene.at_ms);
                let files = engine.edit_scene_file_choices(&target, index, scene, include, skip, priorities)
                    .await?.ok_or(BookmarkGone)?;
                // Selection is already durable. Report a subsequent playback
                // failure separately, just like a saved viewing position.
                let playback = async {
                    let transfer = target.resolve(engine)?;
                    let queue = tokio::task::spawn_blocking(move || {
                        super::saved_scenes::scene_queue(&transfer, &files, index, at)
                    }).await??;
                    target.resolve(engine)?;
                    Ok::<_, anyhow::Error>(queue)
                }.await;
                return Ok(Some(playback.map_err(crate::message)));
            }
            BookmarkSource::History(media) => media.clone(),
        };
        let handle = target.resolve(engine)?;
        let index = self.index();
        anyhow::ensure!(!skip.contains(&index) && (include.contains(&index)
            || handle.only_files().is_none_or(|files| files.contains(&index))),
            "Incluye este archivo en la descarga para reproducirlo.");
        drop(handle);
        let directory = dir.to_owned();
        // A bookmark forgotten while the editor was open must not change the selection.
        let (media, directory) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            media.saved_at(&directory)?;
            Ok((media, directory))
        }).await??;
        engine.edit_target_file_choices(&target, include, skip, priorities).await?;
        // Once saved, a later change to the bookmark or transfer is a playback result.
        let playback = async {
            let transfer = target.resolve(engine)?;
            let queue = tokio::task::spawn_blocking(move || media.playback_queue(&transfer, &directory)).await??;
            target.resolve(engine)?;
            Ok::<_, anyhow::Error>(queue)
        }.await;
        Ok(Some(playback.map_err(crate::message)))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Resume,
    ChooseFiles,
    Forget,
}

fn history_folders(entries: &[Media]) -> FolderLabels {
    let names: Vec<_> = entries.iter().map(|media| {
        let (_, name) = media.folder_and_name();
        crate::path_search::search_key(name)
    }).collect();
    FolderLabels::from_folders(entries.iter().enumerate().map(|(pos, media)| {
        (pos, media.folder_and_name().0, names[pos].as_str())
    }), true)
}

impl Markers {
    fn reload(&mut self, path: &Path) {
        let stamp = path
            .metadata()
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if self.stamp == stamp {
            return;
        }
        self.stamp = stamp;
        self.positions.clear();
        if stamp.is_none() {
            return;
        }
        let mut seen = HashSet::new();
        let Ok(saved) = saved_positions(path) else {
            self.stamp = None;
            return;
        };
        for (key, at) in saved.into_iter().rev() {
            let Some((hash, index)) = key.split_once('/') else {
                continue;
            };
            if hash.len() != 40 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            if index.starts_with('0') && index.len() > 1
                || !index.bytes().all(|c| c.is_ascii_digit())
            {
                continue;
            }
            let Ok(index) = index.parse::<usize>() else {
                continue;
            };
            if seen.insert((hash.to_owned(), index)) && at >= 10_000 {
                self.positions.push((hash.to_owned(), index, at));
                if self.positions.len() == 100 {
                    break;
                }
            }
        }
    }

    pub(super) fn resolve(
        &mut self,
        dir: &Path,
        engine: &Engine,
        rows: &[TorrentRow],
    ) -> Vec<Media> {
        self.reload(&dir.join("reproductor.json"));
        if self.positions.is_empty() {
            return Vec::new();
        }
        let live: HashMap<_, _> = rows.iter().map(|r| (r.info_hash.as_str(), r)).collect();
        // Several bookmarks can belong to one season. Read its selection once and
        // look up only the bookmarked members, including verified bytes for skipped files.
        let mut selections = HashMap::new();
        self.positions
            .iter()
            .filter_map(|(hash, index, at)| {
                let row = live.get(hash.as_str())?;
                let handle = engine.handle(row.id).ok()?;
                if handle.info_hash().as_string() != *hash {
                    return None;
                }
                let (path, bytes) = handle
                    .with_metadata(|metadata| {
                        let file = metadata.file_infos.get(*index)?;
                        if file.attrs.padding
                            || file.len == 0
                            || media_kind(&file.relative_filename).is_none()
                        {
                            return None;
                        }
                        Some((file.relative_filename.to_string_lossy().replace('\\', "/"), file.len))
                    })
                    .ok()??;
                let wanted = selections.entry(row.id).or_insert_with(|| {
                    handle.only_files().map(|indices| indices.into_iter().collect::<HashSet<_>>())
                });
                let playable = wanted.as_ref().is_none_or(|indices| indices.contains(index))
                    || handle.with_file_verified_bytes(|verified| verified.get(*index) == Some(&bytes))
                        == Some(true);
                Some(Media {
                    id: row.id,
                    source: Arc::downgrade(&handle),
                    hash: hash.clone(),
                    index: *index,
                    torrent: row.name.clone(),
                    path,
                    at: *at,
                    playable,
                })
            })
            .collect()
    }
}

impl Media {
    fn target(&self) -> TransferTarget {
        TransferTarget { id: self.id, hash: self.hash.clone(), source: self.source.clone() }
    }

    fn saved_at(&self, dir: &Path) -> anyhow::Result<i64> {
        let key = format!("{}/{}", self.hash, self.index);
        let positions = match saved_positions(&dir.join("reproductor.json")) {
            Ok(positions) => positions,
            Err(error) if error.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) => return Err(BookmarkGone.into()),
            Err(error) => return Err(error.context("No se pudo leer el historial de reproducción.")),
        };
        positions.into_iter()
            .rev()
            .find(|(k, _)| *k == key)
            .map(|(_, time)| time)
            .filter(|&time| time >= 10_000)
            .ok_or_else(|| BookmarkGone.into())
    }

    fn choose_files(&self, engine: &Engine, dir: &Path) -> anyhow::Result<Dialog> {
        let target = self.target();
        let handle = target.resolve(engine)?;
        let mut current = self.clone();
        current.at = self.saved_at(dir)?;
        let (files, _) = Engine::file_detail(&handle)?;
        let mut selection = Selection::from_files(&files);
        anyhow::ensure!(selection.reveal_file(self.index), "El archivo ya no está disponible");
        selection.bookmark = Some(Box::new(BookmarkReview { source: BookmarkSource::History(current), available: true }));
        target.resolve(engine)?;
        Ok(Dialog::Files { target, selection })
    }

    fn open(&self, engine: &Engine, dir: &Path) -> anyhow::Result<Queue> {
        let target = self.target();
        let queue = self.playback_queue(&target.resolve(engine)?, dir)?;
        target.resolve(engine)?;
        Ok(queue)
    }

    fn playback_queue(&self, transfer: &Arc<librqbit::ManagedTorrent>, dir: &Path) -> anyhow::Result<Queue> {
        let (files, _) = Engine::file_detail(transfer)?;
        let at = self.saved_at(dir)?;
        check_playback(&files, self.index)?;
        let manifest = Manifest::new(files.iter().map(|f| f.path.as_str()));
        let mut queue = Queue::for_transfer(
            transfer,
            &files,
            manifest.files(Entry::Folder(0)),
            Some(self.index),
        )
        .ok_or_else(|| anyhow::anyhow!("Incluye este archivo en la descarga para reproducirlo."))?;
        queue.start = Some(LibraryStart::Resume(at));
        Ok(queue)
    }

    fn folder_and_name(&self) -> (&str, &str) {
        self.path.rsplit_once('/').unwrap_or(("", &self.path))
    }

    fn location(&self, ui: &Ui, pos: usize, folders: &FolderLabels, width: f32) -> String {
        let (folder, _) = self.folder_and_name();
        let font = egui::FontId::proportional(12.);
        let measure = |text: &str| {
            ui.painter().layout_no_wrap(text.into(), font.clone(), ui.visuals().text_color()).size().x
        };
        if folder.is_empty() {
            return middle_ellipsis(ui, &self.torrent, &font, width);
        }
        let parent = folder.rsplit('/').next().unwrap_or(folder);
        let cue = folders.cue(pos).unwrap_or(parent);
        let separator = " · ";
        let full = format!("{cue}{separator}{}", self.torrent);
        if measure(&full) <= width { return full; }
        // Leave space for the transfer when one episode name occurs in different torrents.
        // Within a torrent, keep the distinguishing season before abbreviating its source.
        let room = (width - measure(separator) - 1.).max(0.);
        let folder_width = room - measure(&self.torrent).min(room / 3.);
        let compact = if measure(cue) <= folder_width {
            cue.to_owned()
        } else {
            folders.fit_cue(pos, |text| measure(text) <= folder_width)
                .unwrap_or_else(|| middle_ellipsis(ui, parent, &font, folder_width))
        };
        let source = middle_ellipsis(ui, &self.torrent, &font, room - measure(&compact));
        if source.is_empty() { return compact; }
        if compact.is_empty() { return source; }
        format!("{compact}{separator}{source}")
    }

    fn row(&self, ui: &mut Ui, pos: usize, folders: &FolderLabels) -> (egui::Response, Option<Action>) {
        let colors = Palette::of(ui);
        let (_, name) = self.folder_and_name();
        let at = playback_time(self.at);
        let (_, line) = ui.allocate_space(vec2(ui.available_width(), 46.));
        let forget_rect = Rect::from_center_size(
            pos2(line.right() - crate::CONTROL_HEIGHT * 0.5, line.center().y),
            egui::Vec2::splat(crate::CONTROL_HEIGHT),
        );
        let rect = Rect::from_min_max(line.min, pos2(forget_rect.left() - 4., line.bottom()));
        let response = ui.interact(
            rect,
            ui.make_persistent_id((&self.hash, self.index)),
            Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                ui.is_enabled(),
                if self.playable {
                    tf("Continuar {0}, {1}, desde {2}", &[&self.path, &self.torrent, &at])
                } else {
                    tf("Elegir archivos para {0} en {1}", &[&self.path, &self.torrent])
                },
            )
        });
        if response.hovered() || response.has_focus() {
            let visuals = ui.style().interact(&response);
            ui.painter().rect_filled(rect, 3., visuals.weak_bg_fill);
            if response.has_focus() {
                ui.painter()
                    .rect_stroke(rect, 3., visuals.bg_stroke, egui::StrokeKind::Inside);
            }
        }
        let font = egui::FontId::proportional(12.);
        let time_label = if !self.playable && rect.width() >= 220. {
            format!("{} · {at}", tr("Omitido"))
        } else { at.clone() };
        let time_width = ui.painter().layout_no_wrap(time_label.clone(), font.clone(), colors.ink).size().x;
        let time_left = (rect.right() - time_width.ceil() - 17.).max(rect.left());
        let title = Rect::from_min_max(
            pos2(rect.left(), rect.top() + 2.),
            pos2(time_left, rect.top() + 26.),
        );
        let mut subtitle = Rect::from_min_max(pos2(rect.left(), rect.top() + 24.), rect.right_bottom());
        if !self.playable {
            let right = pos2(subtitle.right() - 8., subtitle.center().y);
            if subtitle.width() >= 220. {
                let link = ui.painter().text(
                    right, egui::Align2::RIGHT_CENTER, tr("Elegir archivos…"),
                    font, colors.oxide,
                );
                subtitle.max.x = link.left();
            } else {
                icon(ui, Rect::from_center_size(right - vec2(6., 0.), vec2(12., 12.)), Icon::Chevron, colors.oxide);
                subtitle.max.x = right.x - 12.;
                if rect.width() >= 150. {
                    let status = ui.painter().text(right - vec2(16., 0.), egui::Align2::RIGHT_CENTER,
                        tr("Omitido"), font, colors.secondary);
                    subtitle.max.x = status.left();
                }
            }
        }
        let location = self.location(ui, pos, folders, (subtitle.width() - 16.).max(0.));
        cell(ui, title, name, colors.ink, 14., false);
        cell(ui, subtitle, &location, colors.secondary, 12., false);
        cell(
            ui,
            Rect::from_min_max(
                pos2(time_left, title.top()),
                pos2(rect.right(), title.bottom()),
            ),
            &time_label,
            colors.ink,
            12.,
            true,
        );
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        let mut hint = format!("{}\n{}", self.torrent, self.path);
        if !self.playable {
            let reason = tf("Posición guardada en {0}. Incluye este archivo en la descarga para reproducirlo.", &[&at]);
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(reason.as_str()));
            hint.push('\n');
            hint.push_str(&reason);
        }
        let response = response.on_hover_text(hint);
        let forget_label = tf("Olvidar la posición de {0}", &[&self.path]);
        let forget = ui
            .interact(forget_rect, response.id.with("olvidar"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(&forget_label);
        forget.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &forget_label)
        });
        if forget.hovered() || forget.has_focus() {
            let visuals = ui.style().interact(&forget);
            ui.painter().rect(
                forget_rect,
                3.,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
        }
        icon(
            ui,
            Rect::from_center_size(forget_rect.center(), vec2(12., 12.)),
            Icon::Close,
            colors.secondary,
        );
        let action = if forget.clicked() {
            Some(Action::Forget)
        } else if response.clicked() {
            Some(if self.playable { Action::Resume } else { Action::ChooseFiles })
        } else {
            None
        };
        (response, action)
    }
}

impl LibraryUi {
    // Resolve names on the UI thread. A background snapshot may have started
    // before an F2 edit, and the on-disk playback markers contain no titles.
    pub(super) fn apply_recent_names(&mut self) {
        for media in &mut self.recent_media {
            let name = self.nav.display_for(&media.hash, &media.torrent);
            if name != media.torrent {
                media.torrent = name.to_owned();
            }
        }
    }

    pub(super) fn refresh_recent_name(&mut self, hash: &str, original: &str) {
        let name = self.nav.display_for(hash, original);
        for media in self.recent_media.iter_mut().filter(|m| m.hash == hash) {
            name.clone_into(&mut media.torrent);
        }
    }

    pub(super) fn continue_menu(&mut self, ui: &mut Ui, ctx: &Context, desktop: &Arc<Desktop>) {
        if let Some((action, media)) = self.continue_picker.show(ui, &self.recent_media) {
            let desktop_copy = desktop.clone();
            self.run(ctx, desktop, async move {
                tokio::task::spawn_blocking(move || -> anyhow::Result<Change> {
                    match action {
                        Action::Forget => {
                            let key = format!("{}/{}", media.hash, media.index);
                            forget_saved_position(&desktop_copy.state_dir.join("reproductor.json"), &key)?;
                            Ok(Change::ForgotPosition(media.hash, media.index))
                        }
                        Action::ChooseFiles => media.choose_files(&desktop_copy.engine, &desktop_copy.state_dir)
                            .map(Change::Present),
                        Action::Resume => media.open(&desktop_copy.engine, &desktop_copy.state_dir)
                            .map(Change::PlaySaved),
                    }
                })
                .await
                .map_err(crate::message)?
                .map_err(crate::message)
            });
        }
    }
}

#[cfg(test)]
mod row_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WatchFile, folders::write_json};

    fn write_positions(dir: &Path, positions: &[(&str, i64)]) -> anyhow::Result<()> {
        write_json(
            &dir.join("reproductor.json"),
            &serde_json::json!({"volume": 67, "files": positions}),
        )
    }

    #[test]
    fn menu_is_hidden_when_empty_and_a_named_accessible_row_opens_its_exact_file() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut picker = ContinueMenu::default();
        let mut render = |entries: &[Media], events: Vec<egui::Event>| {
            let mut selected = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| selected = picker.show(ui, entries));
                },
            );
            (output.platform_output.accesskit_update.unwrap(), selected)
        };
        let click = |tree: &egui::accesskit::TreeUpdate, name: &str| {
            let (id, _) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(name))
                .unwrap();
            egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                target: *id,
                action: egui::accesskit::Action::Click,
                data: None,
            })
        };
        let title = tr("Continuar viendo");
        let (empty, _) = render(&[], vec![]);
        assert!(empty.nodes.iter().all(|(_, n)| n.label() != Some(title)));
        let mut entries = [Media {
            id: 8,
            source: std::sync::Weak::new(),
            hash: "a".repeat(40),
            index: 4,
            path: "T2/clip.mkv".into(),
            torrent: "Serie".into(),
            at: 65_000,
            playable: true,
        }];
        let (closed, _) = render(&entries, vec![]);
        render(&entries, vec![click(&closed, title)]);
        let (shown, _) = render(&entries, vec![]);
        let row = tf(
            "Continuar {0}, {1}, desde {2}",
            &[&"T2/clip.mkv", &"Serie", &"1:05"],
        );
        let (_, selected) = render(&entries, vec![click(&shown, &row)]);
        let (action, selected) = selected.unwrap();
        assert_eq!(action, Action::Resume);
        assert_eq!((selected.id, selected.index), (8, 4));
        let (closed, _) = render(&entries, vec![]);
        render(&entries, vec![click(&closed, title)]);
        let (shown, _) = render(&entries, vec![]);
        let forget = tf("Olvidar la posición de {0}", &[&"T2/clip.mkv"]);
        let (_, selected) = render(&entries, vec![click(&shown, &forget)]);
        assert_eq!(selected.unwrap().0, Action::Forget);

        entries[0].playable = false;
        let (closed, _) = render(&entries, vec![]);
        render(&entries, vec![click(&closed, title)]);
        let (shown, _) = render(&entries, vec![]);
        let choose = tf("Elegir archivos para {0} en {1}", &[&"T2/clip.mkv", &"Serie"]);
        let button = shown.nodes.iter().find(|(_, n)| n.label() == Some(choose.as_str())).unwrap();
        assert!(!button.1.is_disabled());
        let reason = tf("Posición guardada en {0}. Incluye este archivo en la descarga para reproducirlo.", &[&"1:05"]);
        assert_eq!(button.1.description(), Some(reason.as_str()));
        let forget_button = shown.nodes.iter().find(|(_, n)| n.label() == Some(forget.as_str())).unwrap();
        assert!(!forget_button.1.is_disabled());
        let (action, selected) = render(&entries, vec![click(&shown, &choose)]).1.unwrap();
        assert_eq!(action, Action::ChooseFiles);
        assert_eq!((selected.id, selected.index), (8, 4));
        let (closed, _) = render(&entries, vec![]);
        render(&entries, vec![click(&closed, title)]);
        let (shown, _) = render(&entries, vec![]);
        assert_eq!(render(&entries, vec![click(&shown, &forget)]).1.unwrap().0, Action::Forget);
    }

    #[test]
    fn reload_picks_newest_marks_ignores_invalid_keys_and_clears_after_deletion()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reproductor.json");
        let hash = "2".repeat(40);
        let first = format!("{hash}/1");
        let second = format!("{hash}/2");
        let now_invalid = format!("{hash}/3");
        write_positions(
            dir.path(),
            &[
                (&first, 12_500),
                (&second, 39_000),
                (&first, 27_000),
                ("bad/6", 18_000),
                (&format!("{hash}/+5"), 23_000),
                (&format!("{hash}/04"), 23_000),
                (&format!("{hash}/2/3"), 44_123),
                (&now_invalid, 28_000),
                (&now_invalid, 9_999),
            ],
        )?;
        let mut markers = Markers::default();
        markers.reload(&path);
        assert_eq!(
            markers.positions,
            [(hash.clone(), 1, 27_000), (hash.clone(), 2, 39_000)]
        );
        write_positions(dir.path(), &[(&second, 47_000)])?;
        markers.reload(&path);
        assert_eq!(markers.positions, [(hash, 2, 47_000)]);
        std::fs::remove_file(&path)?;
        markers.reload(&path);
        assert!(markers.positions.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_rejected_removal_keeps_playback_and_a_late_success_preserves_the_reimport() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (desktop, mut library) = super::super::workspace_tests::four_transfers(dir.path()).await?;
        let engine = &desktop.engine;
        let torrent = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let add = || engine.import_prepared(torrent.to_vec(), None, vec![], true, None);
        let id = add().await?.id;
        let original = engine.handle(id)?;
        original.wait_until_initialized().await?;
        let hash = original.info_hash().as_string();
        let target = engine.transfer_target(id, &hash);
        write_positions(dir.path(), &[(&format!("{hash}/0"), 48_000)])?;
        let mut markers = Markers::default();
        let mut entries = markers.resolve(dir.path(), engine, &engine.list());
        let old = entries.pop().unwrap();
        let queue = old.open(engine, dir.path())?;
        let frame = eframe::Frame::_new_kittest();
        let ctx = egui::Context::default();
        let mut watch = crate::watch::Watch::new(queue, &desktop, &ctx, &frame);
        let reject = engine.remove_group_confirmed(std::slice::from_ref(&target), Some(&[])).await;
        assert!(reject.removed.is_empty() && !reject.errors.is_empty());
        library.finish_removal(&desktop, vec![target.clone()], reject);
        for detached in [false, true] {
            watch.detached = detached;
            assert!(watch.transfer_is_current(), "A rejected preflight leaves either player intact");
        }

        let removed = engine.remove_group_confirmed(std::slice::from_ref(&target), None).await;
        assert_eq!(removed.removed, [(id, hash.clone())]);
        let replacement = add().await?.id;
        assert_eq!(id, replacement);
        engine.handle(replacement)?.wait_until_initialized().await?;
        for detached in [false, true] {
            watch.detached = detached;
            assert!(!watch.transfer_is_current(), "Reusing the ID and hash must not revive the old player");
        }
        assert!(old.open(engine, dir.path()).is_err());
        drop(watch);
        library.rows = engine.list();
        library.recent_media = markers.resolve(dir.path(), engine, &library.rows);
        library.finish_removal(&desktop, vec![target], removed);
        assert_eq!(library.rows.len(), 1);
        assert_eq!(library.recent_media.len(), 1);
        let replacement = library.recent_media[0].open(engine, dir.path())?;
        assert!(replacement.is_current(engine));
        assert_eq!(replacement.start, Some(LibraryStart::Resume(48_000)));
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn opening_a_bookmark_preserves_the_pause_of_an_incomplete_download() -> anyhow::Result<()>
    {
        let profile = tempfile::tempdir()?;
        let engine = Engine::new(
            profile.path().join("downloads"),
            profile.path().join("session"),
            false,
        )
        .await?;
        let torrent = b"d4:infod5:filesld6:lengthi5e4:pathl8:clip.mkveed6:lengthi5e4:pathl8:next.mkveee4:name5:Serie12:piece lengthi16384e6:pieces20:01234567890123456789ee".to_vec();
        let hash = librqbit::torrent_from_bytes(&torrent)?
            .info_hash
            .as_string();
        let id = engine
            .import_prepared(torrent, None, vec![], true, None)
            .await?
            .id;
        engine.handle(id)?.wait_until_initialized().await?;
        write_positions(profile.path(), &[(&format!("{hash}/0"), 48_000)])?;
        let mut bookmarks = Markers::default();
        let entries = bookmarks.resolve(profile.path(), &engine, &engine.list());
        assert_eq!(entries.len(), 1);
        assert!(entries[0].playable);
        assert_eq!(entries[0].open(&engine, profile.path())?.start, Some(LibraryStart::Resume(48_000)));
        assert!(engine.handle(id)?.is_paused());
        assert_eq!(engine.files(id)?[0].progress_bytes, Some(0));
        engine.set_files_wanted(id, &hash, vec![0], false).await?;
        // A row from before the edit must still reject playback at activation.
        assert!(entries[0].open(&engine, profile.path()).is_err());
        let skipped = bookmarks.resolve(profile.path(), &engine, &engine.list());
        assert_eq!(skipped.len(), 1);
        assert!(!skipped[0].playable);
        assert_eq!(skipped[0].at, 48_000);
        let Dialog::Files { target, selection } = skipped[0].choose_files(&engine, profile.path())? else {
            panic!("A skipped bookmark must open its file editor");
        };
        assert_eq!(target.id, id);
        let review = selection.bookmark.unwrap();
        assert_eq!((review.index(), review.path(), review.time_label()), (0, "clip.mkv", "0:48".into()));
        assert!(!engine.files(id)?[0].wanted);
        assert!(engine.handle(id)?.is_paused());
        write_positions(profile.path(), &[(&format!("{hash}/0"), 31_000)])?;
        let opened = review.save(&engine, profile.path(), vec![0], vec![], BTreeMap::new(), true).await?
            .unwrap().map_err(anyhow::Error::msg)?;
        assert_eq!(opened.start, Some(LibraryStart::Resume(31_000)));
        assert!(opened.is_current(&engine));
        let restored = bookmarks.resolve(profile.path(), &engine, &engine.list());
        assert!(restored[0].playable);
        assert_eq!(restored[0].open(&engine, profile.path())?.start, Some(LibraryStart::Resume(31_000)));
        assert!(engine.handle(id)?.is_paused());
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn bookmark_review_protects_forgotten_positions_reimports_and_space_pauses() -> anyhow::Result<()> {
        use crate::engine::{ImportAttempt, import_space::ImportApproval};
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let engine = Engine::new(dir.join("downloads"), dir.join("session"), false).await?;
        let torrent = concat!("d4:infod5:filesl",
            "d6:lengthi5e4:pathl2:T18:clip.mkvee",
            "d6:lengthi5e4:pathl2:T28:clip.mkvee",
            "d6:lengthi1e4:pathl9:notes.txtee",
            "e4:name5:Serie12:piece lengthi16384e6:pieces20:01234567890123456789ee").as_bytes().to_vec();
        let preview = crate::imports::preview(&torrent).map_err(anyhow::Error::msg)?;
        let hash = preview.hash;
        let approval = ImportApproval { demand: Arc::new(preview.layout.demand(&[0, 2].into())),
            layout: Arc::new(preview.layout), allow_reuse: false, paused_for_space: true };
        let ImportAttempt::Added(added) = engine.import_reviewed(torrent.clone(), None, vec![], true,
            Some(vec![0, 2]), BTreeMap::new(), Some(approval)).await? else { panic!("expected a paused transfer") };
        let id = added.id;
        engine.handle(id)?.wait_until_initialized().await?;
        let one = format!("{hash}/0");
        let two = format!("{hash}/1");
        write_positions(dir, &[(&one, 15_000), (&two, 55_000)])?;
        let entries = Markers::default().resolve(dir, &engine, &engine.list());
        let editor = |media: &Media| -> anyhow::Result<_> {
            let Dialog::Files { selection, .. } = media.choose_files(&engine, dir)? else { panic!("expected editor") };
            Ok(*selection.bookmark.unwrap())
        };
        let review = editor(&entries[0])?;
        assert_eq!((review.index(), review.path()), (1, "T2/clip.mkv"));
        assert!(!review.same_instance(&editor(&entries[1])?));
        assert!(review.same_instance(&review.clone()));
        let prioritize = BTreeMap::from([(1, FilePriority::High)]);

        let resume = || review.save(&engine, dir, vec![1], vec![2], prioritize.clone(), true);
        let history = dir.join("reproductor.json");
        std::fs::write(&history, b"{")?;
        let Err(unreadable) = resume().await else { panic!("corrupt playback history must remain recoverable") };
        assert!(unreadable.downcast_ref::<BookmarkGone>().is_none());
        assert_eq!(unreadable.to_string(), "No se pudo leer el historial de reproducción.");
        std::fs::remove_file(&history)?;
        let Err(missing) = resume().await else { panic!("the missing history cannot open the player") };
        assert!(missing.is::<BookmarkGone>());
        write_positions(dir, &[(&one, 15_000), (&two, 55_000), (&two, 4_000)])?;
        let Err(forgotten) = resume().await else { panic!("an old saved position cannot revive the bookmark") };
        assert!(forgotten.is::<BookmarkGone>());
        let files = engine.files(id)?;
        assert!(!files[1].wanted && files[2].wanted && files[1].priority == FilePriority::Normal);
        // An intentional Save still applies its own file edits without requiring a bookmark.
        let mut without_position = review.clone();
        without_position.mark_forgotten();
        assert!(!without_position.available() && review.same_instance(&without_position));
        assert!(without_position.save(&engine, dir, vec![], vec![], prioritize.clone(), false).await?.is_none());
        assert_eq!(engine.files(id)?[1].priority, FilePriority::High);

        write_positions(dir, &[(&one, 95_000), (&two, 26_000)])?;
        let changed = engine.set_file_priorities(id, &hash, vec![0], FilePriority::Low).await?;
        assert!(changed[2].wanted);
        let queue = review.save(&engine, dir, vec![1], vec![2], BTreeMap::new(), true).await?
            .unwrap().map_err(anyhow::Error::msg)?;
        assert!(queue.starts_with(&WatchFile { id, hash: hash.clone(), index: 1, name: review.path().into(), audio_only: false }));
        assert_eq!(queue.start, Some(LibraryStart::Resume(26_000)));
        let files = engine.files(id)?;
        assert_eq!((files[0].priority, files[1].priority), (FilePriority::Low, FilePriority::High));
        assert!(files[0].wanted && files[1].wanted && !files[2].wanted);
        assert!(engine.handle(id)?.is_paused() && engine.handle(id)?.needs_space_review());

        engine.remove(id).await?;
        assert_eq!(engine.import_prepared(torrent, None, vec![], true, Some(vec![0, 2])).await?.id, id);
        engine.handle(id)?.wait_until_initialized().await?;
        let replacement = Markers::default().resolve(dir, &engine, &engine.list());
        assert!(!review.same_instance(&editor(&replacement[0])?));
        for resume in [false, true] {
            assert!(review.save(&engine, dir, vec![1], vec![2], prioritize.clone(), resume).await.is_err());
        }
        let files = engine.files(id)?;
        assert!(!files[1].wanted && files[2].wanted && files[1].priority == FilePriority::Normal);
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn resumes_exact_member_in_a_paused_complete_torrent_and_rechecks_stale_rows()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let downloads = dir.path().join("downloads");
        let engine = Engine::new(downloads.clone(), dir.path().join("session"), false).await?;
        let mut bytes = b"d4:infod5:filesld6:lengthi1e4:pathl2:T28:clip.mkveed6:lengthi1e4:pathl8:nota.urleed6:lengthi3e4:pathl2:T18:clip.mkveee4:name5:Serie12:piece lengthi16384e6:pieces20:".to_vec();
        bytes.extend([
            0xaa, 0xf4, 0xc6, 0x1d, 0xdc, 0xc5, 0xe8, 0xa2, 0xda, 0xbe, 0xde, 0x0f, 0x3b, 0x48,
            0x2c, 0xd9, 0xae, 0xa9, 0x43, 0x4d,
        ]);
        bytes.extend(b"ee");
        let hash = librqbit::torrent_from_bytes(&bytes)?.info_hash.as_string();
        let root = downloads.join(&hash);
        for (path, data) in [
            ("T2/clip.mkv", "h"),
            ("nota.url", "e"),
            ("T1/clip.mkv", "llo"),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(path, data)?;
        }
        let id = engine
            .import_prepared(bytes, None, vec![], true, None)
            .await?
            .id;
        engine.handle(id)?.wait_until_initialized().await?;
        let one = format!("{hash}/0");
        let two = format!("{hash}/2");
        write_positions(
            dir.path(),
            &[
                (&one, 16_000),
                (&two, 64_000),
                (&format!("{hash}/1"), 34_000),
                (&format!("{hash}/99"), 15_000),
                (&format!("{}/0", "b".repeat(40)), 17_000),
            ],
        )?;
        let mut markers = Markers::default();
        // A skipped episode with all bytes already verified is still playable.
        engine.set_files_wanted(id, &hash, vec![2], false).await?;
        let entries = markers.resolve(dir.path(), &engine, &engine.list());
        assert_eq!(entries.len(), 2);
        let recent = &entries[0];
        assert!(recent.playable);
        assert_eq!(
            (
                recent.index,
                recent.torrent.as_str(),
                recent.path.as_str(),
                recent.at
            ),
            (2, "Serie", "T1/clip.mkv", 64_000)
        );
        let queue = recent.open(&engine, dir.path())?;
        assert_eq!(queue.start, Some(LibraryStart::Resume(64_000)));
        assert!(queue.starts_with(&WatchFile {
            id,
            hash: hash.clone(),
            index: 2,
            name: "T1/clip.mkv".into(),
            audio_only: false
        }));
        write_positions(dir.path(), &[(&one, 42_000), (&two, 28_000)])?;
        assert_eq!(recent.open(&engine, dir.path())?.start, Some(LibraryStart::Resume(28_000)));
        write_positions(dir.path(), &[(&one, 42_000)])?;
        assert!(recent.open(&engine, dir.path()).is_err());
        assert!(recent.choose_files(&engine, dir.path()).is_err());
        assert_eq!(
            markers.resolve(dir.path(), &engine, &engine.list())[0].at,
            42_000
        );
        engine.remove(id).await?;
        assert!(
            markers
                .resolve(dir.path(), &engine, &engine.list())
                .is_empty()
        );
        assert!(entries[1].open(&engine, dir.path()).is_err());
        assert!(entries[1].choose_files(&engine, dir.path()).is_err());
        engine.stop().await;
        Ok(())
    }
}
