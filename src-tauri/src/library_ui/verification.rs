use super::*;
use crate::engine::{LocalCheckControl, LocalCheckState, RecheckResult};
use std::collections::{HashMap, HashSet};

mod changed_files;

enum State {
    Running(LocalCheckControl),
    Done(Result<RecheckResult, String>),
}

#[derive(Clone, Copy, PartialEq)]
enum RecoveryTarget {
    Folder,
    File(usize),
}

pub(super) struct ChosenCopy {
    transfer: Arc<librqbit::ManagedTorrent>,
    target: RecoveryTarget,
    path: PathBuf,
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Verify,
    Recover(RecoveryTarget),
}

impl Operation {
    fn control_label(self, state: LocalCheckState) -> &'static str {
        tr(match (self, state) {
            (Self::Verify, LocalCheckState::Running) => "Pausar verificación",
            (Self::Recover(_), LocalCheckState::Running) => "Pausar recuperación",
            (Self::Verify, _) => "Continuar verificación",
            (Self::Recover(_), _) => "Continuar recuperación",
        })
    }

    fn paused_label(self) -> &'static str {
        tr(match self {
            Self::Verify => "Verificación en pausa",
            Self::Recover(_) => "Recuperación en pausa",
        })
    }
}

struct Check {
    hash: String,
    request: u64,
    source_filter: Option<Filter>,
    operation: Operation,
    state: State,
    files: changed_files::View,
}

#[derive(Default)]
pub(super) struct Checks {
    records: HashMap<usize, Check>,
    next_request: u64,
}

impl Checks {
    pub(super) fn running(&self) -> bool {
        self.records
            .values()
            .any(|check| matches!(check.state, State::Running(_)))
    }

    fn get(&self, row: &TorrentRow) -> Option<&Check> {
        self.records
            .get(&row.id)
            .filter(|c| c.hash == row.info_hash)
    }

    pub(super) fn sync(&mut self, rows: &[TorrentRow]) {
        if self.records.is_empty() {
            return;
        }
        let present: HashSet<_> = rows
            .iter()
            .filter(|r| self.get(r).is_some())
            .map(|r| r.id)
            .collect();
        self.records.retain(|id, _| present.contains(id));
    }

    pub(super) fn can_start(&self, row: &TorrentRow) -> bool {
        matches!(row.state, "paused" | "complete" | "downloading" | "queued")
            && !self
                .get(row)
                .is_some_and(|check| matches!(check.state, State::Running(_)))
    }

    fn begin(
        &mut self,
        row: &TorrentRow,
        scope: &categories::Scope,
        operation: Operation,
    ) -> Option<(u64, LocalCheckControl)> {
        if !self.can_start(row) {
            return None;
        }
        self.next_request = self.next_request.wrapping_add(1);
        let source_filter = match scope {
            categories::Scope::State(filter)
                if filter.matches(row)
                    || self
                        .get(row)
                        .is_some_and(|c| c.source_filter == Some(*filter)) =>
            {
                Some(*filter)
            }
            _ => None,
        };
        let control = LocalCheckControl::default();
        self.records.insert(
            row.id,
            Check {
                hash: row.info_hash.clone(),
                request: self.next_request,
                source_filter,
                operation,
                state: State::Running(control.clone()),
                files: Default::default(),
            },
        );
        Some((self.next_request, control))
    }

    pub(super) fn finish(
        &mut self,
        id: usize,
        request: u64,
        result: Result<RecheckResult, String>,
    ) {
        if let Some(check) = self.records.get_mut(&id)
            && check.request == request
        {
            check.state = State::Done(result);
        }
    }

    pub(super) fn progress(&self, row: &TorrentRow) -> Option<String> {
        let check = self.get(row)?;
        let State::Running(control) = &check.state else {
            return None;
        };
        let state = control.state();
        let sample = scan_sample(row, state, control.checked_bytes());
        Some(scan_progress(check.operation, state, sample))
    }

    pub(super) fn paused_checked_bytes(&self, row: &TorrentRow) -> Option<u64> {
        let check = self.get(row)?;
        let State::Running(control) = &check.state else {
            return None;
        };
        let state = control.state();
        if state != LocalCheckState::Paused {
            return None;
        }
        scan_sample(row, state, control.checked_bytes()).map(|(done, _)| done)
    }

    pub(super) fn suspended_label(&self, row: &TorrentRow) -> Option<&'static str> {
        let check = self.get(row)?;
        let State::Running(control) = &check.state else {
            return None;
        };
        (control.state() == LocalCheckState::Paused).then(|| check.operation.paused_label())
    }

    pub(super) fn control_menu(&self, ui: &mut Ui, row: &TorrentRow) {
        let Some(check) = self.get(row) else { return };
        let State::Running(control) = &check.state else {
            return;
        };
        let state = control.state();
        let glyph = if state == LocalCheckState::Running { Icon::Pause } else { Icon::Resume };
        if transfer_menu::command(ui, glyph, true, check.operation.control_label(state), None).clicked() {
            control.set_paused(state == LocalCheckState::Running);
            ui.close();
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, row: &TorrentRow, detail: Option<&Detail>) -> Option<usize> {
        let check = self.records.get_mut(&row.id).filter(|c| c.hash == row.info_hash)?;
        let detail = detail.filter(|d| d.id == row.id && d.hash == row.info_hash);
        let mut dismiss = false;
        let mut inspect = None;
        match &check.state {
            State::Running(control) => {
                let state = control.state();
                let sample = scan_sample(row, state, control.checked_bytes());
                ui.add_space(3.);
                ui.horizontal_wrapped(|ui| {
                    ui.set_row_height(CONTROL_HEIGHT);
                    ui.spacing_mut().item_spacing.x = 10.;
                    let label = ui.strong(scan_progress(check.operation, state, sample));
                    if state != LocalCheckState::Running {
                        ui.ctx().accesskit_node_builder(label.id, |node| {
                            node.set_live(egui::accesskit::Live::Polite);
                        });
                    }
                    if let Some((done, total)) = sample {
                        scan_meter(ui, check.operation, done, total);
                    }
                    let button = egui::Button::new(check.operation.control_label(state))
                        .min_size(vec2(0., CONTROL_HEIGHT));
                    if ui.add(button).clicked() {
                        control.set_paused(state == LocalCheckState::Running);
                        ui.ctx().request_repaint();
                    }
                });
                ui.add_space(3.);
                if state == LocalCheckState::PauseRequested {
                    ui.ctx().request_repaint_after(Duration::from_millis(150));
                }
            }
            State::Done(result) => {
                ui.horizontal(|ui| {
                    ui.set_row_height(CONTROL_HEIGHT);
                    if let Ok(counts) = result {
                        let (slot, _) = ui.allocate_exact_size(vec2(16., CONTROL_HEIGHT), Sense::hover());
                        let mark = Rect::from_center_size(slot.center(), vec2(16., 16.));
                        let colors = Palette::of(ui);
                        let (glyph, tint) = if counts.lost_bytes > 0 {
                            (Icon::Warning, colors.oxide)
                        } else {
                            (Icon::Check, colors.complete)
                        };
                        icon(ui, mark, glyph, tint);
                    }
                    let title = tr(match (check.operation, result.is_ok()) {
                        (Operation::Verify, true) => "Verificación completada",
                        (Operation::Verify, false) => "No se pudieron verificar los datos locales.",
                        (Operation::Recover(_), true) => "Recuperación completada",
                        (Operation::Recover(_), false) => "No se pudo completar la recuperación.",
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = match check.operation {
                            Operation::Verify => "Ocultar resultado de la verificación",
                            Operation::Recover(_) => "Ocultar resultado de la recuperación",
                        };
                        dismiss =
                            inspector::glyph_button(ui, Icon::Close, tr(label), true).clicked();
                        if let Ok(counts) = result && !counts.changed_files.is_empty() {
                            check.files.toggle(ui, counts.changed_files.len(), detail.is_some());
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let heading = ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                            ui.ctx().accesskit_node_builder(heading.id, |node| {
                                node.set_live(egui::accesskit::Live::Polite);
                            });
                            heading.on_hover_text(title);
                        });
                    });
                });
                if let Ok(counts) = result {
                    if !check.files.open || ui.available_height() >= 175. {
                        report_totals(ui, check.operation, counts);
                    }
                    if check.files.open && let Some(detail) = detail {
                        inspect = ui.push_id(("resultado-archivos", row.id, check.request), |ui| {
                            check.files.show(ui, &counts.changed_files, &detail.files)
                        }).inner;
                    }
                } else if let Err(error) = result {
                    let detail = error
                        .strip_prefix("No se pudieron verificar los datos locales.")
                        .unwrap_or(error)
                        .trim_start_matches(": ");
                    if !detail.is_empty() {
                        notifications::action_error(ui, detail);
                    }
                }
            }
        }
        if dismiss {
            self.records.remove(&row.id);
        }
        inspect
    }
}

fn report_totals(ui: &mut Ui, operation: Operation, counts: &RecheckResult) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.;
        ui.label(tf(
            "Total verificado en el torrent: {0}",
            &[&bytes(counts.verified_bytes)],
        ));
        if counts.lost_bytes > 0 {
            ui.label(tf(
                "Datos que han dejado de ser válidos: {0}",
                &[&bytes(counts.lost_bytes)],
            ));
        }
        if let Operation::Recover(target) = operation {
            if counts.copied_bytes == 0 {
                let (message, hint) = match target {
                    RecoveryTarget::Folder => (
                        "La carpeta no aportó piezas nuevas.",
                        "Comprueba que los nombres y las subcarpetas coinciden con los de la pestaña Archivos.",
                    ),
                    RecoveryTarget::File(_) => (
                        "El archivo no aportó piezas nuevas.",
                        "Elige una copia del mismo archivo. Puede tener otro nombre.",
                    ),
                };
                let hint = tr(hint);
                let label = ui.label(tr(message)).on_hover_text(hint);
                ui.ctx().accesskit_node_builder(label.id, |node| node.set_description(hint));
            } else {
                let label = match target {
                    RecoveryTarget::Folder => "Copiado desde la carpeta: {0}",
                    RecoveryTarget::File(_) => "Copiado desde el archivo: {0}",
                };
                ui.label(tf(label, &[&bytes(counts.copied_bytes)]));
            }
        } else if counts.recovered_bytes > 0 {
            ui.label(tf(
                "Datos recuperados: {0}",
                &[&bytes(counts.recovered_bytes)],
            ));
        }
        if operation == Operation::Verify && counts.lost_bytes == 0 && counts.recovered_bytes == 0 {
            ui.label(tr("Sin cambios en los datos verificados."));
        }
    });
}

fn scan_sample(row: &TorrentRow, state: LocalCheckState, worker_bytes: u64) -> Option<(u64, u64)> {
    // Snapshots from before admission still describe the download. Once the worker
    // acknowledges a pause its own count includes the last piece it finished.
    if row.state != "checking" || row.total_bytes == 0 {
        return None;
    }
    let done = if state == LocalCheckState::Paused { worker_bytes } else { row.progress_bytes };
    Some((done.min(row.total_bytes), row.total_bytes))
}

fn scan_meter(ui: &mut Ui, operation: Operation, done: u64, total: u64) {
    let fraction = done as f64 / total as f64;
    let colors = Palette::of(ui);
    let width = (ui.max_rect().width() * 0.16).clamp(48., 144.);
    ui.visuals_mut().extreme_bg_color = colors.line;
    let meter = ui.add(
        egui::ProgressBar::new(fraction as f32)
            .desired_width(width)
            .desired_height(6.)
            .corner_radius(2)
            .fill(colors.oxide),
    );
    let (value, maximum, value_text) = match operation {
        Operation::Verify => {
            let range = tf("{0} de {1}", &[&bytes(done), &bytes(total)]);
            let exact = format!("{} {}", tf("{0} de {1}", &[&done, &total]), tr("B"));
            ui.colored_label(colors.secondary, range).on_hover_text(&exact);
            (done as f64, total as f64, exact)
        }
        Operation::Recover(_) => (fraction * 100., 100., progress_label(done, total, false)),
    };
    ui.ctx().accesskit_node_builder(meter.id, |node| {
        node.set_label(tr("Progreso"));
        node.set_min_numeric_value(0.);
        node.set_max_numeric_value(maximum);
        node.set_numeric_value(value);
        node.set_value(value_text);
    });
}

fn scan_progress(operation: Operation, state: LocalCheckState, sample: Option<(u64, u64)>) -> String {
    if state == LocalCheckState::PauseRequested {
        return tr(match operation {
            Operation::Verify => "Pausando la verificación…",
            Operation::Recover(_) => "Pausando la recuperación…",
        })
        .to_owned();
    }
    if state == LocalCheckState::Paused {
        let label = operation.paused_label();
        return if let Some((done, total)) = sample {
            format!("{label} · {}", progress_label(done, total, false))
        } else {
            label.to_owned()
        };
    }
    if let Some((done, total)) = sample {
        let label = match operation {
            Operation::Verify => "Verificando datos locales: {0}",
            Operation::Recover(RecoveryTarget::Folder) => "Recuperando piezas desde la carpeta: {0}",
            Operation::Recover(RecoveryTarget::File(_)) => "Recuperando piezas desde el archivo: {0}",
        };
        tf(label, &[&progress_label(done, total, false)])
    } else {
        tr(match operation {
            Operation::Verify => "Verificando datos locales…",
            Operation::Recover(RecoveryTarget::Folder) => "Recuperando piezas desde la carpeta…",
            Operation::Recover(RecoveryTarget::File(_)) => "Recuperando piezas desde el archivo…",
        })
        .to_owned()
    }
}

impl LibraryUi {
    pub(super) fn scope_matches(&self, row: &TorrentRow) -> bool {
        self.nav.matches(row)
            || (self.selected == Some(row.id)
                && matches!(&self.nav.scope, categories::Scope::State(filter)
                    if self.verification.get(row).is_some_and(|c| c.source_filter == Some(*filter)
                        && matches!(c.state, State::Done(_)))))
    }

    fn selected_for_check(&self) -> Option<(usize, String)> {
        if !self.library_active() || self.transfers.hashes.len() != 1 {
            return None;
        }
        let row = self.rows.iter().find(|row| {
            Some(row.id) == self.selected
                && self.transfers.hashes.contains(&row.info_hash)
                && !self.removing.contains(&row.info_hash)
                && self.verification.can_start(row)
        })?;
        Some((row.id, row.info_hash.clone()))
    }

    pub(super) fn verify_selected(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        if let Some((id, hash)) = self.selected_for_check() {
            self.check_local_files(ctx, d, id, &hash, None);
        }
    }

    pub(super) fn choose_recovery_folder(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        self.choose_copy(ctx, d, RecoveryTarget::Folder);
    }

    pub(super) fn choose_recovery_file(&mut self, ctx: &Context, d: &Arc<Desktop>, index: usize) {
        self.choose_copy(ctx, d, RecoveryTarget::File(index));
    }

    fn choose_copy(&mut self, ctx: &Context, d: &Arc<Desktop>, target: RecoveryTarget) {
        let Some((id, hash)) = self.selected_for_check() else {
            return;
        };
        let title = match target {
            RecoveryTarget::Folder => tr("Elegir la carpeta con la copia").to_owned(),
            RecoveryTarget::File(index) => {
                let Some(file) = self.detail.as_ref()
                    .filter(|detail| detail.id == id && detail.hash == hash)
                    .and_then(|detail| detail.files.iter().find(|f| f.index == index && f.wanted && f.bytes > 0))
                else { return };
                let basename = file.path.rsplit(['/', '\\']).next().unwrap_or(&file.path);
                tf("Elegir la copia de {0}", &[&basename])
            }
        };
        let Ok(transfer) = d.engine.checked_handle(id, &hash) else {
            return;
        };
        self.run(ctx, d, async move {
            let mut picker = rfd::AsyncFileDialog::new().set_title(title);
            if let Some(parent) = transfer.output_folder().parent() {
                picker = picker.set_directory(parent);
            }
            let picked = match target {
                RecoveryTarget::Folder => picker.pick_folder().await,
                RecoveryTarget::File(_) => picker.pick_file().await,
            };
            let Some(copy) = picked else {
                return Ok(Change::Refresh);
            };
            Ok(Change::RecoveryCopy(ChosenCopy { transfer, target, path: copy.path().to_owned() }))
        });
    }

    pub(super) fn recover_chosen_copy(&mut self, ctx: &Context, desktop: &Arc<Desktop>, copy: ChosenCopy) {
        // The user may have selected a different transfer or a different piece
        // map while the native dialog was open. Keep the original target.
        let id = copy.transfer.id();
        let hash = copy.transfer.info_hash().as_string();
        if !desktop.engine.checked_handle(id, &hash)
            .is_ok_and(|current| Arc::ptr_eq(&current, &copy.transfer))
        {
            self.error = Some(tr("Esta transferencia ha cambiado.").to_owned());
            return;
        }
        self.check_local_files(ctx, desktop, id, &hash, Some(copy));
    }

    fn check_local_files(
        &mut self,
        ctx: &Context,
        d: &Arc<Desktop>,
        id: usize,
        hash: &str,
        source: Option<ChosenCopy>,
    ) {
        let Some(row) = self.rows.iter().find(|r| r.id == id && r.info_hash == hash) else {
            return;
        };
        let operation = source.as_ref().map_or(Operation::Verify, |copy| Operation::Recover(copy.target));
        if self.removing.contains(hash) {
            return;
        }
        let Some((request, control)) = self.verification.begin(row, &self.nav.scope, operation)
        else {
            return;
        };
        let (id, hash) = (row.id, row.info_hash.clone());
        self.notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_check_started(&hash);
        let (worker, sender, ctx) = (d.clone(), self.sender.clone(), ctx.clone());
        self.last_read = None;
        ctx.request_repaint();
        d.runtime.spawn(async move {
            let result = match source {
                Some(ChosenCopy { target: RecoveryTarget::Folder, path, .. }) =>
                    worker.engine.recover_from_folder_controlled(id, &hash, path, control).await,
                Some(ChosenCopy { target: RecoveryTarget::File(index), transfer, path }) =>
                    worker.engine.recover_from_file_controlled(transfer, index, path, control).await,
                None => worker.engine.recheck_controlled(id, &hash, control).await,
            }
            .map_err(|e| format!("{e:#}"));
            let _ = sender.send((
                0,
                Ok(Change::Verified {
                    id,
                    request,
                    result,
                }),
            ));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reports_real_scan_counts_and_keeps_the_selected_file_filter() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let draw = |checks: &mut Checks, row: &TorrentRow| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(340., 400.))),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| checks.show(ui, row, None));
            })
        };
        let frame = |checks: &mut Checks, row: &TorrentRow| {
            draw(checks, row).platform_output.accesskit_update.unwrap()
        };
        let meter = |checks: &mut Checks, row: &TorrentRow| {
            frame(checks, row).nodes.into_iter().map(|(_, node)| node)
                .find(|node| node.role() == egui::accesskit::Role::ProgressIndicator)
        };
        let render = |checks: &mut Checks, row: &TorrentRow| {
            frame(checks, row).nodes
                .iter()
                .flat_map(|(_, n)| [n.label(), n.value()])
                .flatten()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let index = library
            .rows
            .iter()
            .position(|r| r.state == "paused")
            .unwrap();
        let id = library.rows[index].id;
        library.select(id);
        library.nav.scope = categories::Scope::State(Filter::Paused);
        library.tab = Tab::Pieces(Some(6));
        let row = &mut library.rows[index];
        row.progress_bytes = row.total_bytes;
        assert!(
            !render(&mut library.verification, row).contains(&tr("Verificación completada").into())
        );
        let (request, control) = library
            .verification
            .begin(row, &library.nav.scope, Operation::Verify)
            .unwrap();
        assert_eq!(
            library.verification.progress(row).as_deref(),
            Some(tr("Verificando datos locales…"))
        );
        let shown = render(&mut library.verification, row);
        assert!(shown.contains(&tr("Pausar verificación").to_owned()));
        assert!(meter(&mut library.verification, row).is_none());
        control.set_paused(true);
        let shown = render(&mut library.verification, row);
        assert!(shown.contains(&tr("Continuar verificación").to_owned()));
        assert!(library.verification.running());
        control.set_paused(false);
        assert!(!library.verification.can_start(row));
        row.state = "checking";
        row.manual_transfer_state = Some("paused");
        row.progress_bytes = row.total_bytes / 2;
        let reading = tf(
            "Verificando datos locales: {0}",
            &[&crate::i18n::percent(50)],
        );
        assert!(render(&mut library.verification, row).contains(&reading));
        let progress = meter(&mut library.verification, row).unwrap();
        assert_eq!(progress.numeric_value(), Some(row.progress_bytes as f64));
        assert_eq!(progress.max_numeric_value(), Some(row.total_bytes as f64));
        assert!(progress.bounds().unwrap().x1 <= 340.);
        assert!(library.verification.paused_checked_bytes(row).is_none());

        // The acknowledgement can arrive between two library snapshots. Both
        // frames must display the count at which the worker actually stopped.
        let acknowledged = row.total_bytes * 3 / 4;
        for cached in [row.total_bytes / 2, acknowledged] {
            row.progress_bytes = cached;
            let sample = scan_sample(row, LocalCheckState::Paused, acknowledged);
            assert_eq!(sample, Some((acknowledged, row.total_bytes)));
            for operation in [
                Operation::Verify,
                Operation::Recover(RecoveryTarget::Folder),
                Operation::Recover(RecoveryTarget::File(6)),
            ] {
                assert_eq!(
                    scan_progress(operation, LocalCheckState::Paused, sample),
                    format!("{} · {}", operation.paused_label(), crate::i18n::percent(75))
                );
            }
        }
        row.progress_bytes = row.total_bytes / 2;
        library.sync_transfer_selection();
        assert_eq!(library.selected, Some(id));
        assert!(library.tab == Tab::Pieces(Some(6)));
        library.nav.scope = categories::Scope::State(Filter::Done);
        assert!(!library.scope_matches(&library.rows[index]));
        library.nav.scope = categories::Scope::State(Filter::Paused);

        // Changing selection leaves the row in the filter that matches its
        // current transfer intent. Resuming the transfer moves the row.
        library.selected = None;
        assert!(library.scope_matches(&library.rows[index]));
        library.selected = Some(id);
        library.rows[index].manual_transfer_state = Some("downloading");
        assert!(!library.scope_matches(&library.rows[index]));
        library.nav.scope = categories::Scope::State(Filter::Active);
        assert!(library.scope_matches(&library.rows[index]));
        library.nav.scope = categories::Scope::State(Filter::Paused);
        let counts = |lost_bytes, recovered_bytes| RecheckResult {
            verified_bytes: 512,
            lost_bytes,
            recovered_bytes,
            copied_bytes: 0,
            ..Default::default()
        };
        library.verification.finish(id, request, Ok(counts(64, 32)));
        library.rows[index].manual_transfer_state = None;
        library.rows[index].state = "downloading";
        assert!(library.scope_matches(&library.rows[index]));
        library.selected = None;
        assert!(!library.scope_matches(&library.rows[index]));
        library.selected = Some(id);
        let row = &mut library.rows[index];
        let result = render(&mut library.verification, row);
        let output = draw(&mut library.verification, row);
        let triangle = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Path(path) if path.points.len() == 4 && path.points.first() == path.points.last() => {
                Some(Rect::from_points(&path.points))
            }
            _ => None,
        }).expect("painted loss warning");
        let close = output.platform_output.accesskit_update.unwrap().nodes.into_iter()
            .find(|(_, n)| n.label() == Some(tr("Ocultar resultado de la verificación")))
            .and_then(|(_, n)| n.bounds()).expect("visible close button");
        let close_y = ((close.y0 + close.y1) * 0.5) as f32;
        assert!((triangle.center().y - close_y).abs() <= 2., "warning {triangle:?}, close {close:?}");
        for label in [
            tr("Verificación completada").to_owned(),
            tf("Total verificado en el torrent: {0}", &[&bytes(512)]),
            tf("Datos que han dejado de ser válidos: {0}", &[&bytes(64)]),
            tf("Datos recuperados: {0}", &[&bytes(32)]),
        ] {
            assert!(result.contains(&label), "{label}: {result:?}");
        }
        assert!(!result.contains(&tr("Sin cambios en los datos verificados.").into()));
        row.state = "paused";
        let (second, _) = library
            .verification
            .begin(row, &library.nav.scope, Operation::Verify)
            .unwrap();
        library
            .verification
            .finish(id, request, Err("stale".into()));
        assert!(library.verification.progress(row).is_some());
        library.verification.finish(id, second, Ok(counts(0, 0)));
        assert!(
            render(&mut library.verification, row)
                .contains(&tr("Sin cambios en los datos verificados.").into())
        );
        for (target, pending, progress_label, empty_label, copied_label) in [
            (
                RecoveryTarget::Folder, "Recuperando piezas desde la carpeta…",
                "Recuperando piezas desde la carpeta: {0}", "La carpeta no aportó piezas nuevas.",
                "Copiado desde la carpeta: {0}",
            ),
            (
                RecoveryTarget::File(6), "Recuperando piezas desde el archivo…",
                "Recuperando piezas desde el archivo: {0}", "El archivo no aportó piezas nuevas.",
                "Copiado desde el archivo: {0}",
            ),
        ] {
            let operation = Operation::Recover(target);
            let (request, _) = library.verification.begin(row, &library.nav.scope, operation).unwrap();
            assert_eq!(library.verification.progress(row).as_deref(), Some(tr(pending)));
            row.state = "checking";
            let percent = crate::i18n::percent(50);
            assert_eq!(library.verification.progress(row), Some(tf(progress_label, &[&percent])));
            let progress = meter(&mut library.verification, row).unwrap();
            assert_eq!(progress.max_numeric_value(), Some(100.));
            assert_eq!(progress.value(), Some(percent.as_str()));
            row.state = "paused";
            library.verification.finish(id, request, Ok(counts(0, 512)));
            assert!(render(&mut library.verification, row).contains(&tr(empty_label).to_owned()));
            let (request, _) = library.verification.begin(row, &library.nav.scope, operation).unwrap();
            library.verification.finish(id, request, Ok(RecheckResult {
                copied_bytes: 32,
                ..counts(0, 0)
            }));
            assert!(render(&mut library.verification, row).contains(&tf(copied_label, &[&bytes(32)])));
        }
        row.info_hash = "ffff".into();
        library.verification.sync(&library.rows);
        assert!(library.verification.records.is_empty());
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn file_picker_result_keeps_its_original_transfer_and_member() -> anyhow::Result<()> {
        use sha1w::{ISha1, Sha1};

        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
        let donor = temp.path().join("renamed-backup.bin");
        let payload = b"hello";
        std::fs::write(&donor, payload)?;
        let mut digest = Sha1::new();
        digest.update(payload);
        let mut torrent = b"d4:infod6:lengthi5e4:name8:Clip.wav12:piece lengthi16384e6:pieces20:".to_vec();
        torrent.extend(digest.finish());
        torrent.extend_from_slice(b"ee");
        let id = desktop.engine.import_prepared(torrent.clone(), None, vec![], true, None).await?.id;
        let original = desktop.engine.handle(id)?;
        original.wait_until_initialized().await?;
        let other_id = library.rows.iter().find(|row| row.id != id).unwrap().id;
        library.rows.retain(|row| row.id == other_id);
        library.rows.extend(desktop.engine.list());
        library.select(id);
        let picker_result = || Change::RecoveryCopy(ChosenCopy {
            transfer: original.clone(),
            target: RecoveryTarget::File(0),
            path: donor.clone(),
        });
        let result = picker_result();
        library.select(other_id);
        library.tab = Tab::Pieces(Some(8));
        let ctx = Context::default();
        library.sender.send((0, Ok(result))).unwrap();
        library.apply_events(&ctx, &desktop);
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while library.verification.running() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                library.apply_events(&ctx, &desktop);
            }
        }).await?;
        let record = library.verification.records.get(&id).expect("report for original transfer");
        let State::Done(Ok(report)) = &record.state else { panic!("file recovery failed") };
        assert_eq!(report.copied_bytes, payload.len() as u64);
        assert_eq!(std::fs::read(original.output_folder().join("Clip.wav"))?, payload);
        assert_eq!(library.selected, Some(other_id));
        assert!(library.tab == Tab::Pieces(Some(8)));
        assert!(!library.verification.records.contains_key(&other_id));

        let stale = picker_result();
        desktop.engine.remove(id).await?;
        let replaced = desktop.engine.import_prepared(torrent, None, vec![], true, None).await?.id;
        let replacement = desktop.engine.handle(replaced)?;
        replacement.wait_until_initialized().await?;
        assert_eq!(replacement.info_hash(), original.info_hash());
        assert!(!Arc::ptr_eq(&replacement, &original));
        let previous_request = library.verification.next_request;
        library.sender.send((0, Ok(stale))).unwrap();
        library.apply_events(&ctx, &desktop);
        assert_eq!(library.error.as_deref(), Some(tr("Esta transferencia ha cambiado.")));
        assert_eq!(library.verification.next_request, previous_request);
        desktop.engine.stop().await;
        Ok(())
    }
}
