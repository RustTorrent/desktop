use super::*;
use appearance::*;
use crate::bandwidth::EffectiveLimit;
use crate::engine::health::TransferHealth;
use crate::engine::resume_space::ResumeSpace;

#[path = "explorer.rs"]
mod explorer;
pub(super) use explorer::{Explorer, glyph_button};
mod health;
mod network;
mod pieces;
mod recovery;
pub(super) use recovery::RecoveryView;
pub(super) use network::NetworkDetail;
pub(super) use network::tracker_failure;
#[cfg(windows)]
#[path = "shell_reveal.rs"]
mod shell_reveal;

pub(super) enum FolderLocation {
    Download(String),
    Recovery(PathBuf),
}

impl FolderLocation {
    pub(super) fn resolve(
        &self, engine: &crate::engine::Engine, target: &crate::engine::TransferTarget,
    ) -> anyhow::Result<crate::engine::VerifiedFolder> {
        target.resolve(engine)?;
        let path = match self {
            Self::Download(relative) => engine.manifest_folder(target.id, &target.hash, relative)?,
            Self::Recovery(expected) => engine.move_recovery_folder(target.id, &target.hash, expected)?,
        };
        // A removal and reimport during disk I/O may reuse both slot and hash.
        target.resolve(engine)?;
        Ok(path)
    }
}

pub(super) enum Action {
    Play(usize),
    Inspect(Tab),
    Folder(String),
    CopyEntries(String, CopyNotice),
    MoveRecoveryFolder(PathBuf),
    #[cfg(windows)]
    Reveal(usize),
    Move,
    LocateFolder,
    CancelMove,
    RestartMove,
    Retry,
    Resume,
    RefreshSpace,
    WaitForSpace,
    WaitToResume,
    CancelSpaceWait,
    CancelQueuedSpace,
    Verify,
    RecoverFromFolder,
    RecoverFromFile(usize),
    EditFiles(Option<usize>),
    FilePriority(Vec<usize>, FilePriority),
    FilesWanted(Vec<usize>, bool),
    AddTrackers,
    EditTrackers(Option<usize>),
    RetryTracker(String, std::time::Instant),
}

fn recover_file_button(ui: &mut Ui, file: &FileRow, enabled: bool, min_height: f32) -> bool {
    let hint = if file.bytes == 0 {
        tr("Este archivo está vacío.").to_owned()
    } else if !file.wanted {
        tr("Incluye este archivo en la descarga para recuperarlo.").to_owned()
    } else {
        tf("Elige una copia de {0}. Puede tener otro nombre.", &[&file.path])
    };
    let enabled = enabled && file.wanted && file.bytes > 0;
    let label = tr("Recuperar desde un archivo…");
    let response = if min_height == 0. {
        transfer_menu::command(ui, Icon::Retry, enabled, label, None)
    } else {
        ui.add_enabled(enabled, egui::Button::new(label).min_size(vec2(0., min_height)))
    };
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(hint.as_str()));
    response.on_hover_text(&hint).on_disabled_hover_text(hint).clicked()
}

impl Detail {
    fn network_panel_id(&self, panel: impl std::hash::Hash) -> egui::Id {
        egui::Id::new((panel, &self.hash, self.source.as_ptr()))
    }
}

impl LibraryUi {
    pub(super) fn inspector(&mut self, ui: &mut Ui, ctx: &Context, d: &Arc<Desktop>, find: &mut bool) {
        let colors = Palette::of(ui);
        let Some(row) = self.rows.iter().find(|r| Some(r.id) == self.selected) else {
            return;
        };
        let mut share_requested = false;
        let mut scenes_requested = false;
        let mut limits_requested = false;
        let current = self.detail.as_ref().filter(|d| d.id == row.id && d.hash == row.info_hash);
        let relink = current.is_some_and(|d| d.folder.pending_relink.is_some() && d.folder.pending_path.is_some());
        let has_card = relink || row.error.is_some() || (row.needs_space_review && current.is_some());
        let separate = self.recovery_view.prepare(ui, has_card, relink);
        let mut recovery_only = separate && !self.recovery_view.content;
        let health = self.transfer_health.status(row);
        let mut notice = health.zip(current)
            .map(|(status, detail)| health::diagnosis(ui, status, &detail.trackers));
        let short = notice.as_ref().is_some_and(|message| message.needs_shortcut(ui));
        let mut shortcut = None;
        let header = vec2(ui.available_width(), CONTROL_HEIGHT);
        let tab_ids = ui.allocate_ui_with_layout(header, Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            let tabs = [
                (Tab::Files, tr("Archivos")),
                (Tab::Peers, tr("Pares")),
                (Tab::Trackers, tr("Trackers")),
                (
                    if matches!(self.tab, Tab::Pieces(_)) {
                        self.tab
                    } else {
                        Tab::Pieces(None)
                    },
                    tr("Piezas"),
                ),
            ].map(|(tab, label)| {
                let active = !recovery_only && (self.tab == tab || (tab == Tab::Peers && matches!(self.tab, Tab::PeersAt { .. })));
                let button = tab_label(ui, label, active);
                if matches!(tab, Tab::Pieces(_)) {
                    crate::guide::mark(ui.ctx(), crate::guide::Spot::Pieces, button.rect);
                }
                if button.clicked() && (self.tab != tab || recovery_only) {
                    self.recovery_view.prefer_content();
                    recovery_only = false;
                    self.playback_file_to_reveal = None;
                    self.tab = tab;
                    self.last_read = None;
                    ctx.request_repaint();
                }
                (tab, button.id)
            });
            if separate && tab_label(ui, tr("Recuperación"), recovery_only).clicked() {
                self.recovery_view.content = false;
                self.playback_file_to_reveal = None;
                recovery_only = true;
                ctx.request_repaint();
            }
            ui.add_space(10.);
            ui.separator();
            ui.add_space(8.);
            if short && self.tab == Tab::Files && !recovery_only
                && let Some(message) = notice.take()
            {
                shortcut = ui.push_id(("file-health", &row.info_hash), |ui| message.shortcut(ui)).inner;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if explorer::glyph_button(ui, Icon::Close, tr("Cerrar detalle"), true).clicked() {
                    self.playback_file_to_reveal = None;
                    self.player_inspection = None;
                    self.selected = None;
                    self.detail = None;
                }
                if self.transfers.hashes.len() == 1 {
                    let enabled = !self.busy && !self.removing.contains(&row.info_hash);
                    share_requested = glyph_button(ui, Icon::Share, tr("Compartir transferencia…"), enabled).clicked() && enabled;
                    if self.explorer.has_media(&row.info_hash) {
                        scenes_requested = glyph_button(ui, Icon::Bookmark, tr("Escenas guardadas…"), enabled).clicked();
                    }
                    if let Ok(local) = d.engine.transfer_rates(row.id, &row.info_hash)
                        && local != Default::default()
                    {
                        let status = d.engine.bandwidth_status();
                        let shared = status.rates();
                        let directions = [
                            ("Bajada", "↓", EffectiveLimit::new(local.download_bps, shared.download_bps)),
                            ("Subida", "↑", EffectiveLimit::new(local.upload_bps, shared.upload_bps)),
                        ];
                        let rates = directions.iter().filter(|(_, _, limit)| limit.rate.is_some())
                            .map(|(_, arrow, limit)| format!("{arrow} {}", bandwidth::byte_limit_label(limit.rate)))
                            .collect::<Vec<_>>().join("  ");
                        let details = directions.iter().map(|(label, _, limit)| {
                            format!("{}  {}", tr(label), bandwidth::effective_limit_label(*limit, status.alternative))
                        }).collect::<Vec<_>>().join("\n");
                        let title = tr("Límites de esta transferencia");
                        let hint = format!("{title}\n{details}");
                        let button = if ui.available_width() >= 310. {
                            ui.add_enabled(enabled, egui::Button::new(&rates).min_size(vec2(0., CONTROL_HEIGHT)))
                                .on_hover_text(&hint)
                        } else {
                            glyph_button(ui, Icon::Connection, &hint, enabled)
                        };
                        ui.ctx().accesskit_node_builder(button.id, |node| {
                            node.set_label(title);
                            node.set_description(details);
                        });
                        limits_requested = button.clicked() && enabled;
                    }
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(self.nav.display_name(row))
                            .strong()
                            .color(colors.ink)
                            .size(14.),
                    )
                    .truncate(),
                )
                .on_hover_text(&row.name);
            });
            tabs
        }).inner;
        if self.selected.is_none() {
            return;
        }
        if limits_requested {
            self.open_transfer_limits(d);
            return;
        }
        if scenes_requested {
            self.open_saved_scenes(d);
            return;
        }
        let edge = ui.max_rect();
        let top = ui.next_widget_position().y - 2.;
        ui.painter()
            .hline(edge.x_range(), top, Stroke::new(1., colors.line));
        let detail = self.detail.as_ref().filter(|d| d.id == row.id && d.hash == row.info_hash);
        let inspected_file = self.verification.show(ui, row, detail);
        let mut action = None;
        let mut folder_available = true;
        // Folder checks keep running while the user reads Files or Peers. A
        // hidden card must never make an unavailable folder appear usable.
        let show_card = !separate || recovery_only;
        let wait_key = if show_card && (row.needs_space_review || row.error.is_some()) {
            d.engine.space_wait_key(row.id, &row.info_hash)
        } else {
            None
        };
        if row.error.is_none() {
            self.recovery_disk = Default::default();
        }
        if let Some(folder) = detail.map(|d| &d.folder)
            && let (Some(mode), Some(destination)) = (folder.pending_relink, &folder.pending_path)
        {
            folder_available = false;
            if show_card {
                action = self.recovery_view.show(ui, row, |ui| {
                    recovery::pending_relink(ui, mode, destination, folder.move_error.as_deref(), !self.busy)
                });
            }
        } else if row.needs_space_review && show_card && let Some(detail) = detail {
            let id = row.id;
            // A queue handoff can outlive the in-memory monitor. While the row
            // catches up, never substitute a single-transfer estimate or action.
            let queued = d.engine.queued_space_status(&row.info_hash);
            let (hold, measurement) = if queued.is_some() || row.state == "queued" {
                (recovery::ImportHold::Queued, queued)
            } else if let Some(sample) = d.engine.space_waits.resume_wait_status(id, &row.info_hash) {
                (recovery::ImportHold::Monitoring, Some(sample))
            } else {
                let worker = d.clone();
                let hash = row.info_hash.clone();
                let sample = self.resume_disk.poll_review(
                    ui, &detail.folder.path, &d.runtime,
                    |s| !matches!(s, ResumeSpace::Checking),
                    move |_, cancelled| {
                        let status = worker.engine.checked_handle(id, &hash)
                            .and_then(|handle| worker.engine.resume_space_status(&handle, cancelled));
                        Some(status.unwrap_or(ResumeSpace::Unavailable))
                    },
                );
                (recovery::ImportHold::Manual, sample)
            };
            let enabled = !self.busy && !self.removing.contains(&row.info_hash)
                && (hold != recovery::ImportHold::Queued || measurement.is_some());
            action = self.recovery_view.show(ui, row, |ui| {
                ui.push_id(("resume-space", detail.source.as_ptr(), wait_key), |ui| {
                    recovery::paused_space(ui, measurement, hold, detail,
                        !recovery_only && self.tab == Tab::Files, enabled)
                }).inner
            });
        } else if let Some(reason) = &row.error {
            let wait = recovery::SpaceWait::for_transfer(d, row, detail);
            let kind = wait.issue_kind(row);
            let volume = detail
                .filter(|detail| recovery::is_storage_issue(kind, detail))
                .and_then(|detail| {
                    let interval = if kind == crate::diagnostics::IssueKind::DriveUnavailable {
                        Some(std::time::Duration::from_secs(3))
                    } else if kind.is_space_limit() {
                        Some(crate::space_wait::POLL_INTERVAL)
                    } else {
                        None
                    };
                    if let Some(interval) = interval {
                        let worker = d.clone();
                        let id = row.id;
                        let hash = row.info_hash.clone();
                        self.recovery_disk.poll_while_open(ui, &detail.folder.path, &d.runtime,
                            Some(interval), move |path, _| worker.engine.recovery_volume_space(id, &hash, path))
                    } else {
                        self.recovery_disk.poll(ui, &detail.folder.path, &d.runtime, crate::engine::exact_volume_space)
                    }
                });
            folder_available = kind != crate::diagnostics::IssueKind::DriveUnavailable || volume.is_some();
            if show_card {
                action = self.recovery_view.show(ui, row, |ui| {
                    let source = detail.map(|detail| detail.source.as_ptr());
                    ui.push_id(("write-space", source, wait_key), |ui| recovery::show(
                        ui, row, detail, reason, kind, volume, self.explorer.selected_bytes(&row.info_hash), wait,
                    )).inner
                });
            }
        }
        let Some(detail) = detail else {
            if share_requested {
                self.share_selected(d);
            } else if matches!(action, Some(Action::Retry)) {
                self.run_transfer_action(ctx, d, TransferAction::Retry, wait_key);
            }
            return;
        };
        let verify = (self.transfers.hashes.len() == 1)
            .then(|| self.verification.can_start(row) && !self.removing.contains(&row.info_hash));
        match self.tab {
            _ if recovery_only || (has_card && show_card && !self.recovery_view.content_fits(ui)) => {}
            Tab::Pieces(file) => {
                action = pieces::show(ui, detail, &self.explorer, file, verify).or(action);
            }
            Tab::Files => {
                action = shortcut.or_else(|| notice.and_then(|message| message.show(ui))).or(action);
                action = self
                    .explorer
                    .show(ui, detail, self.view.unwrap_or_default().compact, folder_available, verify, find)
                    .or(action);
            }
            Tab::Peers => {
                let empty_list = !self.network_detail.is_following() && !self.network_detail.has_peer_filters()
                    && detail.loaded_tab == Tab::Peers && detail.swarm.as_ref().is_some_and(|s| s.peers.is_empty());
                let list_health = health.filter(|h| empty_list && matches!(h, TransferHealth::NoDiscovery | TransferHealth::WaitingForPeers { .. }));
                if empty_list && (list_health.is_some() || matches!(row.state, "paused" | "queued"))
                    && self.network_detail.returning_to_empty_list()
                    && let Some((_, id)) = tab_ids.iter().find(|(tab, _)| *tab == Tab::Peers)
                {
                    ctx.memory_mut(|m| m.request_focus(*id));
                }
                if list_health.is_some() && let Some(message) = notice {
                    action = message.show(ui).or(action);
                } else {
                    ui.push_id(detail.network_panel_id("pares"), |ui| {
                        self.network_detail.peers(ui, detail, row.state, find)
                    });
                }
            }
            Tab::PeersAt { file, offset } => {
                let back = ui.push_id(detail.network_panel_id(("pares-reproduccion", file)), |ui| {
                    self.network_detail.playback_peers(ui, detail, file, offset)
                }).inner;
                if back {
                    action = Some(Action::Inspect(Tab::Peers));
                }
            }
            Tab::Trackers => {
                if let Some(edit) = ui
                    .push_id(detail.network_panel_id("trackers"), |ui| {
                        self.network_detail.trackers(ui, detail, find)
                    })
                    .inner
                {
                    action = Some(edit);
                }
            }
        }
        if share_requested {
            self.share_selected(d);
            return;
        }
        if let Some(action) = action.or_else(|| inspected_file.map(|file| Action::Inspect(Tab::Pieces(Some(file))))) {
            self.inspector_action(ctx, d, action, recovery_only, &tab_ids, wait_key);
        }
    }

    // Menu commands and the inspector must use the same editors and instance checks.
    pub(super) fn open_folder(
        &mut self, ctx: &Context, desktop: &Arc<Desktop>,
        target: crate::engine::TransferTarget, location: FolderLocation,
    ) {
        let worker = desktop.clone();
        self.run(ctx, desktop, async move {
            tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let path = location.resolve(&worker.engine, &target)?;
                #[cfg(windows)]
                shell_reveal::open_folder(path.as_ref())?;
                #[cfg(not(windows))]
                open::that_detached(path.as_ref())?;
                Ok(())
            })
            .await
            .map_err(crate::message)?
            .map_err(crate::message)?;
            Ok(Change::Refresh)
        });
    }

    pub(super) fn inspector_action(
        &mut self, ctx: &Context, d: &Arc<Desktop>, action: Action, recovery_only: bool, tab_ids: &[(Tab, egui::Id)],
        wait_key: Option<WaitKey>,
    ) {
        let Some(row) = self.rows.iter().find(|r| Some(r.id) == self.selected) else { return };
        let Some(detail) = self.detail.as_ref().filter(|d| d.id == row.id && d.hash == row.info_hash) else { return };
        let id = detail.id;
        match action {
            Action::Inspect(tab) => {
                self.recovery_view.prefer_content();
                self.playback_file_to_reveal = None;
                self.tab = tab;
                self.last_read = None;
                if let Some((_, id)) = tab_ids.iter().find(|(t, _)| std::mem::discriminant(t) == std::mem::discriminant(&tab)) {
                    ctx.memory_mut(|m| m.request_focus(*id));
                }
                ctx.request_repaint();
            }
            Action::Retry => self.run_transfer_action(ctx, d, TransferAction::Retry, wait_key),
            Action::Resume => self.run_transfer_action(ctx, d, TransferAction::Resume, wait_key),
            Action::RefreshSpace => {
                self.resume_disk.refresh();
                ctx.request_repaint();
            }
            wait @ (Action::WaitForSpace | Action::WaitToResume) => {
                let worker = d.clone();
                let hash = detail.hash.clone();
                self.run(ctx, d, async move {
                    match wait {
                        Action::WaitToResume => worker.wait_for_resume_space(id, &hash).await,
                        _ => worker.wait_for_space(id, &hash).await,
                    }.map_err(crate::message)?;
                    Ok(Change::Refresh)
                });
            }
            Action::CancelSpaceWait | Action::CancelQueuedSpace => {
                if let Some(key) = wait_key {
                    self.cancel_wait(ctx, d, detail.transfer_target(), key);
                }
            }
            Action::Verify => self.verify_selected(ctx, d),
            Action::RecoverFromFolder => self.choose_recovery_folder(ctx, d),
            Action::RecoverFromFile(index) => self.choose_recovery_file(ctx, d, index),
            Action::LocateFolder => {
                let target = detail.transfer_target();
                self.run(ctx, d, async move {
                    let picker = rfd::AsyncFileDialog::new().set_title(tr("Localizar la carpeta de descarga"));
                    if let Some(folder) = picker.pick_folder().await {
                        return Ok(Change::LocateDownload { target, folder: folder.path().to_path_buf() });
                    }
                    Ok(Change::Refresh)
                });
            }
            Action::RestartMove => {
                d.restart.store(true, std::sync::atomic::Ordering::SeqCst);
                #[cfg(windows)]
                {
                    self.exit_requested = true;
                }
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
            Action::CopyEntries(text, notice) => {
                if let Err(error) = detail.transfer_target().resolve(&d.engine) {
                    self.copy_notice = None;
                    self.error = Some(crate::message(error));
                    self.last_read = None;
                    return;
                }
                ctx.copy_text(text);
                self.copy_notice = Some(notice.timed(ctx));
            }
            Action::Play(index) => self.play(ctx, d, Some(index)),
            #[cfg(windows)]
            Action::Reveal(index) => {
                let worker = d.clone();
                let target = detail.transfer_target();
                self.run(ctx, d, async move {
                    tokio::task::spawn_blocking(move || {
                        target.resolve(&worker.engine)?;
                        let file = worker.engine.file_to_reveal(id, &target.hash, index)?;
                        target.resolve(&worker.engine)?;
                        shell_reveal::show(file)
                    })
                    .await
                    .map_err(crate::message)?
                    .map_err(crate::message)?;
                    Ok(Change::Refresh)
                });
            }
            Action::Folder(relative) => {
                self.open_folder(ctx, d, detail.transfer_target(), FolderLocation::Download(relative));
            }
            Action::MoveRecoveryFolder(expected) => {
                self.open_folder(ctx, d, detail.transfer_target(), FolderLocation::Recovery(expected));
            }
            Action::EditFiles(index) => {
                let focus = if recovery_only { index.or_else(|| self.inspected_playback_index()) } else { index };
                self.edit_files(ctx, focus);
            }
            Action::FilePriority(indices, priority) => {
                let worker = d.clone();
                let target = detail.transfer_target();
                self.run(ctx, d, async move {
                    let files = worker.engine.set_target_file_priorities(&target, indices, priority)
                        .await.map_err(crate::message)?;
                    Ok(Change::FilesUpdated { target, files, focus: None })
                });
            }
            Action::FilesWanted(indices, wanted) => {
                let worker = d.clone();
                let target = detail.transfer_target();
                let focus = ctx.memory(|m| m.focused());
                self.run(ctx, d, async move {
                    let files = worker.engine.set_target_files_wanted(&target, indices, wanted)
                        .await.map_err(crate::message)?;
                    Ok(Change::FilesUpdated { target, files, focus })
                });
            }
            Action::RetryTracker(url, report) => {
                let target = detail.transfer_target();
                let worker = d.clone();
                self.run(ctx, d, async move {
                    worker.engine.retry_tracker(&target, &url, report).await.map_err(crate::message)?;
                    Ok(Change::Refresh)
                });
            }
            open @ (Action::AddTrackers | Action::EditTrackers(_)) => {
                let target = crate::engine::TransferTarget {
                    id,
                    hash: detail.hash.clone(),
                    source: detail.source.clone(),
                };
                if let Err(error) = target.resolve(&d.engine) {
                    self.error = Some(crate::message(error));
                    self.last_read = None;
                    return;
                }
                let editor = if let Action::EditTrackers(selected) = open {
                    dialogs::TrackerEditor::new(&detail.trackers, selected)
                } else {
                    let mut editor = dialogs::TrackerEditor::new(&detail.trackers, None);
                    editor.begin_add();
                    editor
                };
                self.dialog = Some(Dialog::Trackers {
                    target,
                    title: self.nav.display_name(row).to_owned(),
                    editor,
                });
                self.error = None;
            }
            Action::Move => {
                let target = detail.transfer_target();
                if self.focus_move_review(ctx, &target) {
                    return;
                }
                let title = self.nav.display_name(row).to_owned();
                let source = detail.folder.path.clone();
                self.run(ctx, d, async move {
                    let initial = source.parent().unwrap_or(&source);
                    if let Some(root) = dialogs::MoveReview::pick_root(initial).await {
                        return Ok(Change::Present(Dialog::Move(dialogs::MoveReview::new(
                            target, title, source, root,
                        ))));
                    }
                    Ok(Change::Refresh)
                });
            }
            Action::CancelMove => {
                let worker = d.clone();
                let target = detail.transfer_target();
                let Some(token) = detail.folder.pending_token else { return };
                self.run(ctx, d, async move {
                    worker
                        .engine
                        .cancel_move(&target, token)
                        .await
                        .map_err(crate::message)?;
                    Ok(Change::Refresh)
                });
            }
        }
    }
}
