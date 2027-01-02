//! A local review is the only route to the optional crash report endpoint.
use super::*;
use super::inspector::glyph_button;
use crate::diagnostics::crash::Report;

enum Delivery {
    Review,
    Sending(mpsc::Receiver<Result<(), ()>>),
    Failed,
    Sent,
}

pub(super) struct Review {
    report: Report,
    delivery: Delivery,
    copied: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    None,
    Dismiss,
    Send,
}

impl Review {
    pub(super) fn new(report: Report) -> Self {
        Self { report, delivery: Delivery::Review, copied: false }
    }

    fn fields(&self) -> [(&'static str, &str); 6] {
        let report = &self.report;
        let kind = match report.kind() {
            "native_exception" => tr("Excepción de Windows"),
            _ => tr("Fallo interno de Rust"),
        };
        let component = match report.component() {
            "engine" => tr("Motor de transferencias"),
            "library" => tr("Biblioteca"),
            "player" => tr("Reproductor"),
            "updater" => tr("Actualizaciones"),
            "startup" => tr("Inicio de la aplicación"),
            "other" => tr("Otro componente"),
            _ => tr("Sin determinar"),
        };
        let uptime = match report.uptime() {
            "under_1m" => tr("Menos de un minuto"),
            "1m_to_10m" => tr("De 1 a 10 minutos"),
            "10m_to_1h" => tr("De 10 a 60 minutos"),
            "over_1h" => tr("Más de una hora"),
            _ => tr("Sin determinar"),
        };
        let location = match report.site() {
            "unknown" => tr("Sin determinar"),
            value => value,
        };
        [
            (tr("Versión afectada"), report.version()),
            (tr("Sistema"), match report.platform() {
                "windows-x86_64" => "Windows x64",
                "windows-aarch64" => "Windows ARM64",
                "linux-x86_64" => "Linux x64",
                "linux-aarch64" => "Linux ARM64",
                platform => platform,
            }),
            (tr("Tipo de fallo"), kind),
            (tr("Componente"), component),
            (tr("Tiempo en uso"), uptime),
            (tr("Código del fallo"), location),
        ]
    }

    pub(super) fn expired(&self) -> bool {
        matches!(self.delivery, Delivery::Review | Delivery::Failed) && !self.report.is_fresh()
    }

    pub(super) fn blocks_install(&self) -> bool {
        !matches!(self.delivery, Delivery::Sent) && !self.expired()
    }

    pub(super) fn poll(&mut self) {
        if let Delivery::Sending(rx) = &self.delivery {
            self.delivery = match rx.try_recv() {
                Ok(Ok(())) => Delivery::Sent,
                Err(mpsc::TryRecvError::Empty) => return,
                _ => Delivery::Failed,
            };
        }
    }

    fn send(&mut self, submit: impl FnOnce(Report, mpsc::Sender<Result<(), ()>>)) {
        if !matches!(self.delivery, Delivery::Review | Delivery::Failed) || self.expired() { return; }
        let (tx, rx) = mpsc::channel();
        self.delivery = Delivery::Sending(rx);
        submit(self.report.clone(), tx);
    }

    fn contents(&mut self, ui: &mut Ui) -> Action {
        let colors = Palette::of(ui);
        let mut action = Action::None;
        let sent = matches!(self.delivery, Delivery::Sent);
        let sending = matches!(self.delivery, Delivery::Sending(_));
        ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width() - CONTROL_HEIGHT - ui.spacing().item_spacing.x, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(ui.available_width());
                    let title = if sent { tr("Informe enviado") } else { tr("RustTorrent se cerró de forma inesperada") };
                    ui.add(egui::Label::new(RichText::new(title).size(19.).color(colors.ink)).wrap());
                },
            );
            if glyph_button(ui, Icon::Close, tr("Cerrar diálogo"), true).clicked() {
                action = Action::Dismiss;
            }
        });
        ui.add_space(5.);
        let mut value_column = None;
        if sent {
            ui.label(tr("Gracias por ayudarnos a investigar el fallo. Conserva esta referencia por si necesitas contactar con el equipo."));
        } else {
            ui.label(tr("¿Quieres enviar estos datos al equipo de RustTorrent para investigar el fallo?"));
            ui.add_space(6.);
            let height = (ui.ctx().screen_rect().height() - 265.).max(96.);
            ScrollArea::vertical().id_salt("incident-fields").max_height(height)
                .auto_shrink([false, true]).show(ui, |ui| {
                    Frame::new().fill(colors.toolbar).corner_radius(5).inner_margin(12).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::Grid::new("diagnostic-fields").num_columns(2).spacing(vec2(22., 6.)).show(ui, |ui| {
                            for (key, value) in self.fields() {
                                ui.label(RichText::new(key).color(colors.secondary));
                                let cell = ui.label(RichText::new(value).color(colors.ink));
                                value_column = Some(cell.rect.left());
                                ui.end_row();
                            }
                        });
                    });
                });
        }
        ui.add_space(5.);
        ui.horizontal(|ui| {
            if value_column.is_some() { ui.add_space(12.); }
            ui.label(RichText::new(tr("Referencia")).color(colors.secondary));
            if let Some(x) = value_column {
                ui.add_space((x - ui.next_widget_position().x).max(0.));
            }
            ui.add(egui::Label::new(self.report.reference()).selectable(true).wrap());
            if glyph_button(ui, Icon::Copy, tr("Copiar referencia"), true).clicked() {
                ui.ctx().copy_text(self.report.reference().to_owned());
                self.copied = true;
            }
            if self.copied { ui.label(tr("Copiada")); }
        });
        if !sent {
            let message = match self.delivery {
                Delivery::Failed => tr("No se pudo confirmar el envío. Puedes reintentarlo con la misma referencia."),
                Delivery::Sending(_) => tr("Enviando el informe…"),
                _ => tr("El envío es opcional. No incluye nombres de archivos, rutas, direcciones de pares ni registros. Conservamos el informe hasta 30 días."),
            };
            ui.add(egui::Label::new(RichText::new(message).color(colors.secondary)).wrap());
        }
        ui.add_space(6.);
        ui.separator();
        ui.add_space(5.);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !sent {
                let label = if matches!(self.delivery, Delivery::Failed) {
                    tr("Reintentar envío")
                } else {
                    tr("Enviar informe")
                };
                if primary_button(ui, label, !sending).clicked() && !sending {
                    action = Action::Send;
                }
            }
            let dismiss = if sending || sent { tr("Cerrar") } else { tr("Cancelar") };
            if ui.add(egui::Button::new(dismiss).min_size(vec2(88., CONTROL_HEIGHT))).clicked() {
                action = Action::Dismiss;
            }
        });
        action
    }

    pub(super) fn show(&mut self, ctx: &Context, d: &Desktop) -> bool {
        let size = ctx.screen_rect().size();
        let modal = egui::Modal::new(egui::Id::new("review-previous-crash"))
            .backdrop_color(Color32::from_black_alpha(65))
            .frame(Frame::popup(ctx.style().as_ref()).inner_margin(16))
            .show(ctx, |ui| {
                ui.set_width((size.x - 56.).clamp(260., 516.));
                self.contents(ui)
            });
        if modal.should_close() || modal.inner == Action::Dismiss { return true; }
        if modal.inner == Action::Send {
            let ctx = ctx.clone();
            self.send(|report, tx| {
                d.runtime.spawn(async move {
                    let _ = tx.send(report.submit().await);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                });
            });
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn draw_manager(ctx: &Context, library: &mut LibraryUi, desktop: &Arc<Desktop>) {
        library.last_read = Some(Instant::now());
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1120., 720.))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            assert!(library.show(ctx, desktop).is_none());
        });
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn tray_routes_leave_an_unseen_report_available_to_clear_in_settings() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(profile.path()).await?;
        let ctx = Context::default();
        library.loaded = true;
        library.review_last_crash();
        library.hidden_in_tray = true;
        library.begin_crash_review(|| panic!("hidden manager"));
        library.hidden_in_tray = false;
        let _ = library.notices.lock().unwrap().bandwidth_result(Some("Test".into()));
        library.tray_destination = Some(TrayDestination::Notifications);
        for _ in 0..2 {
            draw_manager(&ctx, &mut library, &desktop);
            assert!(library.notices_visible && library.check_previous_crash);
            assert!(library.yield_player_pin());
        }
        library.tray_destination = Some(TrayDestination::Limits);
        draw_manager(&ctx, &mut library, &desktop);
        assert!(library.tray_destination.is_none() && !library.notices_visible);
        assert!(matches!(library.dialog, Some(Dialog::Settings(_))));
        assert!(library.manager_has_destination() && library.yield_player_pin());
        assert!(library.check_previous_crash && library.crash_review.is_none());
        // Settings checks installation with its own editor out of the slot.
        library.dialog = None;
        assert!(library.install_block(false).is_none());
        // The recorder, not the window, owns the incident until this read.
        // Simulate the empty recorder after Clear logs without touching global diagnostics.
        library.begin_crash_review(|| None);
        assert!(!library.check_previous_crash && !library.reviewing_crash());
        assert!(!library.yield_player_pin());
        desktop.engine.stop().await;
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn limits_waits_for_a_review_already_on_screen() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(profile.path()).await?;
        let ctx = Context::default();
        library.review_last_crash();
        library.begin_crash_review(|| Some(crate::diagnostics::crash::fixture()));
        library.tray_destination = Some(TrayDestination::Limits);
        draw_manager(&ctx, &mut library, &desktop);
        assert!(library.reviewing_crash() && library.dialog.is_none());
        assert_eq!(library.tray_destination, Some(TrayDestination::Limits));
        library.crash_review = None;
        draw_manager(&ctx, &mut library, &desktop);
        assert!(library.tray_destination.is_none());
        assert!(matches!(library.dialog, Some(Dialog::Settings(_))));
        desktop.engine.stop().await;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn the_last_hidden_frame_does_not_claim_consent_after_quit() {
        let mut library = LibraryUi::new();
        library.review_last_crash();
        library.hidden_in_tray = true;
        library.begin_crash_review(|| panic!("hidden manager"));
        library.hidden_in_tray = false;
        library.defer_unseen_crash();
        library.begin_crash_review(|| panic!("the user quit without opening the library"));
        assert!(!library.reviewing_crash());
    }

    #[test]
    fn only_a_visible_library_can_claim_a_previous_incident() {
        let mut library = LibraryUi::new();
        library.loaded = true;
        library.hidden_in_tray = true;
        library.review_last_crash();
        library.begin_crash_review(|| panic!("tray startup consumed the incident"));
        assert!(library.install_block(false).is_none());
        library.hidden_in_tray = false;
        library.busy = true;
        library.begin_crash_review(|| panic!("still busy importing"));
        library.busy = false;
        library.begin_crash_review(|| Some(crate::diagnostics::crash::fixture()));
        assert!(library.reviewing_crash());
        assert!(!library.library_active());
        assert!(library.install_block(false).is_some());
        library.crash_review = None;
        library.begin_crash_review(|| panic!("reviewed twice"));
        assert!(library.library_active());
        assert!(library.install_block(false).is_none());
    }

    #[test]
    fn only_explicit_actions_can_submit_or_retry_one_incident() {
        let mut review = Review::new(crate::diagnostics::crash::fixture());
        let reference = review.report.reference().to_owned();
        review.poll();
        assert!(matches!(review.delivery, Delivery::Review));
        review.send(|report, tx| {
            assert_eq!(report.reference(), reference);
            tx.send(Err(())).unwrap();
        });
        review.send(|_, _| panic!("duplicate submission"));
        review.poll();
        assert!(matches!(review.delivery, Delivery::Failed));
        review.send(|report, tx| {
            assert_eq!(report.reference(), reference);
            tx.send(Ok(())).unwrap();
        });
        review.poll();
        assert!(matches!(review.delivery, Delivery::Sent));
        assert!(!review.blocks_install());
        review.send(|_, _| panic!("already submitted"));
    }
}
