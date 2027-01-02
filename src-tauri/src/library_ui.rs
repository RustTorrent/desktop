mod activity;
mod crash_review;
mod appearance;
pub(crate) use appearance::{ListFocus, down_from_search, file_search_hint, list_key_target, search_field, select_search_text};
mod bandwidth;
#[cfg(windows)]
pub(crate) use bandwidth::byte_limit_label;
mod categories;
mod continue_watching;
mod dialogs;
mod file_priority;
mod file_finder;
mod inspector;
mod manifest;
mod media_playback;
mod metainfo_recovery;
pub(crate) use manifest::natural_cmp;
mod navigation;
mod notifications;
#[cfg(windows)]
mod preference_backup;
mod queue;
mod removal;
mod saved_scenes;
mod transfer_columns;
mod transfer_menu;
mod transfer_order;
mod transfer_search;
mod transfer_selection;
mod transfer_viewport;
mod update_monitor;
mod update_preparation;
mod verification;
mod view;
#[cfg(test)]
mod workspace_tests;

use crate::i18n::{tf, tr};
#[cfg(windows)]
use crate::windows_tray::TrayDestination;
use crate::{
    Desktop,
    engine::{FilePriority, FileRow, QueueMove, TorrentRow, TransferAction, TransferTarget},
    folders::FolderStatus,
    imports::PreviewFile,
    space_wait::WaitKey,
    swarm::Swarm,
    trackers::TrackerList,
};
use appearance::*;
pub(crate) use appearance::{bytes, primary_button};
pub(crate) use dialogs::compact_path;
use dialogs::{Dialog, Selection, UpdatePrefs};
use eframe::egui::{
    self, Align, Align2, Color32, Context, FontId, Frame, Key, Layout, Rect, RichText, ScrollArea,
    Sense, Stroke, Ui, pos2, vec2,
};
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    future::Future,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use transfer_order::{Sort, TransferOrder};
use transfer_selection::{Gesture, TransferSelection};
use view::ViewPrefs;

pub(crate) fn startup_theme(ctx: &Context, state_dir: &std::path::Path) { ViewPrefs::load(state_dir).theme.apply(ctx); }
#[cfg(windows)]
pub(crate) fn initialize_windows_view(state_dir: &std::path::Path) -> anyhow::Result<()> {
    // Called by the lock holder before diagnostics or the engine writes profile data.
    if preference_backup::recover(state_dir) {
        crate::i18n::init(state_dir);
    }
    if fresh_windows_profile(state_dir)? {
        if crate::windows_startup::enabled().unwrap_or(false) {
            ViewPrefs { close_to_tray: true, ..Default::default() }.save(state_dir)?;
        }
        crate::usage::initialize_new_profile(state_dir);
    }
    Ok(())
}

#[cfg(windows)]
fn fresh_windows_profile(state_dir: &std::path::Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(state_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        // Another Explorer activation can publish its request as soon as the
        // first process owns session.lock, before it initializes this view.
        if name == "session.lock" || (name == "open-requests" && entry.file_type()?.is_dir()) {
            continue;
        }
        return Ok(false);
    }
    Ok(true)
}

#[cfg(all(test, windows))]
#[test]
fn first_run_tray_defaults_allow_shell_requests_that_arrived_before_the_window() -> std::io::Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    std::fs::write(dir.join("session.lock"), b"")?;
    let inbox = dir.join("open-requests");
    std::fs::write(&inbox, b"occupied")?;
    assert!(!fresh_windows_profile(dir)?);
    std::fs::remove_file(&inbox)?;
    std::fs::create_dir(&inbox)?;
    std::fs::write(inbox.join("first.json"), b"[]")?;
    assert!(fresh_windows_profile(dir)?);
    for previous in ["usage-consent.json", "usage-last-quarter.json", "debug.log"] {
        let path = dir.join(previous);
        std::fs::write(&path, b"null")?;
        assert!(!fresh_windows_profile(dir)?);
        std::fs::remove_file(path)?;
    }
    std::fs::write(dir.join("view.json"), b"{}")?;
    assert!(!fresh_windows_profile(dir)?);
    Ok(())
}
pub(crate) fn format_bytes(n:u64) -> String { appearance::bytes(n) }

fn shared_space_message(active: u64, missing: u64) -> String {
    tf("Otras descargas necesitan {0}. Faltan {1} para completar todas.", &[&bytes(active), &bytes(missing)])
}

fn focus_search_if_requested(ui: &Ui, find: &mut bool, id: egui::Id, text: &str) {
    if std::mem::take(find) {
        ui.memory_mut(|m| m.request_focus(id));
        select_search_text(ui.ctx(), id, text);
    }
}

pub(crate) fn format_remaining(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h", seconds / 3600),
    }
}

enum Change {
    LocateDownload { target: crate::engine::TransferTarget, folder: PathBuf },
    Snapshot {
        epoch: u64,
        rows: Vec<TorrentRow>,
        missing: Vec<crate::engine::MissingMetainfo>,
        bookmarks: continue_watching::Markers,
        recent_media: Vec<continue_watching::Media>,
        selected: Option<usize>,
        tab: Tab,
        detail: Result<Option<Detail>, String>,
    },
    Refresh,
    RecoveryCopy(verification::ChosenCopy),
    Verified { id: usize, request: u64, result: Result<crate::engine::RecheckResult, String> },
    FilesUpdated { target: crate::engine::TransferTarget, files: Vec<FileRow>, focus: Option<egui::Id> },
    MoveDestination { target: crate::engine::TransferTarget, folder: Option<PathBuf> },
    MoveScheduled { target: crate::engine::TransferTarget, result: Result<(), String> },
    PlaySaved(crate::watch::Queue),
    BookmarkGone(Box<continue_watching::BookmarkReview>),
    SavedFilePlayback {
        review: Box<continue_watching::BookmarkReview>,
        playback: Result<crate::watch::Queue, String>,
    },
    PlayChoice { transfer: Arc<librqbit::ManagedTorrent>, index: usize, queue: crate::watch::Queue },
    OpenScene(saved_scenes::Opened),
    ForgotPosition(String, usize),
    Close,
    MagnetUnavailable(crate::engine::MagnetLookupFailure),
    RemovalFinished { targets: Vec<crate::engine::TransferTarget>, result: crate::removal::GroupRemovalResult },
    Paths(Vec<PathBuf>, Option<String>),
    ImportSpace(PathBuf, crate::engine::import_space::Destination),
    ResumeBlocked {
        target: TransferTarget,
        folder: PathBuf,
        status: crate::engine::resume_space::ResumeSpace,
    },
    Imported {
        torrent: crate::engine::ImportResult,
        play: Option<usize>,
        destination: Option<dialogs::ImportedDestination>,
        space_wait_error: Option<String>,
    },
    Present(Dialog),
    RevealDuplicate(crate::engine::DuplicateImport, Tab),
    Folder(Option<PathBuf>),
    Updated(crate::updates::Check),
    #[cfg(windows)]
    InstallValidated(Arc<()>, crate::updates::Validation),
    CheckingUpdates(crate::i18n::Preference),
    CatalogueHistory(crate::updates::catalogue::History),
    DownloadedUpdate(Option<anyhow::Result<crate::updates::Package>>),
    #[cfg(windows)]
    InstallDeferred(crate::updates::Package, String),
    Preferences(UpdatePrefs),
    Installed,
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn tray_destinations_reveal_the_library_during_embedded_playback() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(profile.path()).await?;
        let ctx = Context::default();
        for requested in [None, Some(TrayDestination::Notifications), Some(TrayDestination::Limits)] {
            library.last_read = Some(Instant::now());
            library.tray_destination = requested;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                assert_eq!(library.poll_playback_progress(ctx, &desktop), requested.is_some());
                // Only the visible library can consume the request.
                assert_eq!(library.tray_destination, requested);
            });
        }
        desktop.engine.stop().await;
        Ok(())
    }

    fn frame(ctx: &Context, order: [usize; 2], key: Option<Key>) -> Vec<(usize, RowAction)> {
        let mut input = egui::RawInput::default();
        if let Some(key) = key {
            input.events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut actions = Vec::new();
        let _ = ctx.run(input, |ctx| {
            filter_activation_repeats(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut String::new()).id(egui::Id::new("buscar")));
                for id in order {
                    let (_, rect) = ui.allocate_space(vec2(180., 27.));
                    let response = ui.interact(rect, egui::Id::new(("fila", id)), Sense::click());
                    if let Some(action) = row_action(&response, None) {
                        actions.push((id, action));
                    }
                }
            });
        });
        actions
    }

    #[test]
    fn keyboard_acts_on_focused_torrent_once_after_reordering_and_leaves_search_alone() {
        let ctx = Context::default();
        frame(&ctx, [7, 12], None);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new(("fila", 12usize))));
        for (key, expected) in [
            (Key::F2, RowAction::Rename),
            (Key::Enter, RowAction::Play),
            (Key::Space, RowAction::Toggle),
            (Key::Delete, RowAction::Remove),
        ] {
            assert_eq!(frame(&ctx, [12, 7], Some(key)), vec![(12, expected)]);
            if matches!(key, Key::Space | Key::Enter) {
                assert!(frame(&ctx, [12, 7], Some(key)).is_empty(), "{key:?} is still down");
            }
        }
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("buscar")));
        assert!(frame(&ctx, [7, 12], Some(Key::F2)).is_empty());
        assert!(frame(&ctx, [7, 12], Some(Key::Delete)).is_empty());
        assert!(frame(&ctx, [7, 12], Some(Key::Space)).is_empty());
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Filter {
    All,
    Active,
    Queued,
    Paused,
    Done,
    Failed,
    Space,
}
impl Filter {
    fn matches(self, r: &TorrentRow) -> bool {
        let state = r.transfer_state();
        match self {
            Self::All => true,
            Self::Active => matches!(state, "downloading" | "checking"),
            Self::Queued => state == "queued",
            Self::Paused => state == "paused",
            Self::Done => state == "complete",
            Self::Failed => r.error.is_some() || state == "error",
            Self::Space => r.needs_space_review
                || r.issue_kind().is_some_and(|kind| kind.is_space_limit()),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tab {
    Files,
    Peers,
    PeersAt { file: usize, offset: u64 },
    Trackers,
    Pieces(Option<usize>),
}
#[derive(Debug, PartialEq)]
enum RowAction {
    Select,
    Rename,
    Play,
    Scenes,
    Toggle,
    CancelWait(WaitKey),
    Verify,
    RecoverFromFolder,
    Share,
    SpeedLimits,
    Inspect(Tab),
    Advanced(transfer_menu::Command),
    Queue(queue::Command),
    Remove,
}

fn transfer_control(state: &str) -> (Icon, &'static str) {
    match TransferAction::for_state(state) {
        TransferAction::Retry => (Icon::Retry, tr("Reintentar")),
        TransferAction::Resume => (Icon::Resume, tr("Reanudar")),
        TransferAction::Pause => (Icon::Pause, tr("Pausar")),
    }
}

// A held Space must not resume a cancelled wait. A held Enter after
// revealing a search result must not start playback in the library.
fn filter_activation_repeats(ctx: &Context) {
    // egui synthesizes a click on a focused widget before the table sees
    // the shortcut. Keep Text events intact for fields such as search.
    ctx.input_mut(|i| i.events.retain(|event| !matches!(event,
        egui::Event::Key { key: Key::Space | Key::Enter, pressed: true, repeat: true, .. }
    )));
}

fn primary_control(state: &str, wait: Option<WaitKey>) -> (Icon, &'static str) {
    if wait.is_some() {
        (Icon::Close, tr("Cancelar espera"))
    } else {
        transfer_control(state)
    }
}

fn can_download_now(row: &TorrentRow) -> bool {
    row.transfer_state() == "queued" && !row.needs_space_review
}

fn progress_fraction(done: u64, total: u64) -> f64 {
    if total == 0 { 0. } else { done as f64 / total as f64 }
}

fn table_state_labels<'a>(
    checks: &'a verification::Checks,
    space: &crate::space_wait::SpaceWaits,
) -> impl Fn(&TorrentRow) -> &'static str + use<'a> {
    let waits = space.snapshot();
    let resume_waits = space.resume_snapshot();
    move |row| {
        if space_wait_target(&waits, row).is_some()
            || (row.needs_space_review && (row.state == "queued" || resume_waits.get(&row.id) == Some(&row.info_hash)))
        {
            tr("Esperando espacio")
        } else {
            checks.suspended_label(row).unwrap_or_else(|| status(row))
        }
    }
}

fn space_wait_target(waits: &std::collections::BTreeMap<usize, (String, u64)>, row: &TorrentRow) -> Option<u64> {
    let (hash, bytes) = waits.get(&row.id)?;
    (row.state == "error" && *hash == row.info_hash).then_some(*bytes)
}

fn row_action(response: &egui::Response, place: Option<queue::Moves>) -> Option<RowAction> {
    if !response.enabled() {
        return None;
    }
    if response.has_focus() && !egui::Popup::is_any_open(&response.ctx) {
        let shortcut = response.ctx.input_mut(|input| {
            if let Some(direction) = place.and_then(|place| place.shortcut(input)) {
                return Some(RowAction::Queue(queue::Command::Reorder(direction)));
            }
            if input.events.iter().any(|e| matches!(e, egui::Event::Key {
                key: Key::R, pressed: true, repeat: false, ..
            })) && input.consume_key(egui::Modifiers::COMMAND, Key::R) {
                return Some(RowAction::Verify);
            }
            if input.events.iter().any(|e| matches!(e, egui::Event::Key {
                key: Key::S, pressed: true, repeat: false, ..
            })) && input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::S) {
                return Some(RowAction::Share);
            }
            // Open the destination only from the focused row. A held
            // confirmation in an editor must not launch the file manager.
            if input.events.iter().any(|e| matches!(e, egui::Event::Key {
                key: Key::Enter, pressed: true, repeat: false, modifiers, ..
            } if modifiers.matches_exact(egui::Modifiers::COMMAND)))
                && input.consume_key(egui::Modifiers::COMMAND, Key::Enter)
            {
                return Some(RowAction::Advanced(transfer_menu::Command::Folder));
            }
            for (key, action) in [
                (Key::F2, RowAction::Rename),
                (Key::Enter, RowAction::Play),
                (Key::Space, RowAction::Toggle),
                (Key::Delete, RowAction::Remove),
            ] {
                if input.consume_key(egui::Modifiers::NONE, key) {
                    return Some(action);
                }
            }
            None
        });
        if shortcut.is_some() {
            return shortcut;
        }
    }
    if response.double_clicked() {
        Some(RowAction::Play)
    } else if response.clicked() || response.gained_focus() {
        Some(RowAction::Select)
    } else {
        None
    }
}
struct Detail {
    id: usize,
    loaded_tab: Tab,
    hash: String,
    source: std::sync::Weak<librqbit::ManagedTorrent>,
    files: Vec<FileRow>,
    failed_file_index: Option<usize>,
    folder: FolderStatus,
    trackers: TrackerList,
    swarm: Option<Swarm>,
    pieces: Option<crate::engine::pieces::PieceMap>,
}
impl Detail {
    fn transfer_target(&self) -> crate::engine::TransferTarget {
        crate::engine::TransferTarget { id: self.id, hash: self.hash.clone(), source: self.source.clone() }
    }
}
fn check_playback(files: &[FileRow], index: usize) -> anyhow::Result<()> {
    files.iter()
        .find(|f| f.index == index)
        .filter(|f| f.available_for_playback())
        .ok_or_else(|| anyhow::anyhow!("Incluye este archivo en la descarga para reproducirlo."))?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CopyNotice {
    Magnets(usize),
    RelativePaths(usize),
    Names(usize),
    Hashes(usize),
    Location,
}

impl CopyNotice {
    fn timed(self, ctx: &Context) -> (Self, Instant) {
        let delay = Duration::from_secs(3);
        ctx.request_repaint_after(delay);
        (self, Instant::now() + delay)
    }

    fn label(self) -> String {
        match self {
            Self::Magnets(1) => tr("Enlace magnet copiado").to_owned(),
            Self::Magnets(n) => tf("{0} enlaces magnet copiados", &[&n]),
            Self::RelativePaths(1) => tr("Ruta relativa copiada").to_owned(),
            Self::RelativePaths(n) => tf("{0} rutas relativas copiadas", &[&n]),
            Self::Names(1) => tr("Nombre copiado").to_owned(),
            Self::Names(n) => tf("{0} nombres copiados", &[&n]),
            Self::Hashes(1) => tr("Info hash copiado").to_owned(),
            Self::Hashes(n) => tf("{0} hashes copiados", &[&n]),
            Self::Location => tr("Ubicación copiada").to_owned(),
        }
    }
}

pub(crate) struct LibraryUi {
    crash_review: Option<crash_review::Review>,
    check_previous_crash: bool,
    pub(crate) notices: Arc<std::sync::Mutex<crate::notices::Notices>>,
    pub(crate) usage: Option<tokio::sync::watch::Sender<bool>>,
    #[cfg(windows)]
    pub(crate) exit_requested: bool,
    guide: crate::guide::Guide,
    #[cfg(windows)]
    pub(crate) taskbar_progress: crate::windows_taskbar::Progress,
    rows: Vec<TorrentRow>,
    verification: verification::Checks,
    bookmarks: continue_watching::Markers,
    removing: BTreeSet<String>,
    removal_confirmations: Vec<std::sync::Weak<removal::Confirmation>>,
    recent_media: Vec<continue_watching::Media>,
    continue_picker: continue_watching::ContinueMenu,
    detail: Option<Detail>,
    transfer_health: crate::engine::health::HealthHistory,
    explorer: inspector::Explorer,
    recovery_view: inspector::RecoveryView,
    recovery_disk: dialogs::space::SpaceProbe<(u64, u64)>,
    resume_disk: dialogs::space::SpaceProbe<crate::engine::resume_space::ResumeSpace>,
    network_detail: inspector::NetworkDetail,
    selected: Option<usize>,
    transfers: TransferSelection,
    open_menu: Option<transfer_menu::OpenMenu>,
    order_menu: Option<queue::OrderMenu>,
    download_now: queue::PromotionButton,
    copy_notice: Option<(CopyNotice, Instant)>,
    notice_row: Option<String>,
    playback_file_to_reveal: Option<(usize, String, usize, Option<TransferTarget>)>,
    // An explicit visit from the player lasts until the user returns, closes
    // the inspector or changes transfer. Never carry it into the next film.
    player_inspection: Option<std::sync::Weak<crate::WatchFile>>,
    pending_notices_only: bool,
    // Keep a reader's place separately in All and Pending.
    notice_pages: [usize; 2],
    #[cfg(windows)]
    pub(crate) tray_destination: Option<TrayDestination>,
    pub(crate) notices_visible: bool,
    tab: Tab,
    nav: categories::Navigation,
    order: TransferOrder,
    queue_preview: Option<categories::Scope>,
    search: String,
    search_query: transfer_search::Query,
    search_composing: bool,
    last_read: Option<Instant>,
    reading: bool,
    loaded: bool,
    play_after_selection: Option<(std::sync::Weak<librqbit::ManagedTorrent>, Option<usize>)>,
    queue: VecDeque<(crate::shell_open::OpenItem, Option<String>)>,
    // Applied after every detached editor has returned to its slot this frame.
    magnet_batches: Vec<(Vec<String>, Option<String>)>,
    pub(crate) open_queue_revision: u64,
    shell_delivery_pending: bool,
    dialog: Option<Dialog>,
    recent_folders: Option<dialogs::RecentFolders>,
    pub(crate) detached_file: Option<Arc<crate::WatchFile>>,
    last_dialog: Option<&'static str>,
    dialog_window: dialogs::window::DialogWindow,
    pending_dialog_focus: Option<egui::Id>,
    native_editors: Vec<dialogs::window::EditorSlot>,
    next_window: u64,
    error: Option<String>,
    sender: mpsc::Sender<(u64, Result<Change, String>)>,
    receiver: mpsc::Receiver<(u64, Result<Change, String>)>,
    job: u64,
    next_job: u64,
    busy: bool,
    cancel: Option<CancellationToken>,
    checking_folder: Option<(u64, CancellationToken)>,
    pending_view_save: Option<u64>,
    watch: Option<crate::watch::Queue>,
    updates: Option<UpdatePrefs>,
    view: Option<ViewPrefs>,
    update_report: Option<crate::updates::Check>,
    catalogue_history: crate::updates::catalogue::History,
    preparation: update_preparation::Preparation,
    checking_updates: Option<crate::i18n::Preference>,
    pub(crate) hidden_in_tray: bool,
    update_monitor: Option<update_monitor::Monitor>,
}

impl LibraryUi {
    pub(crate) fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            notices: Default::default(),
            usage: None,
            #[cfg(windows)]
            exit_requested: false,
            #[cfg(windows)]
            taskbar_progress: Default::default(),
            rows: Vec::new(),
            verification: Default::default(),
            removing: BTreeSet::new(),
            removal_confirmations: Vec::new(),
            bookmarks: Default::default(),
            recent_media: Vec::new(),
            continue_picker: Default::default(),
            detail: None,
            transfer_health: Default::default(),
            explorer: Default::default(),
            recovery_view: Default::default(),
            recovery_disk: Default::default(),
            resume_disk: Default::default(),
            network_detail: Default::default(),
            selected: None,
            transfers: TransferSelection::default(),
            open_menu: None,
            order_menu: None,
            download_now: Default::default(),
            copy_notice: None,
            notice_row: None,
            playback_file_to_reveal: None,
            player_inspection: None,
            pending_notices_only: false,
            notice_pages: [0; 2],
            #[cfg(windows)]
            tray_destination: None,
            notices_visible: false,
            tab: Tab::Files,
            nav: categories::Navigation::default(),
            order: TransferOrder::default(),
            queue_preview: None,
            search: String::new(),
            search_query: Default::default(),
            search_composing: false,
            last_read: None,
            reading: false,
            loaded: false,
            play_after_selection: None,
            queue: VecDeque::new(),
            magnet_batches: Vec::new(),
            open_queue_revision: 0,
            shell_delivery_pending: false,
            guide: Default::default(),
            dialog: None,
            recent_folders: None,
            detached_file: None,
            last_dialog: None,
            dialog_window: Default::default(),
            pending_dialog_focus: None,
            native_editors: Vec::new(),
            next_window: 0,
            error: None,
            sender,
            receiver,
            job: 0,
            next_job: 0,
            busy: false,
            cancel: None,
            checking_folder: None,
            pending_view_save: None,
            watch: None,
            updates: None,
            view: None,
            update_report: None,
            catalogue_history: Default::default(),
            preparation: Default::default(),
            checking_updates: None,
            hidden_in_tray: false,
            crash_review: None,
            check_previous_crash: false,
            update_monitor: None,
        }
    }

    pub(crate) fn set_shell_delivery_pending(&mut self, pending: bool) {
        self.shell_delivery_pending = pending;
    }

    pub(crate) fn queue_items(&mut self, items: impl IntoIterator<Item = crate::shell_open::OpenItem>) -> egui::ViewportId {
        self.queue_items_in(items, self.import_category())
    }

    pub(crate) fn waiting_import_count(&self) -> usize {
        self.queue.len()
    }

    pub(crate) fn remove_waiting_import(&mut self, item: &crate::shell_open::OpenItem) -> bool {
        let Some(index) = self.queue.iter().position(|(waiting, _)| waiting == item) else {
            return false;
        };
        self.queue.remove(index);
        self.open_queue_revision = self.open_queue_revision.wrapping_add(1);
        true
    }

    fn queue_items_in(&mut self, items: impl IntoIterator<Item = crate::shell_open::OpenItem>, category: Option<String>) -> egui::ViewportId {
        let mut target = None;
        let mut queued = HashSet::new();
        for item in items {
            let viewport = self.reviewing_request(&item).unwrap_or_else(|| {
                if queued.is_empty() {
                    queued.extend(self.queue.iter().map(|(item, _)| item.clone()));
                }
                if queued.insert(item.clone()) {
                    self.queue.push_back((item, category.clone()));
                    self.open_queue_revision = self.open_queue_revision.wrapping_add(1);
                }
                egui::ViewportId::ROOT
            });
            // For a mixed selection, show the manager that will review the new items.
            target = Some(match target {
                Some(other) if other != viewport => egui::ViewportId::ROOT,
                _ => viewport,
            });
        }
        target.unwrap_or(egui::ViewportId::ROOT)
    }

    #[cfg(windows)]
    pub(crate) fn windows_options(&self) -> crate::windows_tray::TrayPreferences {
        self.view.map(|view| crate::windows_tray::TrayPreferences {
            close_to_tray: view.close_to_tray,
            notify: view.desktop_notifications,
            transfer_names: view.notification_transfer_names,
        }).unwrap_or_default()
    }

    fn run<F>(&mut self, ctx: &Context, d: &Arc<Desktop>, task: F)
    where
        F: Future<Output = Result<Change, String>> + Send + 'static,
    {
        if self.busy {
            return;
        }
        self.next_job = self.next_job.wrapping_add(1).max(1);
        self.job = self.next_job;
        self.busy = true;
        self.error = None;
        let (id, tx, ctx) = (self.job, self.sender.clone(), ctx.clone());
        d.runtime.spawn(async move {
            let result = task.await;
            let _ = tx.send((id, result));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
    }

    fn apply_events(&mut self, ctx: &Context, desktop: &Arc<Desktop>) {
        while let Ok((id, result)) = self.receiver.try_recv() {
            if self.pending_view_save == Some(id) {
                self.pending_view_save = None;
            }
            let target = (id != 0).then(|| self.native_editors.iter().position(|w| w.owns_job(id))).flatten();
            let mut editor = target.map(|i| self.native_editors.remove(i));
            if let Some(window) = &mut editor {
                window.exchange(self);
            }
            let mut library_warning = None;
            if id != 0 {
                if id != self.job {
                    continue;
                }
                self.busy = false;
                if self.checking_folder.as_ref().is_some_and(|(job, _)| *job == id) {
                    self.checking_folder = None;
                }
                self.cancel = None;
                self.resume_disk = Default::default();
            }
            match result {
                Ok(Change::Snapshot {
                    epoch,
                    rows,
                    missing,
                    bookmarks,
                    recent_media,
                    selected,
                    tab,
                    detail,
                }) => {
                    self.reading = false;
                    self.bookmarks = bookmarks;
                    let Some(started) = self.last_read else { continue };
                    if epoch != self.job || self.busy {
                        continue;
                    }
                    if !self.notices.lock().unwrap_or_else(|e| e.into_inner())
                        .apply_snapshot(started, &rows, desktop.engine.queue_retrying(), missing.len())
                    {
                        self.last_read = None;
                        continue;
                    }
                    #[cfg(windows)]
                    {
                        self.taskbar_progress = crate::windows_taskbar::Progress::from_rows(&rows);
                    }
                    self.transfer_health.observe(&rows, Instant::now());
                    self.verification.sync(&rows);
                    self.rows = rows;
                    self.nav.missing = missing;
                    self.refresh_share_editors(desktop);
                    self.recent_media = recent_media;
                    self.apply_recent_names();
                    if let Err(error) = self.nav.sync(&desktop.state_dir, &self.rows) {
                        self.error = Some(format!("{error:#}"));
                    }
                    self.loaded = true;
                    self.sync_transfer_selection();
                    if self.selected != selected || self.tab != tab {
                        continue;
                    }
                    if selected.is_some_and(|id| !self.rows.iter().any(|r| r.id == id && self.scope_matches(r))) {
                        self.selected = None;
                        self.detail = None;
                        self.play_after_selection = None;
                        continue;
                    }
                    match detail {
                        Ok(data) => {
                            if let Some(detail) = &data {
                                if self.transfers.primary.as_ref().is_some_and(|hash| *hash != detail.hash) {
                                    self.last_read = None;
                                    continue;
                                }
                                if detail.transfer_target().resolve(&desktop.engine).is_err() {
                                    self.detail = None;
                                    self.last_read = None;
                                    continue;
                                }
                                self.explorer.update(detail);
                                self.network_detail.update(detail, tab);
                            }
                            self.detail = data;
                            if self.detail.is_some() && self.dialog.is_none()
                                && let Some((source, file)) = self.play_after_selection.take()
                                && let Some(transfer) = source.upgrade()
                                && self.detail.as_ref().is_some_and(|detail| detail.id == transfer.id() && detail.hash == transfer.info_hash().as_string())
                                && desktop.engine.handle(transfer.id()).is_ok_and(|live| Arc::ptr_eq(&live, &transfer)) {
                                self.play_transfer(ctx, desktop, file, transfer);
                            }
                        }
                        Err(error) if self.detail.is_none() => {
                            self.play_after_selection = None;
                            self.error = Some(error);
                        }
                        Err(_) => {}
                    }
                }
                Err(e) => {
                    if self.preparation.handoff_job == Some(id) {
                        self.preparation.handoff_job = None;
                    }
                    crate::diagnostics::operation_failed();
                    self.error = Some(e);
                }
                Ok(Change::PlaySaved(queue)) => self.watch = Some(queue),
                Ok(Change::MagnetUnavailable(reason)) => {
                    if let Some(Dialog::Magnet { draft, .. }) = &mut self.dialog {
                        draft.failed(reason);
                    }
                }
                Ok(Change::BookmarkGone(review)) => {
                    self.last_read = None;
                    if let Some(Dialog::Files { selection, .. }) = &mut self.dialog
                        && let Some(open) = &mut selection.bookmark
                        && open.same_instance(&review)
                    {
                        open.mark_forgotten();
                    }
                }
                Ok(Change::SavedFilePlayback { review, playback }) => {
                    self.last_read = None;
                    if matches!(&self.dialog, Some(Dialog::Files { selection, .. })
                        if selection.bookmark.as_ref().is_some_and(|open| open.same_instance(&review)))
                    {
                        self.dialog = None;
                        let error = match playback {
                            Ok(queue) if queue.is_current(&desktop.engine) => { self.watch = Some(queue); None }
                            Ok(_) => Some(tr("Esta transferencia ha cambiado.").to_owned()),
                            Err(error) => Some(error),
                        };
                        library_warning = error.map(|error|
                            tf("La selección se ha guardado. No se pudo continuar la reproducción. {0}", &[&error]));
                    }
                }
                Ok(Change::PlayChoice { transfer, index, queue }) => {
                    self.finish_media_choice(desktop, transfer, index, queue);
                }
                Ok(Change::OpenScene(opened)) => self.finish_scene(desktop, opened),
                Ok(Change::ForgotPosition(hash, index)) => {
                    self.recent_media.retain(|media| media.hash != hash || media.index != index);
                    self.last_read = None;
                }
                Ok(Change::Paths(paths, category)) => {
                    self.queue_items_in(paths.into_iter().map(crate::shell_open::OpenItem::File), category);
                }
                Ok(Change::Folder(path)) => self.apply_folder(path),
                Ok(Change::MoveDestination { target, folder }) => {
                    if let (Some(Dialog::Move(review)), Some(root)) = (&mut self.dialog, folder)
                        && review.target.same_instance(&target) && target.resolve(&desktop.engine).is_ok()
                    {
                        review.set_root(root);
                    }
                }
                Ok(Change::Present(dialog)) => {
                    let target = match &dialog {
                        Dialog::Files { target, .. } => Some(target),
                        Dialog::Trackers { target, .. } => Some(target),
                        Dialog::Move(review) => Some(&review.target),
                        _ => None,
                    };
                    if let Some(target) = target
                        && let Err(error) = target.resolve(&desktop.engine)
                    {
                        self.error = Some(crate::message(error));
                        self.last_read = None;
                    } else {
                        self.dialog = Some(dialog);
                    }
                }
                Ok(Change::LocateDownload { target, folder }) => {
                    let worker = desktop.clone();
                    let cancellation = CancellationToken::new();
                    let check = cancellation.clone();
                    self.run(ctx, desktop, async move {
                        worker.engine.schedule_target_relink(&target, folder, check).await.map_err(crate::message)?;
                        Ok(Change::Refresh)
                    });
                    self.checking_folder = Some((self.job, cancellation));
                }
                Ok(Change::RevealDuplicate(transfer, tab)) => {
                    if self.open_existing_transfer(ctx, desktop, &transfer, tab) {
                        self.dialog = None;
                    }
                }
                Ok(Change::ImportSpace(path, measurement)) => {
                    if let Some(Dialog::Import(import)) = &mut self.dialog {
                        import.apply_space_measurement(path, measurement);
                    }
                }
                Ok(Change::ResumeBlocked { target, folder, status }) => {
                    if self.selected == Some(target.id)
                        && self.rows.iter().any(|row| row.id == target.id && row.info_hash == target.hash)
                        && target.resolve(&desktop.engine).is_ok()
                    {
                        self.resume_disk.record(folder, status);
                        self.last_read = None;
                    }
                }
                Ok(Change::Imported { torrent, play, destination, space_wait_error }) => {
                    let keep_scope = if torrent.created && let Some(destination) = destination {
                        self.record_import_destination(desktop, destination)
                    } else {
                        false
                    };
                    self.transfers = TransferSelection::default();
                    self.selected = Some(torrent.id);
                    self.play_after_selection = play.and_then(|index| desktop.engine.handle(torrent.id).ok()
                        .map(|transfer| (Arc::downgrade(&transfer), Some(index))));
                    self.detail = None;
                    self.tab = Tab::Files;
                    if !keep_scope {
                        self.nav.scope = categories::Scope::default();
                    }
                    self.search.clear();
                    self.dialog = None;
                    self.last_read = None;
                    library_warning = space_wait_error.map(|error|
                        tf("Torrent añadido. No se pudo activar la espera de espacio. {0}", &[&error]));
                }
                Ok(Change::Close) => {
                    self.dialog = None;
                    self.last_read = None;
                }
                Ok(Change::RemovalFinished { targets, result }) => self.finish_removal(desktop, targets, result),
                Ok(Change::Refresh) => self.last_read = None,
                Ok(Change::RecoveryCopy(copy)) => self.recover_chosen_copy(ctx, desktop, copy),
                Ok(Change::Verified { id, request, result }) => {
                    self.verification.finish(id, request, result);
                    self.last_read = None;
                }
                Ok(Change::FilesUpdated { target, files, focus }) => {
                    if let Some(detail) = self.detail.as_mut()
                        && self.selected == Some(target.id)
                        && target.same_instance(&detail.transfer_target())
                        && target.resolve(&desktop.engine).is_ok()
                    {
                        detail.files = files;
                        self.explorer.update(detail);
                        if let Some(focus) = focus && self.tab == Tab::Files && self.dialog.is_none() {
                            ctx.memory_mut(|m| {
                                if m.focused().is_none() {
                                    m.request_focus(focus);
                                }
                            });
                        }
                    }
                    self.last_read = None;
                }
                Ok(Change::MoveScheduled { target, result }) => {
                    let same_review = matches!(&self.dialog, Some(Dialog::Move(review)) if review.target.same_instance(&target));
                    match result {
                        Ok(()) => {
                            if same_review { self.dialog = None; }
                            if self.selected == Some(target.id) && target.resolve(&desktop.engine).is_ok() {
                                self.tab = Tab::Files;
                            }
                        }
                        Err(error) => {
                            crate::diagnostics::operation_failed();
                            if same_review && let Some(Dialog::Move(review)) = &mut self.dialog {
                                review.failed(error);
                            } else {
                                self.error = Some(error);
                            }
                        }
                    }
                    self.last_read = None;
                }
                Ok(Change::CatalogueHistory(history)) => self.catalogue_history = history,
                Ok(Change::CheckingUpdates(language)) => self.checking_updates = Some(language),
                #[cfg(windows)]
                Ok(Change::InstallValidated(token, validation)) => {
                    self.finish_validation(ctx, desktop, id, &token, validation);
                }
                Ok(Change::Updated(report)) => {
                    if self.checking_updates == Some(report.language) {
                        self.checking_updates = None;
                    }
                    #[cfg(windows)]
                    if let Some(result) = crate::update_recovery::take_result(&desktop.state_dir) {
                        self.resume_after_update(result);
                    }
                    #[cfg(windows)]
                    if let Some(Ok(offer)) = &report.signed
                        && offer.as_deref() != self.update_report.as_ref().and_then(crate::updates::Check::installable)
                        && let Some(monitor) = &self.update_monitor
                    {
                        monitor.clear_package_retry();
                    }
                    self.preparation.checked(&report);
                    #[cfg(windows)]
                    self.sync_update_notice();
                    self.update_report = Some(report);
                }
                Ok(Change::DownloadedUpdate(result)) => {
                    #[cfg(windows)]
                    let mut result = result;
                    #[cfg(windows)]
                    if let Some(monitor) = &self.update_monitor {
                        let prefs = self.updates.unwrap_or_default();
                        if prefs.check && prefs.install && self.preparation.automatic_in_flight()
                            && let Some(Err(error)) = &result
                            && crate::updates::transient(error)
                        {
                            monitor.retry_package(Instant::now());
                            result = Some(Err(anyhow::anyhow!(
                                "La descarga se interrumpió. RustTorrent volverá a consultar la versión automáticamente."
                            )));
                        } else {
                            monitor.clear_package_retry();
                        }
                    }
                    let changed = self.preparation.accepting_download() && result.as_ref().is_some_and(|r| {
                        r.as_ref().is_err_and(crate::updates::offer_changed)
                    });
                    if changed {
                        self.preparation.finish(None);
                        self.refresh_offer();
                    } else {
                        self.preparation.finish(result);
                    }
                    #[cfg(windows)]
                    self.sync_update_notice();
                }
                #[cfg(windows)]
                Ok(Change::InstallDeferred(package, error)) => {
                    self.preparation.defer_install(id, package, error);
                    self.sync_update_notice();
                }
                Ok(Change::Preferences(prefs)) => {
                    if let Some(monitor) = &self.update_monitor {
                        monitor.set_automatic(prefs.check);
                        #[cfg(windows)]
                        if !prefs.install { monitor.clear_package_retry(); }
                    }
                    self.updates = Some(prefs);
                    if !prefs.check || !prefs.install {
                        self.preparation.disable_automatic();
                    }
                    self.view = None;
                    self.dialog = None;
                    self.last_read = None;
                }
                Ok(Change::Installed) => {
                    #[cfg(windows)]
                    { self.exit_requested = true; }
                    if cfg!(target_os = "linux") {
                        desktop
                            .restart
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                }
            }
            if id != 0 && self.dialog.is_none() && !self.busy {
                self.dialog_window.request = None;
            }
            if let (Some(mut window), Some(i)) = (editor, target) {
                window.exchange(self);
                if window.is_open() {
                    self.native_editors.insert(i, window);
                }
            }
            // Report a partial success in the library after its editor has closed.
            if let Some(warning) = library_warning {
                self.error = Some(warning);
            }
        }
    }

    fn select(&mut self, id: usize) {
        if let Some(row) = self.rows.iter().find(|row| row.id == id) {
            self.transfers.replace(&row.info_hash);
        } else {
            self.transfers = TransferSelection::default();
        }
        self.inspect_transfer(Some(id));
    }

    pub(crate) fn reveal_playback_transfer(&mut self, file: &crate::WatchFile, target: crate::watch::InspectorTarget) -> bool {
        if !self.rows.iter().any(|row| row.id == file.id && row.info_hash == file.hash) {
            return false;
        }
        self.reveal_transfer(&file.hash);
        self.player_inspection = self.detached_file.as_ref()
            .filter(|current| std::ptr::eq(current.as_ref(), file))
            .map(Arc::downgrade);
        if matches!(target, crate::watch::InspectorTarget::Recovery) {
            self.recovery_view.prefer_recovery();
        } else {
            self.recovery_view.prefer_content();
        }
        match target {
            crate::watch::InspectorTarget::File | crate::watch::InspectorTarget::Recovery => {
                self.tab = Tab::Files;
                self.playback_file_to_reveal = Some((file.id, file.hash.clone(), file.index, None));
            }
            crate::watch::InspectorTarget::Peers { offset } => {
                self.tab = offset.map_or(Tab::Peers, |offset| Tab::PeersAt { file: file.index, offset });
                self.playback_file_to_reveal = None;
            }
            crate::watch::InspectorTarget::Trackers => {
                self.tab = Tab::Trackers;
                self.playback_file_to_reveal = None;
            }
        }
        self.last_read = None;
        true
    }

    fn reveal_pending_playback_file(&mut self, desktop: &Desktop) {
        let Some((id, hash, index, target)) = &self.playback_file_to_reveal else { return };
        if self.selected != Some(*id) || self.transfers.primary.as_ref() != Some(hash)
            || self.tab != Tab::Files || self.transfers.hashes.len() != 1
            || target.as_ref().is_some_and(|target| target.resolve(&desktop.engine).is_err())
        {
            self.playback_file_to_reveal = None;
            return;
        }
        // The transfer table consumes its own scroll and focus request after the inspector draws.
        if self.notice_row.is_some() || !self.library_active() {
            return;
        }
        if let Some(detail) = &self.detail
            && detail.id == *id && detail.hash == *hash && detail.loaded_tab == Tab::Files
        {
            if self.explorer.reveal_file(detail, *index) || target.is_none() {
                self.playback_file_to_reveal = None;
            }
        }
    }

    fn inspect_transfer(&mut self, id: Option<usize>) {
        if self.selected != id {
            self.player_inspection = None;
            self.recovery_view = Default::default();
            self.playback_file_to_reveal = None;
            self.play_after_selection = None;
            self.resume_disk = Default::default();
            self.selected = id;
            self.last_read = None;
            self.detail = None;
            self.tab = Tab::Files;
        }
    }

    fn refresh(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        self.refresh_selected(ctx, d, self.selected);
    }

    pub(crate) fn poll_playback_progress(&mut self, ctx: &Context, d: &Arc<Desktop>) -> bool {
        let had_dialog = self.dialog.is_some();
        self.apply_events(ctx, d);
        self.prepare_update(ctx, d);
        if had_dialog && self.dialog.is_none() {
            self.finish_dialog_window(ctx);
        }
        self.refresh_selected(ctx, d, None);
        self.show_native_editors(ctx, d, true);
        ctx.request_repaint_after(Duration::from_secs(1));
        #[cfg(windows)]
        if self.tray_destination.is_some() {
            // Keep playing in the separate player while revealing the requested controls.
            return true;
        }
        self.dialog.is_some()
    }

    fn refresh_selected(&mut self, ctx: &Context, d: &Arc<Desktop>, selected: Option<usize>) {
        if self.reading
            || self.busy
            || self
                .last_read
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.last_read = Some(Instant::now());
        self.reading = true;
        let (worker, tx, ctx) = (d.clone(), self.sender.clone(), ctx.clone());
        let (tab, epoch) = (self.tab, self.job);
        let mut bookmarks = std::mem::take(&mut self.bookmarks);
        d.runtime.spawn_blocking(move || {
            let missing = worker.engine.missing_metainfo();
            let rows = worker.engine.list();
            let recent_media = bookmarks.resolve(&worker.state_dir, &worker.engine, &rows);
            let detail = (|| -> anyhow::Result<Option<Detail>> {
                let Some(row) = rows.iter().find(|r| Some(r.id) == selected) else {
                    return Ok(None);
                };
                let id = row.id;
                let handle = worker.engine.checked_handle(id, &row.info_hash)?;
                let (files, failed_file_index) = crate::engine::Engine::file_detail(&handle)?;
                Ok(Some(Detail {
                    id,
                    loaded_tab: tab,
                    hash: row.info_hash.clone(),
                    source: Arc::downgrade(&handle),
                    files,
                    failed_file_index,
                    folder: worker.engine.folder_status(id)?,
                    trackers: crate::engine::Engine::trackers_for(&handle)?,
                    pieces: if let Tab::Pieces(file) = tab {
                        worker.engine.piece_map(id, &row.info_hash, file)?
                    } else { None },
                    swarm: match tab {
                        Tab::Peers => Some(Swarm::peers(&handle)),
                        Tab::PeersAt { file, offset } => Some(Swarm::peers_for_read(&handle, file, offset)),
                        Tab::Trackers => Some(Swarm::trackers(&handle)),
                        _ => None,
                    },
                }))
            })()
            .map_err(crate::message);
            let _ = tx.send((
                0,
                Ok(Change::Snapshot {
                    epoch,
                    rows,
                    missing,
                    bookmarks,
                    recent_media,
                    selected,
                    tab,
                    detail,
                }),
            ));
            ctx.request_repaint();
        });
    }

    fn cancel_wait(&mut self, ctx: &Context, d: &Arc<Desktop>, target: crate::engine::TransferTarget, key: WaitKey) {
        let worker = d.clone();
        self.resume_disk = Default::default();
        self.run(ctx, d, async move {
            worker.engine.cancel_space_wait(&target, key).await.map_err(crate::message)?;
            Ok(Change::Refresh)
        });
    }

    fn primary_action(&mut self, ctx: &Context, d: &Arc<Desktop>, wait: Option<WaitKey>) {
        let Some(row) = self.rows.iter().find(|r| Some(r.id) == self.selected) else { return };
        if let Some(key) = wait {
            let target = d.engine.transfer_target(row.id, &row.info_hash);
            self.cancel_wait(ctx, d, target, key);
        } else if d.engine.space_wait_key(row.id, &row.info_hash).is_none() {
            self.run_transfer_action(ctx, d, TransferAction::for_state(row.transfer_state()), None);
        } else {
            self.last_read = None;
            ctx.request_repaint();
        }
    }

    // Explicit Resume now / Retry in the recovery panel can override a monitor.
    fn run_transfer_action(
        &mut self, ctx: &Context, d: &Arc<Desktop>, action: TransferAction, wait: Option<WaitKey>,
    ) {
        let Some(row) = self.rows.iter().find(|r| Some(r.id) == self.selected) else {
            return;
        };
        let target = self.detail.as_ref()
            .filter(|detail| detail.id == row.id && detail.hash == row.info_hash)
            .map(Detail::transfer_target)
            .unwrap_or_else(|| d.engine.transfer_target(row.id, &row.info_hash));
        let worker = d.clone();
        if row.state == "queued" && row.needs_space_review {
            // A held row can outlive its queue admission. Never turn the old
            // action into a Pause on a download which has just started.
            self.last_read = None;
            ctx.request_repaint();
            return;
        }
        self.run(ctx, d, async move {
            if let Err(error) = worker.engine.apply_transfer_action(&target, action, wait).await {
                if action == TransferAction::Resume
                    && let Some(blocked) = error.downcast_ref::<crate::engine::resume_space::ResumeSpaceBlocked>()
                    && let Ok(handle) = target.resolve(&worker.engine)
                {
                    return Ok(Change::ResumeBlocked {
                        target, folder: handle.output_folder().to_owned(), status: blocked.0,
                    });
                }
                return Err(crate::message(error));
            }
            Ok(Change::Refresh)
        });
    }

    fn set_group_paused(&mut self, ctx: &Context, d: &Arc<Desktop>, paused: bool) {
        let targets: Vec<_> = self.group_targets(paused).into_iter()
            .map(|(id, hash)| d.engine.transfer_target(id, &hash))
            .collect();
        if targets.is_empty() {
            return;
        }
        let waits = self.transfers.waits.clone();
        let worker = d.clone();
        self.run(ctx, d, async move {
            if let Err(error) = worker.engine.set_group_paused_checked(&targets, paused, &waits).await {
                let summary = if paused {
                    "No se pudo pausar toda la selección."
                } else if targets.iter().any(|target| {
                    target.resolve(&worker.engine).is_ok_and(|handle| {
                        handle.is_paused() && handle.needs_space_review() && !worker.engine.is_queued(&target.hash)
                    })
                }) {
                    tr("Hay descargas en pausa. Revisa «Espacio en disco» para continuar.")
                } else {
                    "No se pudo reanudar toda la selección."
                };
                return Err(format!("{summary}\n{error:#}"));
            }
            Ok(Change::Refresh)
        });
    }

    fn play(&mut self, ctx: &Context, d: &Desktop, index: Option<usize>) {
        let Some(detail) = &mut self.detail else {
            self.play_after_selection = self.rows.iter().find(|row| self.selected == Some(row.id))
                .and_then(|row| d.engine.checked_handle(row.id, &row.info_hash).ok())
                .map(|transfer| (Arc::downgrade(&transfer), index));
            return;
        };
        let transfer = match d.engine.checked_handle(detail.id, &detail.hash) {
            Ok(handle) => handle,
            Err(e) => { self.error = Some(crate::message(e)); return; }
        };
        self.play_transfer(ctx, d, index, transfer);
    }

    fn play_transfer(&mut self, ctx: &Context, d: &Desktop, index: Option<usize>, transfer: Arc<librqbit::ManagedTorrent>) {
        let Some(detail) = &mut self.detail else { return };
        if self.removing.contains(&detail.hash) { return; }
        let order = self.explorer.ordered_files();
        let index = if let Some(index) = index {
            if let Err(error) = check_playback(&detail.files, index) {
                self.error = Some(crate::message(error));
                return;
            }
            index
        } else {
            let Some(row) = self.rows.iter().find(|r| r.id == detail.id && r.info_hash == detail.hash) else { return };
            let revision = d.engine.selection_revision();
            let wanted = media_playback::wanted(&transfer);
            // A separate file editor can commit between two library snapshots.
            for file in &mut detail.files {
                file.wanted = wanted.as_ref().is_none_or(|indices| indices.contains(&file.index));
            }
            let mut candidates = order.iter().filter_map(|&pos| detail.files.get(pos))
                .filter(|f| f.playable && f.bytes > 0 && f.wanted);
            let Some(first) = candidates.next() else {
                if self.explorer.has_media(&detail.hash) {
                    self.edit_files(ctx, None);
                } else {
                    self.tab = Tab::Files;
                }
                return;
            };
            if candidates.next().is_some() {
                self.dialog = Some(Dialog::ChooseMedia(media_playback::Review::new(
                    transfer, self.nav.display_name(row).to_owned(), &detail.files, order, revision, wanted,
                )));
                self.error = None;
                return;
            }
            first.index
        };
        self.watch = crate::watch::Queue::for_transfer(
            &transfer,
            &detail.files,
            order,
            Some(index),
        );
    }

    pub(crate) fn show(&mut self, ctx: &Context, d: &Arc<Desktop>) -> Option<crate::watch::Queue> {
        let initialized = self.nav.load(&d.state_dir).and_then(|first| {
            if first {
                // Session restoration has finished. Discard stale assignments
                // before accepting an import of a previously removed infohash.
                self.nav.missing = d.engine.missing_metainfo();
                self.nav.sync(&d.state_dir, &d.engine.list())?;
            }
            Ok(())
        });
        if let Err(error) = initialized {
            self.error = Some(format!("{error:#}"));
        }
        self.apply_events(ctx, d);
        if let Some(review) = &mut self.crash_review {
            review.poll();
            if review.expired() {
                self.crash_review = None;
            }
        }
        self.prepare_update(ctx, d);
        #[cfg(windows)]
        if self.tray_destination == Some(TrayDestination::Limits)
            && !self.hidden_in_tray
            && !self.reviewing_crash()
            && !self.busy
            && self.error.is_none()
            && !self.guide.active()
            && matches!(self.dialog, None | Some(Dialog::Settings(_)))
        {
            self.tray_destination = None;
            egui::Popup::close_all(ctx);
            self.open_bandwidth_settings(ctx, d);
        }
        let view = self
            .view
            .get_or_insert_with(|| ViewPrefs::load(&d.state_dir));
        let theme = match &self.dialog {
            Some(Dialog::Settings(editor)) => editor.theme(),
            _ => self.native_editors.iter().find_map(|window| window.settings_theme()).unwrap_or(view.theme),
        };
        theme.apply(ctx);
        self.refresh(ctx, d);
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone().map(crate::shell_open::OpenItem::File))
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            self.queue_items(dropped);
        }
        if self.dialog.is_none()
            && self.error.is_none()
            && !self.busy
            && self.play_after_selection.is_none()
            && self.watch.is_none()
            && let Some((item, category)) = self.queue.pop_front()
        {
            self.open_queue_revision = self.open_queue_revision.wrapping_add(1);
            self.dialog_window.request = Some(item.clone());
            match item {
                crate::shell_open::OpenItem::Magnet(url) => {
                    if let Some(transfer) = d.engine.duplicate_magnet(&url) {
                        self.dialog = Some(Dialog::duplicate(transfer));
                    } else {
                        self.new_magnet_in(url, category);
                    }
                }
                crate::shell_open::OpenItem::File(path) => {
                    let import_view = self.view.unwrap_or_default();
                    let worker = d.clone();
                    self.run(ctx, d, async move {
                        let (_, bytes) = crate::imports::read_torrent_file(&path).await?;
                        Dialog::review_import(&worker, bytes, vec![], import_view, category).await
                    });
                }
            }
        }
        self.begin_crash_review(crate::diagnostics::crash::take_pending);
        if self.reviewing_crash() {
            filter_activation_repeats(ctx);
        }
        if self.library_active() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::F1))
        {
            self.start_library_guide(ctx);
        }
        if self.library_active() && !self.guide.active() {
            filter_activation_repeats(ctx);
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.pick(ctx, d);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::L)) {
                self.new_magnet(String::new());
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Comma)) {
                self.settings(d);
            } else if !egui::Popup::is_any_open(ctx) && dialogs::creator::shortcut(ctx) {
                self.new_creator();
            } else if !egui::Popup::is_any_open(ctx) && file_finder::shortcut(ctx) {
                self.open_file_finder();
            } else if !egui::Popup::is_any_open(ctx) && activity::shortcut(ctx) {
                self.open_session_activity();
            } else if !ctx.wants_keyboard_input() && !egui::Popup::is_any_open(ctx) {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Delete)) {
                    self.remove(ctx, d);
                } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Space)) {
                    self.refresh_group_waits(&d.engine);
                    let (n, can_pause, can_resume) = self.group_actions();
                    if n <= 1 {
                        let wait = self.rows.iter().find(|r| Some(r.id) == self.selected)
                            .and_then(|row| d.engine.space_wait_key(row.id, &row.info_hash));
                        self.primary_action(ctx, d, wait);
                    } else if can_pause || can_resume {
                        self.set_group_paused(ctx, d, can_pause);
                    }
                } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                    if self.transfers.hashes.len() <= 1 {
                        self.play(ctx, d, None);
                    }
                }
            }
        }
        let library = egui::Id::new("contenido-biblioteca");
        ctx.accesskit_node_builder(library, |node| {
            node.set_role(egui::accesskit::Role::Group);
            node.set_label(tr("Biblioteca"));
        });
        ctx.with_accessibility_parent(library, || self.workspace(ctx, d));
        let reviewing = self.reviewing_crash();
        if self.dialog.is_some() || self.guide.active() || reviewing {
            ctx.accesskit_node_builder(library, |node| node.set_hidden());
        }
        self.show_editors(ctx, d);
        if reviewing && self.crash_review.as_mut().is_some_and(|review| review.show(ctx, d)) {
            self.crash_review = None;
            ctx.request_repaint();
        }
        if self.dialog.is_some() || self.busy || reviewing {
            self.guide.close();
        } else if let Some(action) = self.guide.show(ctx) {
            match action {
                crate::guide::Action::OpenFile => self.pick(ctx, d),
                crate::guide::Action::OpenMagnet => self.new_magnet(String::new()),
                crate::guide::Action::Settings => self.settings(d),
                crate::guide::Action::Selection => self.edit_files(ctx, None),
                crate::guide::Action::Queue => {
                    self.queue_preview = Some(self.nav.scope.clone());
                    ctx.request_repaint();
                }
                crate::guide::Action::Pieces => {
                    self.recovery_view.prefer_content();
                    self.tab = Tab::Pieces(None);
                    self.last_read = None;
                    ctx.request_repaint();
                }
            }
        }
        self.install_update_when_idle(ctx, d);
        ctx.request_repaint_after(Duration::from_secs(1));
        self.watch.take().filter(|queue| queue.is_current(&d.engine))
    }

    fn inspected_playback_index(&self) -> Option<usize> {
        let file = self.detached_file.as_ref()?;
        (self.player_inspection.as_ref()?.as_ptr() == Arc::as_ptr(file)
            && self.selected == Some(file.id)
            && self.transfers.primary.as_ref() == Some(&file.hash)
            && self.transfers.hashes.len() == 1).then_some(file.index)
    }

    #[cfg(windows)]
    pub(crate) fn opening_player_inspector(&self) -> bool {
        self.notice_row.is_some() && self.inspected_playback_index().is_some()
    }

    pub(crate) fn return_to_player(&mut self, ctx: &Context) {
        self.player_inspection = None;
        crate::focus_player(ctx);
    }

    pub(crate) fn manager_has_destination(&self) -> bool {
        self.notices_visible || matches!(self.dialog, Some(Dialog::Settings(_)))
            || self.inspected_playback_index().is_some()
    }

    pub(crate) fn has_detached_settings(&self) -> bool {
        self.native_editors.iter().any(|slot| slot.settings_theme().is_some())
    }

    pub(crate) fn yield_player_pin(&self) -> bool {
        // A floating Settings editor needs room too, but the manager must never
        // steal focus back from it.
        self.manager_has_destination() || self.has_detached_settings()
    }

    pub(crate) fn review_last_crash(&mut self) {
        self.check_previous_crash = true;
    }

    #[cfg(windows)]
    pub(crate) fn defer_unseen_crash(&mut self) {
        self.check_previous_crash = false;
    }

    fn can_review_crash(&self) -> bool {
        !self.hidden_in_tray && self.dialog.is_none() && self.native_editors.is_empty()
            && !self.busy && self.watch.is_none() && self.detached_file.is_none()
            && self.play_after_selection.is_none()
    }

    fn begin_crash_review(&mut self, take: impl FnOnce() -> Option<crate::diagnostics::crash::Report>) {
        // An unseen incident belongs to the diagnostics session until the
        // library can offer a choice. A background restart must not consume it.
        // Notifications consumes its tray request later in the toolbar. Let
        // that popup (or a queued Settings request) finish before taking it.
        #[cfg(windows)]
        if self.tray_destination.is_some() {
            return;
        }
        if self.check_previous_crash && !self.notices_visible && self.can_review_crash() {
            self.check_previous_crash = false;
            self.crash_review = take().map(crash_review::Review::new);
        }
    }

    fn reviewing_crash(&self) -> bool {
        self.crash_review.is_some() && self.can_review_crash()
    }

    fn library_active(&self) -> bool {
        !self.reviewing_crash() && self.dialog.is_none() && !self.busy
    }

    fn start_library_guide(&mut self, ctx: &Context) {
        if self.selected.is_none()
            && let Some(id) = ctx
                .data(|d| d.get_temp::<Option<usize>>(egui::Id::new("rt-first-visible")))
                .flatten()
            && self.rows.iter().any(|r| r.id == id)
        {
            self.select(id);
        }
        if self.selected.is_some() && self.tab != Tab::Files {
            self.tab = Tab::Files;
            self.last_read = None;
        }
        self.recovery_view.prefer_content();
        self.guide.start(false);
    }

    fn workspace(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        if self.inspected_playback_index().is_none() {
            self.player_inspection = None;
        }
        self.reveal_pending_playback_file(d);
        let search_keys = self.library_active() && !self.guide.active() && !egui::Popup::is_any_open(ctx);
        let global_find = search_keys && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::F3));
        let mut find = search_keys && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)
            || (!cfg!(target_os = "macos") && i.consume_key(egui::Modifiers::CTRL, Key::F)));
        let colors = Palette::for_theme(ctx.theme());
        self.refresh_group_waits(&d.engine);
        let (selection_count, can_pause, can_resume) = self.group_actions();
        let grouped = selection_count > 1;
        let group_command = grouped.then(|| self.transfers.command_id());
        let queue_enabled = d.engine.queue_limit() != 0;
        let queue_size = if queue_enabled {
            self.rows.iter().filter(|row| row.queue_position.is_some()).count()
        } else {
            0
        };
        if !queue_enabled && self.nav.scope == categories::Scope::State(Filter::Queued) {
            self.nav.scope = categories::Scope::default();
        }
        egui::TopBottomPanel::top("herramientas")
            .exact_height(47.)
            .show_separator_line(true)
            .frame(
                Frame::new()
                    .fill(colors.toolbar)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(self.library_active(), |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        let selected = self.rows.iter().find(|row| Some(row.id) == self.selected);
                        let wait = selected.filter(|_| !grouped)
                            .and_then(|r| d.engine.space_wait_key(r.id, &r.info_hash));
                        let queued = wait.is_none() && queue_enabled && selected.is_some_and(can_download_now);
                        let has = selected.is_some();
                        let place = self.queue_moves(selection_count, queue_size);
                        let (symbol, caption) = if grouped {
                            (Icon::Pause, tr("Pausar selección"))
                        } else if queued {
                            (Icon::Download, tr("Descargar ahora"))
                        } else {
                            primary_control(selected.map_or("", TorrentRow::transfer_state), wait)
                        };
                        let (second_icon, second_caption, second_enabled) = if grouped {
                            (Icon::Resume, tr("Reanudar selección"), can_resume)
                        } else {
                            (Icon::Remove, tr("Quitar"), has)
                        };
                        // Reserve the notification, guide and queue buttons, plus gaps and separator.
                        let fixed = CONTROL_HEIGHT * if place.is_some() { 3. } else { 2. } + 40.;
                        let full_width = [tr("Abrir torrent"), tr("Magnet"), caption, second_caption, tr("Ajustes")]
                            .iter().map(|label| tool_width(ui, label)).sum::<f32>() + fixed;
                        let remove_label = tr("Quitar transferencias…");
                        let remove_width = tool_width(ui, remove_label) + ui.spacing().item_spacing.x;
                        let icon_width = CONTROL_HEIGHT + ui.spacing().item_spacing.x;
                        let available = ui.available_width();
                        // The creator is always available. At tight widths keep a named
                        // square button and preserve the existing selection commands.
                        let create_label = tr("Crear torrent");
                        let create_full = tool_width(ui, create_label) + ui.spacing().item_spacing.x;
                        let create_text = full_width + create_full + if grouped { remove_width } else { 0. } <= available;
                        let full_width = full_width + if create_text { create_full } else { icon_width };
                        let compact_remove = full_width + remove_width > available;
                        let show_remove = grouped && full_width - tool_width(ui, second_caption)
                            - tool_width(ui, tr("Magnet")) + CONTROL_HEIGHT * 2. + icon_width <= available;
                        let full_width = full_width + if !show_remove { 0. } else if compact_remove { icon_width } else { remove_width };
                        let compact_second = full_width > ui.available_width();
                        let compact_magnet = compact_second
                            && full_width - tool_width(ui, second_caption) + CONTROL_HEIGHT > ui.available_width();
                        let open = crate::guide::target(
                            crate::guide::Spot::Open,
                            tool(ui, Icon::Open, tr("Abrir torrent"), true, true),
                        )
                        .on_hover_text(tr("Abrir archivo .torrent (Ctrl+O)"))
                        .clicked();
                        let magnet = if compact_magnet {
                            inspector::glyph_button(ui, Icon::Magnet, tr("Magnet"), true)
                        } else {
                            tool(ui, Icon::Magnet, tr("Magnet"), false, true)
                        };
                        let magnet = crate::guide::target(crate::guide::Spot::Magnet, magnet)
                            .on_hover_text(tr("Añadir enlace magnet (Ctrl+L)"))
                            .clicked();
                        let create = if create_text {
                            tool(ui, Icon::Create, create_label, false, true)
                        } else {
                            inspector::glyph_button(ui, Icon::Create, create_label, true)
                        }.on_hover_text(format!("{create_label}   Ctrl+N")).clicked();
                        ui.separator();
                        // A pointer press belongs to one command on one row. If the
                        // hold ends before release, the new control gets a new id.
                        let mut promotion = None;
                        let primary_clicked = if let Some(row) = selected.filter(|_| queued && !grouped) {
                            let preview = d.engine.queue_promotion(row.id, &row.info_hash);
                            promotion = self.download_now.show(ui, preview, &self.nav, &self.removing, |ui, enabled| {
                                tool(ui, symbol, caption, false, enabled)
                            });
                            false
                        } else {
                            let instance = selected.filter(|_| !grouped)
                                .map(|r| d.engine.transfer_target(r.id, &r.info_hash).source.as_ptr());
                            let command_id = (selected.map(|r| (r.id, &r.info_hash)), instance, caption, wait, group_command);
                            ui.push_id(command_id, |ui| {
                                tool(ui, symbol, caption, false, if grouped { can_pause } else { has })
                            }).inner.clicked()
                        };
                        if open {
                            self.pick(ctx, d);
                        } else if create {
                            self.new_creator();
                        } else if magnet {
                            self.new_magnet(String::new());
                        }
                        if let Some(command) = promotion {
                            self.change_queue(ctx, d, command);
                        } else if primary_clicked {
                            if grouped {
                                self.set_group_paused(ctx, d, true);
                            } else {
                                self.primary_action(ctx, d, wait);
                            }
                        }
                        let wide_order = place.is_some()
                            && full_width + appearance::order_width(ui) - CONTROL_HEIGHT <= available;
                        self.order_toolbar(ui, d, place, wide_order);
                        let second_button = |ui: &mut Ui| if compact_second {
                            inspector::glyph_button(ui, second_icon, second_caption, second_enabled)
                        } else {
                            tool(ui, second_icon, second_caption, false, second_enabled)
                        };
                        let second = if let Some(group) = group_command {
                            ui.push_id(group, second_button).inner
                        } else {
                            second_button(ui)
                        };
                        if second.clicked() && second_enabled {
                            if grouped {
                                self.set_group_paused(ctx, d, false);
                            } else {
                                self.remove(ctx, d);
                            }
                        }
                        if show_remove {
                            let remove = if compact_remove {
                                inspector::glyph_button(ui, Icon::Remove, remove_label, true)
                            } else {
                                tool(ui, Icon::Remove, remove_label, false, true)
                            };
                            if remove.on_hover_text(remove_label).clicked() {
                                self.remove(ctx, d);
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if crate::guide::target(
                                crate::guide::Spot::Settings,
                                tool(ui, Icon::Settings, tr("Ajustes"), false, true).on_hover_text("Ctrl+,"),
                            )
                            .clicked()
                            {
                                self.settings(d);
                            }
                            if crate::guide::button(ui).clicked() {
                                self.start_library_guide(ctx);
                            }
                            if self.notices_button(ui) {
                                self.open_update_settings(ctx, d);
                            }
                        });
                    })
                });
            });
        // Reserve the footer now. Populate it after the table so the status and
        // the rows use the same filter, even in the frame that edits the query.
        let mut status = egui::TopBottomPanel::bottom("estado")
            .exact_height(26.)
            .show_separator_line(true)
            .frame(
                Frame::new()
                    .fill(colors.toolbar)
                    .inner_margin(egui::Margin::symmetric(13, 3)),
            )
            .show(ctx, |ui| {
                let area = ui.available_rect_before_wrap();
                ui.set_min_size(area.size());
                ui.new_child(egui::UiBuilder::new().max_rect(area))
            }).inner;
        if self.error.is_some() && self.dialog.is_none() {
            egui::TopBottomPanel::bottom("accion-fallida").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    notifications::action_error(ui, self.error.as_deref().unwrap_or_default());
                    if ui.small_button(tr("Cerrar")).clicked() {
                        self.error = None;
                    }
                })
            });
        }
        let sidebar = ctx.available_rect().width() >= 930.;
        if sidebar {
            egui::SidePanel::left("navegacion-biblioteca")
                // Reserve the same label and count space as the default 1120 pt window.
                // Showing the disk filter must not shift the table or elide its caption.
                .exact_width((ctx.available_rect().width() * 0.175).clamp(196., 218.))
                .resizable(false)
                .show_separator_line(true)
                .frame(
                    Frame::new()
                        .fill(colors.toolbar)
                        .inner_margin(egui::Margin::symmetric(10, 12)),
                )
                .show(ctx, |ui| {
                    crate::guide::mark(ctx, crate::guide::Spot::Navigation, ui.max_rect());
                    let result =
                        ui.add_enabled_ui(self.library_active(), |ui| self.nav.sidebar(ui, queue_enabled));
                    if let Some(action) = result.inner {
                        self.category_action(action, d);
                    }
                });
        }
        if self.selected.is_some() {
            let available = ctx.available_rect().height();
            // In a narrow window the filters and category captions use an extra line.
            // Keep two transfers within reach when a tall inspector survives a resize.
            let list_height = match (sidebar, self.rows.len()) {
                (true, _) => 136.,
                // The filter bar is present even when opening the only film
                // in the library. Keep its complete row above the splitter.
                (false, 0 | 1) => 136. + CONTROL_HEIGHT + ctx.style().spacing.item_spacing.y,
                (false, _) => 204.,
            };
            let max_height = (available - list_height).max(96.);
            let min_height = 178_f32.min(max_height);
            egui::TopBottomPanel::bottom("detalle-transferencia")
                .resizable(true)
                .default_height((available * 0.56).clamp(min_height, max_height))
                .height_range(min_height..=max_height)
                .show_separator_line(true)
                .frame(
                    Frame::new()
                        .fill(colors.paper)
                        .inner_margin(egui::Margin::symmetric(14, 8)),
                )
                .show(ctx, |ui| {
                    // Keep the split where the user left it even with a one-file torrent.
                    ui.set_min_height(ui.available_height());
                    let grip = Rect::from_center_size(
                        pos2(ui.max_rect().center().x, ui.max_rect().top() - 6.),
                        vec2(30., 2.),
                    );
                    ui.painter().rect_filled(grip, 1., colors.line);
                    crate::guide::mark(
                        ctx,
                        crate::guide::Spot::Inspector,
                        Rect::from_min_size(ui.max_rect().min, vec2(ui.available_width(), 30.)),
                    );
                    // The pointer may still be over a different pane after keyboard navigation.
                    let local = find && !global_find && ctx.memory(|m| m.focused())
                        .and_then(|id| ctx.read_response(id))
                        .is_some_and(|r| r.layer_id == ui.layer_id() && ui.max_rect().contains(r.interact_rect.center()));
                    let mut unused = false;
                    ui.add_enabled_ui(self.library_active(), |ui| self.inspector(ui, ctx, d, if local { &mut find } else { &mut unused }));
                });
        }
        if global_find || find {
            // A tab with no visible search field, including a loading detail, leaves the request here.
            let id = egui::Id::new("buscar-transferencia");
            ctx.memory_mut(|m| m.request_focus(id));
            select_search_text(ctx, id, &self.search);
        }
        let visible = egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(colors.paper)
                    .inner_margin(egui::Margin::symmetric(14, 9)),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(self.library_active(), |ui| self.table(ui, ctx, d, sidebar, queue_enabled, queue_size)).inner
            }).inner;
        self.status_bar(&mut status, ctx, d, visible);
    }

    fn status_bar(&mut self, ui: &mut Ui, ctx: &Context, d: &Arc<Desktop>, visible: usize) {
        let colors = Palette::of(ui);
        let selection_count = self.transfers.hashes.len();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if let Some((notice, _)) = self.copy_notice.filter(|(_, end)| *end > Instant::now()) {
                    notice.label()
                } else if selection_count > 1 {
                    tf("{0} transferencias seleccionadas", &[&selection_count])
                } else {
                    self.transfer_count_label(visible)
                })
                .color(colors.secondary)
                .size(12.),
            );
            if let Some((_, check)) = &self.checking_folder {
                ui.spinner();
                ui.label(tr("Comprobando carpeta…"));
                if ui.add_enabled(!check.is_cancelled(), egui::Button::new(tr("Cancelar comprobación")).small()).clicked() {
                    check.cancel();
                }
            } else if self.busy {
                ui.spinner();
            }
            self.detached_dialog_controls(ui);
            if !self.removing.is_empty() {
                ui.spinner();
                ui.label(tr("Quitando transferencias…"));
            }
            if let Some(file) = &self.detached_file {
                ui.separator();
                if ui.small_button(tr("Ver reproductor")).on_hover_text(&file.name).clicked() {
                    self.return_to_player(ctx);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if activity::status_button(ui, self.library_active() && !self.guide.active()).clicked() {
                    self.open_session_activity();
                }
                let down = self
                    .rows
                    .iter()
                    .fold(0u64, |a, r| a.saturating_add(r.download_bps));
                let up = self
                    .rows
                    .iter()
                    .fold(d.engine.created_upload_bps(), |a, r| a.saturating_add(r.upload_bps));
                ui.label(
                    RichText::new(tf("Subida  {0}/s", &[&bytes(up)]))
                        .size(12.)
                        .color(colors.secondary),
                );
                ui.separator();
                ui.label(
                    RichText::new(tf("Bajada  {0}/s", &[&bytes(down)]))
                        .size(12.)
                        .color(colors.secondary),
                );
                ui.separator();
                ui.add_enabled_ui(self.library_active(), |ui| {
                    self.bandwidth_menu(ui, ctx, d);
                });
            });
        });
    }

    fn table(&mut self, ui: &mut Ui, ctx: &Context, d: &Arc<Desktop>, sidebar: bool, queue_enabled: bool, queue_size: usize) -> usize {
        let colors = Palette::of(ui);
        let current_view = self.view.unwrap_or_default();
        let categories = self.nav.names().next().is_some();
        // A detached Settings window may still be saving or rolling back
        // this file. Keep search and the transfer list usable throughout.
        let editable = self.pending_view_save.is_none();
        self.resolve_transfer_order(current_view, queue_enabled, categories);
        let previous_order = self.order;
        let mut enter_results = false;
        let mut search_changed = false;
        let mut next_view = current_view;
        ui.horizontal(|ui| {
            ui.heading(
                RichText::new(tr("Transferencias"))
                    .size(21.)
                    .color(colors.ink),
            );
            self.continue_menu(ui, ctx, d);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let search_id = egui::Id::new("buscar-transferencia");
                let label = tr("Vista");
                let font = egui::TextStyle::Button.resolve(ui.style());
                let text = ui.painter().layout_no_wrap(label.to_owned(), font, colors.ink).size().x;
                let gap = ui.spacing().item_spacing.x;
                let width = (ui.available_width() - text - 2. * TEXT_BUTTON_INSET - 12. - CONTROL_HEIGHT - 3. * gap)
                    .clamp(92., 196.);
                if !egui::Popup::is_any_open(ctx) && !self.guide.active() {
                    enter_results = down_from_search(ui, search_id, &mut self.search_composing);
                }
                search_changed = transfer_search::field(ui, search_id, &mut self.search, width);
                if search_changed {
                    self.sync_transfer_selection();
                }
                if file_finder::open_button(ui).clicked() {
                    self.open_file_finder();
                }
                // Reserve the space below Search for the child menu. If it
                // opens to the left it covers the direction button.
                if !editable {
                    ui.disable();
                }
                let view_button = menu_anchor(ui, label, TEXT_BUTTON_INSET);
                egui::Popup::menu(&view_button).align(egui::emath::RectAlign::BOTTOM_END).show(|ui| {
                    if !editable {
                        ui.close();
                        return;
                    }
                    let peers = tr("Mostrar seeders y leechers");
                    let font = egui::TextStyle::Button.resolve(ui.style());
                    let text = ui.painter().layout_no_wrap(peers.to_owned(), font, colors.ink).size().x;
                    ui.set_width((text.ceil() + 42.).max(224.));
                    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                    ui.spacing_mut().item_spacing.y = 4.;
                    if let Some(order) = self.order.menu(ui, queue_enabled, categories, current_view.peer_columns) {
                        self.queue_preview = None;
                        next_view.order = order;
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(tr("Densidad de filas"))
                            .small()
                            .color(colors.secondary),
                    );
                    let comfortable = ui.radio_value(&mut next_view.compact, false, tr("Cómoda"));
                    let compact = ui.radio_value(&mut next_view.compact, true, tr("Compacta"));
                    if comfortable.clicked() || compact.clicked() {
                        ui.close();
                    }
                    ui.separator();
                    if ui.checkbox(&mut next_view.peer_columns, peers).changed() {
                        ui.close();
                    }
                });
            });
        });
        if !sidebar && let Some(action) = self.nav.compact_bar(ui, queue_enabled) {
            self.category_action(action, d);
        }
        self.search_query.update(&self.search);
        let recovery_count = self.metadata_recovery_panel(ui, ctx, d);
        ui.add_space(6.);
        let width = ui.available_width();
        self.resolve_transfer_order(next_view, queue_enabled, categories);
        let columns = transfer_columns::layout(ui, queue_enabled, categories, next_view.peer_columns, self.order.column, tr);
        let (head, _) = ui.allocate_exact_size(vec2(width, 24.), Sense::hover());
        ui.painter().rect_filled(head, 0., colors.toolbar);
        let mut x = head.left();
        for &(sort, label, w) in &columns {
            let area = Rect::from_min_size(pos2(x, head.top()), vec2(w, 24.));
            if sort == Sort::Queue {
                crate::guide::mark(ctx, crate::guide::Spot::Queue, area);
            }
            x += w;
            let right = !matches!(
                sort,
                Sort::Name | Sort::State | Sort::Progress | Sort::Category
            );
            let color = if sort == self.order.column { colors.oxide } else { colors.secondary };
            let text = cell(ui, area, label, color, 12., right);
            if sort == self.order.column {
                let center = if right {
                    text.left() - 6.
                } else {
                    text.right() + 7.
                };
                let y = area.center().y;
                let dy = if self.order.descending { 1.6 } else { -1.6 };
                ui.painter()
                    .with_clip_rect(area.intersect(ui.clip_rect()))
                    .add(egui::Shape::line(
                        vec![
                            pos2(center - 3., y - dy),
                            pos2(center, y + dy),
                            pos2(center + 3., y - dy),
                        ],
                        Stroke::new(1.35, color),
                    ));
            }
            let sense = if editable { Sense::click() } else { Sense::hover() };
            let response = ui.interact(area, ui.id().with(sort), sense);
            if response.has_focus() {
                ui.painter().rect_stroke(area.shrink(0.5), 2., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
            }
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, editable, label));
            if sort == self.order.column {
                use egui::accesskit::SortDirection;
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_sort_direction(if self.order.descending { SortDirection::Descending } else { SortDirection::Ascending });
                });
            }
            if editable && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tf("Ordenar por {0}", &[&label.to_lowercase()]))
                .clicked()
            {
                self.queue_preview = None;
                self.order = self.order.click(sort);
                next_view.order = self.order;
            }
        }
        if next_view != current_view {
            match next_view.save(&d.state_dir) {
                Ok(()) => self.view = Some(next_view),
                Err(error) => {
                    self.resolve_transfer_order(current_view, queue_enabled, categories);
                    self.error = Some(tf("No se pudo guardar la vista. {0}", &[&error]));
                }
            }
        }
        let view = self.view.unwrap_or_default();
        if self.selected.is_none() && !self.transfers.hashes.is_empty() {
            self.transfers = TransferSelection::default();
        }
        self.refresh_group_waits(&d.engine);
        let (selection_count, can_pause, can_resume) = self.group_actions();
        let group_moves = self.queue_moves(selection_count, queue_size);
        let mut rows: Vec<_> = self.rows.iter().filter(|r| self.transfer_visible(r)).collect();
        let visible = rows.len() + recovery_count;
        let row_state = table_state_labels(&self.verification, &d.engine.space_waits);
        self.sort_transfer_rows(&mut rows, &row_state);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("rt-first-visible"),
                rows.first().map(|r| r.id),
            )
        });
        if !rows.is_empty() {
            crate::guide::mark(
                ctx,
                crate::guide::Spot::Table,
                Rect::from_min_max(head.left_top(), ui.clip_rect().max),
            );
        }
        let mut chosen = None;
        let mut gesture = None;
        let mut next_focus = None;
        let mut group_paused = None;
        let mut group_reorder = None;
        let mut group_limits = false;
        let mut remove_group = false;
        let mut previous_menu = self.open_menu.take();
        let mut shown_menu = None;
        let mut category_action = None;
        let inline_category = !view.compact
            && self.nav.names().next().is_some()
            && !columns.iter().any(|(col, _, _)| *col == Sort::Category);
        let viewport = transfer_viewport::TransferViewport::new(
            ui.available_height(), ui.spacing().item_spacing.y, view.compact, inline_category,
        );
        let row_height = viewport.height;
        let focused_row = viewport.focus_target(ui, &rows);
        let reveal = self.notice_row.take();
        let mut reveal_next = None;
        if reveal.is_some() && self.playback_file_to_reveal.is_some() {
            ctx.request_repaint();
        }
        let target = if (enter_results || search_changed) && !rows.is_empty() {
            Some(0)
        } else if let Some(hash) = &reveal {
            rows.iter().position(|row| row.info_hash == *hash)
        } else if previous_order != self.order {
            // Reveal the current transfer once, without taking focus from the header.
            self.selected.and_then(|id| rows.iter().position(|row| row.id == id))
        } else {
            focused_row
        };
        viewport.scroll(ui, target, rows.len())
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for idx in range.clone() {
                    let row = rows[idx];
                    let name = self.nav.display_name(row);
                    let selected = self.transfers.hashes.contains(&row.info_hash);
                    let grouped = selection_count > 1 && selected;
                    let position = row.queue_position.filter(|_| queue_enabled);
                    let place = if grouped { group_moves } else { position.map(|p| queue::Moves::single(p, queue_size)) };
                    let (_, area) = ui.allocate_space(vec2(ui.available_width(), row_height));
                    let response = ui.interact(
                        area,
                        transfer_viewport::row_id(row),
                        Sense::click(),
                    );
                    if (enter_results && idx == 0) || reveal.as_ref() == Some(&row.info_hash)
                        || response.clicked() || response.secondary_clicked() {
                        response.request_focus();
                    }
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            selected,
                            name,
                        )
                    });
                    ui.ctx().accesskit_node_builder(response.id, |node| {
                        if columns.iter().any(|(c, _, _)| matches!(c, Sort::Received | Sort::Sent | Sort::Ratio)) {
                            node.set_value(transfer_columns::payload_description(row));
                        }
                        let mut description = self.verification.progress(row)
                            .unwrap_or_else(|| row_state(row).to_owned());
                        if name != row.name {
                            description.push_str(" · ");
                            description.push_str(&tf("Nombre original · {0}", &[&row.name]));
                        }
                        if !row.progress_available {
                            description.push_str(" · ");
                            description.push_str(tr("Sin verificar"));
                        }
                        node.set_description(match position {
                            Some(p) => format!("{description} · {}", tf("Puesto {0} de {1}", &[&p, &queue_size])),
                            None => description,
                        });
                    });
                    if selected {
                        ui.painter().rect_filled(area, 0., colors.selected);
                        ui.painter().rect_filled(
                            Rect::from_min_size(area.min, vec2(2.5, area.height())),
                            0.,
                            colors.oxide,
                        );
                    } else if response.hovered() {
                        ui.painter().rect_filled(area, 0., colors.toolbar);
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            area.shrink(0.5),
                            1.,
                            Stroke::new(1., colors.oxide),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.painter().hline(
                        area.x_range(),
                        area.bottom(),
                        Stroke::new(0.7, colors.hover),
                    );
                    let mut x = area.left();
                    for &(col, _, w) in &columns {
                        let rect = Rect::from_min_size(pos2(x, area.top()), vec2(w, area.height()));
                        x += w;
                        if col == Sort::Name
                            && inline_category
                            && let Some(category) = self.nav.category(&row.info_hash)
                        {
                            let middle = rect.center().y + 3.;
                            cell(
                                ui,
                                Rect::from_min_max(rect.min, pos2(rect.right(), middle)),
                                name,
                                colors.ink,
                                13.,
                                false,
                            );
                            cell(
                                ui,
                                Rect::from_min_max(
                                    pos2(rect.left(), middle - 2.),
                                    rect.right_bottom() - vec2(0., 2.),
                                ),
                                category,
                                colors.secondary,
                                11.,
                                false,
                            );
                            continue;
                        }
                        if col == Sort::Progress {
                            if !row.progress_available {
                                cell(ui, rect, tr("Sin verificar"), colors.secondary, 12., true);
                                continue;
                            }
                            let done = transfer_order::visible_progress(&self.verification, row);
                            let f = progress_fraction(done, row.total_bytes).clamp(0., 1.) as f32;
                            let middle = rect.center().y;
                            let bar = Rect::from_min_size(
                                pos2(rect.left() + 8., middle - 2.),
                                vec2(35., 4.),
                            );
                            ui.painter().rect_filled(bar, 2., colors.line);
                            if f > 0. {
                                ui.painter().rect_filled(
                                    Rect::from_min_size(bar.min, vec2(35. * f, 4.)),
                                    2.,
                                    colors.oxide,
                                );
                            }
                            cell(
                                ui,
                                rect,
                                &progress_label(
                                    done,
                                    row.total_bytes,
                                    row.state == "complete",
                                ),
                                colors.ink,
                                12.,
                                true,
                            );
                            continue;
                        }
                        let value = match col {
                            Sort::Name => name.to_owned(),
                            Sort::Queue => row.queue_position.map_or_else(|| "—".into(), |pos| pos.to_string()),
                            Sort::State => row_state(row).to_owned(),
                            Sort::Category => {
                                self.nav.category(&row.info_hash).unwrap_or("—").to_owned()
                            }
                            Sort::Seeds | Sort::Leeches => col.peer_count(row)
                                .map_or_else(|| "—".into(), |n| n.to_string()),
                            Sort::Rate => format!("{}/s", bytes(row.download_bps)),
                            Sort::Upload => format!("{}/s", bytes(row.upload_bps)),
                            Sort::Size => bytes(row.total_bytes),
                            Sort::Remaining => remaining(row).map_or_else(|| "—".into(), format_remaining),
                            Sort::Received | Sort::Sent | Sort::Ratio => transfer_columns::payload_label(col, row),
                            _ => unreachable!(),
                        };
                        cell(
                            ui,
                            rect,
                            &value,
                            if col == Sort::Name {
                                colors.ink
                            } else {
                                colors.secondary
                            },
                            transfer_columns::ROW_FONT,
                            !matches!(col, Sort::Name | Sort::State | Sort::Category),
                        );
                    }
                    if let Some((target, action)) = transfer_selection::keyboard(&response, idx, rows.len() - 1, viewport.rows) {
                        gesture = Some((target, action));
                        if target != idx {
                            let hash = &rows[target].info_hash;
                            if !range.contains(&target) || target.abs_diff(idx) > 1 {
                                // Only the next frame will contain this row's
                                // accessibility node. Focus it when it is drawn.
                                reveal_next = Some(hash.clone());
                            } else {
                                next_focus = Some(egui::Id::new(("transferencia", hash)));
                                let step = row_height + ui.spacing().item_spacing.y;
                                let offset = (target as f32 - idx as f32) * step;
                                ui.scroll_to_rect(area.translate(vec2(0., offset)), None);
                            }
                        }
                    } else if response.secondary_clicked() {
                        gesture = Some((idx, Gesture::Focus));
                    } else if let Some(action) = row_action(&response, place) {
                        match action {
                            RowAction::Select if response.clicked() => gesture = Some((idx, Gesture::from_click(&response))),
                            RowAction::Select if !ui.input(|i| i.pointer.any_down()) => {
                                gesture = Some((idx, Gesture::Focus));
                            }
                            RowAction::Select => {}
                            RowAction::Play if response.double_clicked() => {
                                let click = Gesture::from_click(&response);
                                if click == Gesture::Only {
                                    chosen = Some((row.id, RowAction::Play));
                                } else {
                                    gesture = Some((idx, click));
                                }
                            }
                            RowAction::Toggle if selection_count > 1 => {
                                if can_pause || can_resume {
                                    group_paused = Some((can_pause, self.transfers.command_id()));
                                }
                            }
                            RowAction::Remove if selection_count > 1 => remove_group = true,
                            RowAction::Queue(queue::Command::Reorder(direction)) if grouped => group_reorder = Some(direction),
                            _ if selection_count > 1 || !selected => {}
                            RowAction::Toggle => {
                                let wait = d.engine.space_wait_key(row.id, &row.info_hash);
                                chosen = Some((row.id, wait.map_or(RowAction::Toggle, RowAction::CancelWait)));
                            }
                            action => chosen = Some((row.id, action)),
                        }
                    }
                    let popup_id = egui::Popup::default_response_id(&response);
                    // Invoking a toolbar action through accessibility doesn't send
                    // an outside click. A popup must not outlive its disabled row.
                    if !response.enabled() {
                        if egui::Popup::is_id_open(ctx, popup_id) {
                            egui::Popup::close_id(ctx, popup_id);
                        }
                        continue;
                    }
                    let open_from_keyboard = response.has_focus() && !egui::Popup::is_any_open(ctx)
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10));
                    if open_from_keyboard {
                        egui::Popup::open_id(ctx, popup_id);
                        gesture = Some((idx, Gesture::Focus));
                    }
                    let keyboard_menu = !response.secondary_clicked() && egui::Popup::is_id_open(ctx, popup_id)
                        && egui::Popup::position_of_id(ctx, popup_id).is_none();
                    let mut popup = egui::Popup::context_menu(&response);
                    if keyboard_menu {
                        popup = popup.at_position(area.left_bottom());
                    }
                    let restore_focus = keyboard_menu && ui.input(|i| i.key_pressed(Key::Escape));
                    let mut focus_first = keyboard_menu && !restore_focus
                        && ui.memory(|m| m.has_focus(response.id) || m.focused().is_none());
                    let menu = popup.show(|ui| {
                        let group = grouped.then_some(&self.transfers);
                        let mut menu = previous_menu.take()
                            .filter(|m| m.popup == popup_id && !open_from_keyboard && !response.secondary_clicked())
                            .unwrap_or_else(|| transfer_menu::OpenMenu::capture(popup_id, &d.engine, row, &rows, group));
                        if !menu.matches(row, group) || (!grouped && !menu.same_wait(&d.engine, row)) {
                            ui.close();
                            return;
                        }
                        transfer_menu::layout(ui);
                        if grouped {
                            for (paused, enabled, label) in [
                                (true, can_pause, tr("Pausar selección")),
                                (false, can_resume, tr("Reanudar selección")),
                            ] {
                                let glyph = if paused { Icon::Pause } else { Icon::Resume };
                                let button = transfer_menu::command(ui, glyph, enabled && !self.busy, label, None);
                                if focus_first && button.enabled() {
                                    button.request_focus();
                                    focus_first = false;
                                }
                                if button.clicked() {
                                    if menu.current(&d.engine) {
                                        group_paused = Some((paused, self.transfers.command_id()));
                                    }
                                    ui.close();
                                }
                            }
                            if let Some(direction) = queue::order_submenu(ui, group_moves) {
                                if menu.current(&d.engine) {
                                    group_reorder = Some(direction);
                                }
                            }
                            let limits = transfer_menu::command(ui, Icon::Speed, !self.busy, tr("Límites de velocidad…"), None);
                            if focus_first && limits.enabled() {
                                limits.request_focus();
                                focus_first = false;
                            }
                            if limits.clicked() {
                                group_limits = true;
                                ui.close();
                            }
                            ui.separator();
                            let hashes: Vec<_> = self.transfers.hashes.iter().map(String::as_str).collect();
                            if focus_first && ui.is_enabled() {
                                let category = ui.next_auto_id();
                                ui.memory_mut(|m| m.request_focus(category));
                            }
                            if let Some(action) = self.nav.assignment_menu(ui, &hashes) {
                                category_action = Some(action);
                            }
                            ui.separator();
                            menu.copy_buttons(ui, !self.busy, None);
                            ui.separator();
                            if transfer_menu::command(ui, Icon::Remove, !self.busy, tr("Quitar transferencias…"), None).clicked() {
                                remove_group = true;
                                ui.close();
                            }
                        } else {
                            let place = place.filter(|_| can_download_now(row) || queue_size > 1);
                            if let Some(action) = self.single_menu(ui, &d.engine, row, place, focus_first, &mut category_action, &mut menu) {
                                chosen = Some((row.id, action));
                            }
                        }
                        shown_menu = Some(menu);
                    });
                    if restore_focus || menu.is_some_and(|menu| {
                        menu.response.should_close() && !menu.response.clicked_elsewhere()
                    }) {
                        next_focus = Some(response.id);
                    }
                    response.on_hover_ui(|ui| transfer_columns::summary(ui, row, name, &columns));
                }
            });
        drop(row_state);
        if let Some(menu) = &shown_menu && let Some(field) = menu.copy {
            match menu.copy_selected(ctx, &d.engine, &rows, &self.nav, field) {
                Ok(notice) => self.copy_notice = Some(notice.timed(ctx)),
                Err(message) => {
                    self.copy_notice = None;
                    self.error = Some(message.to_owned());
                }
            }
            shown_menu = None;
        }
        self.open_menu = shown_menu;
        if let Some(menu) = previous_menu {
            // Scrolling or a live filter can also remove the anchor itself.
            if egui::Popup::is_id_open(ctx, menu.popup) {
                egui::Popup::close_id(ctx, menu.popup);
            }
        }
        self.notice_row = reveal_next;
        if enter_results && !rows.is_empty() {
            gesture = Some((0, Gesture::Only));
        }
        if let Some((idx, action)) = gesture {
            self.transfers.apply(&rows, idx, action);
            let id = rows.iter().find(|row| self.transfers.primary.as_ref() == Some(&row.info_hash)).map(|row| row.id);
            self.inspect_transfer(id);
            self.refresh(ctx, d);
            ctx.request_repaint();
        }
        if let Some(focus) = next_focus {
            ctx.memory_mut(|memory| memory.request_focus(focus));
        }
        if remove_group {
            self.remove(ctx, d);
        }
        if group_limits {
            // The single-row action would collapse the selection before opening.
            self.open_group_limits(d);
        }
        if let Some((paused, group)) = group_paused && group == self.transfers.command_id() {
            self.set_group_paused(ctx, d, paused);
        }
        if visible == 0 {
            let rect = ui.clip_rect();
            if self.rows.is_empty() && self.nav.missing.is_empty() && self.nav.scope == categories::Scope::default() {
                let y = (head.bottom() + (rect.bottom() - head.bottom()) * 0.42).max(head.bottom() + 24.);
                icon(
                    ui,
                    Rect::from_center_size(pos2(rect.center().x, y - 24.), vec2(22., 22.)),
                    Icon::Folder,
                    colors.oxide,
                );
                ui.painter().text(
                    pos2(rect.center().x, y),
                    Align2::CENTER_CENTER,
                    tr("Arrastra un archivo .torrent aquí"),
                    FontId::proportional(17.),
                    colors.secondary,
                );
                if y + 39. < rect.bottom() {
                    let guide = ui.put(
                        Rect::from_center_size(pos2(rect.center().x, y + 27.), vec2(155., 24.)),
                        egui::Button::new(tr("Guía rápida (F1)")).frame(false),
                    );
                    if guide.clicked() {
                        self.start_library_guide(ctx);
                    }
                }
            } else {
                self.empty_transfer_list(ui, head.bottom());
            }
        }
        if let Some(direction) = group_reorder {
            self.reorder_selected(ctx, d, direction);
        }
        if let Some((id, action)) = chosen {
            self.select(id);
            if let RowAction::Inspect(tab) = &action {
                self.recovery_view.prefer_content();
                self.playback_file_to_reveal = None;
                self.tab = *tab;
                self.last_read = None;
            }
            self.refresh(ctx, d);
            match action {
                RowAction::Inspect(_) => {}
                RowAction::Advanced(command) => self.advanced_command(ctx, d, command),
                RowAction::Play => self.play(ctx, d, None),
                RowAction::Scenes => self.open_saved_scenes(d),
                RowAction::Toggle => self.primary_action(ctx, d, None),
                RowAction::CancelWait(key) => self.primary_action(ctx, d, Some(key)),
                RowAction::Verify => self.verify_selected(ctx, d),
                RowAction::RecoverFromFolder => self.choose_recovery_folder(ctx, d),
                RowAction::Share => self.share_selected(d),
                RowAction::Rename => self.rename_selected(d),
                RowAction::SpeedLimits => self.open_transfer_limits(d),
                RowAction::Queue(command) => self.change_queue(ctx, d, command),
                RowAction::Remove => self.remove(ctx, d),
                RowAction::Select => {}
            }
            ctx.request_repaint();
        }
        if let Some(action) = category_action {
            self.category_action(action, d);
        }
        visible
    }
}
