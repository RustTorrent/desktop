use crate::{
    bandwidth::ProfileChoice,
    library_ui::LibraryUi,
    notices::DesktopAlert,
    windows_tray::{NativeTray, Summary, TrayAction, TrayBandwidth, TrayDestination, TrayHandle},
};
use eframe::egui::{self, ViewportCommand, ViewportId};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use tokio::{sync::mpsc, task::JoinHandle};

struct SpeedMenu {
    desktop: Arc<crate::Desktop>,
    choices: mpsc::WeakUnboundedSender<ProfileChoice>,
}

impl TrayBandwidth for SpeedMenu {
    fn status(&self) -> crate::bandwidth::BandwidthStatus {
        self.desktop.engine.bandwidth_status()
    }

    fn select(&self, mode: ProfileChoice) {
        if let Some(choices) = self.choices.upgrade() {
            let _ = choices.send(mode);
        }
    }
}

pub(crate) struct Monitor {
    choices: Option<mpsc::UnboundedSender<ProfileChoice>>,
    worker: JoinHandle<()>,
}

#[derive(Default)]
struct BandwidthNotice {
    failed_at: Option<u64>,
}

impl BandwidthNotice {
    fn observe_save(&mut self, center: &mut crate::notices::Notices, revision: u64) {
        if self.failed_at.is_some_and(|failed| failed != revision) {
            self.failed_at = None;
            let _ = center.bandwidth_result(None);
        }
    }

    fn choice(
        &mut self,
        center: &mut crate::notices::Notices,
        (revision, result): (u64, anyhow::Result<()>),
    ) -> Option<(String, String)> {
        // A Settings save may have fixed a previous failure just before this choice.
        self.observe_save(center, revision);
        let error = result.err()?;
        self.failed_at = Some(revision);
        center.bandwidth_result(Some(crate::i18n::message(&error.to_string())))
    }
}

impl Monitor {
    pub(crate) fn start(
        bridge: Arc<Bridge>,
        desktop: Arc<crate::Desktop>,
        notices: Arc<Mutex<crate::notices::Notices>>,
        ctx: egui::Context,
    ) -> Self {
        let (choices, mut incoming) = mpsc::unbounded_channel();
        if let Some(tray) = bridge.tray.get() {
            tray.set_bandwidth(Arc::new(SpeedMenu {
                desktop: desktop.clone(),
                choices: choices.downgrade(),
            }));
        }
        let runtime = desktop.runtime.clone();
        let worker = runtime.spawn(async move {
            let mut poll = tokio::time::interval(std::time::Duration::from_millis(650));
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_summary = None;
            let mut bandwidth_notice = BandwidthNotice::default();
            loop {
                tokio::select! {
                    choice = incoming.recv() => {
                        let Some(mode) = choice else { break };
                        let result = desktop.engine.choose_profile(mode).await;
                        let alert = bandwidth_notice.choice(&mut notices.lock().unwrap_or_else(|e| e.into_inner()), result);
                        if let Some((title, body)) = alert {
                            bridge.send_alert(DesktopAlert::General { title, body });
                        }
                        if !bridge.is_hidden() {
                            ctx.request_repaint();
                        }
                    }
                    _ = poll.tick() => bridge.poll(
                        &notices, &desktop.engine, &mut last_summary, &mut bandwidth_notice,
                    ),
                }
            }
        });
        Self { choices: Some(choices), worker }
    }

    pub(crate) fn finish(&mut self, runtime: &tokio::runtime::Handle) {
        // The native menu holds a weak sender. Closing the channel drains selections
        // already made before the engine and its session are shut down.
        self.choices.take();
        let _ = runtime.block_on(&mut self.worker);
    }
}

#[derive(Default)]
pub(crate) struct Bridge {
    tray: OnceLock<TrayHandle>,
    hidden: AtomicBool,
}

impl Bridge {
    pub(crate) fn is_hidden(&self) -> bool {
        self.hidden.load(Ordering::Acquire)
    }

    pub(crate) fn shell_open(&self) {
        if self.is_hidden()
            && let Some(tray) = self.tray.get()
        {
            tray.restore();
        }
    }

    pub(crate) fn redraw_if_hidden(&self) {
        if self.is_hidden() && let Some(tray) = self.tray.get() {
            tray.redraw();
        }
    }

    fn poll(
        &self,
        notices: &std::sync::Mutex<crate::notices::Notices>,
        engine: &crate::Engine,
        last_summary: &mut Option<Summary>,
        bandwidth_notice: &mut BandwidthNotice,
    ) {
        let mut center = notices.lock().unwrap_or_else(|e| e.into_inner());
        if bandwidth_notice.failed_at.is_some()
            && let Some(revision) = engine.bandwidth_save_revision()
        {
            bandwidth_notice.observe_save(&mut center, revision);
        }
        if self.is_hidden() && center.needs_sample() {
            center.sample_library(&engine.list(), engine.queue_retrying(), engine.missing_metainfo_count());
        }
        let summary = Summary {
            activity: center.activity.with_seed_rate(engine.created_upload_bps()),
            unread: (!center.history.is_empty()).then(|| center.history.iter().filter(|n| n.unread).count()),
            language: crate::i18n::active(),
        };
        let alert = center.take_alert();
        drop(center);
        if last_summary.replace(summary) != Some(summary)
            && let Some(tray) = self.tray.get()
        {
            tray.summary(summary);
        }
        if let Some(alert) = alert {
            self.send_alert(alert);
        }
    }

    fn send_alert(&self, alert: DesktopAlert) {
        if let Some(tray) = self.tray.get() {
            tray.notify(alert);
        }
    }
}

#[derive(Default)]
pub(crate) struct Session {
    pub(crate) bridge: Arc<Bridge>,
    tray: Option<NativeTray>,
    explained: bool,
    exiting: bool,
    destination: Option<TrayDestination>,
    raise_manager: bool,
}

impl Session {
    pub(crate) fn new(cc: &eframe::CreationContext<'_>, background: bool) -> Self {
        let session = Self {
            tray: NativeTray::new(cc, &cc.egui_ctx).ok(),
            ..Default::default()
        };
        if let Some(tray) = &session.tray {
            let _ = session.bridge.tray.set(tray.handle());
        }
        if background {
            let hidden = session.tray.as_ref().is_some_and(NativeTray::available);
            session.bridge.hidden.store(hidden, Ordering::Release);
            if !hidden {
                cc.egui_ctx
                    .send_viewport_cmd(ViewportCommand::Visible(true));
            }
        }
        session
    }

    pub(crate) fn take_action(&mut self, ctx: &egui::Context) {
        let Some(action) = self.tray.as_ref().and_then(NativeTray::action) else { return };
        match action {
            TrayAction::Show | TrayAction::Open(_) => {
                if let TrayAction::Open(destination) = action {
                    // During startup the library does not exist yet.
                    self.destination = Some(destination);
                }
                self.bridge.hidden.store(false, Ordering::Release);
                set_visible(ctx, true);
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            TrayAction::Exit => {
                self.destination = None;
                self.exiting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    pub(crate) fn destination_opened(&mut self, ctx: &egui::Context) {
        // Windows finishes showing or unpinning the player after the current frame.
        self.raise_manager = true;
        ctx.request_repaint();
    }

    pub(crate) fn begin_frame(&mut self, ctx: &egui::Context, library: &mut LibraryUi) {
        if self.exiting {
            // Quit ends the background update window, but it does not reveal
            // the manager. Do not claim an unseen report on the final frame.
            library.defer_unseen_crash();
            library.tray_destination = None;
            return;
        }
        // A detached editor already defers crash review. Restore the root
        // first so its Focus command cannot cover the editor in this frame.
        if self.destination == Some(TrayDestination::Limits) && library.has_detached_settings() {
            self.raise_manager = false;
            return;
        }
        self.deliver_destination(ctx, library);
        if std::mem::take(&mut self.raise_manager)
            && library.tray_destination.is_none()
            && library.manager_has_destination()
            && !self.bridge.is_hidden()
            && !ctx.input(|i| i.viewport().close_requested())
            && let Some(tray) = &self.tray
        {
            tray.raise_manager();
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    pub(crate) fn background_idle(&self) -> bool {
        !self.exiting && self.bridge.is_hidden()
    }

    fn deliver_destination(&mut self, ctx: &egui::Context, library: &mut LibraryUi) {
        if let Some(destination) = self.destination.take() {
            library.tray_destination = Some(destination);
            ctx.request_repaint();
        }
    }

    pub(crate) fn update(&mut self, ctx: &egui::Context, library: &mut LibraryUi) {
        // Only the detached Settings shortcut waits for the next visible frame.
        if !self.exiting {
            self.deliver_destination(ctx, library);
        }
        let Some(tray) = &self.tray else { return };
        let preferences = library.windows_options();
        tray.set_preferences(preferences);
        if preferences.close_to_tray
            && !self.exiting
            && !library.exit_requested
            && tray.available()
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            library.tray_destination = None;
            self.bridge.hidden.store(true, Ordering::Release);
            set_visible(ctx, false);
            if preferences.notify && !self.explained {
                self.explained = true;
                self.bridge.send_alert(DesktopAlert::General {
                    title: "RustTorrent".into(),
                    body: crate::i18n::tr("Las descargas continúan. Puedes abrir RustTorrent desde su icono junto al reloj.").into(),
                });
            }
        }
    }
}

fn set_visible(ctx: &egui::Context, visible: bool) {
    let viewports = ctx.input(|i| i.raw.viewports.keys().copied().collect::<Vec<_>>());
    for id in viewports.into_iter().filter(|id| *id != ViewportId::ROOT) {
        ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(visible));
    }
    ctx.send_viewport_cmd(ViewportCommand::Visible(visible));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Desktop, Engine, NetworkSettings, bandwidth::Bandwidth, notices::Notices};

    #[test]
    fn a_queued_destination_reaches_the_first_restored_frame_once() {
        let ctx = egui::Context::default();
        let mut library = LibraryUi::new();
        for target in [TrayDestination::Limits, TrayDestination::Notifications] {
            let mut session = Session { destination: Some(target), ..Default::default() };
            session.begin_frame(&ctx, &mut library);
            assert_eq!(library.tray_destination.take(), Some(target));
            session.update(&ctx, &mut library);
            session.begin_frame(&ctx, &mut library);
            assert!(library.tray_destination.is_none());

            // A busy editor can leave a destination pending until the user quits.
            library.tray_destination = Some(target);
            session.exiting = true;
            session.begin_frame(&ctx, &mut library);
            assert!(library.tray_destination.is_none());
        }
    }

    #[test]
    fn hidden_menu_finishes_choices_in_order_before_shutdown() -> anyhow::Result<()> {
        let runtime = tokio::runtime::Runtime::new()?;
        let profile = tempfile::tempdir()?;
        let state = profile.path().join("session");
        let downloads = profile.path().join("downloads");
        let engine = runtime.block_on(Engine::new(downloads.clone(), state.clone(), false))?;
        let initial = Bandwidth { alternative: true, ..Default::default() };
        runtime.block_on(engine.set_bandwidth(initial))?;
        let desktop = Arc::new(Desktop {
            engine, downloads, network: NetworkSettings::load(profile.path())?,
            runtime: runtime.handle().clone(), resources: profile.path().to_owned(),
            state_dir: profile.path().to_owned(), restart: false.into(),
        });
        let bridge = Arc::new(Bridge::default());
        bridge.hidden.store(true, Ordering::Release);
        let mut monitor = Monitor::start(
            bridge.clone(), desktop.clone(), Arc::new(Mutex::new(Notices::default())),
            egui::Context::default(),
        );
        let menu = SpeedMenu { desktop: desktop.clone(), choices: monitor.choices.as_ref().unwrap().downgrade() };
        let manual = menu.status();
        assert!(manual.alternative && !manual.settings.schedule.enabled);
        assert!(manual.next.is_none());
        menu.select(ProfileChoice::Saved(Some(false)));
        menu.select(ProfileChoice::Saved(None));
        monitor.finish(runtime.handle());
        let saved = Bandwidth::load(&state)?;
        assert!(!saved.alternative);
        assert!(saved.schedule.enabled);
        let scheduled = menu.status();
        assert_eq!(scheduled.settings, saved);
        assert!(scheduled.next.is_some_and(|change| change.alternative != scheduled.alternative));
        assert!(bridge.is_hidden());
        runtime.block_on(desktop.engine.stop());
        Ok(())
    }

    #[test]
    fn a_failed_choice_is_visible_once_until_another_choice_succeeds() {
        let mut center = Notices::default();
        let mut notice = BandwidthNotice::default();
        let failed = |revision| (revision, Err(anyhow::anyhow!("Could not save limits")));
        assert!(notice.choice(&mut center, failed(0)).is_some());
        assert!(notice.choice(&mut center, failed(0)).is_none());
        assert_eq!(center.history.len(), 1);
        assert!(notice.choice(&mut center, (1, Ok(()))).is_none());
        assert_eq!(center.history[0].status, crate::notices::NoticeStatus::Resolved);
        assert!(notice.choice(&mut center, failed(1)).is_some());
        // A write from the library followed by another failure before the next poll.
        assert!(notice.choice(&mut center, failed(2)).is_some());
        assert_eq!(center.history[0].status, crate::notices::NoticeStatus::Problem);
        assert_eq!(center.history.len(), 1);
    }

    #[tokio::test]
    async fn only_a_durable_bandwidth_change_resolves_a_failed_tray_choice() -> anyhow::Result<()> {
        use crate::notices::NoticeStatus;
        let profile = tempfile::tempdir()?;
        let state = profile.path().join("session");
        let engine = Engine::new(profile.path().join("downloads"), state.clone(), false).await?;
        let path = state.join("bandwidth.json");
        let bridge = Bridge::default();
        let notices = Mutex::new(Notices::default());
        let mut notice = BandwidthNotice::default();
        let mut summary = None;
        let status = || notices.lock().unwrap().history[0].status;
        for settings in [true, false] {
            let current = engine.bandwidth();
            if path.is_file() { std::fs::remove_file(&path)?; }
            std::fs::create_dir(&path)?;
            let failed = engine.choose_profile(ProfileChoice::Saved(Some(!current.alternative))).await;
            assert!(failed.1.is_err());
            assert!(notice.choice(&mut notices.lock().unwrap(), failed).is_some());

            let same = engine.choose_profile(ProfileChoice::Saved(Some(current.alternative))).await;
            assert!(same.1.is_ok());
            assert!(notice.choice(&mut notices.lock().unwrap(), same).is_none());
            engine.edit_bandwidth(current, current).await?;
            bridge.poll(&notices, &engine, &mut summary, &mut notice);
            assert_eq!(status(), NoticeStatus::Problem);
            std::fs::remove_dir(&path)?;

            if settings {
                engine.edit_bandwidth(current, Bandwidth { upload_kib: 24, ..current }).await?;
            } else {
                engine.set_bandwidth_mode(Some(!current.alternative)).await?;
            }
            assert_eq!(Bandwidth::load(&state)?, engine.bandwidth());
            bridge.poll(&notices, &engine, &mut summary, &mut notice);
            assert_eq!(status(), NoticeStatus::Resolved);
        }
        engine.stop().await;
        Ok(())
    }
}
