use crate::{
    Application, Desktop,
    i18n::{tf, tr},
    shell_open,
};
use eframe::egui;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone)]
enum Phase {
    Copy,
    Verify,
    Cleanup,
}

#[derive(Clone)]
struct Transfer {
    name: String,
    file: Option<Arc<Path>>,
    total: u64,
    done: u64,
    reused: u64,
    phase: Phase,
    pace: PhasePace,
}

#[derive(Clone)]
struct PhasePace {
    sampled: Instant,
    sampled_bytes: u64,
    last_advance: Instant,
    bytes_per_second: Option<f64>,
}

impl PhasePace {
    const IDLE: Duration = Duration::from_secs(5);

    fn start(now: Instant, done: u64) -> Self {
        Self { sampled: now, sampled_bytes: done, last_advance: now, bytes_per_second: None }
    }

    fn advance(&mut self, now: Instant, done: u64) {
        if now.duration_since(self.last_advance) >= Self::IDLE {
            *self = Self::start(now, done);
            return;
        }
        self.last_advance = now;
        let elapsed = now.duration_since(self.sampled);
        if elapsed >= Duration::from_secs(1) {
            let rate = done.saturating_sub(self.sampled_bytes) as f64 / elapsed.as_secs_f64();
            self.bytes_per_second = Some(self.bytes_per_second.map_or(rate, |old| (old + rate) / 2.));
            self.sampled = now;
            self.sampled_bytes = done;
        }
    }

    fn estimate(&self, now: Instant, remaining: u64) -> Option<(u64, u64)> {
        let rate = self.bytes_per_second?;
        if remaining == 0 || rate <= 0. || now.duration_since(self.last_advance) >= Self::IDLE {
            return None;
        }
        Some((rate.round().max(1.) as u64, (remaining as f64 / rate).ceil() as u64))
    }
}

#[derive(Default, Clone)]
pub(crate) struct MoveProgress {
    transfer: Arc<Mutex<Option<Transfer>>>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Debug)]
pub(crate) struct MoveCancelled;
impl std::fmt::Display for MoveCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("Traslado interrumpido."))
    }
}
impl std::error::Error for MoveCancelled {}

impl MoveProgress {
    pub(crate) fn begin(&self, name: String, total_bytes: u64) {
        *self.transfer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Transfer {
            name,
            file: None,
            total: total_bytes,
            done: 0,
            reused: 0,
            phase: Phase::Copy,
            pace: PhasePace::start(Instant::now(), 0),
        });
    }

    pub(crate) fn file(&self, relative: &Path) {
        if let Some(t) = self.transfer.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            t.file = Some(Arc::from(relative));
        }
    }

    pub(crate) fn set_reused(&self, bytes: u64) {
        if let Some(t) = self.transfer.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            t.reused = bytes.min(t.total);
        }
    }

    #[cfg(test)]
    pub(crate) fn reused_bytes(&self) -> u64 {
        self.transfer.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |t| t.reused)
    }

    pub(crate) fn set_copied(&self, bytes: u64) {
        if let Some(t) = self
            .transfer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            let done = bytes.min(t.total);
            if done > t.done {
                t.pace.advance(Instant::now(), done);
                t.done = done;
            }
        }
    }

    pub(crate) fn verifying(&self) {
        if let Some(t) = self
            .transfer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            t.done = 0;
            t.file = None;
            t.phase = Phase::Verify;
            t.pace = PhasePace::start(Instant::now(), 0);
        }
    }

    pub(crate) fn set_verified(&self, bytes: u64) {
        self.set_copied(bytes);
    }
    pub(crate) fn cleaning(&self, name: String, total_bytes: u64) {
        *self.transfer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Transfer {
            name,
            file: None,
            total: total_bytes,
            done: 0,
            reused: 0,
            phase: Phase::Cleanup,
            pace: PhasePace::start(Instant::now(), 0),
        });
    }

    pub(crate) fn finish(&self) {
        *self.transfer.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub(crate) fn check_cancelled(&self) -> anyhow::Result<()> {
        if self.is_cancelled() {
            return Err(MoveCancelled.into());
        }
        Ok(())
    }

    fn show(&self, ctx: &egui::Context) {
        let current = self
            .transfer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(((ui.available_height() - 218.) * 0.4).clamp(0., 210.));
            ui.vertical_centered(|ui| {
                ui.set_max_width(ui.available_width().min(440.));
                if let Some(t) = current {
                    ui.heading(tr(match t.phase {
                        Phase::Copy => "Trasladando descarga",
                        Phase::Verify => "Verificando la copia",
                        Phase::Cleanup => "Retirando la copia de origen",
                    }));
                    ui.add(egui::Label::new(egui::RichText::new(&t.name).strong()).truncate())
                        .on_hover_text(&t.name);
                    if let Some(path) = &t.file {
                        let relative = path.to_string_lossy();
                        if relative != t.name {
                            let font = egui::TextStyle::Body.resolve(ui.style());
                            let color = ui.visuals().weak_text_color();
                            let short = crate::library_ui::compact_path(path, |s| {
                                ui.painter().layout_no_wrap(s.to_owned(), font.clone(), color)
                                    .size().x <= ui.available_width()
                            });
                            let file = ui.add(egui::Label::new(egui::RichText::new(short).color(color)).truncate());
                            ui.ctx().accesskit_node_builder(file.id, |node| node.set_label(relative.as_ref()));
                            file.on_hover_text(relative.as_ref());
                        }
                    }
                    ui.add_space(12.);
                    let fraction = t.done as f32 / t.total.max(1) as f32;
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .fill(ui.visuals().hyperlink_color)
                            .desired_width(ui.available_width()),
                    );
                    let count = tf(
                        "{0} de {1}",
                        &[
                            &crate::library_ui::format_bytes(t.done),
                            &crate::library_ui::format_bytes(t.total),
                        ],
                    );
                    let reused = t.reused.min(t.done);
                    if reused > 0 && matches!(t.phase, Phase::Copy) {
                        ui.label(tf("{0} · {1} reutilizados", &[&count, &crate::library_ui::format_bytes(reused)]));
                    } else {
                        ui.label(count);
                    }
                    if let Some((rate, seconds)) = t.pace.estimate(Instant::now(), t.total - t.done) {
                        ui.weak(tf(
                            "{0}/s · aprox. {1} para esta fase",
                            &[&crate::library_ui::format_bytes(rate), &crate::library_ui::format_remaining(seconds)],
                        ));
                    }
                    ui.add_space(12.);
                    if ui
                        .add(
                            egui::Button::new(tr("Cerrar y continuar después"))
                                .min_size(egui::vec2(0., crate::CONTROL_HEIGHT)),
                        )
                        .clicked()
                    {
                        self.cancel();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else {
                    ui.spinner();
                    ui.label(tr("Abriendo la biblioteca…"));
                }
            });
        });
    }
}

pub(crate) struct Loading {
    ready: mpsc::Receiver<Arc<Desktop>>,
    progress: MoveProgress,
    #[cfg(windows)]
    windows: crate::windows_session::Session,
}

enum State {
    Loading(Loading),
    Running(Box<Application>),
}

pub(crate) struct Shell {
    state: State,
    delivery: mpsc::Receiver<Delivery>,
    waiting: Option<Delivery>,
    reviews: DocumentReviews,
    inbox_task: tokio::task::JoinHandle<()>,
}

struct Delivery {
    batch: shell_open::Pending,
    finished: tokio::sync::oneshot::Sender<HashSet<PathBuf>>,
}

#[derive(Default)]
struct DocumentReviews {
    receipts: shell_open::Reviews,
    queue_revision: u64,
    editors: Vec<shell_open::OpenItem>,
    retry_at: Option<Instant>,
}

impl DocumentReviews {
    fn after_frame(&mut self, library: &crate::library_ui::LibraryUi, received: bool, ctx: &egui::Context) {
        if self.receipts.is_empty() { return; }
        if !received && self.queue_revision == library.open_queue_revision
            && library.open_documents().eq(self.editors.iter())
            && self.retry_at.is_none_or(|when| Instant::now() < when)
        {
            return;
        }
        self.queue_revision = library.open_queue_revision;
        self.editors = library.open_documents().cloned().collect();
        let live = library.queued_documents().chain(self.editors.iter()).collect();
        self.retry_at = if self.receipts.retain(&live) {
            None
        } else {
            let delay = Duration::from_secs(1);
            ctx.request_repaint_after(delay);
            Some(Instant::now() + delay)
        };
    }
}

impl Shell {
    pub(crate) fn new(
        initialized: tokio::sync::oneshot::Receiver<Arc<Desktop>>,
        progress: MoveProgress,
        inbox: PathBuf,
        runtime: &tokio::runtime::Handle,
        cc: &eframe::CreationContext<'_>,
        #[cfg(windows)] background: bool,
    ) -> Self {
        #[cfg(windows)]
        let windows = crate::windows_session::Session::new(cc, background);
        let (send_desktop, ready) = mpsc::channel();
        let repaint = cc.egui_ctx.clone();
        #[cfg(windows)]
        let ready_bridge = windows.bridge.clone();
        runtime.spawn(async move {
            if let Ok(desktop) = initialized.await {
                let _ = send_desktop.send(desktop);
            }
            drop(send_desktop);
            #[cfg(windows)]
            ready_bridge.redraw_if_hidden();
            repaint.request_repaint();
        });
        #[cfg(windows)]
        let bridge = windows.bridge.clone();
        let ctx = cc.egui_ctx.clone();
        let (send, delivery) = mpsc::channel();
        let inbox_task = runtime.spawn(async move {
            let mut wake = crate::shell_wake::InboxWake::new(&inbox);
            let mut claimed = HashSet::new();
            loop {
                if let Ok(Some(batch)) = shell_open::pending(&inbox, &claimed) {
                    let (finished, handled) = tokio::sync::oneshot::channel();
                    if send.send(Delivery { batch, finished }).is_err() {
                        break;
                    }
                    #[cfg(windows)]
                    bridge.redraw_if_hidden();
                    ctx.request_repaint();
                    let Ok(paths) = handled.await else { break };
                    claimed = paths;
                }
                wake.wait().await;
            }
        });
        Self {
            state: State::Loading(Loading {
                ready,
                progress,
                #[cfg(windows)]
                windows,
            }),
            delivery,
            waiting: None,
            reviews: DocumentReviews::default(),
            inbox_task,
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.inbox_task.abort();
    }
}

impl eframe::App for Shell {
    #[cfg(target_os = "linux")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let State::Running(app) = &mut self.state {
            app.raw_input_hook(ctx, input);
        }
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.waiting.is_none() {
            self.waiting = self.delivery.try_recv().ok();
            if matches!(&self.state, State::Loading(_)) && self.waiting.as_ref().is_some_and(|d| d.batch.has_new_request()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        if let State::Loading(boot) = &mut self.state {
            #[cfg(windows)]
            boot.windows.take_action(ctx);
            if ctx.input(|i| i.viewport().close_requested()) {
                boot.progress.cancel();
                return;
            }
            match boot.ready.try_recv() {
                Ok(desktop) => {
                    let app = Application::open(
                        desktop,
                        ctx,
                        frame,
                        #[cfg(windows)]
                        std::mem::take(&mut boot.windows),
                    );
                    self.state = State::Running(Box::new(app));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The worker returns the original startup error to main.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    boot.progress.show(ctx);
                    ctx.request_repaint_after(Duration::from_millis(120));
                    return;
                }
            }
        }
        if let State::Running(app) = &mut self.state {
            let closing = ctx.input(|i| i.viewport().close_requested());
            let mut received = false;
            if !closing && app.library.accepts_shell_requests() && let Some(delivery) = self.waiting.take() {
                if let Some(accepted) = self.reviews.receipts.claim(delivery.batch) {
                    received = true;
                    if accepted.foreground {
                        #[cfg(windows)]
                        app.windows.bridge.shell_open();
                        app.shell_open(ctx, accepted.items);
                    } else {
                        app.library.queue_items(accepted.items);
                    }
                }
                let _ = delivery.finished.send(self.reviews.receipts.paths());
            }
            app.library.set_shell_delivery_pending(!self.reviews.receipts.is_empty()
                || self.waiting.as_ref().is_some_and(|d| d.batch.has_documents()));
            app.update(ctx, frame);
            if !closing {
                self.reviews.after_frame(&app.library, received, ctx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, Role};

    #[test]
    fn removing_a_waiting_import_survives_restart_and_allows_a_new_request() -> anyhow::Result<()> {
        use crate::library_ui::LibraryUi;
        use crate::shell_open::{self, OpenItem};

        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let first = OpenItem::File(dir.join("Coast").join("Map.torrent"));
        let removed = OpenItem::File(dir.join("Lake").join("Map.torrent"));
        let last = OpenItem::Magnet("magnet:?xt=urn:btih:1111111111111111111111111111111111111111".into());
        let ctx = egui::Context::default();
        let mut reviews = DocumentReviews::default();
        let mut library = LibraryUi::new();
        shell_open::publish(dir, &[first.clone(), removed.clone(), last.clone()])?;
        let batch = shell_open::pending(dir, &reviews.receipts.paths())?.unwrap();
        library.queue_items(reviews.receipts.claim(batch).unwrap().items);
        reviews.after_frame(&library, true, &ctx);
        assert!(library.remove_waiting_import(&removed));
        reviews.after_frame(&library, false, &ctx);
        drop((library, reviews));

        let mut reviews = DocumentReviews::default();
        let mut library = LibraryUi::new();
        let recovered = shell_open::pending(dir, &reviews.receipts.paths())?.unwrap();
        let accepted = reviews.receipts.claim(recovered).unwrap();
        assert!(!accepted.foreground);
        assert_eq!(accepted.items, [first.clone(), last.clone()]);
        library.queue_items(accepted.items);
        shell_open::publish(dir, std::slice::from_ref(&removed))?;
        let next = shell_open::pending(dir, &reviews.receipts.paths())?.unwrap();
        let accepted = reviews.receipts.claim(next).unwrap();
        assert!(accepted.foreground);
        library.queue_items(accepted.items);
        assert_eq!(library.waiting_import_count(), 3);
        assert!(library.queued_documents().eq([&first, &last, &removed]));
        Ok(())
    }

    #[test]
    fn a_stalled_drive_hides_its_estimate_until_new_bytes_establish_a_rate() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut pace = PhasePace::start(start, 0);
        assert!(pace.estimate(start, 8192).is_none());
        pace.advance(at(2), 2048);
        assert_eq!(pace.estimate(at(2), 4096), Some((1024, 4)));
        assert!(pace.estimate(at(7), 4096).is_none());
        pace.advance(at(8), 3072);
        assert!(pace.estimate(at(8), 4096).is_none());
        pace.advance(at(10), 4096);
        assert_eq!(pace.estimate(at(10), 4096), Some((512, 8)));
        assert!(pace.estimate(at(10), 0).is_none());
    }

    #[test]
    fn move_phases_and_close_action_are_accessible_in_a_small_window() {
        let progress = MoveProgress::default();
        let worker = progress.clone();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(520., 320.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| progress.show(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };

        worker.begin("Prueba".into(), 1024);
        let file = Path::new("Material").join("Vídeo.mkv");
        worker.file(&file);
        worker.set_reused(128);
        worker.set_copied(256);
        for caption in [
            "Trasladando descarga",
            "Verificando la copia",
            "Retirando la copia de origen",
        ] {
            match caption {
                "Verificando la copia" => {
                    worker.verifying();
                    worker.set_verified(512);
                }
                "Retirando la copia de origen" => worker.cleaning("Prueba".into(), 1024),
                _ => (),
            }
            let tree = render(vec![]);
            let show_copy_details = caption == "Trasladando descarga";
            assert_eq!(tree.nodes.iter().any(|(_, n)| n.label() == file.to_str()), show_copy_details);
            let counts = tf("{0} de {1}", &[&crate::library_ui::format_bytes(256), &crate::library_ui::format_bytes(1024)]);
            let reuse = tf("{0} · {1} reutilizados", &[&counts, &crate::library_ui::format_bytes(128)]);
            assert_eq!(tree.nodes.iter().any(|(_, n)| n.value() == Some(reuse.as_str()) || n.label() == Some(reuse.as_str())), show_copy_details);
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some(tr(caption)) || n.label() == Some(tr(caption)))
            );
            let (button_id, button) = tree
                .nodes
                .iter()
                .find(|(_, n)| {
                    n.role() == Role::Button && n.label() == Some(tr("Cerrar y continuar después"))
                })
                .unwrap();
            let bounds = button.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= 520. && bounds.y0 >= 0. && bounds.y1 <= 320.);
            if caption == "Retirando la copia de origen" {
                render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    target: *button_id,
                    action: Action::Click,
                    data: None,
                })]);
            }
        }
        assert!(worker.check_cancelled().unwrap_err().is::<MoveCancelled>());
        worker.finish();
        let tree = render(vec![]);
        let opening = tr("Abriendo la biblioteca…");
        assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(opening) || n.label() == Some(opening)));
        assert!(tree.nodes.iter().all(|(_, n)| n.label() != Some(tr("Cerrar y continuar después"))));
    }
}
