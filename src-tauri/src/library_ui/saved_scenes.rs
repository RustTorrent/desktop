use super::*;
use crate::engine::{Engine, scenes::{Scene, SceneFile}};
use crate::path_search::PathIndex;
use crate::watch::{Queue, playback_timestamp};
use librqbit::ManagedTorrent;

const ROW: f32 = 42.;

struct Results {
    groups: Vec<SceneFile>,
    // Each position addresses the original file and scene, even after filtering.
    positions: Vec<(usize, usize)>,
    keys: PathIndex,
    matches: Vec<usize>,
}

impl Results {
    fn new(groups: Vec<SceneFile>) -> Self {
        let mut positions = Vec::new();
        let mut keys = Vec::new();
        for (file, group) in groups.iter().enumerate() {
            for (index, scene) in group.scenes.iter().enumerate() {
                positions.push((file, index));
                keys.push(format!("{} {} {}", scene_name(scene), playback_timestamp(scene.at_ms, true), group.file.path));
            }
        }
        let keys = PathIndex::new(keys.iter().map(String::as_str));
        let matches = (0..positions.len()).collect();
        Self { groups, positions, keys, matches }
    }

    fn search(&mut self, query: &str) {
        self.matches.clear();
        self.matches.extend(self.keys.search(query, 0..self.positions.len()));
    }

    fn get(&self, row: usize) -> (&FileRow, &Scene) {
        let (file, scene) = self.positions[self.matches[row]];
        (&self.groups[file].file, &self.groups[file].scenes[scene])
    }
}

pub(super) struct Choice {
    file: usize,
    scene: Scene,
    choose_files: bool,
}

pub(super) struct Browser {
    pub(super) transfer: Arc<ManagedTorrent>,
    pub(super) title: String,
    revisions: Option<(u64, u64)>,
    pending: Option<mpsc::Receiver<Result<Results, String>>>,
    results: Option<Results>,
    error: Option<String>,
    query: String,
    composing: bool,
    reveal: Option<usize>,
    focus_search: bool,
}

impl Browser {
    fn new(transfer: Arc<ManagedTorrent>, title: String) -> Self {
        Self { transfer, title, revisions: None, pending: None, results: None, error: None,
            query: String::new(), composing: false, reveal: None, focus_search: true }
    }

    pub(super) fn window_height(&self) -> f32 {
        172. + self.results.as_ref().map_or(3, |r| r.matches.len().clamp(1, 7)) as f32 * (ROW + 3.)
    }

    fn is_current(&self, engine: &Engine) -> bool {
        engine.handle(self.transfer.id()).is_ok_and(|current| Arc::ptr_eq(&self.transfer, &current))
    }

    fn refresh(&mut self, ui: &Ui, d: &Arc<Desktop>) {
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(Ok(mut results)) => {
                    results.search(&self.query);
                    self.results = Some(results);
                    self.pending = None;
                    self.reveal = None;
                }
                Ok(Err(error)) => { self.error = Some(error); self.pending = None; }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some(tr("No se pudieron leer las escenas guardadas de esta transferencia.").into());
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        let revisions = (d.engine.scenes_revision(), d.engine.selection_revision());
        if self.revisions == Some(revisions) { return; }
        self.revisions = Some(revisions);
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let worker = d.clone();
        let transfer = self.transfer.clone();
        let ctx = ui.ctx().clone();
        let viewport = ctx.viewport_id();
        d.runtime.spawn(async move {
            let result = worker.engine.transfer_scenes(transfer).await.map(Results::new).map_err(crate::message);
            if tx.send(result).is_ok() {
                ctx.request_repaint_of(viewport);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        });
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, d: &Arc<Desktop>, height: f32, opening: bool) -> Option<Choice> {
        let top = ui.next_widget_position().y;
        ui.add(egui::Label::new(RichText::new(&self.title).strong()).truncate()).on_hover_text(&self.title);
        if !self.is_current(&d.engine) {
            ui.label(tr("La transferencia ya no está en la biblioteca."));
            return None;
        }
        self.refresh(ui, d);
        if let Some(error) = &self.error {
            ui.label(error);
            if ui.button(tr("Reintentar")).clicked() {
                self.revisions = None;
                ui.ctx().request_repaint();
            }
            return None;
        }
        let Some(results) = &mut self.results else { ui.spinner(); return None };
        if results.positions.is_empty() {
            ui.weak(tr("Aún no has guardado escenas en esta transferencia."));
            return None;
        }
        let id = ui.make_persistent_id("buscar-escena-en-transferencia");
        let down = down_from_search(ui, id, &mut self.composing);
        let field = search_field(ui, id, &mut self.query, ui.available_width(), tr("Buscar escena o archivo"));
        if std::mem::take(&mut self.focus_search) || opening { field.request_focus(); }
        let changed = field.changed();
        if changed { results.search(&self.query); self.reveal = None; }
        if results.matches.is_empty() { ui.weak(tr("Ninguna escena coincide.")); return None; }
        let step = ROW + ui.spacing().item_spacing.y;
        let remaining = (height - (ui.next_widget_position().y - top)).max(1.);
        let content = results.matches.len().min(9) as f32 * step - ui.spacing().item_spacing.y;
        let list_height = content.min(remaining);
        let focus = if down { Some(0) } else { self.reveal.take() }
            .filter(|r| *r < results.matches.len());
        // An auto-sized modal starts with the height of its loading indicator.
        // Reserve the matched rows explicitly; its previous height must not cap the result list.
        let mut scroll = ScrollArea::vertical().id_salt("lista-escenas").max_height(list_height)
            .min_scrolled_height(list_height).auto_shrink([false, true]);
        if let Some(focus) = focus { scroll = scroll.vertical_scroll_offset((focus as f32 * step - list_height / 2.).max(0.)); }
        else if changed { scroll = scroll.vertical_scroll_offset(0.); }
        let mut choice = None;
        scroll.show_rows(ui, ROW, results.matches.len(), |ui, range| {
            for row in range {
                let (file, scene) = results.get(row);
                // Excluded members can finish via shared pieces or lose verification
                // while this detached window is open, without a selection edit.
                let choose_files = !file.wanted && self.transfer.with_file_verified_bytes(|bytes|
                    bytes.get(file.index) == Some(&file.bytes)) != Some(true);
                let button = scene_row(ui, file, scene, choose_files);
                if focus == Some(row) { button.request_focus(); }
                if button.has_focus() {
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                        self.reveal = Some((row + 1).min(results.matches.len() - 1));
                        ui.ctx().request_repaint();
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                        if row == 0 { field.request_focus(); } else { self.reveal = Some(row - 1); }
                        ui.ctx().request_repaint();
                    }
                }
                if button.clicked() {
                    choice = Some(Choice { file: file.index, scene: scene.clone(), choose_files });
                }
            }
        });
        choice
    }
}

pub(super) fn scene_name(scene: &Scene) -> &str {
    if scene.name.is_empty() { tr("Escena sin nombre") } else { &scene.name }
}

fn scene_row(ui: &mut Ui, file: &FileRow, scene: &Scene, choose: bool) -> egui::Response {
    let colors = Palette::of(ui);
    let name = scene_name(scene);
    let time = playback_timestamp(scene.at_ms, true);
    let action = if choose { "Elegir archivos para {0} en {1}, {2}" } else { "Abrir {0} en {1}, {2}" };
    let label = tf(action, &[&name, &file.path, &time]);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let response = ui.interact(rect, ui.make_persistent_id((file.index, scene.at_ms)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label));
    if response.hovered() || response.has_focus() {
        let v = ui.style().interact(&response);
        ui.painter().rect_filled(rect, 3., v.weak_bg_fill);
        if response.has_focus() { ui.painter().rect_stroke(rect, 3., v.bg_stroke, egui::StrokeKind::Inside); }
    }
    let right = rect.right() - 6.;
    let bounds = ui.painter().text(pos2(right, rect.top() + 11.), Align2::RIGHT_CENTER,
        &time, FontId::monospace(12.), colors.ink);
    cell(ui, Rect::from_min_max(rect.min, pos2(bounds.left(), rect.top() + 23.)), name, colors.ink, 14., false);
    let mut path = Rect::from_min_max(pos2(rect.left(), rect.top() + 21.), rect.max);
    let hint = if choose {
        let action = tr("Elegir archivos…");
        let link = ui.painter().text(pos2(right, path.center().y), Align2::RIGHT_CENTER,
            action, FontId::proportional(12.), colors.oxide);
        path.max.x = link.left();
        tr("Incluye este archivo en la descarga para reproducirlo.")
    } else { &file.path };
    cell(ui, path, &file.path, colors.secondary, 12., false);
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(hint));
    response.on_hover_text(if choose { format!("{}\n{hint}", file.path) } else { file.path.clone() })
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) struct Opened {
    transfer: Arc<ManagedTorrent>,
    destination: Destination,
}

enum Destination { Playback(Queue), Files(Selection) }

pub(super) fn scene_queue(
    transfer: &Arc<ManagedTorrent>, files: &[FileRow], index: usize, at_ms: i64,
) -> anyhow::Result<Queue> {
    check_playback(files, index)?;
    let manifest = manifest::Manifest::new(files.iter().map(|f| f.path.as_str()));
    let mut queue = Queue::for_transfer(transfer, files, manifest.files(manifest::Entry::Folder(0)), Some(index))
        .ok_or_else(|| anyhow::anyhow!("Incluye este archivo en la descarga para reproducirlo."))?;
    queue.start_at_scene(at_ms);
    Ok(queue)
}

impl LibraryUi {
    pub(super) fn open_saved_scenes(&mut self, d: &Desktop) {
        let Some(row) = self.rows.iter().find(|r| Some(r.id) == self.selected) else { return };
        if self.busy || self.transfers.hashes.len() != 1 || self.removing.contains(&row.info_hash) { return; }
        match d.engine.checked_handle(row.id, &row.info_hash) {
            Ok(transfer) => {
                self.error = None;
                self.dialog = Some(Dialog::Scenes(Browser::new(transfer, self.nav.display_name(row).to_owned())));
            }
            Err(error) => self.error = Some(crate::message(error)),
        }
    }

    pub(super) fn activate_scene(&mut self, ctx: &Context, d: &Arc<Desktop>, browser: &Browser, choice: Choice) {
        let transfer = browser.transfer.clone();
        let worker = d.clone();
        self.run(ctx, d, async move {
            let id = transfer.id();
            let hash = transfer.info_hash().as_string();
            let scenes = worker.engine.scenes(id, &hash, choice.file).await.map_err(crate::message)?;
            if !scenes.contains(&choice.scene) { return Err(tr("Esta escena ha cambiado. Vuelve a seleccionarla.").into()); }
            tokio::task::spawn_blocking(move || -> anyhow::Result<Change> {
                anyhow::ensure!(Arc::ptr_eq(&worker.engine.handle(id)?, &transfer), "Esta transferencia ha cambiado.");
                let (files, _) = Engine::file_detail(&transfer)?;
                let destination = if choice.choose_files {
                    let mut selection = Selection::from_files(&files);
                    let file = files.iter().find(|file| file.index == choice.file)
                        .ok_or_else(|| anyhow::anyhow!("El archivo ya no está disponible"))?;
                    anyhow::ensure!(selection.reveal_file(choice.file), "El archivo ya no está disponible");
                    selection.bookmark = Some(Box::new(continue_watching::BookmarkReview::for_scene(
                        TransferTarget::from_handle(&transfer), file, choice.scene,
                    )));
                    Destination::Files(selection)
                } else {
                    Destination::Playback(scene_queue(&transfer, &files, choice.file, choice.scene.at_ms)?)
                };
                Ok(Change::OpenScene(Opened { transfer, destination }))
            }).await.map_err(|e| e.to_string())?.map_err(crate::message)
        });
    }

    pub(super) fn finish_scene(&mut self, d: &Desktop, result: Opened) {
        let handle = result.transfer;
        let Some(Dialog::Scenes(browser)) = &self.dialog else { return };
        if !Arc::ptr_eq(&browser.transfer, &handle) || !browser.is_current(&d.engine) {
            self.error = Some(tr("Esta transferencia ha cambiado.").to_owned());
            return;
        }
        match result.destination {
            Destination::Playback(queue) => { self.dialog = None; self.watch = Some(queue); }
            Destination::Files(selection) => {
                self.dialog = Some(Dialog::Files { target: crate::engine::TransferTarget::from_handle(&handle), selection });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::scenes::Edit, watch::LibraryStart};
    use std::collections::BTreeMap;

    const SERIES: &[u8] = concat!("d4:infod5:filesl",
        "d6:lengthi5e4:pathl8:clip.mkvee",
        "d6:lengthi5e4:pathl8:next.mkvee",
        "e4:name5:Serie12:piece lengthi16384e6:pieces20:01234567890123456789ee").as_bytes();

    async fn finish(library: &mut LibraryUi, ctx: &Context, d: &Arc<Desktop>) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            while library.busy {
                tokio::time::sleep(Duration::from_millis(10)).await;
                library.apply_events(ctx, d);
            }
        }).await?;
        Ok(())
    }

    fn group(index: usize, path: &str, entries: &[(i64, &str)]) -> SceneFile {
        SceneFile {
            file: FileRow { index, path: path.into(), bytes: 500, progress_bytes: Some(0),
                mime: "video/mp4".into(), playable: true, wanted: true, priority: FilePriority::Normal },
            scenes: entries.iter().map(|&(at_ms, name)| Scene { at_ms, name: name.into() }).collect(),
        }
    }

    #[test]
    fn scene_search_identifies_homonyms_unnamed_and_subsecond_marks() {
        let mut results = Results::new(vec![
            group(14, "Costa/Diario.mp4", &[(1_100, "Marea alta"), (1_200, "Marea alta")]),
            group(3, "Puerto/Diario.mp4", &[(49_000, "Maréa alta"), (50_000, "")]),
        ]);
        for (query, expected) in [
            ("marea ALTA", vec![(14, 1_100), (14, 1_200), (3, 49_000)]),
            ("diario puerto marea", vec![(3, 49_000)]),
            (tr("Escena sin nombre"), vec![(3, 50_000)]),
            (playback_timestamp(1_200, true).as_str(), vec![(14, 1_200)]),
            ("zzzzz", vec![]),
        ] {
            results.search(query);
            let actual: Vec<_> = (0..results.matches.len()).map(|pos| {
                let (file, scene) = results.get(pos);
                (file.index, scene.at_ms)
            }).collect();
            assert_eq!(actual, expected, "{query}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loaded_scene_rows_fit_above_the_footer_and_shrink_after_filtering() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (d, mut library) = workspace_tests::four_transfers(temp.path()).await?;
        let torrent = b"d4:infod6:lengthi5e4:name8:Clip.wav12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";
        let id = d.engine.import_prepared(torrent.to_vec(), None, vec![], true, None).await?.id;
        let handle = d.engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let mut browser = Browser::new(handle, "Clip".into());
        browser.revisions = Some((d.engine.scenes_revision(), d.engine.selection_revision()));
        library.dialog = Some(Dialog::Scenes(browser));
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |library: &mut LibraryUi, height: f32| {
            let frame = || egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800., height))), ..Default::default() };
            let _ = ctx.run(frame(), |ctx| library.show_dialog(ctx, &d));
            ctx.run(frame(), |ctx| library.show_dialog(ctx, &d)).platform_output.accesskit_update.unwrap()
        };
        // Render the loading indicator first, so the modal has its old, short height.
        render(&mut library, 620.);
        let update = |library: &mut LibraryUi, count: i64, query: &str| {
            let Some(Dialog::Scenes(browser)) = &mut library.dialog else { panic!("missing browser") };
            let mut files = vec![group(0, "Clip.wav", &[])];
            files[0].scenes = (1..=count).map(|n| Scene { at_ms: n * 1000, name: format!("Clip-{n}") }).collect();
            let mut rows = Results::new(files);
            rows.search(query);
            browser.query = query.into();
            browser.results = Some(rows);
        };
        let measure = |tree: egui::accesskit::TreeUpdate, count: i64| {
            let bounds = |label: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).and_then(|(_, n)| n.bounds());
            let search = bounds(tr("Buscar escena o archivo")).expect("search field");
            let footer = bounds(tr("Cerrar")).expect("footer action");
            let modal = ctx.memory(|m| m.area_rect(egui::Id::new(("dialogo-biblioteca", tr("Escenas guardadas"))))).expect("scene dialog area");
            let bottom_gap = f64::from(modal.bottom()) - footer.y1;
            assert!((-1.0..f64::from(ROW)).contains(&bottom_gap), "footer bottom margin {bottom_gap}, dialog {modal:?}, button {footer:?}");
            let visible = (1..=count).filter(|&n| {
                let label = tf("Abrir {0} en {1}, {2}", &[&format!("Clip-{n}"), &"Clip.wav", &playback_timestamp(n * 1000, true)]);
                bounds(&label).is_some_and(|rect| rect.y0 >= search.y1 && rect.y1 <= footer.y0)
            }).collect::<Vec<_>>();
            (visible, footer.y0 - search.y1, modal.height())
        };
        update(&mut library, 4, "");
        let (all, full_height, full_panel) = measure(render(&mut library, 620.), 4);
        assert_eq!(all, [1, 2, 3, 4]);
        update(&mut library, 4, "Clip-3");
        let (single, single_height, small_panel) = measure(render(&mut library, 620.), 4);
        assert_eq!(single, [3]);
        assert!(full_height - single_height >= f64::from(ROW) * 2.);
        assert!(full_panel - small_panel >= ROW * 2.);
        assert!(single_height < f64::from(ROW) * 2., "one result left {single_height} between search and footer");
        update(&mut library, 40, "");
        let (visible, short_height, _) = measure(render(&mut library, 340.), 40);
        assert!(!visible.is_empty() && visible.len() < 40 && short_height < full_height);
        d.engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn detached_scene_choice_checks_the_mark_and_keeps_its_original_transfer() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (d, mut library) = workspace_tests::four_transfers(temp.path()).await?;
        let torrent = b"d4:infod6:lengthi5e4:name8:Clip.wav12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";
        let id = d.engine.import_prepared(torrent.to_vec(), None, vec![], true, None).await?.id;
        let handle = d.engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let hash = handle.info_hash().as_string();
        let scene = Scene { at_ms: 321, name: "Door".into() };
        d.engine.edit_scene(id, &hash, 0, Edit::Add { at_ms: scene.at_ms, name: scene.name.clone() }).await?;
        let ctx = Context::default();
        let request = |library: &mut LibraryUi| {
            let browser = Browser::new(handle.clone(), "Clip".into());
            library.activate_scene(&ctx, &d, &browser, Choice { file: 0, scene: scene.clone(), choose_files: false });
            library.dialog = Some(Dialog::Scenes(browser));
        };
        library.select(4);
        request(&mut library);
        finish(&mut library, &ctx, &d).await?;
        assert_eq!(library.watch.take().expect("scene playback").start, Some(LibraryStart::Scene(321)));
        assert_eq!(library.selected, Some(4));

        d.engine.edit_scene(id, &hash, 0, Edit::Remove(scene.clone())).await?;
        request(&mut library);
        finish(&mut library, &ctx, &d).await?;
        assert!(library.watch.is_none());
        assert_eq!(library.error.as_deref(), Some(tr("Esta escena ha cambiado. Vuelve a seleccionarla.")));
        d.engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn skipped_scene_opens_only_after_confirmation_at_the_exact_mark() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (d, mut library) = workspace_tests::four_transfers(temp.path()).await?;
        let id = d.engine.import_prepared(SERIES.to_vec(), None, vec![], true, Some(vec![1])).await?.id;
        let handle = d.engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let hash = handle.info_hash().as_string();
        let ctx = Context::default();
        library.select(4);
        for at_ms in [0, 8_000, 8_125] {
            let scene = Scene { at_ms, name: "Faro viejo".into() };
            d.engine.edit_scene(id, &hash, 0, Edit::Add { at_ms, name: scene.name.clone() }).await?;
            let browser = Browser::new(handle.clone(), "Serie".into());
            library.activate_scene(&ctx, &d, &browser, Choice { file: 0, scene: scene.clone(), choose_files: true });
            library.dialog = Some(Dialog::Scenes(browser));
            finish(&mut library, &ctx, &d).await?;
            let Some(Dialog::Files { target, selection }) = library.dialog.take() else { panic!("missing file review") };
            assert_eq!(target.id, id);
            let review = selection.bookmark.expect("the selected scene must travel with the draft");
            assert_eq!(review.scene(), Some(&scene));
            assert_eq!((review.index(), review.path()), (0, "clip.mkv"));
            assert_eq!(review.time_label(), playback_timestamp(at_ms, true));
            assert_eq!(library.selected, Some(4));
            assert!(library.watch.is_none());
            assert!(review.save(&d.engine, &d.state_dir, vec![], vec![], BTreeMap::new(), true).await.is_err());
            assert!(!d.engine.files(id)?[0].wanted);
            let queue = review.save(&d.engine, &d.state_dir, vec![0], vec![], BTreeMap::new(), true).await?
                .expect("playback requested").map_err(anyhow::Error::msg)?;
            assert_eq!(queue.start, Some(LibraryStart::Scene(at_ms)));
            assert!(queue.is_current(&d.engine) && handle.is_paused());
            assert!(d.engine.files(id)?.iter().all(|f| f.wanted));
            d.engine.set_files_wanted(id, &hash, vec![0], false).await?;
        }
        d.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn scene_review_rejects_renames_removals_and_reused_transfer_slots() -> anyhow::Result<()> {
        use continue_watching::{BookmarkGone, BookmarkReview};
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let engine = Engine::new(dir.join("downloads"), dir.join("session"), false).await?;
        let id = engine.import_prepared(SERIES.to_vec(), None, vec![], true, Some(vec![1])).await?.id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let target = TransferTarget::from_handle(&handle);
        let file = &engine.files(id)?[0];
        let scene = Scene { at_ms: 8_000, name: "Faro viejo".into() };
        let add = || Edit::Add { at_ms: scene.at_ms, name: scene.name.clone() };
        engine.edit_scene(id, &target.hash, 0, add()).await?;
        let review = BookmarkReview::for_scene(target.clone(), file, scene.clone());
        let renamed = Scene { name: "Faro".into(), ..scene.clone() };
        let mut after_rename = BookmarkReview::for_scene(target.clone(), file, renamed.clone());
        assert!(!review.same_instance(&after_rename));
        let priority = || BTreeMap::from([(0, FilePriority::High)]);
        for (draft, edit) in [
            (&review, Edit::Rename { expected: scene.clone(), name: renamed.name.clone() }),
            (&after_rename, Edit::Remove(renamed)),
        ] {
            engine.edit_scene(id, &target.hash, 0, edit).await?;
            let Err(error) = draft.save(&engine, dir, vec![0], vec![1], priority(), true).await else {
                panic!("a stale scene must not commit any edit");
            };
            assert!(error.is::<BookmarkGone>());
            let files = engine.files(id)?;
            assert!(!files[0].wanted && files[1].wanted && files[0].priority == FilePriority::Normal);
        }
        after_rename.mark_forgotten();
        assert!(after_rename.save(&engine, dir, vec![0], vec![], priority(), false).await?.is_none());
        assert!(engine.files(id)?[0].wanted && handle.is_paused());
        engine.remove(id).await?;
        assert_eq!(engine.import_prepared(SERIES.to_vec(), None, vec![], true, Some(vec![1])).await?.id, id);
        engine.handle(id)?.wait_until_initialized().await?;
        engine.edit_scene(id, &target.hash, 0, add()).await?;
        for resume in [false, true] {
            assert!(review.save(&engine, dir, vec![0], vec![1], priority(), resume).await.is_err());
        }
        let files = engine.files(id)?;
        assert!(!files[0].wanted && files[1].wanted && files[0].priority == FilePriority::Normal);
        engine.stop().await;
        Ok(())
    }
}
