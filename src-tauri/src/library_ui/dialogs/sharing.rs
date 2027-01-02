use super::*;
use crate::engine::{TransferTarget, share::ShareTransfer};

#[cfg(test)]
mod tests;

const SOURCES_CHANGED: &str = "Los trackers han cambiado. Revisa si quieres incluirlos.";

#[derive(Clone)]
pub(in crate::library_ui) struct ShareDialog {
    pub(super) target: TransferTarget,
    pub(super) review_name: String,
    pub(super) snapshot: ShareTransfer,
    include_trackers: bool,
    message: Option<&'static str>,
}

impl ShareDialog {
    fn snapshot_for(desktop: &Desktop, target: &TransferTarget) -> Result<ShareTransfer, String> {
        // The same torrent can occupy its old slot again while a window or
        // native save picker stays open. Only accept metadata from this instance.
        let snapshot = desktop.engine.share_transfer(target.id, &target.hash);
        target.resolve(&desktop.engine)
            .map_err(|_| tr("La transferencia ya no está en la biblioteca.").to_owned())?;
        snapshot.map_err(crate::message)
    }

    fn clear_consent(&mut self) {
        self.include_trackers = false;
        self.message = None;
    }

    pub(super) fn can_share(&self) -> bool {
        !self.snapshot.private || (self.include_trackers && self.snapshot.tracker_count() > 0)
    }

    pub(super) fn refresh(&mut self, desktop: &Desktop) -> Result<bool, String> {
        let current = Self::snapshot_for(desktop, &self.target)
            .inspect_err(|_| self.clear_consent())?;
        let changed = self.include_trackers && !self.snapshot.same_sources(&current);
        self.snapshot = current;
        if changed {
            self.include_trackers = false;
            self.message = Some(SOURCES_CHANGED);
            return Ok(false);
        }
        Ok(self.can_share())
    }

    fn needs_tracker(&self) -> bool {
        self.snapshot.private && self.snapshot.tracker_count() == 0
    }

    pub(super) fn split_actions(&self, ui: &Ui) -> bool {
        if self.needs_tracker() { return false; }
        let font = egui::TextStyle::Button.resolve(ui.style());
        let widths = ["Cerrar", "Guardar .torrent…", "Copiar enlace magnet"].map(|key| {
            let text = ui.painter().layout_no_wrap(tr(key).into(), font.clone(), ui.visuals().text_color());
            (text.size().x + 2. * TEXT_BUTTON_INSET).ceil().max(88.)
        });
        widths.iter().sum::<f32>() + 2. * ui.spacing().item_spacing.x > ui.available_width()
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, live: bool, opening: bool) {
        let colors = Palette::of(ui);
        if !live { self.clear_consent(); }
        // A copy/save receipt shares the title row. Appending a line would move
        // every action in a centred window, even under a stationary pointer.
        ui.horizontal(|ui| {
            let receipt = self.message.filter(|&message| message != SOURCES_CHANGED).map(tr);
            let reserved = receipt.map_or(0., |text| {
                let font = egui::TextStyle::Body.resolve(ui.style());
                ui.painter().layout_no_wrap(text.into(), font, colors.secondary).size().x.ceil()
                    + ui.spacing().item_spacing.x
            });
            ui.allocate_ui(vec2((ui.available_width() - reserved).max(0.), 0.), |ui| {
                ui.add(egui::Label::new(RichText::new(&self.review_name).strong()).truncate())
                    .on_hover_text(&self.review_name);
            });
            if let Some(receipt) = receipt {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(receipt).color(colors.secondary)).truncate());
                });
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Info hash")).color(colors.secondary));
            ui.add(egui::Label::new(RichText::new(&self.target.hash).monospace()).truncate()).on_hover_text(&self.target.hash);
        });
        if !live {
            ui.label(tr("La transferencia ya no está en la biblioteca."));
            return;
        }
        ui.add_space(4.);
        let count = self.snapshot.tracker_count();
        if count > 0 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                let consent = ui.checkbox(&mut self.include_trackers, tr("Incluir direcciones de trackers"));
                if opening && !self.can_share() { consent.request_focus(); }
                if consent.changed() { self.message = None; }
                let count = if count == 1 { tr("1 tracker").to_owned() } else { tf("{0} trackers", &[&count]) };
                ui.label(RichText::new(count).color(colors.secondary));
            });
            let hint = if self.snapshot.private {
                tr("Este torrent privado necesita sus trackers. Las direcciones pueden contener una clave de acceso personal.")
            } else {
                tr("Las direcciones completas de los trackers pueden contener una clave de acceso personal.")
            };
            // Keep the explanation and any changed-source warning under the
            // checkbox caption, even when the tracker count wraps.
            let indent = ui.spacing().icon_width + ui.spacing().icon_spacing;
            let margin = egui::Margin { left: indent.round() as i8, ..Default::default() };
            Frame::NONE.inner_margin(margin).show(ui, |ui| {
                ui.label(RichText::new(hint).color(colors.secondary));
                if self.message == Some(SOURCES_CHANGED) {
                    ui.label(tr(SOURCES_CHANGED));
                }
            });
        } else if self.snapshot.private {
            ui.label(tr("Añade un tracker para compartir este torrent privado."));
        } else {
            ui.weak(tr("Sin trackers."));
        }
    }
}

impl LibraryUi {
    pub(in crate::library_ui) fn share_selected(&mut self, desktop: &Desktop) {
        let Some(row) = self.selected.and_then(|id| self.rows.iter().find(|row| row.id == id)) else { return };
        if self.busy || self.removing.contains(&row.info_hash)
            || self.transfers.hashes.len() != 1 || !self.transfers.hashes.contains(&row.info_hash)
        {
            return;
        }
        let target = self.detail.as_ref()
            .filter(|d| d.id == row.id && d.hash == row.info_hash)
            .map(Detail::transfer_target)
            .unwrap_or_else(|| desktop.engine.transfer_target(row.id, &row.info_hash));
        match ShareDialog::snapshot_for(desktop, &target) {
            Ok(snapshot) => {
                self.error = None;
                self.dialog = Some(Dialog::Share(ShareDialog {
                    target,
                    review_name: self.nav.review_name(row),
                    snapshot,
                    include_trackers: false,
                    message: None,
                }));
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn share_footer(
        &mut self,
        ui: &mut Ui,
        desktop: &Arc<Desktop>,
        dialog: &mut Dialog,
        live: bool,
        opening: bool,
        can_close: bool,
    ) -> bool {
        let Dialog::Share(share) = dialog else { unreachable!() };
        let available = live && !self.busy;
        let enabled = available && share.can_share();
        let split = share.split_actions(ui);
        let button = |key| egui::Button::new(tr(key)).min_size(vec2(88., CONTROL_HEIGHT));
        let mut close = false;
        let mut copy = false;
        let mut add = false;
        let mut save = split && ui.add_enabled(enabled, button("Guardar .torrent…")).clicked();
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            let dismiss = ui.add_enabled(can_close, button("Cerrar"));
            if opening && !live { dismiss.request_focus(); }
            close = dismiss.clicked();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if share.needs_tracker() {
                    let edit = primary_button(ui, tr("Añadir trackers…"), available);
                    if opening && available { edit.request_focus(); }
                    add = edit.clicked();
                } else {
                    let link = primary_button(ui, tr("Copiar enlace magnet"), enabled);
                    if opening && enabled { link.request_focus(); }
                    copy = link.clicked();
                    if !split { save = ui.add_enabled(enabled, button("Guardar .torrent…")).clicked(); }
                }
            });
        });
        if add && available {
            // A different row can be selected behind a detached review.
            let target = share.target.clone();
            let trackers = target.resolve(&desktop.engine)
                .and_then(|handle| crate::engine::Engine::trackers_for(&handle));
            match trackers {
                Ok(list) => {
                    let title = self.rows.iter().find(|row| row.id == target.id && row.info_hash == target.hash)
                        .map_or_else(|| share.review_name.clone(), |row| self.nav.display_name(row).to_owned());
                    let mut editor = TrackerEditor::new(&list, None);
                    editor.begin_add();
                    *dialog = Dialog::Trackers { target, title, editor };
                    self.error = None;
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
                Err(error) => self.error = Some(crate::message(error)),
            }
            return false;
        }
        if !(copy || save) || !enabled {
            return close;
        }
        self.error = None;
        match share.refresh(desktop) {
            Err(error) => self.error = Some(error),
            Ok(false) => {}
            Ok(true) if copy => match share.snapshot.magnet(share.include_trackers) {
                Ok(link) => {
                    ui.ctx().copy_text(link);
                    share.message = Some("Enlace magnet copiado");
                }
                Err(error) => self.error = Some(crate::message(error)),
            },
            Ok(true) => {
                let suggest = crate::torrent_export::suggested_name(&share.snapshot.title, &share.target.hash);
                self.save_shared(ui.ctx(), desktop, share.clone(), async move {
                    rfd::AsyncFileDialog::new()
                        .set_title(tr("Guardar archivo .torrent"))
                        .set_file_name(suggest)
                        .add_filter(tr("Archivo .torrent"), &["torrent"])
                        .save_file().await.map(|file| file.path().to_owned())
                });
            }
        }
        close
    }

    fn save_shared(
        &mut self, ctx: &Context, desktop: &Arc<Desktop>, mut review: ShareDialog,
        pick: impl Future<Output = Option<PathBuf>> + Send + 'static,
    ) {
        let worker = desktop.clone();
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.run(ctx, desktop, async move {
            let path = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(Change::Refresh),
                path = pick => path,
            };
            let Some(path) = path else { return Ok(Change::Refresh) };
            tokio::task::spawn_blocking(move || {
                if cancel.is_cancelled() { return Ok(Change::Refresh); }
                if review.refresh(&worker)? {
                    crate::torrent_export::write(&path, &worker.state_dir, &worker.engine.managed_output_folders(), || {
                        let bytes = review.snapshot.torrent_bytes(review.include_trackers)?;
                        review.target.resolve(&worker.engine)?;
                        anyhow::ensure!(!cancel.is_cancelled(), "No se pudo guardar el archivo .torrent.");
                        Ok(bytes)
                    }).map_err(crate::message)?;
                    review.message = Some("Archivo .torrent guardado");
                }
                Ok(Change::Present(Dialog::Share(review)))
            }).await.map_err(|_| tr("No se pudo guardar el archivo .torrent.").to_owned())?
        });
    }
}
