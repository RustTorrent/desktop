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

    fn poll(&mut self) {
        if let Delivery::Sending(rx) = &self.delivery {
            self.delivery = match rx.try_recv() {
                Ok(Ok(())) => Delivery::Sent,
                Err(mpsc::TryRecvError::Empty) => return,
                _ => Delivery::Failed,
            };
        }
    }

    fn send(&mut self, submit: impl FnOnce(Report, mpsc::Sender<Result<(), ()>>)) {
        if !matches!(self.delivery, Delivery::Review | Delivery::Failed) { return; }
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
                _ => tr("El envío es opcional. No incluye nombres de archivos, rutas, direcciones de pares ni registros. El informe se conserva durante 30 días."),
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
        self.poll();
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
        review.send(|_, _| panic!("already submitted"));
    }
}
