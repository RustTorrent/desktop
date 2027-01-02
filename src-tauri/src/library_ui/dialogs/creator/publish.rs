//! The review is local. Only a separate Start action can open peer discovery.
use super::*;
use crate::engine::seed::{SeedFailure, SeedStatus};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct Review {
    // The sender lives on the runtime. Dropping this receiver also stops a
    // pending initial check when the editor is closed from its native frame.
    task: Option<watch::Receiver<SeedStatus>>,
    focused: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Start,
    Stop,
    Back,
}

impl Review {
    fn status(&self) -> Option<SeedStatus> {
        let receiver = self.task.as_ref()?;
        // Read the final value after observing closure. A task can report an
        // exact reason and exit between two repaints.
        let closed = receiver.has_changed().is_err();
        let value = *receiver.borrow();
        if closed && !matches!(value, SeedStatus::Stopped(_)) {
            return Some(SeedStatus::Stopped(SeedFailure::Unavailable));
        }
        Some(value)
    }

    fn start(&mut self, desktop: &Arc<Desktop>, plan: Arc<Plan>, metadata: Arc<Vec<u8>>) {
        if self.task.is_some() { return; }
        let (send, receive) = watch::channel(SeedStatus::Checking(0));
        self.task = Some(receive);
        let worker = Arc::clone(desktop);
        desktop.runtime.spawn(async move {
            worker.engine.share_created(plan, metadata, send).await;
        });
    }
}

fn heading(status: Option<SeedStatus>) -> &'static str {
    tr(match status {
        None => "Compartir los originales",
        Some(SeedStatus::Checking(_)) => "Verificando los originales",
        Some(SeedStatus::Sharing { peers: 0, .. }) => "Esperando pares",
        Some(SeedStatus::Sharing { .. }) => "Compartiendo los originales",
        Some(SeedStatus::Stopped(SeedFailure::NoDiscovery)) => "Cómo encontrar pares",
        Some(SeedStatus::Stopped(_)) => "Envío detenido",
    })
}

fn reason(failure: SeedFailure) -> &'static str {
    tr(match failure {
        SeedFailure::NoDiscovery => "Para encontrar pares, crea el torrent con un tracker o activa las conexiones entrantes y DHT en Ajustes.",
        SeedFailure::Duplicate => "Este torrent ya está en la biblioteca. Revisa la transferencia antes de compartirlo.",
        SeedFailure::Source => "No se pudieron verificar los originales. Elige de nuevo el origen y crea otro .torrent.",
        SeedFailure::Unavailable => "No se pudo iniciar el envío. Cierra la ventana y vuelve a intentarlo.",
    })
}

fn stat(ui: &mut Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.;
        ui.weak(label);
        ui.add(egui::Label::new(RichText::new(value).size(17.).strong()).truncate())
            .on_hover_text(value);
    });
}

fn content(ui: &mut Ui, plan: &Plan, trackers: usize, private: bool, state: Option<SeedStatus>) {
    let colors = Palette::of(ui);
    ui.spacing_mut().item_spacing.y = 8.;
    let stopped = matches!(state, Some(SeedStatus::Stopped(_)));
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(20., 22.), Sense::hover());
        let glyph = if stopped { Icon::Warning } else { Icon::Share };
        icon(ui, rect, glyph, colors.oxide);
        ui.label(RichText::new(heading(state)).size(17.).strong());
    });
    let surface = Frame::new().inner_margin(egui::Margin::symmetric(12, 10))
        .fill(colors.field).corner_radius(5.).stroke(Stroke::new(1., colors.line));
    surface.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 4.;
        let full = plan.source.display().to_string();
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(17., 19.), Sense::hover());
            icon(ui, rect, if plan.directory { Icon::Folder } else { Icon::Document }, colors.oxide);
            ui.add(egui::Label::new(RichText::new(&plan.name).strong()).truncate()).on_hover_text(&full);
        });
        let path = middle_ellipsis(ui, &full, &egui::TextStyle::Body.resolve(ui.style()), ui.available_width());
        ui.add(egui::Label::new(RichText::new(path).color(colors.secondary)).truncate()).on_hover_text(full);
        ui.separator();
        match state {
            Some(SeedStatus::Checking(n)) => {
                let fraction = n as f32 / plan.total.max(1) as f32;
                let label = tf("{0} de {1}", &[&bytes(n), &bytes(plan.total)]);
                ui.add(egui::ProgressBar::new(fraction).text(label).desired_height(24.));
            }
            Some(SeedStatus::Sharing { peers, sent, upload }) => {
                ui.columns(3, |cells| {
                    stat(&mut cells[0], tr("Pares"), &peers.to_string());
                    stat(&mut cells[1], tr("Subida"), &format!("{}/s", bytes(upload)));
                    stat(&mut cells[2], tr("Enviado"), &bytes(sent));
                });
            }
            _ => {
                ui.columns(3, |cells| {
                    stat(&mut cells[0], tr("Archivos"), &plan.files().len().to_string());
                    stat(&mut cells[1], tr("Tamaño"), &bytes(plan.total));
                    let discovery = match (trackers, state) {
                        (0, Some(SeedStatus::Stopped(SeedFailure::NoDiscovery))) => "—".to_owned(),
                        (0, _) => "DHT".to_owned(),
                        (count, _) => count.to_string(),
                    };
                    let label = if trackers == 0 { tr("Descubrimiento") } else { tr("Trackers") };
                    stat(&mut cells[2], label, &discovery);
                });
            }
        }
    });
    let info = match state {
        Some(SeedStatus::Stopped(failure)) => reason(failure),
        Some(SeedStatus::Checking(_)) => tr("Se comprobarán todas las piezas antes de buscar pares."),
        Some(SeedStatus::Sharing { peers: 0, .. }) => tr("Comparte el archivo .torrent con quien deba recibir los archivos. La subida comenzará cuando un par pida datos."),
        Some(SeedStatus::Sharing { .. }) => tr("Los pares reciben las piezas verificadas desde su ubicación original. Se aplica el límite de subida activo."),
        None if private => tr("Los pares y el tracker podrán ver tu dirección IP. Un torrent privado no cifra los archivos."),
        None if trackers == 0 => tr("RustTorrent buscará pares mediante DHT. Tu dirección IP será visible para otros participantes."),
        None => tr("Los pares y los trackers podrán ver tu dirección IP. Cualquiera que tenga el torrent podrá solicitar los archivos."),
    };
    ui.add(egui::Label::new(info).wrap());
    if !stopped {
        ui.add(egui::Label::new(RichText::new(tr("Los originales se leen sin modificarlos. Cerrar esta ventana detiene el envío."))
            .color(colors.secondary)).wrap());
    }
}

impl Creator {
    pub(super) fn review(&mut self, ui: &mut Ui, desktop: &Arc<Desktop>, height: f32) {
        let (Some(review), Some(plan), Some(saved), Ok(urls)) =
            (&mut self.publish, &self.plan, &self.saved, &self.urls) else {
                self.publish = None;
                return;
            };
        let state = review.status().or_else(|| {
            (!desktop.engine.can_find_seed_peers(self.private, urls.len()))
                .then_some(SeedStatus::Stopped(SeedFailure::NoDiscovery))
        });
        let running = matches!(state, Some(SeedStatus::Checking(_) | SeedStatus::Sharing { .. }));
        if running { ui.ctx().request_repaint_after(Duration::from_millis(200)); }
        let size = vec2(ui.available_width(), height);
        ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(size);
            ScrollArea::vertical().id_salt("share-content").max_height(height)
                .auto_shrink([false, false]).show(ui, |ui| {
                    content(ui, plan, urls.len(), self.private, state);
                });
        });
        ui.separator();
        let mut action = None;
        ui.allocate_ui_with_layout(vec2(size.x, CONTROL_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
            if running {
                if ui.push_id("stop-source", |ui| primary_button(ui, tr("Detener envío"), true)).inner.clicked() {
                    action = Some(Action::Stop);
                }
            } else {
                if state.is_none() {
                    let start = ui.push_id("start-source", |ui| primary_button(ui, tr("Empezar a compartir"), true)).inner;
                    if start.clicked() && review.focused { action = Some(Action::Start); }
                }
                let back = ui.add(egui::Button::new(tr("Volver")).min_size(vec2(88., CONTROL_HEIGHT)));
                if !review.focused { back.request_focus(); }
                if back.clicked() { action = Some(Action::Back); }
                review.focused = true;
            }
        });
        match action {
            Some(Action::Start) => review.start(desktop, plan.clone(), saved.metadata.clone()),
            Some(Action::Back | Action::Stop) => self.publish = None,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_source_and_live_stats_stay_inside_the_review_at_desktop_scales() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{}.bin", "archive-".repeat(10)));
        std::fs::write(&path, b"contents").unwrap();
        let plan = crate::engine::create::scan(
            &path, &std::sync::atomic::AtomicBool::new(false), |_| {},
        ).unwrap();
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            ctx.set_pixels_per_point(scale);
            for state in [
                None,
                Some(SeedStatus::Checking(4)),
                Some(SeedStatus::Sharing { peers: 12, sent: 123456789, upload: 1048576 }),
                Some(SeedStatus::Stopped(SeedFailure::NoDiscovery)),
            ] {
                for width in [428., 580.] {
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 340.))),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let bounds = ui.available_rect_before_wrap();
                            content(ui, &plan, 0, false, state);
                            let used = ui.min_rect();
                            assert!(bounds.expand(1. / scale).contains_rect(used),
                                "scale={scale} state={state:?} used={used:?} bounds={bounds:?}");
                        });
                    });
                }
            }
        }
    }

    #[test]
    fn escape_edit_and_close_all_end_the_worker_lease() {
        for initial in [
            SeedStatus::Checking(2048),
            SeedStatus::Sharing { peers: 2, sent: 128, upload: 32 },
        ] {
            for action in 0..3 {
                let (tx, rx) = watch::channel(initial);
                let mut creator = Creator::default();
                creator.publish = Some(Review { task: Some(rx), focused: true });
                assert_eq!(creator.publish.as_ref().unwrap().status(), Some(initial));
                assert!(!tx.is_closed());
                match action {
                    0 => {
                        assert!(creator.escape());
                        assert!(!creator.escape());
                    }
                    1 => creator.edited(),
                    _ => drop(creator),
                }
                assert!(tx.is_closed());
            }
        }
    }

    #[test]
    fn the_review_stays_local_and_retains_the_final_error_after_shutdown() {
        let mut review = Review::default();
        assert_eq!(review.status(), None);
        let (tx, rx) = watch::channel(SeedStatus::Checking(0));
        review.task = Some(rx);
        let stopped = SeedStatus::Stopped(SeedFailure::Source);
        tx.send(stopped).unwrap();
        drop(tx);
        assert_eq!(review.status(), Some(stopped));
        let (tx, rx) = watch::channel(SeedStatus::Checking(12));
        review.task = Some(rx);
        drop(tx);
        assert_eq!(review.status(), Some(SeedStatus::Stopped(SeedFailure::Unavailable)));
    }
}
