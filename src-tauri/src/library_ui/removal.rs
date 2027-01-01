use super::*;
use crate::engine::TransferTarget;
use crate::removal::{GroupRemovalResult, RemovalPreview};
mod inventory;
use inventory::Inventory;
#[cfg(test)]
mod tests;

struct SelectedTransfer {
    target: TransferTarget,
    name: String,
    folder: Option<PathBuf>,
}

pub(super) struct Confirmation {
    targets: Vec<SelectedTransfer>,
    invalidated: std::sync::atomic::AtomicBool,
}

pub(super) struct RemovalDialog {
    confirmation: Arc<Confirmation>,
    inventory: Inventory,
    delete_files: bool,
}

impl RemovalDialog {
    pub(super) fn new(
        ctx: &Context,
        desktop: &Arc<Desktop>,
        targets: Vec<((usize, String), String)>,
    ) -> Self {
        let targets = targets.into_iter().map(|((id, hash), name)| {
            let target = desktop.engine.transfer_target(id, &hash);
            // The session already knows the location, even when the drive is slow to answer.
            let folder = target.source.upgrade().map(|handle| handle.output_folder().to_owned());
            SelectedTransfer { target, name, folder }
        }).collect();
        let confirmation = Arc::new(Confirmation { targets, invalidated: false.into() });
        let inventory = Inventory::start(ctx, desktop, confirmation.clone());
        Self { confirmation, inventory, delete_files: false }
    }

    pub(super) fn invalidated(&self) -> bool {
        self.confirmation.invalidated.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn same_targets(&self, other: &Self) -> bool {
        let left = &self.confirmation.targets;
        let right = &other.confirmation.targets;
        if self.invalidated() || other.invalidated() || left.len() != right.len() { return false; }
        let by_id: std::collections::HashMap<_, _> = left.iter().map(|item| (item.target.id, &item.target)).collect();
        right.iter().all(|item| by_id.get(&item.target.id).is_some_and(|found| found.same_instance(&item.target)))
    }

    pub(super) fn single_name(&self) -> Option<&str> {
        match self.confirmation.targets.as_slice() {
            [one] => Some(&one.name),
            _ => None,
        }
    }

    pub(super) fn group_window_height(&self) -> f32 {
        // Leave room for the permanent-deletion warning and the fixed footer.
        216. + 48. * self.confirmation.targets.len().min(7) as f32
    }

    fn item(&self, ui: &mut Ui, index: usize, grouped: bool) {
        let item = &self.confirmation.targets[index];
        let name = &item.name;
        let result = self.inventory.get(index);
        if grouped {
            let usage = result
                .and_then(|r| r.as_ref().ok())
                .and_then(|p| Some(disk_usage(p.file_count?, p.file_bytes?)));
            let width = ui.available_width();
            let colors = Palette::of(ui);
            let font = egui::TextStyle::Body.resolve(ui.style());
            let usage_width = usage.as_ref().map_or(0., |text| {
                ui.painter()
                    .layout_no_wrap(text.clone(), font.clone(), colors.secondary)
                    .size()
                    .x
                    .ceil()
                    .min(width * 0.52)
            });
            ui.horizontal_top(|ui| {
                let available = (width - usage_width - ui.spacing().item_spacing.x).max(1.);
                let line = ui.text_style_height(&egui::TextStyle::Body);
                ui.allocate_ui_with_layout(
                    vec2(available, line),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(available);
                        let visible = middle_ellipsis(ui, name, &font, available);
                        let title = ui.add(
                            egui::Label::new(RichText::new(visible).font(font.clone()).strong().color(colors.ink))
                                .truncate(),
                        );
                        ui.ctx().accesskit_node_builder(title.id, |node| node.set_label(name.as_str()));
                        title.on_hover_text(name);
                    },
                );
                if let Some(usage) = usage {
                    ui.allocate_ui_with_layout(vec2(usage_width, line), Layout::top_down(Align::Max), |ui| {
                        ui.set_width(usage_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&usage).font(font).color(colors.secondary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&usage);
                    });
                }
            });
        }
        let preview = result.and_then(|r| r.as_ref().ok());
        if let Some(folder) = preview.map(|p| &p.folder).or(item.folder.as_ref()) {
            dialogs::copyable_download_path(ui, folder, None, Palette::of(ui).secondary);
        }
        let error = match result {
            Some(Ok(preview)) => preview.unavailable.as_deref(),
            Some(Err(error)) => Some(error.as_str()),
            None => None,
        };
        if let Some(error) = error {
            let error = crate::i18n::message(error);
            ui.add(egui::Label::new(&error).truncate())
                .on_hover_text(error);
        }
    }

    fn file_policy(&mut self, ui: &mut Ui, can_delete: bool) {
        let keep_help = tr("Los archivos permanecerán en su carpeta actual.");
        let delete_help = tr("Los archivos se eliminarán de forma permanente.");
        let keep = ui.radio_value(
            &mut self.delete_files,
            false,
            tr("Quitar de la biblioteca y conservar archivos"),
        );
        ui.ctx().accesskit_node_builder(keep.id, |node| node.set_description(keep_help));
        let delete = ui.add_enabled_ui(can_delete, |ui| {
            ui.radio_value(
                &mut self.delete_files,
                true,
                tr("Eliminar también los archivos del disco"),
            )
        }).inner;
        ui.ctx().accesskit_node_builder(delete.id, |node| node.set_description(delete_help));

        // The radio label starts after the icon and gap. Align both explanations
        // with that label and reserve the taller translation at this width.
        let palette = Palette::of(ui);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let indent = ui.spacing().icon_width + ui.spacing().icon_spacing;
        let margin = egui::Margin { left: indent.round() as i8, ..Default::default() };
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            let width = ui.available_width();
            let keep = ui.painter().layout(keep_help.to_owned(), font.clone(), palette.secondary, width);
            let delete = ui.painter().layout(delete_help.to_owned(), font, palette.oxide, width);
            ui.set_min_height(keep.size().y.max(delete.size().y));
            ui.label(if self.delete_files { delete } else { keep });
        });
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, body_height: f32) -> &'static str {
        self.inventory.poll();
        let bottom = ui.next_widget_position().y + body_height;
        let grouped = self.confirmation.targets.len() > 1;
        if let Some(name) = self.single_name() {
            let title = ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
            ui.ctx().accesskit_node_builder(title.id, |node| node.set_label(name));
            title.on_hover_text(name);
        } else {
            ui.strong(tf(
                "{0} transferencias seleccionadas",
                &[&self.confirmation.targets.len()],
            ));
        }
        let total = self.inventory.totals();
        self.file_policy(ui, total.is_some_and(|(count, _)| count > 0));
        if self.inventory.is_loading() {
            if grouped {
                ui.weak(tf("Ubicaciones revisadas: {0} de {1}", &[&self.inventory.completed(), &self.confirmation.targets.len()]));
            } else {
                ui.weak(tr("Calculando los archivos en disco…"));
            }
        } else if let Some((count, size)) = total {
            ui.label(disk_usage(count, size));
        } else if grouped {
            ui.label(tr("No se puede eliminar del disco toda la selección."));
        }
        if grouped {
            let line = ui.text_style_height(&egui::TextStyle::Body);
            let gap = ui.spacing().item_spacing.y;
            let lines = if self.inventory.has_unavailable() { 3. } else { 2. };
            let height = lines * line + (lines - 1.) * gap + 8.;
            let count = self.confirmation.targets.len();
            let room = (bottom - ui.next_widget_position().y - gap).max(height);
            let room = if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
                room.min(4. * (height + gap))
            } else { room };
            ScrollArea::vertical()
                .id_salt("inventario-por-transferencia")
                .min_scrolled_height(height)
                .max_height(room)
                .show_rows(ui, height, count, |ui, range| {
                    for index in range {
                        let item = ui.vertical(|ui| {
                            ui.set_min_height(height);
                            ui.spacing_mut().interact_size.y = line;
                            ui.add_space(4.);
                            self.item(ui, index, true);
                        });
                        if index + 1 < count {
                            let rect = item.response.rect;
                            ui.painter().hline(
                                rect.x_range(),
                                rect.bottom(),
                                Stroke::new(0.7, Palette::of(ui).line),
                            );
                        }
                    }
                });
        } else {
            self.item(ui, 0, false);
        }
        if self.delete_files {
            tr("Eliminar archivos")
        } else {
            tr("Quitar")
        }
    }
}

impl LibraryUi {
    pub(super) fn remove(&mut self, ctx: &Context, desktop: &Arc<Desktop>) {
        if !self.library_active() {
            return;
        }
        self.sync_transfer_selection();
        let mut rows: Vec<_> = self.selected_transfers()
            .filter(|row| !self.removing.contains(&row.info_hash))
            .collect();
        if !rows.is_empty() {
            self.sort_transfer_rows(&mut rows, table_state_labels(&self.verification, &desktop.engine.space_waits));
            let targets = rows.into_iter()
                .map(|row| ((row.id, row.info_hash.clone()), self.nav.review_name(row)))
                .collect();
            self.error = None;
            let dialog = RemovalDialog::new(ctx, desktop, targets);
            self.removal_confirmations
                .retain(|guard| guard.strong_count() > 0);
            self.removal_confirmations
                .push(Arc::downgrade(&dialog.confirmation));
            self.dialog = Some(Dialog::Remove(dialog));
        }
    }

    pub(super) fn start_removal(
        &mut self,
        ctx: &Context,
        desktop: &Arc<Desktop>,
        dialog: &mut RemovalDialog,
    ) -> bool {
        if dialog.invalidated() {
            return true;
        }
        if dialog
            .confirmation
            .targets
            .iter()
            .any(|item| self.removing.contains(&item.target.hash))
        {
            self.error = Some("Ya se está quitando una de estas transferencias.".into());
            return false;
        }
        let previews = if dialog.delete_files {
            let Some(previews) = dialog.inventory.take_confirmed() else { return false };
            Some(previews)
        } else {
            None
        };
        let targets: Vec<_> = dialog
            .confirmation
            .targets
            .iter()
            .map(|item| item.target.clone())
            .collect();
        self.removing
            .extend(targets.iter().map(|target| target.hash.clone()));
        self.removal_confirmations.retain(|guard| {
            let Some(confirmation) = guard.upgrade() else {
                return false;
            };
            if confirmation
                .targets
                .iter()
                .any(|item| self.removing.contains(&item.target.hash))
            {
                confirmation
                    .invalidated
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                return false;
            }
            true
        });
        self.sync_transfer_selection();
        self.last_read = None;
        let worker = desktop.clone();
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        desktop.runtime.spawn(async move {
            let result = worker
                .engine
                .remove_group_confirmed(&targets, previews.as_deref())
                .await;
            let _ = sender.send((0, Ok(Change::RemovalFinished { targets, result })));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
        true
    }

    pub(super) fn finish_removal(
        &mut self,
        desktop: &Desktop,
        targets: Vec<crate::engine::TransferTarget>,
        result: GroupRemovalResult,
    ) {
        let requested = targets.len();
        for target in &targets {
            self.removing.remove(&target.hash);
        }
        let removed = result.removed.len();
        // If this hash has already been imported again, the refreshed library
        // and recent positions can already describe that new transfer.
        let absent: std::collections::HashSet<_> = result.removed.iter()
            .filter(|(id, hash)| desktop.engine.checked_handle(*id, hash).is_err())
            .map(|(id, hash)| (*id, hash.as_str())).collect();
        self.rows.retain(|row| !absent.contains(&(row.id, row.info_hash.as_str())));
        self.verification.sync(&self.rows);
        self.recent_media
            .retain(|media| !absent.contains(&(media.id, media.hash.as_str())));
        self.sync_transfer_selection();
        self.last_read = None;
        let mut errors = result.errors;
        if let Err(error) = self.nav.sync(&desktop.state_dir, &self.rows) {
            errors.push(format!("{error:#}"));
        }
        if !errors.is_empty() {
            crate::diagnostics::operation_failed();
            let summary = if requested > 1 {
                tf(
                    "Transferencias retiradas: {0} de {1}.",
                    &[&removed, &requested],
                )
            } else if removed == 0 {
                tr("No se pudo quitar la transferencia.").to_owned()
            } else {
                tr("La transferencia se quitó con incidencias.").to_owned()
            };
            self.error = Some(format!("{summary}\n{}", errors.join("\n")));
        }
    }
}
