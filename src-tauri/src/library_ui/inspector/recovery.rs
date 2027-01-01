use super::*;
use crate::diagnostics::IssueKind;
use crate::folders::RelinkMode;

/// The inspector keeps its split and its loaded tab. When the message would
/// push the first data row below the footer, it gets its own place in the strip.
#[derive(Default)]
pub(in crate::library_ui) struct RecoveryView {
    pub(super) content: bool,
    measured: Option<f32>,
    relinking: bool,
    body: f32,
}

impl RecoveryView {
    pub(in crate::library_ui) fn prefer_content(&mut self) {
        self.content = true;
    }

    pub(in crate::library_ui) fn prefer_recovery(&mut self) {
        self.content = false;
    }

    fn tab_space(ui: &Ui) -> f32 {
        // Search toolbar, column headings and the first row.
        3. * (CONTROL_HEIGHT + ui.spacing().item_spacing.y)
    }

    pub(super) fn prepare(&mut self, ui: &Ui, present: bool, relinking: bool) -> bool {
        if !present {
            if self.measured.is_some() {
                *self = Self::default();
            }
            return false;
        }
        if self.relinking != relinking {
            self.content = false;
            self.relinking = relinking;
        }
        self.body = ui.available_height() - CONTROL_HEIGHT - ui.spacing().item_spacing.y;
        let estimate = self.measured.unwrap_or(4.5 * CONTROL_HEIGHT);
        self.body < estimate + Self::tab_space(ui)
    }

    pub(super) fn show(
        &mut self, ui: &mut Ui, row: &TorrentRow, draw: impl FnOnce(&mut Ui) -> Option<Action>,
    ) -> Option<Action> {
        let above = self.body - ui.available_height();
        let card = ScrollArea::vertical()
            .id_salt(("recuperacion", &row.info_hash, self.relinking))
            .auto_shrink([false, true])
            .min_scrolled_height(0.)
            .show(ui, draw);
        let used = above + card.content_size.y + ui.spacing().item_spacing.y;
        if self.measured.replace(used) != Some(used) {
            ui.ctx().request_repaint();
        }
        card.inner
    }

    pub(super) fn content_fits(&self, ui: &Ui) -> bool {
        ui.available_height() >= Self::tab_space(ui)
    }
}

#[derive(Clone, Copy)]
pub(super) enum SpaceWait {
    Unavailable,
    Available,
    Waiting(u64),
}

impl SpaceWait {
    pub(super) fn for_transfer(
        desktop: &Desktop,
        row: &TorrentRow,
        detail: Option<&Detail>,
    ) -> Self {
        if row.state != "error"
            || !detail.is_some_and(|d| d.folder.pending_path.is_none())
            || desktop
                .engine
                .disk_full_incident(row.id, &row.info_hash)
                .is_none()
        {
            return Self::Unavailable;
        }
        let waits = desktop.engine.space_waits.snapshot();
        space_wait_target(&waits, row).map_or(Self::Available, Self::Waiting)
    }

    pub(super) fn issue_kind(self, row: &TorrentRow) -> IssueKind {
        match self {
            Self::Available | Self::Waiting(_) => row.issue_kind()
                .filter(|kind| kind.is_space_limit())
                .unwrap_or(IssueKind::DiskFull),
            Self::Unavailable => row.issue_kind().unwrap_or(IssueKind::Other),
        }
    }
}

pub(super) fn is_storage_issue(kind: IssueKind, detail: &Detail) -> bool {
    detail.failed_file_index.is_some() || kind.is_space_limit() || matches!(
        kind,
        IssueKind::Permission
            | IssueKind::FileInUse
            | IssueKind::DriveUnavailable
    )
}

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ImportHold {
    Manual,
    Monitoring,
    Queued,
}

pub(super) fn paused_space(
    ui: &mut Ui, measurement: Option<ResumeSpace>, hold: ImportHold, detail: &Detail, files_visible: bool, enabled: bool,
) -> Option<Action> {
    let waiting = hold != ImportHold::Manual;
    let sample = measurement.unwrap_or(ResumeSpace::Checking);
    let (message, free) = match sample {
        ResumeSpace::Checking => (tr("Comprobando el espacio en el destino…").to_owned(), None),
        ResumeSpace::Unavailable => (
            tr("No se puede usar esta carpeta. Comprueba la unidad o elige otro destino.").to_owned(), None,
        ),
        ResumeSpace::Fits { free } if waiting => (
            tr("La selección cabe en el destino. Reanudación pendiente.").to_owned(), Some(free),
        ),
        ResumeSpace::Fits { free } => (
            tr("La selección cabe en el destino. Puedes reanudar la descarga.").to_owned(), Some(free),
        ),
        ResumeSpace::MayReuse { free } => (
            tr("El espacio necesario depende de los archivos que ya hay en el destino.").to_owned(), Some(free),
        ),
        ResumeSpace::Short { missing, free } => (
            tf("Faltan al menos {0} en la unidad de destino.", &[&bytes(missing)]), Some(free),
        ),
        ResumeSpace::Shared { free, active, missing } => (shared_space_message(active, missing), Some(free)),
    };
    let mut action = None;
    // Keep the free-space figure and refresh button together. A long
    // translated state gets the entire next line, never half a unit.
    let colors = Palette::of(ui);
    let available = free.map(|free| {
        let label = tf("{0} libres en el destino", &[&bytes(free)]);
        ui.painter().layout_no_wrap(label, egui::TextStyle::Body.resolve(ui.style()), colors.secondary)
    });
    let refresh = !waiting && !matches!(sample, ResumeSpace::Checking);
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let reserve = available.as_ref().map_or(0., |line| line.size().x.ceil() + gap)
        + if refresh { CONTROL_HEIGHT + gap } else { 0. };
    ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
        let path_width = (width - reserve).max(1.);
        ui.allocate_ui_with_layout(vec2(path_width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(path_width);
            if path_width >= 160. {
                ui.weak(tr("Ubicación"));
            }
            dialogs::copyable_download_path(ui, &detail.folder.path, None, colors.ink);
        });
        if let Some(line) = available {
            ui.add(egui::Label::new(line));
        }
        if refresh && explorer::glyph_button(ui, Icon::Retry, tr("Volver a comprobar el espacio"), enabled).clicked() {
            action = Some(Action::RefreshSpace);
        }
    });
    let summary = ui.add(egui::Label::new(RichText::new(message).strong()).wrap());
    ui.ctx().accesskit_node_builder(summary.id, |node| node.set_live(egui::accesskit::Live::Polite));
    if waiting && !matches!(sample, ResumeSpace::Fits { .. }) {
        let explanation = match sample {
            ResumeSpace::Shared { .. } => tr("Libera espacio, elige menos archivos o cambia de unidad."),
            _ if hold == ImportHold::Queued => tr("La descarga seguirá en cola hasta que haya espacio."),
            ResumeSpace::MayReuse { .. } => tr("Puedes reanudar ahora para aprovechar los archivos existentes o esperar a que haya espacio suficiente."),
            _ => tr("La descarga se reanudará cuando quepan los archivos seleccionados."),
        };
        ui.add(egui::Label::new(explanation).wrap());
    }
    // A free-space poll can replace Resume now with an automatic restart
    // under the pointer. Keep focus across byte changes, never across commands.
    let can_move = detail.folder.pending_path.is_none();
    let can_pick = !files_visible && detail.files.len() > 1;
    let can_resume = can_move && ((hold != ImportHold::Queued && matches!(sample, ResumeSpace::MayReuse { .. }))
        || (!waiting && matches!(sample, ResumeSpace::Fits { .. })));
    let can_arm = can_move && !waiting && matches!(sample, ResumeSpace::Short { .. } | ResumeSpace::MayReuse { .. });
    let commands = (hold, can_resume, can_arm, can_pick, can_move);
    ui.push_id(commands, |ui| ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        if can_resume && primary_button(ui, tr("Reanudar ahora"), enabled).clicked() {
            action = Some(Action::Resume);
        }
        if waiting {
            if ui.add_enabled(enabled, egui::Button::new(tr("Cancelar espera"))).clicked() {
                action = Some(if hold == ImportHold::Queued { Action::CancelQueuedSpace } else { Action::CancelSpaceWait });
            }
        } else if can_arm {
            let hint = tr("RustTorrent comprobará el espacio mientras esté abierto y respetará el orden de la cola.");
            let arm = primary_button(ui, tr("Reanudar cuando haya espacio"), enabled);
            ui.ctx().accesskit_node_builder(arm.id, |node| node.set_description(hint));
            if arm.on_hover_text(hint).clicked() {
                action = Some(Action::WaitToResume);
            }
        }
        // The Files toolbar already exposes the picker directly.
        if can_pick && ui.add_enabled(enabled, egui::Button::new(tr("Elegir archivos…"))).clicked() {
            action = Some(Action::EditFiles(None));
        }
        if can_move && ui.add_enabled(enabled, egui::Button::new(tr("Mover descarga…"))).clicked() {
            action = Some(Action::Move);
        }
    }));
    ui.separator();
    action
}

pub(super) fn pending_relink(
    ui: &mut Ui, mode: RelinkMode, destination: &std::path::Path, error: Option<&str>, enabled: bool,
) -> Option<Action> {
    let caption = tr(match mode {
        RelinkMode::UseFolder => "Carpeta elegida para el próximo inicio",
        RelinkMode::RestoreOriginal => "Se recuperará la ubicación original al reiniciar.",
    });
    let heading = ui.strong(caption);
    ui.ctx().accesskit_node_builder(heading.id, |node| node.set_live(egui::accesskit::Live::Polite));
    dialogs::copyable_download_path(ui, destination, None, Palette::of(ui).ink);
    if let Some(error) = error {
        crate::library_ui::notifications::action_error(ui, error);
    }
    let action = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        let restart = primary_button(ui, tr(match mode {
            RelinkMode::UseFolder => "Reiniciar y usar carpeta",
            RelinkMode::RestoreOriginal => "Reiniciar ahora",
        }), enabled);
        let cancel = mode == RelinkMode::UseFolder
            && ui.add_enabled(enabled, egui::Button::new(tr("Cancelar cambio de carpeta"))).clicked();
        if restart.clicked() { Some(Action::RestartMove) }
        else if cancel { Some(Action::CancelMove) }
        else { None }
    }).inner;
    ui.separator();
    action
}

fn technical_details(raw: &str) -> String {
    let safe = crate::trackers::redact_urls(raw);
    let missing = safe.contains(crate::engine::SAVED_FOLDER_UNAVAILABLE);
    let mut causes = Vec::new();
    let mut in_chain = false;
    for line in safe.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if line == "Caused by:" {
            in_chain = true;
            continue;
        }
        let cause = match line.split_once(": ") {
            Some((n, text)) if in_chain && n.parse::<usize>().is_ok() => text,
            _ => line,
        };
        // The heading and copyable destination already identify this folder.
        // Leave the OS code visible even when the path is hundreds of characters.
        let message = match cause {
            "could not reopen the saved torrent storage" =>
                tr("No se pudo volver a abrir el destino de la descarga."),
            crate::engine::SAVED_FOLDER_UNAVAILABLE if !causes.is_empty() => continue,
            crate::engine::SAVED_FOLDER_UNAVAILABLE => tr(crate::engine::SAVED_FOLDER_UNAVAILABLE),
            _ if missing && cause.starts_with("La carpeta no está disponible. Comprueba la unidad de ") => continue,
            #[cfg(windows)]
            _ if missing && in_chain && cause.ends_with("(os error 2)") => tr("Windows (2) · No se encuentra el archivo especificado."),
            #[cfg(windows)]
            _ if missing && in_chain && cause.ends_with("(os error 3)") => tr("Windows (3) · No se encuentra la ruta especificada."),
            // Do not interpolate arbitrary file names or OS text as language templates.
            _ => cause,
        };
        causes.push(message);
    }
    causes.join("\n")
}

#[cfg(all(test, windows))]
#[test]
fn missing_destination_keeps_the_native_code_and_omits_repeated_context() {
    let cause = crate::engine::SAVED_FOLDER_UNAVAILABLE;
    for code in [2, 3] {
        let raw = format!(
            "could not reopen the saved torrent storage\n\nCaused by:\n  0: {cause}\n  1: La carpeta no está disponible. Comprueba la unidad de X:\\archive.\n  2: native message (os error {code})"
        );
        let summary = technical_details(&raw);
        assert_eq!(summary.lines().count(), 2);
        assert!(summary.contains(&format!("Windows ({code})")));
        assert!(!summary.contains("archive"));
    }
    let other = "Enlaces de prueba.txt (os error 2)";
    assert_eq!(technical_details(other), other);
}

pub(super) fn show(
    ui: &mut Ui,
    row: &TorrentRow,
    detail: Option<&Detail>,
    raw: &str,
    kind: IssueKind,
    volume: Option<(u64, u64)>,
    selection: Option<(u64, Option<u64>)>,
    wait: SpaceWait,
) -> Option<Action> {
    let colors = Palette::of(ui);
    let id = ui.make_persistent_id(("error-transferencia", &row.info_hash));
    let mut expanded = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or_default());
    let was_expanded = expanded;
    let mut action = None;
    egui::Frame::new()
        .fill(colors.toolbar)
        .stroke(Stroke::new(1., colors.line))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .corner_radius(4.)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let lost_folder = kind == IssueKind::DriveUnavailable;
            let accessible = lost_folder && volume.is_some();
            let can_locate = lost_folder && !accessible && row.can_locate_folder
                && detail.is_some_and(|d| d.folder.pending_path.is_none());
            let title = if accessible { tr("La carpeta de descarga está disponible.") }
                else { crate::notices::issue_message(kind) };
            let summary = ui.strong(title);
            let body = id.with("summary-height");
            let height = ui.data(|data| data.get_temp::<f32>(body)).unwrap_or_default();
            let replace_summary = height >= CONTROL_HEIGHT * 1.5;
            let storage = detail.filter(|d| is_storage_issue(kind, d));
            let failed_file = detail.and_then(|detail| {
                let index = detail.failed_file_index?;
                // File rows follow metainfo order but exclude padding files.
                let position = detail.files.binary_search_by_key(&index, |file| file.index).ok()?;
                Some(&detail.files[position])
            });
            if lost_folder {
                ui.ctx().accesskit_node_builder(summary.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
            // Keep the title and actions fixed when changing the content in
            // between them. A scope also keeps the action IDs stable.
            let content = ui.scope(|ui| {
                if expanded && replace_summary {
                    let line = ui.text_style_height(&egui::TextStyle::Body);
                    let gap = ui.spacing().item_spacing.y;
                    let path = storage.filter(|_| lost_folder && height >= 3. * line + 2. * gap);
                    let room = height - if path.is_some() { line + gap } else { 0. };
                    let lines = ((room - 3.) / line).floor().max(1.);
                    let viewport = lines * line;
                    ui.set_min_height(height);
                    let top = ui.next_widget_position().y;
                    ScrollArea::vertical().id_salt(id).max_height(viewport).min_scrolled_height(0.)
                        .auto_shrink([false, false]).show(ui, |ui| {
                            // Keep egui's extra clip margin off the first and last text lines.
                            let mut clip = ui.clip_rect();
                            clip.min.y = clip.min.y.max(top);
                            clip.max.y = clip.max.y.min(top + viewport);
                            ui.set_clip_rect(clip);
                            ui.add(egui::Label::new(technical_details(raw)).wrap().selectable(true));
                        });
                    if let Some(detail) = path {
                        ui.add_space(((room - viewport) * 0.5).max(0.));
                        dialogs::copyable_download_path(ui, &detail.folder.path, None, colors.secondary);
                    }
                    return;
                }
                if lost_folder {
                    ui.label(tr(if accessible {
                        "Pulsa Reintentar para comprobar las piezas guardadas."
                    } else if can_locate {
                        "Conecta la unidad. Si la carpeta ha cambiado de ubicación, puedes localizarla aquí."
                    } else {
                        "Comprueba que la unidad esté conectada y que la carpeta siga en la ruta indicada."
                    }));
                }
                if let Some(file) = failed_file {
                    ui.horizontal(|ui| {
                        ui.weak(tr("Archivo afectado"));
                        let width = ui.painter().layout_no_wrap(file.path.clone(),
                            egui::TextStyle::Body.resolve(ui.style()), colors.ink).size().x;
                        let path = if width <= ui.available_width() {
                            file.path.as_str()
                        } else {
                            file.path.rsplit('/').next().unwrap_or(&file.path)
                        };
                        let name = ui.add(egui::Label::new(path).truncate());
                        ui.ctx().accesskit_node_builder(name.id, |node| node.set_description(file.path.as_str()));
                        name.on_hover_text(&file.path);
                    });
                }
                if let Some(detail) = storage {
                    let path = &detail.folder.path;
                    let full = path.display().to_string();
                    ui.horizontal(|ui| {
                        let open = explorer::glyph_button(
                            ui,
                            Icon::Folder,
                            tr("Abrir carpeta de descarga"),
                            !lost_folder || accessible,
                        );
                        ui.ctx().accesskit_node_builder(open.id, |node| {
                            node.set_description(full.as_str())
                        });
                        if open.clicked() && (!lost_folder || accessible) {
                            action = Some(Action::Folder(String::new()));
                        }
                        if lost_folder || kind.is_space_limit() {
                            dialogs::copyable_download_path(ui, path, None, colors.ink);
                        } else {
                            let destination = if path.file_name().and_then(|name| name.to_str()) == Some(detail.hash.as_str()) {
                                path.parent().unwrap_or(path)
                            } else {
                                path.as_path()
                            };
                            ui.add(egui::Label::new(destination.display().to_string()).selectable(true).truncate())
                                .on_hover_text(&full);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if let Some((free, capacity)) = volume {
                            ui.label(
                                RichText::new(tf(
                                    "{0} libres de {1}",
                                    &[&bytes(free), &bytes(capacity)],
                                ))
                                .color(colors.secondary),
                            );
                        }
                        if let Some((selected, remaining)) = selection {
                            if volume.is_some() {
                                ui.separator();
                            }
                            let label = match remaining {
                                Some(value) => tf("{0} por descargar", &[&bytes(value)]),
                                None => tf("Selección de {0}", &[&bytes(selected)]),
                            };
                            ui.label(RichText::new(label).color(colors.secondary));
                        }
                    });
                }
                if let SpaceWait::Waiting(target) = wait {
                    let status = match volume {
                        Some((free, _)) if free < target => tf(
                            "Faltan {0} para reintentar con {1} libres.",
                            &[&bytes(target - free), &bytes(target)],
                        ),
                        Some(_) => tf("Hay al menos {0} libres. Reintento pendiente.", &[&bytes(target)]),
                        None => tf("Reintento automático al alcanzar {0} libres.", &[&bytes(target)]),
                    };
                    ui.add(egui::Label::new(status).wrap());
                }
            });
            if !expanded {
                ui.data_mut(|data| data.insert_temp(body, content.response.rect.height()));
            }
            // Reconnecting a drive must not turn Locate into Retry. Likewise,
            // a replacement file must never inherit the previous review click.
            let can_retry = row.state == "error";
            let can_move = !lost_folder && storage.is_some_and(|d| d.folder.pending_path.is_none());
            let can_pick = kind.is_space_limit() && detail.is_some_and(|d| d.files.len() > 1);
            let commands = (can_locate, accessible, can_retry, std::mem::discriminant(&wait),
                can_move, failed_file.map(|file| file.index), can_pick);
            ui.push_id(commands, |ui| ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                if can_locate {
                    let hint = tr("Elige la carpeta de esta transferencia o la carpeta que la contiene.");
                    let locate = primary_button(ui, tr("Localizar carpeta…"), true);
                    ui.ctx().accesskit_node_builder(locate.id, |node| node.set_description(hint));
                    if locate.on_hover_text(hint).clicked() {
                        action = Some(Action::LocateFolder);
                    }
                }
                if can_retry {
                    let retry = if can_locate { ui.button(tr("Reintentar")) }
                        else { primary_button(ui, tr("Reintentar"), true) };
                    let hint = tr(if lost_folder && !accessible {
                        "Volver a buscar la carpeta en su ubicación original."
                    } else if lost_folder {
                        "Comprobar las piezas guardadas en la carpeta original."
                    } else {
                        "Volver a comprobar las piezas guardadas y continuar la descarga."
                    });
                    ui.ctx().accesskit_node_builder(retry.id, |node| node.set_description(hint));
                    if retry.on_hover_text(hint).clicked() {
                        action = Some(Action::Retry);
                    }
                }
                match wait {
                    SpaceWait::Available => {
                        let arm = ui
                            .button(tr("Reintentar al liberar espacio"))
                            .on_hover_text(tr(
                                "RustTorrent reintentará una sola vez mientras siga en ejecución.",
                            ));
                        if arm.clicked() {
                            action = Some(Action::WaitForSpace);
                        }
                    }
                    SpaceWait::Waiting(_) => {
                        if ui.button(tr("Cancelar espera")).clicked() {
                            action = Some(Action::CancelSpaceWait);
                        }
                    }
                    SpaceWait::Unavailable => {}
                }
                if can_move && ui.button(tr("Mover descarga…")).clicked() {
                    action = Some(Action::Move);
                }
                if let Some(file) = failed_file {
                    let review = ui.button(tr("Revisar archivo…"));
                    ui.ctx().accesskit_node_builder(review.id, |node| node.set_description(file.path.as_str()));
                    if review.clicked() {
                        action = Some(Action::EditFiles(Some(file.index)));
                    }
                } else if can_pick && ui.button(tr("Elegir archivos…")).clicked() {
                    action = Some(Action::EditFiles(None));
                }
                if ui
                    .selectable_label(expanded, tr("Detalles técnicos"))
                    .clicked()
                {
                    expanded = !expanded;
                    ui.data_mut(|d| d.insert_temp(id, expanded));
                    ui.ctx().request_repaint();
                }
            }));
            if expanded && !replace_summary {
                let details = ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(90.)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(technical_details(raw))
                                .wrap()
                                .selectable(true),
                        );
                    });
                if !was_expanded {
                    ui.scroll_to_rect(details.inner_rect, None);
                }
            }
        });
    action
}
