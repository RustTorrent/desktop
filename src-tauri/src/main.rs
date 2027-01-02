#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bandwidth;
#[cfg(target_os = "linux")]
mod desktop_theme;
mod diagnostics;
mod engine;
mod field_input;
mod folders;
mod guide;
mod i18n;
mod imports;
mod library_ui;
mod network_settings;
mod notices;
mod path_search;
mod player;
mod removal;
mod shell_open;
mod shell_wake;
mod space_wait;
mod startup;
mod stream;
mod subtitle_match;
mod swarm;
mod torrent_export;
mod trackers;
#[cfg(windows)]
mod update_handoff;
#[cfg(windows)]
mod update_recovery;
mod updates;
mod usage;
mod watch;
#[cfg(windows)]
mod windows_file;
#[cfg(windows)]
mod windows_media;
#[cfg(windows)]
mod windows_session;
#[cfg(windows)]
mod windows_startup;
#[cfg(windows)]
mod windows_taskbar;
#[cfg(windows)]
mod windows_tray;

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result};
use eframe::egui;
use engine::Engine;
use network_settings::NetworkSettings;

const CONTROL_HEIGHT: f32 = 32.;

struct Desktop {
    engine: Engine,
    downloads: PathBuf,
    network: NetworkSettings,
    runtime: tokio::runtime::Handle,
    resources: PathBuf,
    state_dir: PathBuf,
    restart: AtomicBool,
}

#[derive(Clone)]
struct WatchFile {
    id: usize,
    index: usize,
    hash: String,
    name: String,
    audio_only: bool,
}

fn message(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn system_font(ctx: &egui::Context) {
    #[cfg(windows)]
    let paths = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .into_iter()
        .map(|dir| dir.join("Fonts/segoeui.ttf"))
        .collect::<Vec<_>>();
    #[cfg(target_os = "linux")]
    let paths = [
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]
    .map(PathBuf::from);
    if let Some(data) = paths.iter().find_map(|file| fs::read(file).ok()) {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "System UI".into(),
            Arc::new(egui::FontData::from_owned(data)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "System UI".into());
        ctx.set_fonts(fonts);
    }
}

struct Application {
    #[cfg(windows)]
    windows: windows_session::Session,
    #[cfg(windows)]
    taskbar: Option<windows_taskbar::Taskbar>,
    #[cfg(target_os = "linux")]
    desktop_theme: desktop_theme::Monitor,
    desktop: Arc<Desktop>,
    library: library_ui::LibraryUi,
    player: Option<watch::Watch>,
    shell_editor: Option<egui::ViewportId>,
    #[cfg(windows)]
    tray_monitor: windows_session::Monitor,
}

impl Application {
    fn open(
        shared: Arc<Desktop>,
        _ctx: &egui::Context,
        _frame: &eframe::Frame,
        #[cfg(windows)] windows: windows_session::Session,
    ) -> Self {
        let mut library = library_ui::LibraryUi::new();
        #[cfg(windows)]
        if let Some(result) = update_recovery::take_result(&shared.state_dir)
            .or_else(update_recovery::relaunch_result) {
            library.resume_after_update(result);
        }
        library.review_last_crash();
        library.start_update_monitor(_ctx, &shared);
        library.usage = usage::start(&shared.state_dir, &shared.runtime);
        #[cfg(windows)]
        let tray_monitor = windows_session::Monitor::start(
            windows.bridge.clone(),
            shared.clone(),
            library.notices.clone(),
            _ctx.clone(),
        );
        #[cfg(target_os = "linux")]
        let repaint = _ctx.clone();
        Self {
            #[cfg(windows)]
            windows,
            #[cfg(windows)]
            taskbar: windows_taskbar::Taskbar::attach(_frame),
            #[cfg(target_os = "linux")]
            desktop_theme: desktop_theme::Monitor::start(&shared.runtime, repaint),
            desktop: shared,
            library,
            player: None,
            shell_editor: None,
            #[cfg(windows)]
            tray_monitor,
        }
    }

    fn shell_open(&mut self, ctx: &egui::Context, files: Vec<shell_open::OpenItem>) {
        let opening_files = !files.is_empty();
        let target = self.library.queue_items(files);
        self.shell_editor = (target != egui::ViewportId::ROOT).then_some(target);
        if self.shell_editor.is_some() {
            // A detached editor can remain open alongside the embedded player.
            ctx.request_repaint();
            return;
        }
        if opening_files
            && let Some(watch) = self.player.as_mut()
            && !watch.detached
        {
            watch.set_detached(ctx, true);
        }
        reveal_library_window(ctx);
    }
}

fn reveal_library_window(ctx: &egui::Context) {
    reveal_window(ctx, egui::ViewportId::ROOT);
}

fn reveal_window(ctx: &egui::Context, viewport: egui::ViewportId) {
    use egui::ViewportCommand::{Focus, Minimized, Visible};
    for command in [Visible(true), Minimized(false), Focus] {
        ctx.send_viewport_cmd_to(viewport, command);
    }
}

impl eframe::App for Application {
    #[cfg(target_os = "linux")]
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        input.system_theme = self.desktop_theme.current().or(input.system_theme);
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            // A restore queued during an update check must win before the
            // result can commit a background installation in this frame.
            self.windows.take_action(ctx);
            self.library.hidden_in_tray = self.windows.background_idle();
            self.windows.begin_frame(ctx, &mut self.library);
            if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true))))
                && let Some(result) = update_recovery::take_result(&self.desktop.state_dir)
            {
                self.library.resume_after_update(result);
            }
        }
        // A native confirmation can finish while either player window is visible.
        // A rejected removal leaves its original session alive.
        if self.player.as_ref().is_some_and(|watch| !watch.transfer_is_current()) {
            self.player.take();
            ctx.request_repaint();
        }
        self.library.detached_file = self
            .player
            .as_ref()
            .filter(|w| w.detached)
            .map(watch::Watch::current_file);
        if self.library.detached_file.is_some() || self.player.is_none() {
            #[cfg(windows)]
            // Raise the manager after the frame that demotes the pinned player.
            let requested_destination = self.library.tray_destination.is_some()
                || self.library.opening_player_inspector();
            if let Some(queue) = self.library.show(ctx, &self.desktop) {
                let detached = self.library.detached_file.as_ref();
                if detached.is_some_and(|f| queue.starts_with(f))
                    && self.player.as_ref().is_some_and(watch::Watch::transfer_is_current)
                {
                    if let Some(watch) = &mut self.player {
                        watch.start_existing(queue.start, ctx);
                    }
                    self.library.return_to_player(ctx);
                } else {
                    self.player.take();
                    let mut watch = watch::Watch::new(queue, &self.desktop, ctx, frame);
                    watch.detached = detached.is_some();
                    self.player = Some(watch);
                    ctx.request_repaint();
                }
            }
            if let Some(watch) = &mut self.player && watch.detached {
                if watch.show_detached(ctx, self.library.yield_player_pin()) {
                    self.player.take();
                    ctx.request_repaint();
                } else if let Some(request) = &watch.inspect_transfer {
                    // The detached viewport now exists. Give focus to the manager after
                    // showing it, including when playback previously occupied the main window.
                    if !request.is_current(&self.desktop.engine) {
                        watch.inspect_transfer = None;
                    } else if self.library.reveal_playback_transfer(&request.file, request.target) {
                        watch.inspect_transfer = None;
                        #[cfg(windows)]
                        self.windows.bridge.shell_open();
                        reveal_library_window(ctx);
                        ctx.request_repaint();
                    }
                }
            }
            #[cfg(windows)]
            if requested_destination && self.library.tray_destination.is_none() && self.library.manager_has_destination() {
                self.windows.destination_opened(ctx);
            }
        } else if let Some(watch) = &mut self.player {
            if self.library.poll_playback_progress(ctx, &self.desktop) {
                watch.detach_for_library(ctx);
                ctx.request_repaint();
            } else if watch.show(ctx) {
                self.player.take();
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                ctx.request_repaint();
            }
        }
        #[cfg(windows)]
        {
            self.windows.update(ctx, &mut self.library);
            if let Some(player) = &mut self.player {
                player.set_hidden_in_tray(self.windows.bridge.is_hidden());
            }
        }
        if let Some(viewport) = self.shell_editor.take()
            && self.library.has_editor_window(viewport)
        {
            #[cfg(windows)]
            if self.library.hidden_in_tray {
                // The native restore first brings back the manager and its child windows.
                // Give focus to the requested editor on the following visible frame.
                self.shell_editor = Some(viewport);
                ctx.request_repaint();
            } else {
                reveal_window(ctx, viewport);
            }
            #[cfg(not(windows))]
            reveal_window(ctx, viewport);
        }
        #[cfg(windows)]
        if let Some(taskbar) = &mut self.taskbar {
            taskbar.update(self.library.taskbar_progress);
        }
    }
}

fn focus_player(ctx: &egui::Context) {
    ctx.send_viewport_cmd_to(watch::window_id(), egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd_to(watch::window_id(), egui::ViewportCommand::Focus);
}

impl Drop for Application {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.tray_monitor.finish(&self.desktop.runtime);
        self.player.take();
    }
}

fn resources() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(appdir) = std::env::var_os("APPDIR") {
        return Ok(PathBuf::from(appdir).join("usr/lib/RustTorrent"));
    }
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("Ruta de aplicación incompleta")?;
    Ok(dir.to_owned())
}

fn profile_directory(data_override: Option<&Path>) -> Result<PathBuf> {
    Ok(match data_override {
        Some(dir) => {
            anyhow::ensure!(dir.is_absolute(), "La ruta del perfil debe ser absoluta");
            dir.to_owned()
        }
        None => dirs::data_local_dir()
            .context("Carpeta de datos del usuario no disponible")?
            .join("app.rusttorrent.desktop"),
    })
}

fn start() -> Result<()> {
    let data_override = std::env::var_os("RUSTTORRENT_DATA_DIR").map(PathBuf::from);
    let state_dir = profile_directory(data_override.as_deref())?;
    fs::create_dir_all(&state_dir)?;
    #[cfg(windows)]
    let cleanup = update_recovery::on_relaunch(&state_dir);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join("session.lock"))?;
    let primary = shell_open::try_session_lock(&lock)?;
    let mut diagnostics = None;
    let result = (|| {
        i18n::init(&state_dir);
        let inbox = state_dir.join("open-requests");
        let args: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
        #[cfg(windows)]
        let background =
            args.len() == 1 && args[0] == std::path::Path::new(windows_startup::TRAY_FLAG);
        #[cfg(not(windows))]
        let background = false;
        let initial = shell_open::arguments(args, &std::env::current_dir()?);
        #[cfg(windows)]
        if update_handoff::installation_in_progress(&state_dir)? {
            if !background { shell_open::publish(&inbox, &initial)?; }
            return Ok(false);
        }
        if !primary {
            if background || shell_open::deliver(&inbox, &initial, &lock)? == shell_open::Handoff::Queued {
                return Ok(false);
            }
            // The previous manager might have handed its update to the
            // supervisor while this sender was waiting for the session lock.
            #[cfg(windows)]
            if update_handoff::installation_in_progress(&state_dir)? { return Ok(false); }
        }
        // Only the process that now owns the lock may open the engine or
        // create its diagnostic session. A takeover reads its items from disk.
        #[cfg(windows)]
        library_ui::initialize_windows_view(&state_dir)?;
        diagnostics = diagnostics::Session::start(&state_dir).ok();
        fs::create_dir_all(&inbox)?;
        if primary && !initial.is_empty() {
            shell_open::publish(&inbox, &initial)?;
        }
        run_primary(state_dir, data_override, inbox, background)
    })();
    if let Some(session) = diagnostics.as_mut() {
        if result.is_err() {
            diagnostics::startup_failed();
        }
        session.finish();
    }
    drop(lock);
    #[cfg(windows)]
    if let Some(cleanup) = cleanup {
        let _ = cleanup.join();
    }
    if result? {
        let executable = std::env::current_exe()?;
        #[cfg(target_os = "linux")]
        let executable = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .unwrap_or(executable);
        let mut restart = std::process::Command::new(executable);
        #[cfg(windows)]
        update_recovery::clear_environment(&mut restart);
        restart.spawn()?;
    }
    Ok(())
}

fn library_viewport(background: bool) -> egui::ViewportBuilder {
    // The native caption identifies the running binary, even after a new
    // package is staged. Keep the app ID and eframe name stable across updates.
    egui::ViewportBuilder::default()
        .with_title(concat!("RustTorrent · v", env!("CARGO_PKG_VERSION")))
        .with_visible(!background)
        .with_app_id("app.rusttorrent.desktop")
        .with_inner_size([1120.0, 720.0])
        .with_min_inner_size([680.0, 470.0])
}

#[test]
fn library_caption_identifies_the_running_version_even_when_started_in_the_tray() {
    let expected = format!("RustTorrent · v{}", env!("CARGO_PKG_VERSION"));
    for background in [false, true] {
        let viewport = library_viewport(background);
        assert_eq!(viewport.title.as_deref(), Some(expected.as_str()));
        assert_eq!(viewport.visible, Some(!background));
        assert_eq!(viewport.app_id.as_deref(), Some("app.rusttorrent.desktop"));
    }
}

fn run_primary(
    state_dir: PathBuf,
    data_override: Option<PathBuf>,
    inbox: PathBuf,
    background: bool,
) -> Result<bool> {
    let downloads = data_override
        .as_ref()
        .map(|dir| dir.join("downloads"))
        .unwrap_or_else(|| {
            dirs::download_dir()
                .unwrap_or_else(|| state_dir.clone())
                .join("RustTorrent")
        });
    let network = NetworkSettings::load(&state_dir)?;
    let rt = tokio::runtime::Runtime::new()?;
    let runtime = rt.handle().clone();
    let progress = startup::MoveProgress::default();
    let worker_progress = progress.clone();
    let profile = state_dir.clone();
    let (send, ready) = tokio::sync::oneshot::channel();
    let load = rt.spawn_blocking(move || -> Result<Arc<Desktop>> {
        let engine = runtime.block_on(Engine::new_with_progress(
            downloads.clone(),
            state_dir.join("session"),
            network.incoming_active,
            &worker_progress,
        ))?;
        let desktop = Arc::new(Desktop {
            engine,
            downloads,
            network,
            runtime,
            resources: resources()?,
            state_dir,
            restart: AtomicBool::new(false),
        });
        let _ = send.send(desktop.clone());
        Ok(desktop)
    });
    let display = progress.clone();
    let mut viewport = library_viewport(background);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        viewport_input_hook: Some(field_input::prepare_input),
        vsync: true,
        #[cfg(windows)]
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetupCreateNew {
                instance_descriptor: wgpu::InstanceDescriptor {
                    backends: wgpu::Backends::DX12,
                    ..Default::default()
                },
                // Prefer the integrated GPU on hybrid laptops. DXGI also
                // exposes WARP to wgpu when no hardware adapter can present.
                power_preference: wgpu::PowerPreference::LowPower,
                ..Default::default()
            }
            .into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let shell_runtime = rt.handle().clone();
    let result = eframe::run_native(
        "RustTorrent",
        options,
        Box::new(move |cc| {
            system_font(&cc.egui_ctx);
            library_ui::startup_theme(&cc.egui_ctx, &profile);
            Ok(Box::new(startup::Shell::new(
                ready,
                display,
                inbox,
                &shell_runtime,
                cc,
                #[cfg(windows)]
                background,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"));
    let requested_close = progress.is_cancelled();
    progress.cancel();
    let desktop = match rt.block_on(load)? {
        Ok(desktop) => desktop,
        Err(e) if requested_close && e.downcast_ref::<startup::MoveCancelled>().is_some() => {
            return Ok(false);
        }
        Err(e) => {
            result?;
            return Err(e);
        }
    };
    rt.block_on(watch::finish_remote_playback());
    rt.block_on(desktop.engine.stop());
    let restart = desktop.restart.load(Ordering::SeqCst);
    drop(desktop);
    rt.shutdown_timeout(Duration::from_secs(5));
    result.map(|()| restart)
}

fn main() {
    diagnostics::install_private_panic_hook();
    #[cfg(windows)]
    {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let maintenance = match args.as_slice() {
            [flag] if flag == "--apply-prepared-update" => Some(update_handoff::run_helper()),
            [flag] if flag == "--remove-startup-registration" => Some(windows_startup::set(false)),
            [flag] if flag == "--restore-startup-registration" => {
                Some(windows_startup::restore_if_missing(false))
            }
            [flag] if flag == "--restore-legacy-startup-registration" => {
                Some(windows_startup::restore_if_missing(true))
            }
            [flag, previous] if flag == "--migrate-startup-registration" => {
                Some(windows_startup::migrate(previous.as_ref()))
            }
            _ => None,
        };
        if let Some(result) = maintenance {
            std::process::exit(i32::from(result.is_err()));
        }
    }
    if let Err(e) = start() {
        eprintln!("RustTorrent v{} startup_failed", env!("CARGO_PKG_VERSION"));
        rfd::MessageDialog::new()
            .set_title("RustTorrent")
            .set_description(format!(
                "{}\n\n{}",
                i18n::tr("No se pudo iniciar RustTorrent."),
                i18n::message(&format!("{e:#}"))
            ))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}
