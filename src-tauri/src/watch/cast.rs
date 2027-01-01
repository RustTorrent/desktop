use super::*;
use crate::player::Renderer;

pub(super) const SEARCH_TIME: Duration = Duration::from_secs(12);

#[derive(Default)]
pub(super) struct CastState {
    pub receiver: Option<Arc<Renderer>>,
    devices: Vec<Arc<Renderer>>,
    opened_at: Option<Instant>,
    error: Option<String>,
}

impl CastState {
    pub fn close_search(&mut self) {
        self.opened_at = None;
        self.devices.clear();
        self.error = None;
    }

    pub fn found(&mut self, result: Result<Vec<Arc<Renderer>>, String>) {
        if self.opened_at.is_some() {
            match result {
                Ok(devices) => self.devices = devices,
                Err(error) => self.error = Some(crate::i18n::message(&error)),
            }
        }
    }
}

impl Watch {
    fn select_cast_output(&mut self, receiver: Option<Arc<Renderer>>, ctx: &egui::Context) {
        self.preparation.clear();
        self.scrub.cancel(ctx);
        self.stop_airplay();
        if self.failure.is_some()
            || self.state() == Some(&PlayState::Error)
            || self
                .decoder
                .send(Command::Renderer(receiver.clone()))
                .is_err()
        {
            self.cast.receiver = receiver;
            self.restart(ctx);
        }
    }

    pub(super) fn cast_button(&mut self, ui: &mut Ui) {
        let mut selected = None;
        let popup = ui.menu_button(tr("Enviar a TV"), |ui| {
            ui.set_width((ui.ctx().screen_rect().width() - 34.).clamp(170., 252.));
            if ui
                .selectable_label(
                    self.cast.receiver.is_none() && !self.airplay_running(),
                    tr("Este equipo"),
                )
                .clicked()
            {
                selected = Some(None);
                ui.close();
            }
            ui.separator();
            ui.label(RichText::new("Google Cast").strong());
            if cfg!(windows) {
                ui.small(tr(
                    "Windows puede pedir permiso para buscar o emitir en redes privadas.",
                ));
            }
            let mut searching = self.cast.error.is_none()
                && self
                    .cast
                    .opened_at
                    .is_some_and(|t| t.elapsed() < SEARCH_TIME);
            if !searching && ui.button(tr("Buscar televisores en mi red…")).clicked() {
                self.cast.close_search();
                self.cast.opened_at = Some(Instant::now());
                searching = true;
                self.command(Command::FindRenderers(true));
                ui.ctx().request_repaint_after(SEARCH_TIME);
            }
            if let Some(error) = &self.cast.error {
                ui.label(error);
            } else if self.cast.devices.is_empty() && self.cast.opened_at.is_some() {
                ui.label(if searching {
                    tr("Buscando en la red local…")
                } else {
                    tr("No se han encontrado dispositivos Google Cast en esta red.")
                });
            } else if !self.cast.devices.is_empty() {
                egui::ScrollArea::vertical()
                    .max_height(190.)
                    .show(ui, |ui| {
                        for target in &self.cast.devices {
                            let button = egui::Button::new(&target.name).truncate().frame(false);
                            let response = ui
                                .add_enabled(self.file.audio_only || target.video, button)
                                .on_disabled_hover_text(tr(
                                    "Este dispositivo solo reproduce audio.",
                                ));
                            if response.clicked() {
                                selected = Some(Some(target.clone()));
                                ui.close();
                            }
                        }
                    });
            }
            ui.separator();
            if self.airplay_menu(ui) && self.cast.receiver.is_some() {
                self.command(Command::Renderer(None));
            }
        });
        crate::guide::mark(
            ui.ctx(),
            crate::guide::Spot::Television,
            popup.response.rect,
        );
        if let Some(target) = selected {
            self.select_cast_output(target, ui.ctx());
        }
        if popup.inner.is_none() && self.cast.opened_at.is_some() {
            self.cast.close_search();
            self.command(Command::FindRenderers(false));
        }
    }
}
