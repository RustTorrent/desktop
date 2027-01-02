use super::*;
use crate::bandwidth::Bandwidth;
use appearance::*;
use serde::{Deserialize, Serialize};

pub(super) mod creator;
mod destination;
mod bookmark;
mod duplicate;
pub(crate) use destination::compact_path;
pub(super) use destination::{copyable_download_path, folder_button};
#[cfg(test)]
mod import_defaults_tests;
mod line_editor;
mod magnet;
pub(super) mod media_choice;
mod media_folders;
mod playback;
mod relocation;
mod rename;
pub(super) use relocation::MoveReview;
mod selection;
mod settings;
mod settings_footer;
mod sharing;
pub(super) use sharing::ShareDialog;
mod trackers;
mod waiting;
pub(super) mod transfer_limits;
pub(super) use trackers::TrackerEditor;
pub(super) mod space;
pub(super) mod window;
pub(super) use destination::RecentFolders;
pub(super) use media_folders::FolderLabels;
use playback::import_play_button;
pub(super) use selection::Selection;

pub(super) struct Import {
    title: String,
    hash: String,
    metainfo_digest: [u8; 32],
    disk: space::SpaceProbe<crate::engine::import_space::Destination>,
    minimum_height: Option<f32>,
    layout: Arc<crate::imports::DownloadLayout>,
    demand: Arc<crate::imports::StorageDemand>,
    measured_revision: u64,
    bytes: Arc<Vec<u8>>,
    peers: Vec<SocketAddr>,
    selection: Selection,
    playback: playback::PlaybackPicker,
    destination: destination::ImportDestination,
    pub(super) paused: bool,
    // The reviewed value belongs to this draft, even if another import
    // arrives or the editor moves into a separate native window.
    auto_pause: u16,
}
impl Import {
    // Waiting and playing share a slot. A capacity refresh must not move
    // Cancel or resize the action the user is about to press.
    fn footer_layout(ui: &Ui) -> (f32, bool) {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let width = |label| ui.painter().layout_no_wrap(
            tr(label).to_owned(), font.clone(), ui.visuals().text_color(),
        ).size().x;
        let menu = width("Añadir y reproducir…") + 12. + ui.spacing().item_spacing.x;
        let padded = |ink: f32| (ink + 2. * TEXT_BUTTON_INSET).ceil().max(88.);
        let secondary = padded(menu.max(width("Añadir y reproducir")).max(width("Añadir y esperar espacio")));
        let add = padded(width("Añadir").max(width("Añadir en pausa")).max(width("Comprobar y añadir")));
        let check = ui.painter().layout_no_wrap(tr("Añadir en pausa").to_owned(),
            egui::TextStyle::Body.resolve(ui.style()), ui.visuals().text_color()).size().x.ceil()
            + ui.spacing().icon_width + ui.spacing().icon_spacing;
        let needed = padded(width("Cancelar")) + check + secondary + add + 3. * ui.spacing().item_spacing.x;
        (secondary, needed > ui.available_width())
    }

    fn pause_option(&mut self, ui: &mut Ui, space: space::ImportSpace, busy: bool) {
        if !space.offer_paused() {
            ui.add_enabled(!busy, egui::Checkbox::new(&mut self.paused, tr("Añadir en pausa")));
        }
    }

    fn secondary_action(&mut self, ui: &mut Ui, space: space::ImportSpace, width: f32, enabled: bool)
        -> (bool, Option<usize>) {
        let size = vec2(width, CONTROL_HEIGHT);
        if space.offer_paused() {
            let wait = ui.add_enabled(enabled, egui::Button::new(tr("Añadir y esperar espacio")).min_size(size));
            let hint = tr("RustTorrent comprobará el espacio mientras esté abierto y respetará el orden de la cola.");
            ui.ctx().accesskit_node_builder(wait.id, |node| node.set_description(hint));
            return (wait.on_hover_text(hint).clicked(), None);
        }
        if self.selection.wanted_media().len() == 0 { return (false, None); }
        let play = ui.allocate_ui_with_layout(size, Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
            if !enabled { ui.disable(); }
            import_play_button(ui, self)
        });
        (false, play.inner)
    }

    fn selected_indices(&self) -> Option<Vec<usize>> {
        (self.selection.wanted.len() != self.selection.len())
            .then(|| self.selection.wanted.iter().copied().collect())
    }

    #[cfg(test)]
    pub(super) fn prepare(
        bytes: Vec<u8>,
        peers: Vec<SocketAddr>,
        view: ViewPrefs,
        state: &std::path::Path,
    ) -> Result<Self, String> {
        let preview = crate::imports::preview(&bytes)?;
        Ok(Self::from_preview(preview, bytes, peers, view, state))
    }

    fn from_preview(
        preview: crate::imports::ImportPreview,
        bytes: Vec<u8>,
        peers: Vec<SocketAddr>,
        view: ViewPrefs,
        state: &std::path::Path,
    ) -> Self {
        let folder = if view.use_last_folder {
            RecentFolders::load(state).last_available()
        } else {
            None
        };
        let selection = Selection::for_import(preview.files, view.initial_content);
        let demand = Arc::new(preview.layout.demand(&selection.wanted));
        // Window matching runs during repaint. Fingerprint the complete offer on
        // the import worker, including the trackers outside its info dictionary.
        use sha1w::{ISha256, Sha256};
        let mut digest = Sha256::new();
        digest.update(&bytes);
        Self {
            title: preview.title,
            hash: preview.hash,
            metainfo_digest: digest.finish(),
            layout: Arc::new(preview.layout),
            demand,
            measured_revision: selection.wanted_revision(),
            disk: Default::default(),
            minimum_height: None,
            bytes: Arc::new(bytes),
            peers,
            selection,
            playback: Default::default(),
            destination: destination::ImportDestination { last: folder, ..Default::default() },
            paused: view.add_paused,
            auto_pause: view.auto_pause,
        }
    }

    pub(super) fn in_category(mut self, category: Option<String>) -> Self {
        self.destination.category = category;
        self
    }
}

pub(super) struct ImportedDestination {
    hash: String,
    root: PathBuf,
    category: Option<String>,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct UpdatePrefs {
    pub(super) check: bool,
    pub(super) install: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InstallBlock {
    Draft,
    Editor,
    Player,
    Import,
    Operation,
}

impl InstallBlock {
    fn message(self) -> &'static str {
        match self {
            Self::Draft => "Guarda o descarta los cambios de Ajustes antes de instalar.",
            Self::Editor => "Cierra los demás diálogos antes de instalar.",
            Self::Player => "Cierra el reproductor antes de instalar.",
            Self::Import => "Revisa las transferencias pendientes de añadir antes de instalar.",
            Self::Operation => "Espera a que termine la operación en curso antes de instalar.",
        }
    }
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            check: true,
            install: crate::updates::configured(),
        }
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn automatic_install_preserves_the_profiles_explicit_preference() {
        assert_eq!(UpdatePrefs::default().install, crate::updates::configured());
        for saved in [false, true] {
            let json = serde_json::json!({ "install": saved, "check": false });
            let prefs: UpdatePrefs = serde_json::from_value(json).unwrap();
            assert_eq!(prefs.install, saved);
            assert!(!prefs.check);
        }
    }

    #[test]
    fn a_prepared_update_waits_for_initial_load_pending_playback_and_file_operations() {
        let mut library = LibraryUi::new();
        assert!(!library.idle_for_update());
        library.loaded = true;
        assert!(library.idle_for_update());
        library.play_after_selection = Some((std::sync::Weak::new(), None));
        assert!(!library.idle_for_update());
        library.play_after_selection = None;
        library.removing.insert("unfinished removal".into());
        assert!(!library.idle_for_update());
        library.removing.clear();
        assert!(library.idle_for_update());
    }
}

pub(super) enum Dialog {
    Category(super::navigation::CategoryEditor),
    Rename(rename::Editor),
    Magnet {
        draft: magnet::Draft,
        category: Option<String>,
    },
    Import(Import),
    Duplicate(duplicate::Review),
    Files {
        target: crate::engine::TransferTarget,
        selection: Selection,
    },
    Remove(super::removal::RemovalDialog),
    Move(MoveReview),
    Share(ShareDialog),
    Activity(super::activity::Panel),
    FindFiles(Box<super::file_finder::Finder>),
    Create(Box<creator::Creator>),
    Scenes(super::saved_scenes::Browser),
    ChooseMedia(super::media_playback::Review),
    SpeedLimits(transfer_limits::Editor),
    Trackers {
        target: crate::engine::TransferTarget,
        title: String,
        editor: TrackerEditor,
    },
    Settings(Box<settings::Editor>),
}

impl LibraryUi {
    pub(super) fn import_category(&self) -> Option<String> {
        match &self.nav.scope {
            categories::Scope::Category(name) => Some(name.clone()),
            _ => None,
        }
    }

    pub(super) fn record_import_destination(&mut self, d: &Desktop, destination: ImportedDestination) -> bool {
        self.recent_folders
            .get_or_insert_with(|| RecentFolders::load(&d.state_dir))
            .remember(&d.state_dir, &destination.root);
        if let Some(name) = destination.category {
            let keep_scope = matches!(&self.nav.scope, categories::Scope::Category(current) if current == &name);
            if !d.engine.contains_hash(&destination.hash) {
                return false;
            }
            let edit = categories::Edit::AssignImported { hash: destination.hash, name };
            if let Err(error) = self.nav.edit(&d.state_dir, &self.rows, edit) {
                // Address the library even if the editor that submitted this import has closed.
                let message = format!("{}\n{}", tr("La descarga se añadió, pero no se pudo guardar su categoría."), crate::i18n::message(&error.to_string()));
                let _ = self.sender.send((0, Err(message)));
                return false;
            }
            return keep_scope;
        }
        self.nav.scope == categories::Scope::Unassigned
    }

    pub(super) fn pick(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        let category = self.import_category();
        self.run(ctx, d, async move {
            let result = rfd::AsyncFileDialog::new()
                .set_title(tr("Abrir torrent"))
                .add_filter(tr("Archivos BitTorrent"), &["torrent"])
                .pick_files()
                .await;
            Ok(Change::Paths(
                result
                    .unwrap_or_default()
                    .into_iter()
                    .map(|f| f.path().to_owned())
                    .collect(),
                category,
            ))
        });
    }
    pub(super) fn settings(&mut self, d: &Desktop) {
        self.error = None;
        match d.network.allow_incoming() {
            Ok(incoming) => {
                let bandwidth = d.engine.bandwidth_status();
                self.dialog = Some(Dialog::Settings(Box::new(settings::Editor::new(
                    settings::Values {
                        #[cfg(windows)]
                        startup: crate::windows_startup::enabled().ok(),
                        view: self.view.unwrap_or_else(|| ViewPrefs::load(&d.state_dir)),
                        folder: d.engine.default_folder(),
                        playback: crate::watch::ViewingOptions::snapshot(&d.state_dir).0,
                        language: crate::i18n::preference(),
                        limits: bandwidth.settings,
                        queue_limit: d.engine.queue_limit(),
                        incoming,
                        usage: crate::usage::consent(&d.state_dir),
                        updates: self.updates.unwrap_or_default(),
                    },
                    bandwidth,
                ))))
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }
    pub(super) fn new_magnet(&mut self, url: String) {
        self.new_magnet_in(url, self.import_category());
    }
    pub(super) fn new_magnet_in(&mut self, url: String, category: Option<String>) {
        self.dialog = Some(Dialog::Magnet {
            draft: magnet::Draft::new(url),
            category,
        });
        self.error = None;
    }
    pub(super) fn apply_folder(&mut self, path: Option<PathBuf>) {
        let Some(path) = path else {
            return;
        };
        match self.dialog.as_mut() {
            Some(Dialog::Category(super::navigation::CategoryEditor::Name { folder, .. })) => {
                *folder = Some(path);
            }
            Some(Dialog::Import(i)) => i.destination.chosen = Some(path),
            Some(Dialog::Settings(editor)) => editor.draft.folder = path,
            _ => {}
        }
    }
    fn pick_folder(&mut self, ctx: &Context, d: &Arc<Desktop>, initial: PathBuf) {
        self.run(ctx, d, async move {
            Ok(Change::Folder(
                rfd::AsyncFileDialog::new()
                    .set_title(tr("Elegir carpeta de descargas"))
                    .set_directory(initial)
                    .pick_folder()
                    .await
                    .map(|p| p.path().to_owned()),
            ))
        });
    }
    fn stop_lookup(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
            self.next_job = self.next_job.wrapping_add(1).max(1);
            self.job = self.next_job;
            self.busy = false;
        }
    }

    fn cancel_dialog(&mut self) {
        if self.busy && self.cancel.is_none() {
            return;
        }
        self.stop_lookup();
        self.dialog = None;
        self.error = None;
    }
    pub(crate) fn start_update_monitor(&mut self, ctx: &Context, d: &Desktop) {
        #[cfg(windows)]
        let prefs = super::preference_backup::load_updates(&d.state_dir);
        #[cfg(not(windows))]
        let prefs: UpdatePrefs = std::fs::read(d.state_dir.join("native-updates.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        #[cfg(windows)]
        if let Some(version) = crate::update_recovery::previous_attempt(&d.state_dir) {
            self.preparation.restore_attempt(version);
        }
        self.updates = Some(prefs);
        if crate::updates::configured() || crate::updates::catalogue::available() {
            self.update_monitor = Some(update_monitor::Monitor::start(
                prefs.check, d, ctx.clone(), self.notices.clone(), self.sender.clone(),
            ));
        }
    }

    pub(super) fn install_update_when_idle(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        #[cfg(windows)]
        {
            let ready = self.hidden_in_tray && self.automatic_install_ready(d);
            if self.preparation.tray_ready(ready, Instant::now()) {
                self.handoff_update(ctx, d, true);
            }
        }
        #[cfg(not(windows))]
        if self.automatic_install_ready(d) {
            self.handoff_update(ctx, d, false);
        }
    }

    pub(super) fn automatic_install_ready(&self, d: &Desktop) -> bool {
        let prefs = self.updates.unwrap_or_default();
        if !prefs.check || !prefs.install || self.checking_updates.is_some()
            || !self.preparation.automatic_ready(self.update_report.as_ref()) || !self.idle_for_update()
        {
            return false;
        }
        d.engine.idle_for_update()
    }

    // The current Settings draft is outside self.dialog while its controls are drawn.
    // An explicit install can interrupt ordinary transfers, but never another edit.
    pub(super) fn install_block(&self, pending_settings: bool) -> Option<InstallBlock> {
        if pending_settings {
            return Some(InstallBlock::Draft);
        }
        if let Some(reason) = self.dialog_window.install_block {
            return Some(reason);
        }
        if self.detached_file.is_some() || self.watch.is_some() || self.play_after_selection.is_some() {
            return Some(InstallBlock::Player);
        }
        if self.dialog.is_some() || !self.native_editors.is_empty()
            || self.crash_review.as_ref().is_some_and(|review| review.blocks_install())
        {
            return Some(InstallBlock::Editor);
        }
        if self.shell_delivery_pending || !self.queue.is_empty() || !self.magnet_batches.is_empty() {
            return Some(InstallBlock::Import);
        }
        (!self.loaded || self.busy || self.pending_view_save.is_some()
            || self.verification.running() || !self.removing.is_empty()).then_some(InstallBlock::Operation)
    }

    fn idle_for_update(&self) -> bool {
        self.install_block(false).is_none() && !self.guide.active() && self.error.is_none()
            && self.rows.iter().all(|r| r.state == "paused")
    }

    fn update_page(
        &mut self,
        ui: &mut Ui,
        d: &Arc<Desktop>,
        updates: &mut UpdatePrefs,
        pending_settings: bool,
        expanded_release: &mut Option<String>,
        target: Option<&str>,
    ) {
        let ctx = &ui.ctx().clone();
        let language = crate::i18n::active();
        let checking = self.checking_updates == Some(language);
        let available = crate::updates::configured() || crate::updates::catalogue::available();
        if settings::releases::installed(ui, available, checking, self.preparation.downloading(), target)
            && let Some(monitor) = &self.update_monitor
        {
            self.checking_updates = Some(language);
            monitor.check_now();
        }
        if available {
            let before = *updates;
            settings::dependent_switches(
                ui, target,
                ("Buscar actualizaciones al iniciar y cada día", &mut updates.check),
                crate::updates::configured().then_some((
                    "Instalar en segundo plano al dejar RustTorrent en la bandeja", &mut updates.install,
                )),
                "Activa la búsqueda periódica para poder elegir la instalación automática.",
            );
            use settings::releases::TransferAction;
            let pending = pending_settings || *updates != before;
            match settings::releases::transfer(ui, self, updates, pending, target) {
                Some(TransferAction::Proceed) => self.request_update_install(ctx, d, pending),
                Some(TransferAction::Cancel) => self.preparation.cancel_download(),
                Some(TransferAction::Discard) => {
                    self.preparation.discard_package();
                    #[cfg(windows)]
                    self.sync_update_notice();
                }
                None => {}
            }
            let report = self.checking_updates.is_none().then_some(self.update_report.as_ref()).flatten();
            if let Some(url) = settings::releases::status(ui, report, self.catalogue_history.get(language), expanded_release)
                && open::that_detached(url.as_str()).is_err()
            {
                self.error = Some("No se pudo abrir la página de versiones en el navegador.".to_owned());
            }
        }
    }

    fn dialog_controls(
        &mut self,
        ui: &mut Ui,
        dialog: &mut Dialog,
        d: &Arc<Desktop>,
        opening: bool,
        can_cancel: bool,
        submit_import: bool,
        tracker_dock: Option<(bool, &mut bool)>,
    ) -> bool {
        let colors = Palette::of(ui);
        let context = ui.ctx().clone();
        let ctx = &context;
        let mut closed = false;
        let mut ok = false;
        let mut accept = tr("Guardar");
        let mut space = space::ImportSpace::Ready;
        let mut speed_target_live = false;
        let enter = ctx.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
        let mut text_enter = false;
        if let Dialog::Create(editor) = dialog {
            return editor.show(ui, d, opening, can_cancel);
        }
        if let Dialog::FindFiles(finder) = dialog {
            return finder.show(ui, self, d, opening);
        }
        let mut focus_duplicate_view = false;
        let mut play_from_row = None;
        let group_limits = matches!(dialog, Dialog::SpeedLimits(e) if e.grouped());
        if matches!(dialog, Dialog::Move(_) | Dialog::Rename(_) | Dialog::Share(_)) || group_limits {
            ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        }
        let detached = ctx.viewport_id() != egui::ViewportId::ROOT;
        let available = if detached || matches!(dialog, Dialog::Import(_) | Dialog::Files { .. }) {
            ui.available_height()
        } else {
            ctx.screen_rect().height() - 115.
        };
        let tracker_page = matches!(dialog, Dialog::Trackers { .. });
        let read_only = matches!(dialog, Dialog::Activity(_) | Dialog::Scenes(_) | Dialog::ChooseMedia(_));
        let move_file_list = matches!(dialog, Dialog::Move(review) if review.browsing());
        let live_files = matches!(&*dialog, Dialog::Files { target, .. } if target.resolve(&d.engine).is_ok());
        let draft_space = if let Dialog::Files { target, selection } = dialog && live_files {
            selection.space_summary(ui, d, target.id, &target.hash)
        } else { None };
        let gap = ui.spacing().item_spacing.y;
        let count_height = CONTROL_HEIGHT.max(ui.spacing().interact_size.y) + 4. + gap;
        let reserved = draft_space.as_ref().map_or(0., |summary| count_height + summary.height() + 4. + gap);
        let footer_space = if detached && tracker_page { 15. } else { 19. };
        let mut body_height = (available - CONTROL_HEIGHT - footer_space - reserved).max(40.);
        if let Dialog::Duplicate(review) = &*dialog {
            let second_row = if review.footer_layout(ui).1 { CONTROL_HEIGHT + gap } else { 0. };
            body_height = (available - CONTROL_HEIGHT - footer_space - second_row).max(0.);
        }
        let split_bookmark_footer = matches!(&*dialog, Dialog::Files { selection, .. } if selection.bookmark.is_some())
            && bookmark::split_footer(ui);
        if split_bookmark_footer { body_height = (body_height - CONTROL_HEIGHT - gap).max(0.); }
        let split_magnet_footer = matches!(&*dialog, Dialog::Magnet { draft, .. } if draft.split_actions(ui));
        let split_share_footer = matches!(&*dialog, Dialog::Share(share) if share.split_actions(ui));
        if split_magnet_footer || split_share_footer { body_height = (body_height - CONTROL_HEIGHT - gap).max(0.); }
        if matches!(&*dialog, Dialog::Settings(_)) && settings_footer::split(ui) {
            body_height = (body_height - CONTROL_HEIGHT - gap).max(0.);
        }
        let (secondary_width, split_import) = if matches!(&*dialog, Dialog::Import(_)) {
            Import::footer_layout(ui)
        } else { (0., false) };
        if split_import { body_height = (body_height - CONTROL_HEIGHT - gap).max(0.); }
        if tracker_page && !detached { body_height = body_height.min(385.); }
        let body_top = ui.next_widget_position().y;
        let mut focus_file_filter = false;
        let settings_page = matches!(dialog, Dialog::Settings(_));
        let mut body = |ui: &mut Ui| {
            ui.add_enabled_ui(!self.busy, |ui| match &mut *dialog {
                Dialog::Create(_) | Dialog::FindFiles(_) => unreachable!("dedicated controls"),
                Dialog::Activity(panel) => {
                    let height = if detached { body_height } else { body_height.min(356.) };
                    panel.body(ui, &d.engine, height);
                }
                Dialog::ChooseMedia(review) => {
                    let list_height = if detached { body_height } else { body_height.min(review.picker.window_height() - 115.) };
                    if let Some(index) = review.controls(ui, d, list_height, opening) {
                        self.start_media_choice(ctx, d, review, index);
                    }
                }
                Dialog::Scenes(browser) => {
                    if let Some(choice) = browser.controls(ui, d, body_height, opening) {
                        self.activate_scene(ctx, d, browser, choice);
                    }
                }
                Dialog::SpeedLimits(editor) => {
                    speed_target_live = editor.refresh(d, &self.removing);
                    (ok, text_enter) = editor.controls(ui, d.engine.bandwidth_status(),
                        speed_target_live, opening, body_height, self.error.as_deref());
                }
                Dialog::Rename(editor) => {
                    let live = !self.removing.contains(&editor.target.hash) && editor.target.resolve(&d.engine).is_ok();
                    (ok, text_enter) = editor.controls(ui, opening && !self.busy, live);
                }
                Dialog::Share(share) => {
                    ok = !self.removing.contains(&share.target.hash) && share.target.resolve(&d.engine).is_ok();
                    share.controls(ui, ok, opening && !self.busy);
                }
                Dialog::Category(editor) => {
                    (ok, text_enter) = editor.controls(ui, opening && !self.busy);
                    if let super::navigation::CategoryEditor::Name { folder, .. } = editor
                        && super::navigation::category_folder_control(ui, folder)
                    {
                        self.pick_folder(ctx, d, folder.clone().unwrap_or_else(|| d.engine.default_folder()));
                    }
                    accept = match editor {
                        super::navigation::CategoryEditor::Remove(_) => tr("Eliminar categoría"),
                        super::navigation::CategoryEditor::Name { previous: None, .. } => {
                            tr("Crear categoría")
                        }
                        _ => tr("Guardar"),
                    };
                }
                Dialog::Magnet { draft, .. } => {
                    if draft.searching() {
                        ok = draft.can_retry();
                    } else {
                        (ok, text_enter) = draft.form(ui, opening && !self.busy, enter,
                            self.dialog_window.request.is_none(), body_height);
                    }
                }
                Dialog::Duplicate(review) => {
                    ok = !self.removing.contains(&review.transfer.hash)
                        && review.refresh(&d.engine);
                    focus_duplicate_view = review.controls(ui, &self.rows, ok, body_height);
                }
                Dialog::Import(i) => {
                    // The category, destination and disk message can wrap as the editor resizes.
                    // Measure the controls actually drawn below the table, then reflow before paint.
                    let tail_id = ui.make_persistent_id("import-details-height");
                    let previous = ui.data(|data| data.get_temp::<f32>(tail_id));
                    let bottom = ui.next_widget_position().y + body_height - previous.unwrap_or_default();
                    let default = d.engine.default_folder();
                    let reviewed_root = i.destination.root(&self.nav, &default).to_owned();
                    space = i.space(ui, d, &reviewed_root);
                    let can_play = !i.paused && space.can_add() && !space.offer_paused()
                        && i.destination.category_exists(&self.nav);
                    let table_top = ui.next_widget_position().y;
                    let (filter, row_choice, spare_height) = i.selection.show_import_table(
                        ui, self.view.unwrap_or_default().compact, bottom, can_play,
                    );
                    let table_bottom = ui.min_rect().bottom();
                    ui.add_space(4.);
                    i.selection.show_count(ui, filter);
                    ui.add_space(6.);
                    let recent = self
                        .recent_folders
                        .get_or_insert_with(|| RecentFolders::load(&d.state_dir));
                    let browse = destination::controls(ui, &self.nav, &default, &mut i.destination, recent, &i.hash);
                    let root = i.destination.root(&self.nav, &default);
                    let browse_to = browse.then(|| root.to_owned());
                    let category_available = i.destination.category_exists(&self.nav);
                    if !category_available {
                        ui.label(tr("La categoría cambió. Elige otra para continuar."));
                    }
                    if root != reviewed_root || i.selection.wanted_revision() != i.measured_revision {
                        let root = root.to_owned();
                        space = i.space(ui, d, &root);
                    } else if !browse {
                        play_from_row = row_choice;
                    }
                    if let Some(folder) = browse_to {
                        self.pick_folder(ctx, d, folder);
                    }
                    if space.show(ui, i) {
                        i.disk.refresh();
                        ctx.request_repaint();
                    }
                    accept = match space {
                        status if status.offer_paused() => tr("Añadir en pausa"),
                        space::ImportSpace::MayReuse { .. } if !i.paused => {
                            tr("Comprobar y añadir")
                        }
                        _ => tr("Añadir"),
                    };
                    ok = !i.selection.wanted.is_empty() && category_available && space.can_add();
                    let measured = ui.min_rect().bottom() - table_bottom;
                    if detached && ui.is_visible() && !ui.is_sizing_pass() {
                        // The header, destination, free-space message and shared-piece
                        // note can all change height. Reserve their painted height
                        // plus two usable file rows and the actual footer allowance.
                        let chrome = ctx.screen_rect().height() - body_height;
                        let minimum = (chrome + table_bottom - table_top + measured - spare_height + gap).ceil();
                        if i.minimum_height != Some(minimum) {
                            i.minimum_height = Some(minimum);
                            ctx.request_repaint_of(egui::ViewportId::ROOT);
                        }
                    }
                    if previous.is_none_or(|old| (measured - old).abs() > 0.5) {
                        ui.data_mut(|data| data.insert_temp(tail_id, measured));
                        ui.ctx().request_discard("fit the file table above the import details");
                    }
                }
                Dialog::Files { target, selection } => {
                    if let Some(row) = self.rows.iter().find(|row| row.id == target.id && row.info_hash == target.hash)
                        && live_files {
                        let bottom = ui.next_widget_position().y + body_height
                            - if draft_space.is_none() { count_height } else { 0. };
                        if let Some(review) = &selection.bookmark {
                            bookmark::heading(ui, review);
                            ui.add_space(6.);
                        } else if !detached {
                            ui.add(egui::Label::new(RichText::new(self.nav.display_name(row)).color(colors.secondary)).truncate())
                                .on_hover_text(self.nav.review_name(row));
                            ui.add_space(6.);
                        }
                        let revision = selection.wanted_revision();
                        let compact = self.view.unwrap_or_default().compact;
                        focus_file_filter = selection.show_table(ui, compact, bottom);
                        if draft_space.is_none() {
                            ui.add_space(4.);
                            selection.show_count(ui, focus_file_filter);
                        }
                        if draft_space.is_some() && revision != selection.wanted_revision() {
                            ui.ctx().request_discard("update the storage estimate for the edited selection");
                        }
                        ok = !selection.wanted.is_empty();
                    } else {
                        ui.label(tr("La transferencia ya no está en la biblioteca."));
                        ok = false;
                    }
                }
                Dialog::Trackers { editor, .. } => {
                    ok = editor.controls(ui, opening && !self.busy, body_height);
                }
                Dialog::Remove(removal) => {
                    accept = removal.controls(ui, body_height);
                    ok = true;
                }
                Dialog::Move(review) => {
                    accept = tr("Programar traslado");
                    let live = review.target.resolve(&d.engine).is_ok();
                    if let Some(root) = review.controls(ui, d, live, body_height, opening) {
                        let target = review.target.clone();
                        self.run(ctx, d, async move {
                            Ok(Change::MoveDestination { target, folder: MoveReview::pick_root(&root).await })
                        });
                    }
                    ok = live && review.ready().is_some();
                }
                Dialog::Settings(editor) => {
                    editor.nav.set_problem(self.error.as_deref());
                    let pending_settings = editor.draft != editor.saved || !editor.valid_schedule();
                    let settings::Values {
                        #[cfg(windows)]
                        startup,
                        folder,
                        playback,
                        language,
                        view,
                        limits,
                        queue_limit,
                        incoming,
                        usage,
                        updates,
                    } = &mut editor.draft;
                    editor.nav.body(ui, |ui, section, target| match section {
                        settings::Section::Appearance => {
                            settings::appearance_page(ui, &mut view.theme, language, target)
                        }
                        settings::Section::Library => {
                            settings::library::library_page(ui, view, target)
                        }
                        settings::Section::Playback => {
                            settings::playback::page(ui, playback, target)
                        }
                        settings::Section::Downloads => {
                            if settings::downloads(
                                ui,
                                folder,
                                d,
                                &mut view.add_paused,
                                queue_limit,
                                &mut editor.disk,
                                target,
                            ) {
                                self.pick_folder(ctx, d, folder.clone());
                            }
                            settings::library::import_controls(ui, view, target);
                        }
                        settings::Section::Connection => settings::connection(
                            ui,
                            limits,
                            &mut editor.schedule,
                            d.engine.bandwidth_status(),
                            incoming,
                            d.network.incoming_active,
                            target,
                        ),
                        settings::Section::Updates => {
                            self.update_page(ui, d, updates, pending_settings, &mut editor.expanded_release, target)
                        }
                        settings::Section::Diagnostics => {
                            settings::diagnostics::page(ui, &d.state_dir, &mut editor.log_action, usage, target);
                        }
                        #[cfg(windows)]
                        settings::Section::Windows => {
                            if let Err(e) = settings::windows_page(ui, startup, view, target) {
                                self.error = Some(e.to_string());
                            }
                        }
                    });
                    ok = editor.draft != editor.saved && editor.valid_schedule();
                }
            });
            if let Dialog::Magnet { draft, .. } = dialog {
                draft.show_search(ui, self.busy);
            }
            if !settings_page && !group_limits && !matches!(dialog, Dialog::Activity(_)) && let Some(e) = &self.error {
                crate::library_ui::notifications::action_error(ui, e);
            }
        };
        if settings_page || move_file_list || read_only {
            body(ui);
        } else {
            ScrollArea::vertical()
                .id_salt("contenido-dialogo")
                .min_scrolled_height(0.)
                .max_height(body_height)
                .auto_shrink([false, true])
                .show(ui, body);
        }
        if detached {
            let room = (body_top + body_height - ui.next_widget_position().y).max(0.);
            if live_files && draft_space.is_none() && self.error.is_none() && !self.busy
                && let Dialog::Files { selection, .. } = &mut *dialog
            {
                selection.outside_preview(ui, room);
            }
            ui.add_space(room);
        }
        if let Some(summary) = draft_space && let Dialog::Files { selection, .. } = &mut *dialog {
            ui.add_space(4.);
            ui.add_enabled_ui(!self.busy, |ui| selection.show_count(ui, focus_file_filter));
            ui.add_space(4.);
            summary.show(ui);
        }
        ui.add_space(5.);
        ui.separator();
        if read_only {
            return ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
                let close = ui.add_enabled(can_cancel, egui::Button::new(tr("Cerrar")).min_size(vec2(80., CONTROL_HEIGHT)));
                if let Dialog::Activity(panel) = &*dialog {
                    panel.footer(ui);
                }
                close.clicked()
            }).inner;
        }
        if matches!(dialog, Dialog::Share(_)) {
            return self.share_footer(ui, d, dialog, ok, opening, can_cancel);
        }
        if let Dialog::Duplicate(review) = dialog {
            return self.duplicate_footer(ui, d, review, ok, opening || focus_duplicate_view, can_cancel);
        }
        if let Dialog::Magnet { draft, category } = dialog {
            let can_start = ok && !self.busy;
            let shortcut = (submit_import || text_enter) && !egui::Popup::is_any_open(ctx);
            let action = draft.footer(ui, can_start, can_cancel, split_magnet_footer)
                .or_else(|| (can_start && shortcut).then_some(magnet::Action::Start));
            match action {
                Some(magnet::Action::Cancel) => return true,
                Some(magnet::Action::Edit) => {
                    self.stop_lookup();
                    self.error = None;
                    draft.edit_sources();
                    ctx.request_repaint();
                }
                Some(magnet::Action::Start) if draft.multiple() => {
                    if let Some(links) = draft.take_links() {
                        self.magnet_batches.push((links, category.clone()));
                        return true;
                    }
                }
                Some(magnet::Action::Start) => self.lookup_magnet(ctx, d, draft, category.clone()),
                None => {}
            }
            return false;
        }
        if let Dialog::Files { selection, .. } = dialog && let Some(review) = &selection.bookmark {
            let time = review.available().then(|| review.time_label());
            let action = bookmark::footer(ui, &bookmark::subject(review), time.as_deref(), selection.wanted.contains(&review.index()),
                ok && !self.busy, can_cancel, split_bookmark_footer);
            if matches!(action, Some(bookmark::Action::Save | bookmark::Action::Resume)) {
                let resume = action == Some(bookmark::Action::Resume);
                let worker = d.clone();
                let review = review.clone();
                let (include, skip) = selection.changed_files();
                let priorities = selection.changed_priorities();
                self.run(ctx, d, async move {
                    match review.save(&worker.engine, &worker.state_dir, include, skip, priorities, resume)
                        .await {
                        Ok(Some(playback)) => Ok(Change::SavedFilePlayback { review, playback }),
                        Ok(None) => Ok(Change::Close),
                        Err(error) if resume && error.is::<continue_watching::BookmarkGone>() => {
                            Ok(Change::BookmarkGone(review))
                        }
                        Err(error) => Err(crate::message(error)),
                    }
                });
            }
            return action == Some(bookmark::Action::Cancel);
        }
        let mut submit = false;
        let mut play_choice = None;
        let mut wait_for_space = false;
        let mut do_restart = false;
        let cancel_button = |ui: &mut Ui| {
            ui.add_enabled(
                can_cancel,
                egui::Button::new(tr("Cancelar")).min_size(vec2(88., CONTROL_HEIGHT)),
            )
        };
        if let Dialog::Settings(editor) = &mut *dialog {
            use settings_footer::Action;
            let restart = editor.draft.incoming != d.network.incoming_active;
            match settings_footer::show(ui, editor, restart, self.busy, can_cancel) {
                Some(Action::Cancel) => closed = true,
                Some(Action::Review) => editor.focus_bandwidth_schedule(),
                Some(Action::Save) => submit = true,
                Some(Action::Restart) => {
                    submit = true;
                    do_restart = true;
                }
                None => {}
            }
        } else {
            let speed_limits = matches!(&*dialog, Dialog::SpeedLimits(_));
            let detached_trackers = tracker_dock.is_some();
            if split_import && let Dialog::Import(i) = &mut *dialog {
                let size = vec2(ui.available_width(), CONTROL_HEIGHT);
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                    ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
                    ui.set_min_height(CONTROL_HEIGHT);
                    i.pause_option(ui, space, self.busy);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        (wait_for_space, play_choice) = i.secondary_action(ui, space, secondary_width, ok && !self.busy);
                    });
                });
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                if let Dialog::Import(i) = &mut *dialog {
                    ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
                    closed = cancel_button(ui).clicked();
                    if !split_import { i.pause_option(ui, space, self.busy); }
                } else if let Dialog::SpeedLimits(editor) = &mut *dialog {
                    editor.reset_button(ui, !self.busy && speed_target_live);
                } else if let Some((enabled, dock)) = tracker_dock {
                    *dock = crate::library_ui::inspector::glyph_button(ui, Icon::Dock, tr("Acoplar diálogo a la biblioteca"), enabled).clicked();
                } else {
                    let cancel = cancel_button(ui);
                    if opening
                        && !matches!(&*dialog, Dialog::Move(review) if review.browsing())
                        && matches!(
                            &*dialog,
                            Dialog::Remove(_)
                                | Dialog::Move(_)
                                | Dialog::Category(super::navigation::CategoryEditor::Remove(_))
                        )
                    {
                        cancel.request_focus();
                    }
                    closed = cancel.clicked();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled = ok && !self.busy;
                    let confirm = if matches!(&*dialog, Dialog::Remove(_)) {
                        primary_button_with_labels(ui, accept, enabled, &[tr("Quitar"), tr("Eliminar archivos")])
                    } else if matches!(&*dialog, Dialog::Import(_)) {
                        primary_button_with_labels(ui, accept, enabled,
                            &[tr("Añadir"), tr("Añadir en pausa"), tr("Comprobar y añadir")])
                    } else {
                        primary_button(ui, accept, enabled)
                    };
                    if opening && matches!(&*dialog, Dialog::Import(_)) {
                        confirm.request_focus();
                    }
                    submit = confirm.clicked();
                    if let Dialog::Import(i) = &mut *dialog {
                        confirm.on_hover_text("Ctrl+Enter");
                        if !split_import {
                            (wait_for_space, play_choice) = i.secondary_action(ui, space, secondary_width, enabled);
                        }
                        if let Some(index) = play_from_row
                            && !space.offer_paused() && enabled && !i.paused && i.selection.wanted.contains(&index)
                        {
                            play_choice = Some(index);
                        }
                        submit |= wait_for_space || play_choice.is_some();
                    }
                    if speed_limits || detached_trackers {
                        closed |= cancel_button(ui).clicked();
                    }
                });
            });
        }
        if submit_import && ok && !egui::Popup::is_any_open(ctx) {
            submit = true;
        }
        if text_enter && ok {
            submit = true;
        }
        if !self.busy && !closed && submit {
            let worker = d.clone();
            match &mut *dialog {
                Dialog::SpeedLimits(editor) => {
                    if ok && let Some(save) = editor.save() {
                        self.run(ctx, d, async move {
                            save.apply(&worker).await.map_err(crate::message)?;
                            Ok(Change::Close)
                        });
                    }
                }
                Dialog::Create(_) | Dialog::FindFiles(_) | Dialog::Share(_) => unreachable!("dedicated footer"),
                Dialog::Rename(editor) => {
                    if ok {
                        closed = self.save_library_name(d, editor);
                    }
                }
                Dialog::Activity(_) | Dialog::Scenes(_) | Dialog::ChooseMedia(_) => unreachable!("read-only footer"),
                Dialog::Duplicate(_) => unreachable!("duplicate imports have their own actions"),
                Dialog::Category(editor) => {
                    self.category_action(super::navigation::NavAction::Assign(editor.edit()), d);
                    closed = self.error.is_none();
                }
                Dialog::Magnet { .. } => unreachable!("magnet imports have their own footer"),
                Dialog::Import(i) => {
                    let (bytes, peers, paused) = (
                        Arc::clone(&i.bytes),
                        i.peers.clone(),
                        i.paused || space.offer_paused(),
                    );
                    let destination = ImportedDestination {
                        hash: i.hash.clone(),
                        root: i.destination.root(&self.nav, &d.engine.default_folder()).to_owned(),
                        category: i.destination.category.clone(),
                    };
                    let auto_pause = i.auto_pause;
                    let indices = i.selected_indices();
                    let priorities = i.selection.priorities.clone();
                    let approval = crate::engine::import_space::ImportApproval {
                        layout: i.layout.clone(), demand: i.demand.clone(),
                        allow_reuse: matches!(space, space::ImportSpace::MayReuse { .. }),
                        paused_for_space: space.offer_paused(),
                    };
                    self.run(ctx, d, async move {
                        let attempt = worker
                            .engine
                            .import_with_share_target(
                                (*bytes).clone(), Some(destination.root.clone()), peers, paused,
                                indices, priorities, Some(approval), auto_pause,
                            )
                            .await
                            .map_err(crate::message)?;
                        let torrent = match attempt {
                            crate::engine::ImportAttempt::Added(torrent) => torrent,
                            crate::engine::ImportAttempt::ReviewSpace(measurement) => {
                                return Ok(Change::ImportSpace(destination.root.join(&destination.hash), measurement));
                            }
                        };
                        if !torrent.created {
                            let existing = worker.engine.duplicate_torrent(&bytes)
                                .map_err(crate::message)?
                                .ok_or_else(|| tr("La transferencia ya no está en la biblioteca.").to_owned())?;
                            return Ok(Change::Present(Dialog::duplicate(existing)));
                        }
                        let space_wait_error = if wait_for_space {
                            worker.wait_for_resume_space(torrent.id, &destination.hash).await.err().map(crate::message)
                        } else {
                            None
                        };
                        Ok(Change::Imported {
                            torrent,
                            play: play_choice,
                            destination: Some(destination),
                            space_wait_error,
                        })
                    });
                }
                Dialog::Trackers { target, editor, .. } => {
                    let Some((old, lines)) = editor.save() else { return false };
                    let target = target.clone();
                    self.run(ctx, d, async move {
                        worker
                            .engine
                            .set_tracker_list_confirmed(&target, old, lines)
                            .await
                            .map_err(crate::message)?;
                        Ok(Change::Close)
                    });
                }
                Dialog::Files { target, selection } => {
                    let target = target.clone();
                    let (include, skip) = selection.changed_files();
                    let priorities = selection.changed_priorities();
                    self.run(ctx, d, async move {
                        worker
                            .engine
                            .edit_target_file_choices(&target, include, skip, priorities)
                            .await
                            .map_err(crate::message)?;
                        Ok(Change::Close)
                    });
                }
                Dialog::Remove(removal) => {
                    closed = self.start_removal(ctx, d, removal);
                }
                Dialog::Move(review) => {
                    let Some((preview, allow_tight_space)) = review.ready() else { return false };
                    let (target, preview) = (review.target.clone(), preview.clone());
                    self.run(ctx, d, async move {
                        let result = worker.engine.confirm_move(&target, preview, allow_tight_space)
                            .await.map_err(crate::message);
                        Ok(Change::MoveScheduled { target, result })
                    });
                }
                Dialog::Settings(editor) => {
                    let saved = editor.saved.clone();
                    let draft = editor.draft.clone();
                    let current_view = self.view.unwrap_or_default();
                    let writes_view = saved.view != draft.view;
                    let usage = self.usage.clone();
                    self.run(ctx, d, async move {
                        settings::save::apply(&worker, &saved, &draft, current_view).await?;
                        if draft.usage != saved.usage && let Some(usage) = usage {
                            usage.send_replace(draft.usage);
                        }
                        if do_restart {
                            worker
                                .restart
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                            Ok(Change::Installed)
                        } else {
                            Ok(Change::Preferences(draft.updates))
                        }
                    });
                    if writes_view {
                        self.pending_view_save = Some(self.job);
                    }
                }
            }
        }
        closed
    }
}
