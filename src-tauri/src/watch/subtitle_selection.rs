use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use eframe::egui;
use tokio_util::sync::CancellationToken;

use super::{
    Command, Watch,
    subtitles::{SubtitleAction, SubtitlePicker},
};
use crate::{engine::{Engine, SubtitleAvailability, TransferTarget}, i18n::tr};

struct Wait {
    index: usize,
    result: mpsc::Receiver<Result<()>>,
    cancel: CancellationToken,
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct Selection {
    pub(super) picker: SubtitlePicker,
    available: SubtitleAvailability,
    snapshot: Option<mpsc::Receiver<Result<SubtitleAvailability>>>,
    refresh_at: Option<Instant>,
    waiting: Option<Wait>,
    loading: Option<usize>,
    attached: Option<usize>,
    external: Option<mpsc::Receiver<PathBuf>>,
    notice: Option<String>,
    snapshot_failed: bool,
}

impl Selection {
    pub(super) fn open(&mut self) {
        self.picker.open = true;
        self.notice = None;
        self.refresh_at = None;
    }

    pub(super) fn cancel_wait(&mut self) {
        self.waiting = None;
    }

    pub(super) fn select_other_track(&mut self) {
        self.cancel_wait();
        self.loading = None;
    }

    pub(super) fn attached(&mut self, index: Option<usize>) {
        self.attached = index;
        if self.loading == index {
            self.loading = None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubtitleRequest {
    UseReady,
    WaitForDownload,
    IncludeAndUse,
}

/// Only an explicit inclusion changes the download. The read-ahead guard gives
/// this small file a turn beside the video and expires when the request ends.
async fn wait_for_subtitle(
    engine: &Engine,
    target: &TransferTarget,
    index: usize,
    request: SubtitleRequest,
    cancel: &CancellationToken,
) -> Result<()> {
    let length = target.resolve(engine)?
        .with_metadata(|m| {
            m.file_infos
                .get(index)
                .filter(|f| {
                    !f.attrs.padding
                        && !f.attrs.symlink
                        && crate::engine::subtitle_path(&f.relative_filename)
                        && (1..=crate::engine::MAX_SUBTITLE_BYTES).contains(&f.len)
                })
                .map(|f| f.len)
        })?
        .context("El archivo de subtítulos ya no está disponible.")?;
    if request == SubtitleRequest::IncludeAndUse {
        // Cancelling attachment leaves this explicit download choice in force.
        engine.edit_target_file_choices(target, vec![index], Vec::new(), Default::default()).await?;
    }
    let omitted = "El archivo de subtítulos está omitido en la descarga.";
    let mut allow_omitted = request == SubtitleRequest::UseReady;
    let mut priority = None;
    while !cancel.is_cancelled() {
        let handle = target.resolve(engine)?;
        let (wanted, bytes) = handle.stream_file_progress(index);
        if bytes == Some(length) {
            // A shared piece can finish an omitted sidecar. A waiting request
            // needs the selection as it stands *after* verification.
            ensure!(allow_omitted || handle.stream_file_progress(index).0, omitted);
            return Ok(());
        }
        ensure!(wanted, omitted);
        allow_omitted = false;
        if handle.live().is_none() {
            ensure!(
                !handle.with_state(|s| matches!(s, librqbit::ManagedTorrentState::Error(_))),
                "La transferencia se detuvo antes de completar el subtítulo."
            );
            priority = None;
        } else if priority.is_none() {
            priority = handle.prioritize_stream_prefix(index, length);
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_millis(350)) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

impl Watch {
    pub(super) fn restore_torrent_subtitle(&mut self, recovering: bool) {
        if self.cast.receiver.is_some() || self.airplay_running() {
            return;
        }
        let s = &mut self.subtitle_selection;
        if let Some(index) = s
            .loading
            .or_else(|| if recovering { None } else { s.attached.take() })
        {
            s.loading = Some(index);
            self.command(Command::TorrentSubtitle(index));
        }
    }

    fn subtitle_notice(&mut self, message: String) {
        let message = crate::i18n::message(&message);
        if self.subtitle_selection.picker.open {
            self.subtitle_selection.notice = Some(message);
        } else {
            self.message = Some(message);
        }
    }

    pub(super) fn subtitle_failed(&mut self, index: usize, reason: String) {
        let selection = &mut self.subtitle_selection;
        let was_loading = selection.loading.take_if(|id| *id == index).is_some();
        let was_active = selection.attached.take_if(|id| *id == index).is_some();
        if was_loading || was_active {
            self.subtitle_notice(reason);
        }
    }

    pub(super) fn pick_external_subtitle(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.subtitle_selection.external = Some(rx);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        self.desktop.runtime.spawn(async move {
            let picker = rfd::AsyncFileDialog::new()
                .set_title(tr("Añadir subtítulos"))
                .add_filter(tr("Subtítulos"), &["srt", "ass", "ssa", "vtt"]);
            if let Some(file) = picker.pick_file().await {
                let _ = tx.send(file.path().to_owned());
            }
            repaint.request_repaint_of(viewport);
            repaint.request_repaint_of(egui::ViewportId::ROOT);
        });
    }

    pub(super) fn poll_subtitles(&mut self, ctx: &egui::Context) {
        if let Some(pick) = &self.subtitle_selection.external {
            match pick.try_recv() {
                Ok(path) => {
                    self.subtitle_selection.external = None;
                    self.subtitle_selection.select_other_track();
                    self.command(Command::OpenSubtitle(path));
                }
                Err(mpsc::TryRecvError::Disconnected) => self.subtitle_selection.external = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.cast.receiver.is_some() || self.airplay_running() {
            let s = &mut self.subtitle_selection;
            s.picker.open = false;
            s.cancel_wait();
            s.loading = None;
            s.attached = None;
            s.snapshot = None;
            return;
        }
        if let Some(wait) = &self.subtitle_selection.waiting {
            let index = wait.index;
            match wait.result.try_recv() {
                Ok(Ok(())) => {
                    self.subtitle_selection.waiting = None;
                    self.subtitle_selection.loading = Some(index);
                    self.command(Command::TorrentSubtitle(index));
                }
                Ok(Err(error)) => {
                    self.subtitle_selection.waiting = None;
                    self.subtitle_notice(error.to_string());
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.subtitle_selection.waiting = None;
                    self.subtitle_notice("Se interrumpió la preparación de los subtítulos.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let state = &mut self.subtitle_selection;
        if !state.picker.open {
            return;
        }
        if let Some(rx) = &state.snapshot {
            match rx.try_recv() {
                Ok(Ok(snapshot)) => {
                    state.available = snapshot;
                    state.snapshot_failed = false;
                    state.snapshot = None;
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    state.available = SubtitleAvailability::default();
                    state.snapshot_failed = true;
                    state.snapshot = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let now = Instant::now();
        if state.snapshot.is_none() && state.refresh_at.is_none_or(|at| now >= at) {
            let (tx, rx) = mpsc::channel();
            state.snapshot = Some(rx);
            state.refresh_at = Some(now + Duration::from_secs(1));
            let desktop = self.desktop.clone();
            let target = self.queue.transfer_target(&self.file);
            let repaint = ctx.clone();
            let viewport = ctx.viewport_id();
            self.desktop.runtime.spawn_blocking(move || {
                let _ = tx.send(desktop.engine.subtitle_availability(&target));
                repaint.request_repaint_of(viewport);
            });
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    pub(super) fn show_torrent_subtitles(&mut self, ctx: &egui::Context) {
        let s = &mut self.subtitle_selection;
        let notice = s.notice.as_deref().or_else(|| {
            s.snapshot_failed
                .then(|| tr("No se pudo consultar la descarga de subtítulos."))
        });
        let action = s.picker.show(
            ctx,
            &self.queue.subtitles,
            self.file.index,
            &s.available,
            s.waiting.as_ref().map(|w| w.index),
            s.loading,
            s.attached,
            notice,
        );
        match action {
            Some(SubtitleAction::Use(index) | SubtitleAction::Include(index)) => {
                let request = if matches!(action, Some(SubtitleAction::Include(_))) {
                    SubtitleRequest::IncludeAndUse
                } else if s.available.files.get(&index).is_some_and(|file| file.ready()) {
                    SubtitleRequest::UseReady
                } else {
                    SubtitleRequest::WaitForDownload
                };
                let (tx, rx) = mpsc::channel();
                let cancel = CancellationToken::new();
                s.waiting = Some(Wait {
                    index,
                    result: rx,
                    cancel: cancel.clone(),
                });
                s.notice = None;
                s.refresh_at = None;
                let desktop = self.desktop.clone();
                let target = self.queue.transfer_target(&self.file);
                let repaint = ctx.clone();
                let viewport = ctx.viewport_id();
                self.desktop.runtime.spawn(async move {
                    let result = wait_for_subtitle(&desktop.engine, &target, index, request, &cancel).await;
                    if tx.send(result).is_ok() {
                        repaint.request_repaint_of(viewport);
                        repaint.request_repaint_of(egui::ViewportId::ROOT);
                    }
                });
            }
            Some(SubtitleAction::CancelPending) => s.cancel_wait(),
            Some(SubtitleAction::Close) | None => {}
        }
    }
}
