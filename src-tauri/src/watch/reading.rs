use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use super::{Watch, controls, decoder::RecoveryPoint};
use crate::engine::{LocalCheckControl, LocalCheckState, PlaybackQueueContext, PlaybackStorageContext};
use crate::{i18n::{tf, tr}, player::PlayState, stream::TransferState};
use eframe::egui;

mod sources;

const REFRESH: Duration = Duration::from_millis(200);
// libVLC 3 can advance the media clock in steps of roughly 1.5 seconds while
// continuing to present valid frames. Leave room for the next clock sample.
const STILL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadingAction {
    Recover(TransferState),
    ShowTransfer,
    ShowPeers(Option<u64>),
    ShowTrackers,
    Return(SeekReturn),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SeekReturn {
    Previous(i64),
    Beginning,
}

#[derive(Clone, Copy)]
enum PauseTiming {
    Normal,
    PausedOnStall,
    Resumed(Instant),
}

pub(super) struct Reading {
    pub notice: Option<TransferState>,
    pub(super) storage: Option<PlaybackStorageContext>,
    pub position: RecoveryPoint,
    /// The local decoder has not yet confirmed presentation at the requested destination.
    pub waiting_preview: bool,
    waiting_for_recheck: bool,
    local_check: Option<LocalCheckControl>,
    queue: Option<PlaybackQueueContext>,
    promotion_target: Option<crate::engine::TransferTarget>,
    sources: sources::Sources,
    pub(super) offset: Option<u64>,
    pub(super) buffer: Option<crate::stream::BufferSample>,
    last_stall: Option<Instant>,
    last_time_ms: Option<i64>,
    last_motion: Instant,
    pause_timing: PauseTiming,
    last_frame: Option<Instant>,
    pub(super) stalled_offset: Option<u64>,
    next_check: Instant,
    recovery: Option<mpsc::Receiver<Result<TransferState, String>>>,
    interrupted: bool,
}

impl Default for Reading {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            notice: None,
            storage: None,
            position: Default::default(),
            waiting_preview: false,
            waiting_for_recheck: false,
            local_check: None,
            queue: None,
            promotion_target: None,
            sources: Default::default(),
            offset: None,
            buffer: None,
            last_stall: None,
            last_time_ms: None,
            last_motion: now,
            pause_timing: PauseTiming::Normal,
            last_frame: None,
            stalled_offset: None,
            next_check: now,
            recovery: None,
            interrupted: false,
        }
    }
}

fn storage_message(context: PlaybackStorageContext, state: TransferState) -> (&'static str, &'static str) {
    use crate::{diagnostics::IssueKind, notices::issue_message};
    use PlaybackStorageContext::*;
    if state == TransferState::Queued && matches!(context, PausedForSpace { waiting: true }) {
        return (tr("Esperando espacio"), tr("La descarga seguirá en cola hasta que haya espacio."));
    }
    let title = match context {
        PausedForSpace { waiting: true } => tr("Esperando espacio"),
        PausedForSpace { waiting: false } => tr("En pausa por espacio"),
        DiskFull { .. } => issue_message(IssueKind::DiskFull),
        StorageQuota { .. } => issue_message(IssueKind::DiskQuota),
        DriveUnavailable => issue_message(IssueKind::DriveUnavailable),
    };
    let detail = tr(match context {
        PausedForSpace { waiting: true } => "La descarga se reanudará cuando quepan los archivos seleccionados.",
        PausedForSpace { waiting: false } => "Revisa el destino y los archivos seleccionados.",
        DiskFull { waiting: true } | StorageQuota { waiting: true } =>
            "Hay un reintento programado para cuando haya espacio.",
        DiskFull { waiting: false } => "Libera espacio en la unidad de descarga.",
        StorageQuota { waiting: false } => "Amplía la cuota o libera espacio en la carpeta de descarga.",
        DriveUnavailable => "Comprueba que la unidad de descarga esté conectada.",
    });
    (title, detail)
}

impl Reading {
    pub fn presentation_time(&mut self, time_ms: i64) {
        if time_ms >= 0
            && self
                .last_time_ms
                .is_none_or(|old| time_ms.saturating_sub(old) >= 80)
        {
            self.last_time_ms = Some(time_ms);
            self.last_motion = Instant::now();
            self.pause_timing = PauseTiming::Normal;
            self.stalled_offset = None;
            self.notice = None;
        }
    }

    pub(super) fn frame_received(&mut self, now: Instant, media_pts_us: Option<i64>) {
        // The decoder withholds opening preroll. Remove the cold wait in the
        // same paint as its first picture, before a read-ahead can replace it.
        // Later callbacks may just repaint a still during a blocked seek.
        if self.last_frame.is_none() && !self.waiting_preview
            && matches!(self.notice, Some(TransferState::Downloading | TransferState::Queued | TransferState::Paused))
        {
            self.notice = None;
            self.last_motion = now;
        }
        self.last_frame = Some(now);
        self.stalled_offset = None;
        // The indexed Matroska preview carries the selected picture's PTS.
        // A native VLC callback has no PTS and can redraw the previous picture.
        if self.waiting_preview && media_pts_us.is_some() {
            self.seek_confirmed();
        }
    }

    pub(super) fn seek_confirmed(&mut self) {
        self.waiting_preview = false;
        self.interrupted = false;
        self.pause_timing = PauseTiming::Normal;
        self.next_check = Instant::now();
    }

    pub fn seek_to(&mut self, at: i64, local: bool) {
        self.waiting_preview = local;
        self.pause_timing = PauseTiming::Normal;
        self.sources.select(None);
        self.position.time_ms = at;
        self.last_time_ms = None;
        self.last_stall = None;
    }

    pub(super) fn set_paused(&mut self, paused: bool) {
        if self.position.paused == paused {
            return;
        }
        // Pausing hides an existing notice. Remember that stall so Play can
        // restore its actions immediately, even if VLC repainted the still.
        self.pause_timing = if paused && (self.notice.is_some() || self.stalled_offset.is_some()) {
            PauseTiming::PausedOnStall
        } else if !paused && !matches!(self.pause_timing, PauseTiming::PausedOnStall)
            && !self.waiting_preview && !self.interrupted && self.notice.is_none()
        {
            PauseTiming::Resumed(Instant::now())
        } else {
            PauseTiming::Normal
        };
        self.position.paused = paused;
        self.last_stall = None;
        self.next_check = Instant::now();
    }

    fn repeated_stall(&self, now: Instant, last_delivery: Option<Instant>) -> bool {
        // A long outage can consume the entire repeat window before the decoder
        // sees a byte. Start that window when the previous reserve was delivered.
        matches!((self.last_stall, last_delivery), (Some(armed), Some(delivered))
            if delivered >= armed && self.last_motion > delivered
                && now.checked_duration_since(delivered).is_some_and(|age| age < Duration::from_secs(30)))
    }

    fn should_buffer(&self, last_delivery: Option<Instant>) -> bool {
        // While the decoder is still trying to present the same scene, let it
        // read the pieces following the prefix immediately. Repeated callbacks
        // for a frozen frame do not establish that playback has resumed.
        !matches!((self.last_stall, last_delivery), (Some(armed), Some(delivered))
            if delivered >= armed && delivered >= self.last_motion)
    }

    fn observe(
        &mut self,
        now: Instant,
        waiting: Option<TransferState>,
        state: Option<TransferState>,
        terminal: bool,
        play_paused: bool,
        has_started: bool,
    ) {
        // A decoder may read ahead while perfectly playable samples are still buffered.
        // Only a missing piece together with a stalled presentation justifies a notice.
        // A long manual pause says nothing about starvation. Give the local
        // clock a chance to advance without recording Play as delivered media.
        let resuming = matches!(self.pause_timing, PauseTiming::Resumed(at)
            if !terminal && !self.waiting_preview && !self.interrupted && now.saturating_duration_since(at) < STILL);
        let still = !has_started || !resuming && now.saturating_duration_since(self.last_motion) >= STILL;
        // Pausing an already stalled input preserves its origin. Pausing a healthy input
        // with a pending read-ahead request must not turn that request into a stalled seek.
        let frames_still = self.last_frame.is_none_or(|last| now.saturating_duration_since(last) >= STILL);
        self.stalled_offset = if has_started && still && frames_still && waiting == Some(TransferState::Downloading) {
            self.offset.filter(|offset| !play_paused || Some(*offset) == self.stalled_offset)
        } else {
            None
        };
        // A reserve can hold a future HTTP range while VLC is presenting buffered media.
        let waiting = waiting.or_else(|| {
            state.filter(|s| *s == TransferState::Downloading && self.buffer.is_some_and(|b| b.holding))
        });
        let previous = self.notice;
        // VLC can emit the same picture while its clock is stopped on a missing
        // piece. Paused playback only needs the notice while a user seek is pending.
        if state == Some(TransferState::Failed)
            && (terminal || !has_started || still && (!play_paused || self.waiting_preview))
        {
            self.notice = state;
        } else if still && (!play_paused || self.waiting_preview) && waiting.is_some() {
            self.notice = waiting;
        } else if terminal
            && matches!(state, Some(TransferState::Paused | TransferState::Queued))
            && (matches!(previous, Some(TransferState::Paused | TransferState::Queued | TransferState::Failed))
                || self.interrupted && self.waiting_preview)
        {
            // A closed range no longer has an offset. Keep the interrupted
            // scene actionable when the library changes the queue or hold.
            // A normal end of playback has no previous interruption.
            self.notice = state;
        } else {
            self.notice = None;
        }
        if terminal
            && matches!(
                self.notice,
                Some(TransferState::Failed | TransferState::Paused | TransferState::Queued)
            )
        {
            self.interrupted = true;
        }
    }

    pub(super) fn disk_check_paused(&self) -> bool {
        self.notice == Some(TransferState::Checking) && self.local_check.as_ref()
            .is_some_and(|control| control.state() == LocalCheckState::Paused)
    }

    fn show(&self, ui: &mut egui::Ui, seek: Option<(i64, Option<SeekReturn>)>) -> Option<ReadingAction> {
        let state = self.notice?;
        let (text, recovery) = match state {
            TransferState::Downloading => ("Esperando piezas del torrent", None),
            TransferState::Checking if self.disk_check_paused() =>
                ("La comprobación de disco está en pausa.", Some("Continuar comprobación")),
            TransferState::Checking => ("Comprobando las piezas guardadas…", None),
            TransferState::Queued => ("La descarga está en cola", Some("Descargar ahora")),
            TransferState::Paused => ("Descarga en pausa", Some("Reanudar descarga")),
            TransferState::Failed => ("La descarga necesita atención", Some("Reintentar descarga")),
        };
        let queue = self.queue.as_ref().filter(|_| state == TransferState::Queued && self.storage.is_none());
        let storage = self.storage.map(|context| storage_message(context, state));
        let title = if let Some((title, _)) = storage {
            title.to_owned()
        } else if let Some(queue) = queue {
            tf("En cola · {0} de {1}", &[&queue.position, &queue.total])
        } else {
            tr(text).to_owned()
        };
        let heading = |ui: &mut egui::Ui| {
            let label = ui.add(egui::Label::new(egui::RichText::new(title).size(15.).strong().color(controls::TEXT)).wrap());
            ui.ctx().accesskit_node_builder(label.id, |node| {
                node.set_live(egui::accesskit::Live::Polite)
            });
            if let Some(offset) = self.offset {
                let detail =
                    crate::i18n::tf("Lectura pendiente en el byte {0} del archivo.", &[&offset]);
                ui.ctx()
                    .accesskit_node_builder(label.id, |node| node.set_description(detail.clone()));
                label.on_hover_text(detail);
            }
        };
        if state == TransferState::Downloading && storage.is_none() {
            ui.horizontal_wrapped(|ui| {
                heading(ui);
                self.reserve_progress(ui);
            });
        } else {
            heading(ui);
        }
        let peer_detail = if state == TransferState::Downloading && storage.is_none() {
            self.sources.notice()
                .filter(|(offset, _)| self.offset == Some(*offset))
                .map(|(offset, text)| (Some(offset), text))
                .or_else(|| self.buffer.filter(|b| b.holding).map(|_| {
                    (None, tr("Preparando la reserva de lectura.").to_owned())
                }))
        } else {
            None
        };
        if let Some((_, current)) = &peer_detail {
            // The reserve can briefly be assembling verified bytes between two
            // missing pieces. Keep the actions in place even when a message wraps.
            let font = egui::FontId::proportional(13.);
            let available = ui.available_width().max(1.);
            let mut size = egui::Vec2::ZERO;
            for text in [
                tr("Disponibilidad de la pieza sin confirmar."),
                tr("Aún no hay pares conectados."),
                tr("Esperando información de los pares conectados."),
                tr("Ningún par ha anunciado la pieza pendiente."),
                tr("Preparando la reserva de lectura."),
                current.as_str(),
            ] {
                let galley = ui.painter().layout(text.to_owned(), font.clone(), controls::MUTED, available);
                let width = if galley.rows.len() > 1 { available } else { galley.size().x.ceil().min(available) };
                size.x = size.x.max(width);
                size.y = size.y.max(galley.size().y.ceil());
            }
            ui.allocate_ui_with_layout(size,
                egui::Layout::top_down(egui::Align::Min), |ui| {
                    // allocate_ui can shrink to the currently painted text. Reserve
                    // the measured footprint so a shorter source report does not
                    // pull the right edge of the overlay towards the controls.
                    ui.set_min_size(size);
                    ui.add(egui::Label::new(egui::RichText::new(current).size(13.).color(controls::MUTED)).wrap());
                });
        } else if let Some((_, detail)) = storage {
            ui.add(egui::Label::new(egui::RichText::new(detail).size(13.).color(controls::MUTED)).wrap());
        }
        if let Some(name) = queue.and_then(|queue| queue.displaced_name.as_deref()) {
            let detail = tf("Volverá a la cola «{0}»", &[&name]);
            ui.add(egui::Label::new(egui::RichText::new(&detail).size(12.).color(controls::MUTED)).truncate())
                .on_hover_text(detail);
        }
        if let Some((destination, _)) = seek {
            let target = tf("Salto a {0}", &[&controls::time(destination)]);
            let label = ui.label(egui::RichText::new(target).color(controls::MUTED));
            ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
        let trackers = peer_detail.as_ref().map(|_| (tr("Ver trackers"), ReadingAction::ShowTrackers));
        let primary = if storage.is_some() {
            Some((tr("Ver transferencia"), ReadingAction::ShowTransfer))
        } else if let Some((offset, _)) = peer_detail {
            Some((tr("Ver pares"), ReadingAction::ShowPeers(offset)))
        } else {
            recovery.map(|text| (tr(text), ReadingAction::Recover(state)))
        };
        let back = seek.and_then(|(_, origin)| origin)
            .filter(|_| matches!(state, TransferState::Downloading | TransferState::Paused | TransferState::Queued))
            .map(|origin| {
                let label = match origin {
                    SeekReturn::Previous(at) => tf("Volver a {0}", &[&controls::time(at)]),
                    SeekReturn::Beginning => tr("Desde el principio").to_owned(),
                };
                (label, ReadingAction::Return(origin))
            });
        if primary.is_none() && back.is_none() {
            return None;
        }
        let actions = [primary, trackers, back.as_ref().map(|(label, action)| (label.as_str(), *action))];
        let gap = 8.;
        if actions.iter().all(Option::is_some) {
            // The three translated actions can be wider than the source report,
            // especially with a return timestamp. Reserve their natural width.
            let font = egui::TextStyle::Button.resolve(ui.style());
            let padding = 2. * ui.spacing().button_padding.x;
            let mut width = 2. * gap;
            for (label, _) in actions.iter().flatten() {
                let text = ui.painter().layout_no_wrap((*label).to_owned(), font.clone(), controls::TEXT);
                width += (text.size().x + padding).ceil();
            }
            ui.set_min_width(width.min(ui.available_width()));
        }
        ui.add_space(2.);
        let mut clicked = None;
        // A click started on View transfer must not become Download now.
        // Retain the peer button's focus as the requested byte offset advances.
        let command = ("reading-actions", primary.map(|(label, _)| label), seek);
        ui.push_id(command, |ui| ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(gap, 6.);
            for (label, action) in actions.into_iter().flatten() {
                let enabled = !matches!(action, ReadingAction::Recover(_) | ReadingAction::Return(_))
                    || self.recovery.is_none();
                let button = egui::Button::new(label).min_size(egui::vec2(0., crate::CONTROL_HEIGHT))
                    .wrap_mode(egui::TextWrapMode::Extend);
                let response = if action == ReadingAction::Recover(TransferState::Queued) {
                    // A new occupant changes the meaning of Download now, even
                    // when the name is identical. Keep Return independent of it.
                    let target = self.promotion_target.as_ref()
                        .map(|target| (target.id, &target.hash, target.source.as_ptr()));
                    ui.push_id(("promotion", target), |ui| {
                        ui.add_enabled(enabled && target.is_some(), button)
                    }).inner
                } else {
                    ui.add_enabled(enabled, button)
                };
                if response.clicked() {
                    clicked = Some(action);
                    if matches!(action, ReadingAction::Return(_)) {
                        ui.memory_mut(|memory| memory.request_focus(super::shortcuts::video_id()));
                    }
                }
            }
        }));
        clicked
    }

    fn reserve_progress(&self, ui: &mut egui::Ui) {
        let font = egui::TextStyle::Small.resolve(ui.style());
        let text_width = ui
            .painter()
            .layout_no_wrap(crate::i18n::percent(100), font.clone(), controls::TEXT)
            .size()
            .x
            .ceil();
        let width = (text_width + 6.).min(ui.max_rect().width()).max(0.);
        let height = ui.text_style_height(&egui::TextStyle::Small) + 4.;
        // Keep the text, card and timeline still while a read enters or leaves recovery.
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let Some(sample) = self.buffer.filter(|s| s.holding && s.target > 0) else {
            return;
        };
        let percent = (u128::from(sample.available.min(sample.target)) * 100
            / u128::from(sample.target)) as u8;
        let value = crate::i18n::percent(percent);
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(
                egui::WidgetType::ProgressIndicator,
                true,
                tr("Reserva de lectura"),
            );
            info.value = Some(f64::from(percent));
            info
        });
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_min_numeric_value(0.);
            node.set_max_numeric_value(100.);
            node.set_value(value.clone());
        });
        if width >= text_width {
            ui.painter().text(
                rect.center_top(), egui::Align2::CENTER_TOP, &value, font, controls::TEXT,
            );
        }
        let rail = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.bottom() - 2.),
            rect.right_bottom(),
        );
        ui.painter().rect_filled(rail, 1., egui::Color32::from_rgb(95, 90, 84));
        if percent > 0 {
            let mut fill = rail;
            fill.set_width(rail.width() * f32::from(percent) / 100.);
            ui.painter().rect_filled(fill, 1., egui::Color32::from_rgb(255, 166, 119));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resuming_the_transfer_keeps_the_running_input_and_the_original_seek() -> anyhow::Result<()> {
        use crate::{Desktop, Engine, NetworkSettings, engine::FileRow, player::PlaybackStatus, watch::Queue};
        use std::sync::Arc;

        let dir = tempfile::tempdir()?;
        let downloads = dir.path().join("downloads");
        let desktop = Arc::new(Desktop {
            engine: Engine::new(downloads.clone(), dir.path().join("session"), false).await?,
            downloads, network: NetworkSettings::load(dir.path())?, state_dir: dir.path().into(),
            runtime: tokio::runtime::Handle::current(), resources: dir.path().into(), restart: false.into(),
        });
        let file = FileRow { index: 0, path: "Harbour.mkv".into(), bytes: 64_000, mime: "video/x-matroska".into(),
            playable: true, wanted: true, progress_bytes: Some(16_000), priority: Default::default() };
        let ctx = egui::Context::default();
        let queue = Queue::from_files(0, "harbour", &[file], &[0], None).unwrap();
        let mut watch = Watch::new(queue, &desktop, &ctx, &eframe::Frame::_new_kittest());
        let (transport, commands) = mpsc::channel();
        watch.decoder.commands = transport;
        let complete = |watch: &mut Watch, action| {
            let (sender, result) = mpsc::channel();
            watch.reading.recovery = Some(result);
            sender.send(Ok(action)).unwrap();
            watch.finish_reading_recovery(&ctx)
        };
        let since = Instant::now() - Duration::from_secs(1);
        for (action, state, seek, waiting, reopen) in [
            (TransferState::Paused, PlayState::Buffering, None, false, false),
            (TransferState::Queued, PlayState::Playing, Some((32_000, since)), true, false),
            (TransferState::Queued, PlayState::Paused, Some((32_000, since)), false, false),
            (TransferState::Queued, PlayState::Paused, Some((32_000, since)), true, true),
        ] {
            watch.status = Some(PlaybackStatus { state, time_ms: 5_000, length_ms: 60_000, seekable: true });
            watch.pending_seek = seek;
            watch.reading.waiting_preview = waiting;
            assert!(!complete(&mut watch, action));
            assert_eq!(watch.reading.interrupted, reopen);
            assert_eq!(watch.pending_seek, seek);
            assert!(matches!(commands.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }

        // The decoder can terminate while the manager is granting a queue slot.
        watch.reading.interrupted = false;
        watch.status.as_mut().unwrap().state = PlayState::Stopped;
        assert!(!complete(&mut watch, TransferState::Paused));
        assert!(watch.reading.interrupted);
        // A retry after an I/O error resets the HTTP readers inside the engine.
        watch.reading.interrupted = false;
        watch.status.as_mut().unwrap().state = PlayState::Buffering;
        assert!(complete(&mut watch, TransferState::Failed));
        assert!(matches!(commands.try_recv(), Ok(crate::watch::Command::Close)));
        drop(watch);
        desktop.engine.stop().await;
        Ok(())
    }

    #[test]
    fn stalled_seek_origin_requires_a_missing_read_and_no_picture_or_clock_progress() {
        let mut reading = Reading::default();
        let start = reading.last_motion;
        let downloading = Some(TransferState::Downloading);
        let offset = 56 * 65_536;
        reading.offset = Some(offset);
        reading.observe(start + STILL, downloading, downloading, false, false, false);
        assert_eq!(reading.stalled_offset, None);

        reading.frame_received(start + STILL, None);
        reading.observe(start + STILL, downloading, downloading, false, false, true);
        assert_eq!(reading.stalled_offset, None);
        reading.observe(start + STILL * 2, downloading, downloading, false, true, true);
        assert_eq!(reading.stalled_offset, None);
        reading.observe(start + STILL * 2, downloading, downloading, false, false, true);
        assert_eq!(reading.stalled_offset, Some(offset));
        reading.observe(start + STILL * 2, downloading, downloading, false, true, true);
        assert_eq!(reading.stalled_offset, Some(offset));
        reading.offset = Some(offset + 65_536);
        reading.observe(start + STILL * 2, downloading, downloading, false, true, true);
        assert_eq!(reading.stalled_offset, None);

        reading.observe(start + STILL * 2, downloading, downloading, false, false, true);
        reading.presentation_time(48_000);
        assert_eq!(reading.stalled_offset, None);
        reading.observe(start + STILL * 3, downloading, downloading, false, false, true);
        assert!(reading.stalled_offset.is_some());
        reading.frame_received(start + STILL * 3, None);
        assert_eq!(reading.stalled_offset, None);
    }

    #[test]
    fn the_first_saved_picture_replaces_its_wait_notice_before_the_next_poll() {
        for transfer in [TransferState::Downloading, TransferState::Paused, TransferState::Queued] {
            let mut reading = Reading::default();
            let at = reading.last_motion + STILL;
            let state = Some(transfer);
            reading.observe(at, state, state, false, false, false);
            assert_eq!(reading.notice, state);
            reading.frame_received(at, None);
            assert_eq!(reading.notice, None);
            reading.observe(at, state, state, false, false, true);
            assert_eq!(reading.notice, None, "the next read is ahead of the first picture");
            reading.observe(at + STILL, state, state, false, true, true);
            assert_eq!(reading.notice, None, "the viewer paused on this picture");
            reading.observe(at + STILL, state, state, false, false, true);
            assert_eq!(reading.notice, state, "a new stall while playing is actionable");
            reading.frame_received(at + STILL, None);
            assert_eq!(reading.notice, state, "a repaint alone cannot resolve a later stall");
        }
    }

    #[test]
    fn deliberate_pause_time_does_not_turn_read_ahead_into_a_stall_on_play() {
        for transfer in [TransferState::Downloading, TransferState::Queued, TransferState::Paused] {
            let state = Some(transfer);
            let mut reading = Reading::default();
            reading.presentation_time(6_000);
            reading.offset = Some(32_768);
            reading.set_paused(true);
            reading.last_motion -= STILL * 3;
            let before = reading.last_motion;
            reading.observe(Instant::now(), state, state, false, true, true);
            reading.set_paused(false);
            let PauseTiming::Resumed(at) = reading.pause_timing else { panic!("expected a healthy resume") };
            assert_eq!(reading.last_motion, before);
            reading.presentation_time(6_000);
            reading.observe(at, state, state, false, false, true);
            assert_eq!(reading.notice, None);
            assert_eq!(reading.stalled_offset, None);
            reading.set_paused(false);
            assert!(matches!(reading.pause_timing, PauseTiming::Resumed(start) if start == at));
            reading.observe(at + STILL - REFRESH, state, state, false, false, true);
            assert_eq!(reading.notice, None);
            reading.observe(at + STILL, state, state, false, false, true);
            assert_eq!(reading.notice, state);
            assert_eq!(reading.stalled_offset, reading.offset.filter(|_| transfer == TransferState::Downloading));

            // Pausing a confirmed stall must not buy another grace interval.
            reading.set_paused(true);
            reading.observe(at + STILL, state, state, false, true, true);
            assert_eq!(reading.notice, None);
            reading.set_paused(true);
            reading.set_paused(false);
            reading.observe(Instant::now(), state, state, false, false, true);
            assert_eq!(reading.notice, state);
        }
    }

    #[test]
    fn play_never_defers_an_unresolved_seek_or_a_closed_input() {
        for terminal in [false, true] {
            let mut reading = Reading::default();
            let paused = Some(TransferState::Paused);
            reading.last_motion -= STILL * 3;
            reading.set_paused(true);
            reading.set_paused(false);
            if !terminal {
                reading.seek_to(28_000, true);
            }
            reading.observe(Instant::now(), paused, paused, terminal, false, true);
            assert_eq!(reading.notice, paused);
            assert_eq!(reading.interrupted, terminal);
            if !terminal {
                reading.set_paused(true);
                reading.set_paused(false);
                reading.observe(Instant::now(), paused, paused, false, false, true);
                assert_eq!(reading.notice, paused);
            }
        }
    }

    #[test]
    fn reading_ahead_does_not_cover_playing_or_paused_media() {
        let mut reading = Reading::default();
        let start = reading.last_motion;
        let live = Some(TransferState::Downloading);
        reading.observe(start, live, live, false, false, true);
        assert_eq!(reading.notice, None);
        reading.observe(start + STILL, live, live, false, false, true);
        assert_eq!(reading.notice, live);
        reading.observe(start + STILL, None, live, false, false, true);
        assert_eq!(reading.notice, None);
        let paused = Some(TransferState::Paused);
        reading.observe(start + STILL, paused, paused, false, true, true);
        assert_eq!(reading.notice, None);
        reading.observe(start + STILL, paused, paused, false, false, true);
        assert_eq!(reading.notice, paused);
        reading.observe(start + STILL, None, paused, true, false, true);
        assert_eq!(reading.notice, paused);
        assert!(reading.interrupted);
        reading.observe(start + STILL, None, live, true, false, true);
        assert_eq!(reading.notice, None);
    }

    #[test]
    fn a_closed_range_keeps_the_interrupted_scene_across_queue_changes_only() {
        use TransferState::{Downloading, Failed, Paused, Queued};
        for (from, to) in [(Queued, Paused), (Paused, Queued), (Failed, Paused), (Failed, Queued)] {
            let mut reading = Reading::default();
            reading.seek_to(32_000, true);
            let now = reading.last_motion + STILL;
            reading.observe(now, Some(from), Some(from), true, true, true);
            assert!(reading.interrupted);
            reading.observe(now, None, Some(to), true, true, true);
            assert_eq!(reading.notice, Some(to));
            assert_eq!(reading.position.time_ms, 32_000);
            reading.observe(now, None, Some(Downloading), true, false, true);
            assert_eq!(reading.notice, None);
            reading.seek_confirmed();
            assert!(!reading.interrupted);
            reading.observe(now, None, Some(to), true, true, true);
            assert_eq!(reading.notice, None);
        }
        let mut ended = Reading::default();
        for state in [Paused, Queued, Paused] {
            ended.observe(ended.last_motion + STILL, None, Some(state), true, false, true);
            assert!(ended.notice.is_none() && !ended.interrupted);
        }
    }

    #[test]
    fn a_failed_download_explains_a_paused_seek_even_after_its_read_has_closed() {
        let mut reading = Reading::default();
        let failed = Some(TransferState::Failed);
        let now = reading.last_motion + STILL;
        reading.observe(now, None, failed, false, true, true);
        assert_eq!(reading.notice, None);
        reading.waiting_preview = true;
        reading.observe(now, None, failed, false, true, true);
        assert_eq!(reading.notice, failed);
    }

    #[test]
    fn repeated_picture_callbacks_do_not_hide_a_blocked_playback_clock() {
        let mut reading = Reading::default();
        let downloading = Some(TransferState::Downloading);
        reading.offset = Some(56 * 65_536);
        reading.presentation_time(6_000);
        let start = reading.last_motion;
        for seconds in [2, 3, 4] {
            let now = start + Duration::from_secs(seconds);
            reading.frame_received(now, None);
            reading.presentation_time(6_000);
            reading.observe(now, downloading, downloading, false, false, true);
            assert_eq!(reading.notice, downloading);
            assert_eq!(reading.stalled_offset, None);
        }
        reading.presentation_time(6_350);
        assert_eq!(reading.notice, None);
    }

    #[test]
    fn a_paused_seek_offers_the_download_action_only_while_its_picture_is_missing() {
        for state in [TransferState::Queued, TransferState::Paused] {
            let mut reading = Reading::default();
            let now = reading.last_motion + STILL;
            let state = Some(state);
            reading.observe(now, state, state, false, true, true);
            assert_eq!(reading.notice, None);
            reading.seek_to(48_000, true);
            reading.observe(now, None, state, false, true, true);
            assert_eq!(reading.notice, None);
            reading.observe(now, state, state, false, true, true);
            assert_eq!(reading.notice, state);
            for elapsed in [0, 1, 3] {
                let repaint = now + Duration::from_secs(elapsed);
                reading.frame_received(repaint, None);
                reading.observe(repaint, state, state, false, true, true);
                assert_eq!(reading.notice, state, "redrawing the old still must keep the recovery action");
            }
            // The decoder has confirmed the picture. A later blocked read
            // belongs to read-ahead and need not reopen this paused input.
            reading.interrupted = true;
            reading.seek_confirmed();
            assert!(!reading.interrupted);
            reading.observe(now + STILL * 2, state, state, false, true, true);
            assert_eq!(reading.notice, None);
            reading.frame_received(now + STILL * 3, None);
            reading.observe(now + STILL * 3, state, state, false, true, true);
            assert_eq!(reading.notice, None);
            reading.seek_to(16_000, true);
            reading.observe(now + STILL * 4, state, state, false, true, true);
            assert_eq!(reading.notice, state);
            reading.frame_received(now + STILL * 4, Some(16_000_000));
            reading.observe(now + STILL * 4, state, state, false, true, true);
            assert_eq!(reading.notice, None, "the indexed preview already presented this scene");
        }
    }

    #[test]
    fn a_paused_audio_seek_keeps_recovery_available_until_the_cursor_settles() {
        let mut reading = Reading::default();
        let now = reading.last_motion + STILL;
        let paused = Some(TransferState::Paused);
        reading.offset = Some(48_000);
        let observe = |reading: &mut Reading| reading.observe(now, paused, paused, false, true, true);
        observe(&mut reading);
        assert_eq!(reading.notice, None, "paused audio can have unrelated read-ahead");
        reading.seek_to(48_000, false);
        observe(&mut reading);
        assert_eq!(reading.notice, None, "a remote seek does not wait on local audio");
        reading.seek_to(48_000, true);
        observe(&mut reading);
        assert_eq!(reading.notice, paused);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let tree = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                reading.show(ui, Some((48_000, Some(SeekReturn::Previous(5_000)))));
            });
        }).platform_output.accesskit_update.unwrap();
        for label in [tr("Reanudar descarga").to_owned(), tf("Volver a {0}", &[&controls::time(5_000)])] {
            assert!(tree.nodes.iter().any(|(_, node)| node.role() == egui::accesskit::Role::Button
                && node.label() == Some(label.as_str()) && !node.is_disabled()));
        }
        // Audio never reports a video frame. SeekSettled clears the flag when
        // VLC accepts the target and no torrent read is blocked.
        reading.seek_confirmed();
        observe(&mut reading);
        assert_eq!(reading.notice, None);
    }

    #[test]
    fn queued_preview_keeps_the_action_visible_and_exposes_the_entire_displaced_name() {
        use egui::accesskit::Role;

        let name = "Cartas del puerto y el estuario ".repeat(12);
        let title = tf("En cola · {0} de {1}", &[&2, &3]);
        let detail = tf("Volverá a la cola «{0}»", &[&name]);
        let reading = Reading {
            notice: Some(TransferState::Queued),
            queue: Some(PlaybackQueueContext {
                position: 2, total: 3, displaced_name: Some(name),
            }),
            ..Default::default()
        };
        for width in [245., 325.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 120.));
            let out = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| { reading.show(ui, None); });
            });
            let tree = out.platform_output.accesskit_update.unwrap();
            for text in [title.as_str(), detail.as_str()] {
                let node = tree.nodes.iter().map(|(_, n)| n).find(|n| n.value() == Some(text))
                    .expect("the full title and transfer name must remain accessible");
                let bounds = node.bounds().unwrap();
                assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width), "{bounds:?}");
                assert!(bounds.height() < 25., "{bounds:?}");
            }
            assert!(tree.nodes.iter().any(|(_, n)| n.role() == Role::Button
                && n.label() == Some(tr("Descargar ahora")) && n.bounds().unwrap().x1 <= f64::from(width)));
        }
    }

    #[test]
    fn a_released_prefix_can_reach_the_decoder_before_another_reserve_is_armed() {
        let now = Instant::now();
        let armed = now - Duration::from_millis(1500);
        let delivered = now - Duration::from_millis(500);
        let mut reading = Reading {
            last_motion: armed - STILL,
            last_time_ms: Some(6_000),
            last_stall: Some(armed),
            ..Default::default()
        };
        assert!(reading.should_buffer(None));
        assert!(reading.should_buffer(Some(armed - Duration::from_millis(1))));
        reading.frame_received(now, None);
        reading.presentation_time(6_000);
        assert!(!reading.should_buffer(Some(delivered)));
        reading.presentation_time(6_500);
        assert!(reading.should_buffer(Some(delivered)));

        reading.last_motion = armed - STILL;
        reading.seek_to(21_000, true);
        assert!(reading.should_buffer(Some(delivered)));
        reading.last_stall = Some(armed);
        reading.set_paused(true);
        reading.set_paused(false);
        assert!(reading.should_buffer(Some(delivered)));
    }

    #[test]
    fn repeat_window_starts_at_delivery_and_requires_new_motion() {
        let armed = Instant::now();
        let delivered = armed + Duration::from_secs(32);
        let next = delivered + Duration::from_secs(5);
        let mut reading = Reading {
            last_motion: armed,
            last_stall: Some(armed),
            ..Default::default()
        };
        assert!(!reading.should_buffer(Some(delivered)));
        assert!(!reading.repeated_stall(next, Some(delivered)));
        reading.last_motion = delivered + Duration::from_secs(1);
        assert!(reading.should_buffer(Some(delivered)));
        assert!(reading.repeated_stall(next, Some(delivered)));
        assert!(reading.repeated_stall(delivered + Duration::from_millis(29_999), Some(delivered)));
        assert!(!reading.repeated_stall(delivered + Duration::from_secs(30), Some(delivered)));
        assert!(!reading.repeated_stall(next, None));
        assert!(!reading.repeated_stall(next, Some(armed - Duration::from_millis(1))));
        reading.set_paused(true);
        reading.set_paused(false);
        assert!(!reading.repeated_stall(next, Some(delivered)));
        reading.last_stall = Some(armed);
        reading.seek_to(21_000, true);
        assert!(!reading.repeated_stall(next, Some(delivered)));
    }

    #[test]
    fn a_held_read_ahead_range_shows_a_notice_only_while_presentation_is_stalled() {
        let mut reading = Reading::default();
        let reserve = crate::stream::BufferSample { available: 12, target: 256, holding: true };
        reading.buffer = Some(reserve);
        let downloading = Some(TransferState::Downloading);
        let start = reading.last_motion;
        reading.observe(start + STILL, None, downloading, false, false, true);
        assert_eq!(reading.notice, downloading);
        reading.presentation_time(48_600);
        assert_eq!(reading.notice, None);
        let resumed = reading.last_motion;
        reading.observe(resumed + STILL / 2, downloading, downloading, false, false, true);
        assert_eq!(reading.notice, None);
        assert_eq!(reading.buffer.unwrap().available, 12);
        reading.observe(resumed + STILL, downloading, downloading, false, false, true);
        assert_eq!(reading.notice, downloading);
        reading.observe(resumed + STILL, downloading, downloading, false, true, true);
        assert_eq!(reading.notice, None);
    }

    #[test]
    fn a_held_reserve_reports_bounded_progress_without_moving_the_wait_notice() {
        use crate::stream::BufferSample;
        use egui::accesskit::{Live, Role};

        for width in [124., 230.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut initial_bounds = None;
            let download = TransferState::Downloading;
            let cases = [
                (download, None, None),
                (download, Some((1, 0, true)), None),
                (download, Some((20, 40, false)), None),
                (download, Some((0, 40, true)), Some(0.)),
                (download, Some((20, 40, true)), Some(50.)),
                (download, Some((39, 40, true)), Some(97.)),
                (download, Some((u64::MAX, u64::MAX - 1, true)), Some(100.)),
                (download, None, None),
                (TransferState::Paused, Some((20, 40, true)), None),
            ];
            for (state, sample, expected) in cases {
                let mut reading = Reading {
                    notice: Some(state),
                    offset: Some(8192),
                    buffer: sample.map(|(available, target, holding)| BufferSample {
                        available,
                        target,
                        holding,
                    }),
                    ..Default::default()
                };
                reading.sources.select(reading.offset);
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 140.));
                let mut bounds = egui::Rect::NOTHING;
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        bounds = ui.scope(|ui| reading.show(ui, None)).response.rect;
                    });
                });
                let tree = output.platform_output.accesskit_update.unwrap();
                let progress = tree.nodes.iter().map(|(_, node)| node)
                    .find(|node| node.role() == Role::ProgressIndicator);
                assert_eq!(progress.and_then(|node| node.numeric_value()), expected);
                if let Some(node) = progress {
                    assert_eq!(node.label(), Some(tr("Reserva de lectura")));
                    assert_eq!(node.min_numeric_value(), Some(0.));
                    assert_eq!(node.max_numeric_value(), Some(100.));
                    assert_eq!(node.live(), None);
                    let rect = node.bounds().unwrap();
                    assert!(rect.x0 >= 0. && rect.x1 <= f64::from(width), "{rect:?}");
                }
                if state == download {
                    assert_eq!(bounds, *initial_bounds.get_or_insert(bounds));
                    assert!(tree.nodes.iter().any(|(_, node)| {
                        node.value() == Some(tr("Esperando piezas del torrent")) && node.live() == Some(Live::Polite)
                    }));
                }
            }
        }
    }

    #[test]
    fn a_missing_piece_keeps_the_same_recovery_actions_while_peer_information_arrives() {
        use egui::accesskit::{Action, ActionRequest, Role};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut reading = Reading {
            notice: Some(TransferState::Downloading),
            offset: Some(8192),
            ..Default::default()
        };
        let (sender, receiver) = mpsc::channel();
        let now = Instant::now();
        reading.sources.poll(now, reading.offset, |_| receiver);
        let render = |reading: &Reading, events| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 350.));
            let mut card = egui::Rect::NOTHING;
            let mut action = None;
            let frame = ctx.run(egui::RawInput {
                screen_rect: Some(screen),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    card = super::super::overlay::notice(ui, screen, 440., false, |ui| {
                        action = reading.show(ui, Some((48_000, Some(SeekReturn::Previous(5_000)))));
                    });
                });
            });
            (frame.platform_output.accesskit_update.unwrap(), action, card)
        };
        let buttons = |tree: &egui::accesskit::TreeUpdate| {
            let mut buttons = tree.nodes.iter().filter_map(|(id, node)| {
                (node.role() == Role::Button).then(|| (*id, node.label().unwrap().to_owned(), node.bounds().unwrap()))
            }).collect::<Vec<_>>();
            // Tree updates list changed nodes independently of their position in the notice.
            buttons.sort_by(|(_, _, a), (_, _, b)| a.y0.total_cmp(&b.y0).then_with(|| a.x0.total_cmp(&b.x0)));
            buttons
        };
        render(&reading, vec![]);
        render(&reading, vec![]);
        let (pending, _, expected_card) = render(&reading, vec![]);
        let actions = buttons(&pending);
        assert_eq!(actions.iter().map(|(_, name, _)| name.as_str()).collect::<Vec<_>>(),
            [tr("Ver pares"), tr("Ver trackers"), &tf("Volver a {0}", &[&controls::time(5_000)])]);
        assert!(actions.iter().all(|(_, _, bounds)| bounds.y0 == actions[0].2.y0));
        sender.send(Some(librqbit::PieceSources { connected: 0, announced: 0, unknown: 0 })).unwrap();
        reading.sources.poll(now, reading.offset, |_| panic!("unexpected retry"));
        let (empty, _, card) = render(&reading, vec![]);
        assert_eq!(card, expected_card);
        assert_eq!(buttons(&empty), actions);
        assert!(empty.nodes.iter().any(|(_, n)| n.value() == Some(tr("Aún no hay pares conectados."))));
        for ((id, _, _), expected) in actions.iter().zip([
            ReadingAction::ShowPeers(Some(8192)), ReadingAction::ShowTrackers, ReadingAction::Return(SeekReturn::Previous(5_000)),
        ]) {
            let click = egui::Event::AccessKitActionRequest(ActionRequest { target: *id, action: Action::Click, data: None });
            assert_eq!(render(&reading, vec![click]).1, Some(expected));
        }
        reading.buffer = Some(crate::stream::BufferSample { available: 8192, target: 32768, holding: true });
        for offset in [None, Some(16384)] {
            reading.offset = offset;
            reading.sources.select(offset);
            let (tree, _, card) = render(&reading, vec![]);
            assert_eq!(card, expected_card);
            assert_eq!(buttons(&tree), actions);
            let detail = if offset.is_some() { "Disponibilidad de la pieza sin confirmar." }
                else { "Preparando la reserva de lectura." };
            assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(tr(detail))));
            // A selectable label and its child TextRun both contain the title.
            // The label owns the UI Automation description and live announcement.
            let heading = tree.nodes.iter().find(|(_, n)| {
                n.role() == Role::Label && n.value() == Some(tr("Esperando piezas del torrent"))
            }).unwrap();
            assert_eq!(heading.1.live(), Some(egui::accesskit::Live::Polite));
            let description = offset.map(|at| tf("Lectura pendiente en el byte {0} del archivo.", &[&at]));
            assert_eq!(heading.1.description(), description.as_deref());
            let click = egui::Event::AccessKitActionRequest(ActionRequest {
                target: actions[0].0, action: Action::Click, data: None,
            });
            assert_eq!(render(&reading, vec![click]).1, Some(ReadingAction::ShowPeers(offset)));
        }
    }

    #[test]
    fn a_two_button_buffer_notice_keeps_its_edges_across_piece_deliveries() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 350.));
        let paint = |reading: &Reading| {
            let mut card = egui::Rect::NOTHING;
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    card = super::super::overlay::notice(ui, screen, 325., false, |ui| {
                        reading.show(ui, None);
                    });
                });
            });
            card
        };
        let mut reading = Reading {
            notice: Some(TransferState::Downloading),
            buffer: Some(crate::stream::BufferSample { available: 0, target: 32_768, holding: true }),
            ..Default::default()
        };
        let now = Instant::now();
        let mut first = None;
        for (offset, announced) in [(Some(0), 1), (None, 0), (Some(8192), 0)] {
            reading.offset = offset;
            reading.sources.select(offset);
            if offset.is_some() {
                let (sender, reply) = mpsc::channel();
                sender.send(Some(librqbit::PieceSources { connected: 1, announced, unknown: 0 })).unwrap();
                reading.sources.poll(now, offset, |_| reply);
                reading.sources.poll(now, offset, |_| panic!("unexpected lookup"));
            }
            // Include the first and settled frames of each transition. Only opening
            // the overlay for the first time needs a positioning pass.
            if first.is_none() { paint(&reading); paint(&reading); }
            for _ in 0..3 {
                let card = paint(&reading);
                assert_eq!(card, *first.get_or_insert(card));
            }
        }
    }

    #[test]
    fn stalled_transfer_gives_an_accessible_action_at_narrow_width() {
        use egui::accesskit::Role;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut reading = Reading::default();
        for (state, label, action) in [
            (
                TransferState::Queued,
                "La descarga está en cola",
                Some("Descargar ahora"),
            ),
            (
                TransferState::Downloading,
                "Esperando piezas del torrent",
                None,
            ),
            (
                TransferState::Paused,
                "Descarga en pausa",
                Some("Reanudar descarga"),
            ),
            (
                TransferState::Failed,
                "La descarga necesita atención",
                Some("Reintentar descarga"),
            ),
        ] {
            reading.notice = Some(state);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(260., 140.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        reading.show(ui, None);
                    });
                },
            );
            let tree = out.platform_output.accesskit_update.unwrap();
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some(tr(label)) || n.label() == Some(tr(label)))
            );
            let buttons: Vec<_> = tree
                .nodes
                .iter()
                .filter(|(_, n)| n.role() == Role::Button)
                .collect();
            assert_eq!(buttons.len(), usize::from(action.is_some()));
            if let Some(action) = action {
                let button = &buttons[0].1;
                assert_eq!(button.label(), Some(tr(action)));
                let rect = button.bounds().unwrap();
                assert!(
                    rect.x0 >= 0.
                        && rect.x1 <= 260.
                        && rect.height() >= f64::from(crate::CONTROL_HEIGHT)
                );
            }
        }
    }

    #[test]
    fn storage_notices_open_the_inspector_and_keep_seek_return_on_readable_paused_inputs() {
        use egui::accesskit::{Action, ActionRequest, Live, Role};
        use PlaybackStorageContext::*;
        let cases = [
            (PausedForSpace { waiting: false }, "En pausa por espacio", "Revisa el destino y los archivos seleccionados."),
            (PausedForSpace { waiting: true }, "Esperando espacio", "La descarga se reanudará cuando quepan los archivos seleccionados."),
            (DiskFull { waiting: false }, "No queda espacio en el disco de descarga.", "Libera espacio en la unidad de descarga."),
            (DiskFull { waiting: true }, "No queda espacio en el disco de descarga.", "Hay un reintento programado para cuando haya espacio."),
            (StorageQuota { waiting: false }, "Se ha alcanzado la cuota de almacenamiento de la carpeta de descarga.", "Amplía la cuota o libera espacio en la carpeta de descarga."),
            (StorageQuota { waiting: true }, "Se ha alcanzado la cuota de almacenamiento de la carpeta de descarga.", "Hay un reintento programado para cuando haya espacio."),
            (DriveUnavailable, "La carpeta de descarga ya no está disponible.", "Comprueba que la unidad de descarga esté conectada."),
        ];
        let ordinary = cases.into_iter().map(|(storage, title, detail)| {
            let state = if matches!(storage, PausedForSpace { .. }) { TransferState::Paused } else { TransferState::Failed };
            (storage, state, title, detail)
        });
        let queued = (PausedForSpace { waiting: true }, TransferState::Queued, "Esperando espacio",
            "La descarga seguirá en cola hasta que haya espacio.");
        for (storage, state, title, detail) in ordinary.chain([queued]) {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let paused = matches!(storage, PausedForSpace { .. });
            let reading = Reading {
                notice: Some(state),
                storage: Some(storage),
                queue: (state == TransferState::Queued).then_some(PlaybackQueueContext {
                    position: 2, total: 2, displaced_name: Some("Sustituida".into()),
                }),
                ..Default::default()
            };
            let draw = |events| {
                let mut action = None;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(230., 260.));
                let output = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = reading.show(ui, Some((80_000, Some(SeekReturn::Previous(7_000)))));
                    });
                });
                (action, output.platform_output.accesskit_update.unwrap())
            };
            let (_, tree) = draw(vec![]);
            let find = |label: &str| tree.nodes.iter()
                .find(|(_, n)| n.label().or(n.value()) == Some(label)).unwrap();
            let heading = &find(tr(title)).1;
            let hint = &find(tr(detail)).1;
            let (inspect_id, button) = find(tr("Ver transferencia"));
            assert!(!tree.nodes.iter().any(|(_, node)| node.label() == Some(tr("Descargar ahora"))));
            assert_eq!(heading.live(), Some(Live::Polite));
            assert_eq!(button.role(), Role::Button);
            for node in [heading, hint, button] {
                let rect = node.bounds().unwrap();
                assert!(rect.x0 >= 0. && rect.x1 <= 230. && rect.y1 <= 260.);
            }
            assert!(heading.bounds().unwrap().y1 <= hint.bounds().unwrap().y0);
            assert!(hint.bounds().unwrap().y1 <= button.bounds().unwrap().y0);
            assert!(button.bounds().unwrap().height() >= f64::from(crate::CONTROL_HEIGHT));
            let back = tf("Volver a {0}", &[&controls::time(7_000)]);
            assert_eq!(tree.nodes.iter().any(|(_, n)| n.label() == Some(back.as_str())), paused);
            assert_eq!(tree.nodes.iter().filter(|(_, n)| n.role() == Role::Button).count(), if paused { 2 } else { 1 });
            let focus = egui::Event::AccessKitActionRequest(ActionRequest { target: *inspect_id, action: Action::Focus, data: None });
            assert_eq!(draw(vec![focus]).1.focus, *inspect_id);
            let enter = [true, false].map(|pressed| egui::Event::Key {
                key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
            });
            assert_eq!(draw(enter.into()).0, Some(ReadingAction::ShowTransfer));
        }
    }

    #[test]
    fn changing_the_displaced_transfer_invalidates_only_the_promotion() {
        use egui::{Event, PointerButton, accesskit::{Action, ActionRequest, Role}};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |hash: Option<&str>, events| {
            let reading = Reading {
                notice: Some(TransferState::Queued),
                queue: Some(PlaybackQueueContext {
                    position: 3, total: 3, displaced_name: Some("Estudio.avi".into()),
                }),
                promotion_target: hash.map(|hash| crate::engine::TransferTarget {
                    id: 1, hash: hash.into(), source: Default::default(),
                }),
                ..Default::default()
            };
            let mut action = None;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(440., 260.));
            let frame = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls::set_style(ui);
                    action = reading.show(ui, Some((32_000, Some(SeekReturn::Previous(5_000)))));
                });
            });
            let tree = frame.platform_output.accesskit_update.unwrap();
            let button = |label: &str| {
                let (id, node) = tree.nodes.iter()
                    .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label)).unwrap();
                (*id, node.bounds().unwrap(), node.is_disabled())
            };
            (action, button(tr("Descargar ahora")), button(&tf("Volver a {0}", &[&controls::time(5_000)])))
        };
        let (_, (old, bounds, disabled), back) = draw(Some("first"), vec![]);
        assert!(!disabled);
        let pos = egui::pos2((bounds.x0 + bounds.x1) as f32 / 2., (bounds.y0 + bounds.y1) as f32 / 2.);
        let press = |pressed| vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        }];
        let click = |target| vec![Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
        draw(Some("first"), press(true));
        let (action, (new, new_bounds, disabled), new_back) = draw(Some("second"), press(false));
        assert_eq!(action, None);
        assert_ne!(old, new);
        assert_eq!(bounds, new_bounds);
        assert!(!disabled);
        assert_eq!(back, new_back);
        assert_eq!(draw(Some("second"), click(old)).0, None);
        assert_eq!(draw(Some("second"), click(new)).0, Some(ReadingAction::Recover(TransferState::Queued)));
        draw(Some("second"), press(true));
        let (action, (_, _, disabled), same_back) = draw(None, press(false));
        assert_eq!(action, None);
        assert!(disabled);
        assert_eq!(back, same_back);
        assert_eq!(draw(None, click(back.0)).0, Some(ReadingAction::Return(SeekReturn::Previous(5_000))));
    }

    #[test]
    fn a_stale_storage_click_cannot_force_download_or_return_to_another_scene() {
        use egui::{Event, PointerButton, accesskit::{Action, ActionRequest, Role}};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |waiting: bool, origin: i64, events| {
            let reading = Reading {
                notice: Some(TransferState::Queued),
                storage: waiting.then_some(PlaybackStorageContext::PausedForSpace { waiting: true }),
                promotion_target: (!waiting).then(|| crate::engine::TransferTarget {
                    id: 1, hash: "first".into(), source: Default::default(),
                }),
                ..Default::default()
            };
            let mut action = None;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(440., 260.));
            let frame = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls::set_style(ui);
                    action = reading.show(ui, Some((32_000, Some(SeekReturn::Previous(origin)))));
                });
            });
            (action, frame.platform_output.accesskit_update.unwrap())
        };
        let button = |tree: &egui::accesskit::TreeUpdate, label: &str| {
            let (id, node) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(label)).unwrap();
            let rect = node.bounds().unwrap();
            (*id, egui::pos2((rect.x0 + rect.x1) as f32 / 2., (rect.y0 + rect.y1) as f32 / 2.))
        };
        let click = |target| vec![Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
        let (_, wait) = draw(true, 5_000, vec![]);
        let (view, _) = button(&wait, tr("Ver transferencia"));
        let (_, queued) = draw(false, 5_000, vec![]);
        let (force, _) = button(&queued, tr("Descargar ahora"));
        assert_ne!(view, force);
        assert_eq!(draw(false, 5_000, click(view)).0, None);
        assert_eq!(draw(false, 5_000, click(force)).0, Some(ReadingAction::Recover(TransferState::Queued)));

        // The label rounds to seconds. The two return positions look identical.
        let (_, original) = draw(true, 5_001, vec![]);
        let label = tf("Volver a {0}", &[&controls::time(5_001)]);
        let (previous, pos) = button(&original, &label);
        let press = |pressed| vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        }];
        draw(true, 5_001, press(true));
        let (action, replaced) = draw(true, 5_002, press(false));
        assert_eq!(action, None);
        let (new, _) = button(&replaced, &label);
        assert_ne!(previous, new);
        assert_eq!(draw(true, 5_002, click(new)).0, Some(ReadingAction::Return(SeekReturn::Previous(5_002))));
    }

    #[test]
    fn storage_seek_groups_the_destination_with_its_message_and_wraps_the_actions_together() {
        let reading = Reading {
            notice: Some(TransferState::Paused),
            storage: Some(PlaybackStorageContext::PausedForSpace { waiting: true }),
            ..Default::default()
        };
        for (width, stacked) in [(440., false), (154., true)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 320.));
            let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls::set_style(ui);
                    reading.show(ui, Some((32_000, Some(SeekReturn::Previous(5_000)))));
                });
            });
            let tree = output.platform_output.accesskit_update.unwrap();
            let bounds = |label: &str| tree.nodes.iter()
                .find(|(_, node)| node.label().or(node.value()) == Some(label)).unwrap().1.bounds().unwrap();
            let detail = bounds(tr("La descarga se reanudará cuando quepan los archivos seleccionados."));
            let destination = bounds(&tf("Salto a {0}", &[&controls::time(32_000)]));
            let inspect = bounds(tr("Ver transferencia"));
            let back = bounds(&tf("Volver a {0}", &[&controls::time(5_000)]));
            assert!(destination.y0 >= detail.y1 && inspect.y0 >= destination.y1 + 4.);
            assert_eq!(inspect.height(), back.height());
            assert!(inspect.x1 <= f64::from(width) && back.x1 <= f64::from(width));
            if stacked {
                assert!((back.x0 - inspect.x0).abs() < 1. && back.y0 >= inspect.y1 + 4.);
            } else {
                assert!((back.y0 - inspect.y0).abs() < 1. && back.x0 >= inspect.x1 + 6.);
            }
        }
    }

    #[test]
    fn a_pending_seek_exposes_its_destination_and_keyboard_return_without_replacing_download_actions() {
        use crate::watch::shortcuts;
        use egui::accesskit::{Action, ActionRequest, Live, Role};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(210., 180.));
        let target = tf("Salto a {0}", &[&controls::time(4_865_000)]);
        let draw = |notice, origin, events| {
            let reading = Reading { notice, ..Default::default() };
            let mut clicked = false;
            let mut video_clicked = false;
            let out = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                shortcuts::guard_activation(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls::set_style(ui);
                    let (_, rect) = ui.allocate_space(egui::vec2(80., 12.));
                    video_clicked |= ui.interact(rect, shortcuts::video_id(), egui::Sense::click()).clicked();
                    clicked |= reading.show(ui, Some((4_865_000, Some(origin)))) == Some(ReadingAction::Return(origin));
                });
            });
            ((clicked, video_clicked), out.platform_output.accesskit_update.unwrap())
        };
        let previous = SeekReturn::Previous(7_000);
        let back = tf("Volver a {0}", &[&controls::time(7_000)]);
        let beginning = tr("Desde el principio");
        for (state, download_action, origin, label) in [
            (TransferState::Downloading, None, previous, back.as_str()),
            (TransferState::Paused, Some("Reanudar descarga"), previous, back.as_str()),
            (TransferState::Queued, Some("Descargar ahora"), previous, back.as_str()),
            (TransferState::Downloading, None, SeekReturn::Beginning, beginning),
            (TransferState::Paused, Some("Reanudar descarga"), SeekReturn::Beginning, beginning),
            (TransferState::Queued, Some("Descargar ahora"), SeekReturn::Beginning, beginning),
        ] {
            let (_, tree) = draw(Some(state), origin, vec![]);
            let (id, button) = tree.nodes.iter()
                .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label)).unwrap();
            let bounds = button.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= 210. && bounds.y1 <= 180.);
            assert!(bounds.height() >= f64::from(crate::CONTROL_HEIGHT));
            assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(target.as_str()) && n.live() == Some(Live::Polite)));
            if let Some(action) = download_action {
                assert!(tree.nodes.iter().any(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(action))));
            }
            for key in [egui::Key::Enter, egui::Key::Space] {
                let focus = egui::Event::AccessKitActionRequest(ActionRequest { target: *id, action: Action::Focus, data: None });
                let (_, focused) = draw(Some(state), origin, vec![focus]);
                assert_eq!(focused.focus, *id);
                let event = |pressed| egui::Event::Key {
                    key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE,
                };
                assert_eq!(draw(Some(state), origin, vec![event(true)]).0, (true, false));
                assert!(ctx.memory(|m| m.has_focus(shortcuts::video_id())));
                // The notice disappears. Holding Return must not click the
                // newly focused video and change the original pause state.
                assert_eq!(draw(None, origin, vec![event(true)]).0, (false, false));
                assert_eq!(draw(None, origin, vec![event(false)]).0, (false, false));
                assert_eq!(draw(None, origin, vec![event(true), event(false)]).0, (false, true));
                draw(Some(state), origin, vec![]);
            }
        }
        for state in [None, Some(TransferState::Checking), Some(TransferState::Failed)] {
            for (origin, label) in [(previous, back.as_str()), (SeekReturn::Beginning, beginning)] {
                let (_, tree) = draw(state, origin, vec![]);
                assert!(!tree.nodes.iter().any(|(_, node)| node.label() == Some(label)));
            }
        }
    }
}

impl Watch {
    pub(super) fn pending_read_position(&self) -> Option<i64> {
        self.pending_seek.map(|(at, _)| at).or_else(|| {
            if self.local_output() { self.decoder.opening_target() } else { None }
        })
    }

    /// A local recheck revokes the old HTTP ranges. Hold the last frame and
    /// reopen only the original torrent, at the viewer's current position.
    pub(super) fn recover_rechecked_input(&mut self, ctx: &egui::Context) -> bool {
        if self.airplay_running() || self.cast.receiver.is_some() {
            return false;
        }
        let Some(source) = self.decoder.read_activity().and_then(|r| r.recheck_source()) else {
            return false;
        };
        if !self.reading.waiting_for_recheck {
            self.scrub.cancel(ctx);
            self.reading.position = RecoveryPoint {
                time_ms: self.pending_read_position().unwrap_or_else(|| self.at()),
                paused: self
                    .pause_request
                    .unwrap_or(self.state() == Some(&PlayState::Paused)),
            };
            self.reading.waiting_for_recheck = true;
            self.reading.sources.select(None);
            self.reading.buffer = None;
            self.reading.offset = None;
            self.local_file_ended = false;
            self.command(super::Command::Close);
        }
        ctx.request_repaint_after(REFRESH);
        let handle = self.desktop.engine
            .checked_handle(self.file.id, &self.file.hash)
            .ok()
            .filter(|handle| std::sync::Weak::ptr_eq(&std::sync::Arc::downgrade(handle), &source));
        let Some(handle) = handle else {
            self.reading.notice = None;
            self.failure = Some(tr("Esta transferencia ha cambiado.").to_owned());
            return true;
        };
        let state = handle.with_state(|state| match state {
            librqbit::ManagedTorrentState::Initializing(_) | librqbit::ManagedTorrentState::None => {
                Some(TransferState::Checking)
            }
            librqbit::ManagedTorrentState::Error(_) => Some(TransferState::Failed),
            _ => None,
        });
        self.reading.local_check = handle.local_check_control();
        self.reading.notice = state;
        self.reading.storage = (state == Some(TransferState::Failed))
            .then(|| self.desktop.engine.playback_storage_context(self.file.id, &self.file.hash, &source)).flatten();
        if self.reading.recovery.is_some() {
            self.finish_reading_recovery(ctx);
        } else if state.is_none() {
            self.restart_from(ctx, Some(self.reading.position));
        }
        true
    }

    fn finish_reading_recovery(&mut self, ctx: &egui::Context) -> bool {
        if let Some(result) = self
            .reading
            .recovery
            .as_ref()
            .and_then(|job| match job.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(tr("No se pudo completar la operación.").to_owned()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            })
        {
            self.reading.recovery = None;
            match result {
                Ok(action) if action == TransferState::Failed || self.reading.waiting_for_recheck => {
                    self.reopen_after_transfer_change(ctx);
                    return true;
                }
                Ok(_) => {
                    // An active input keeps its HTTP read until the missing piece
                    // arrives. Wait for a queue slot before restoring a stopped
                    // input or a paused seek, just as on resume from the library.
                    self.reading.interrupted |= self.reading_input_ended() || self.waiting_on_paused_seek();
                    self.reading.next_check = Instant::now();
                }
                Err(reason) => self.message = Some(crate::i18n::message(&reason)),
            }
        }
        false
    }

    fn reopen_after_transfer_change(&mut self, ctx: &egui::Context) {
        let mut point = self.reading.position;
        if let Some(at) = self.pending_read_position() {
            point.time_ms = at;
        }
        point.paused = self.pause_request.unwrap_or(point.paused);
        self.restart_from(ctx, Some(point));
    }

    fn reading_input_ended(&self) -> bool {
        self.failure.is_some()
            || matches!(self.state(), Some(PlayState::Error | PlayState::Stopped | PlayState::Ended))
    }

    fn waiting_on_paused_seek(&self) -> bool {
        self.reading.waiting_preview && self.pending_seek.is_some()
            && self.pause_request.unwrap_or(self.state() == Some(&PlayState::Paused))
    }

    pub(super) fn poll_reading(&mut self, ctx: &egui::Context) {
        if self.finish_reading_recovery(ctx) {
            return;
        }
        if self.airplay_running() || self.cast.receiver.is_some() {
            self.preparation.clear();
            self.reading.sources.select(None);
            self.reading.notice = None;
            self.reading.storage = None;
            self.reading.buffer = None;
            return;
        }
        let now = Instant::now();
        let Some(probe) = self.decoder.read_activity() else {
            return;
        };
        let interval = if matches!(
            self.state(),
            Some(PlayState::Paused | PlayState::Ended | PlayState::Stopped)
        ) && self.reading.notice.is_none()
            && !self.reading.waiting_preview
            && self.reading.recovery.is_none()
        {
            Duration::from_secs(1)
        } else {
            REFRESH
        };
        ctx.request_repaint_after(interval);
        if now < self.reading.next_check {
            return;
        }
        self.reading.next_check = now + interval;
        let read = probe.playback_read(now);
        let state = match probe.state() {
            Some(TransferState::Paused) if self.desktop.engine.is_queued(&self.file.hash) => {
                Some(TransferState::Queued)
            }
            other => other,
        };
        self.reading.offset = read.pending_offset.filter(|_| state.is_some());
        let waiting = self.reading.offset.and(state);
        let terminal = self.reading_input_ended();
        // VLC may briefly present the requested still, then repaint the frame
        // from before the seek. Restore at the destination once the paused or
        // queued download resumes, even if it resumes from the library.
        if matches!(waiting, Some(TransferState::Paused | TransferState::Queued)) && self.waiting_on_paused_seek() {
            self.reading.interrupted = true;
        }
        if self.reading.interrupted
            && self.reading.recovery.is_none()
            && matches!(
                state,
                Some(TransferState::Downloading | TransferState::Checking)
            )
        {
            // The same transfer can also be recovered from the library in another window.
            self.reopen_after_transfer_change(ctx);
            return;
        }
        let paused = self.pause_request.unwrap_or(self.state() == Some(&PlayState::Paused));
        let awaiting_opening = self.reading.last_frame.is_none() && self.decoder.opening_target().is_some();
        let started = !awaiting_opening && (self.frame.is_some() || self.status.is_some_and(|s| s.time_ms > 0));
        self.reading.buffer = read.buffer;
        // Pausing before the saved scene appears still leaves its missing range on screen.
        self.reading
            .observe(now, waiting, state, terminal, paused && !awaiting_opening, started);
        let missing = self.reading.offset.filter(|_| self.reading.notice == Some(TransferState::Downloading));
        self.reading.sources.poll(now, missing, |offset| {
            let reader = probe.clone();
            let (sender, result) = mpsc::channel();
            self.desktop.runtime.spawn_blocking(move || {
                let _ = sender.send(reader.piece_sources(offset));
            });
            result
        });
        self.reading.storage = match self.reading.notice {
            Some(TransferState::Failed | TransferState::Paused | TransferState::Queued) =>
                self.desktop.engine.playback_storage_context(self.file.id, &self.file.hash, &probe.source()),
            _ => None,
        };
        (self.reading.queue, self.reading.promotion_target) = (self.reading.notice == Some(TransferState::Queued)
            && self.reading.storage.is_none())
            .then(|| self.desktop.engine.playback_queue_preview(self.file.id, &self.file.hash))
            .flatten().map(|(context, target)| (Some(context), target)).unwrap_or_default();
        let last_delivery = read.last_recovery.map(|sample| sample.delivered_at);
        if state != Some(TransferState::Downloading) || paused || self.pending_seek.is_some() {
            probe.release_reserve();
            self.reading.buffer = None;
            self.reading.last_stall = None;
        } else if started && !terminal && self.reading.notice == Some(TransferState::Downloading)
            && read.buffer.is_none()
            && self.reading.should_buffer(last_delivery)
        {
            let repeated = self.reading.repeated_stall(now, last_delivery);
            if probe.buffer_after_stall(&read, self.length(), repeated) {
                self.reading.last_stall = Some(now);
                self.reading.buffer = probe.reserve();
            }
        }
        self.update_next_file_preparation(now, state, &probe);
    }

    fn reading_seek(&self) -> Option<(i64, Option<SeekReturn>)> {
        let state = self.reading.notice?;
        let at = self.pending_read_position()?;
        let origin = if let Some(previous) = self.seek_return_time() {
            Some(SeekReturn::Previous(previous))
        } else if at > 0 && self.local_timeline.return_to.is_none() && self.local_output() && self.chapters.title <= 0
            && matches!(state, TransferState::Downloading | TransferState::Paused | TransferState::Queued)
            && self.reading.offset.is_some_and(|offset| offset > 0)
            && self.decoder.read_activity().is_some_and(|reader| reader.first_piece_verified())
        {
            Some(SeekReturn::Beginning)
        } else {
            None
        };
        Some((at, origin))
    }

    pub(super) fn reading_controls(&mut self, ui: &mut egui::Ui) {
        let action = self.reading.show(ui, self.reading_seek());
        let action = match action {
            Some(ReadingAction::Return(SeekReturn::Previous(_))) => {
                self.return_from_seek(ui.ctx());
                return;
            }
            Some(ReadingAction::Return(SeekReturn::Beginning)) => {
                let paused = self.pause_request.unwrap_or(self.reading.position.paused);
                self.local_timeline.finish_seek();
                self.local_timeline.last_presented = None;
                self.restart_input(ui.ctx(), Some(self.decoder.restart_at_beginning(paused)));
                return;
            }
            Some(ReadingAction::ShowTransfer) => {
                self.open_inspector(ui.ctx(), super::InspectorTarget::Recovery);
                return;
            }
            Some(ReadingAction::ShowPeers(offset)) => {
                self.open_inspector(ui.ctx(), super::InspectorTarget::Peers { offset });
                return;
            }
            Some(ReadingAction::ShowTrackers) => {
                self.open_inspector(ui.ctx(), super::InspectorTarget::Trackers);
                return;
            }
            Some(ReadingAction::Recover(state)) => state,
            None => return,
        };
        if action == TransferState::Checking {
            if let Some(control) = &self.reading.local_check {
                control.set_paused(false);
                ui.ctx().request_repaint();
            }
            return;
        }
        let Some(reader) = self.decoder.read_activity() else { return };
        let source = reader.source();
        let file = self.file.clone();
        let desktop = self.desktop.clone();
        let repaint = ui.ctx().clone();
        let displaced = self.reading.promotion_target.clone();
        let (sender, result) = mpsc::channel();
        self.reading.recovery = Some(result);
        self.desktop.runtime.spawn(async move {
            let operation = match (action, displaced) {
                (TransferState::Queued, Some(target)) =>
                    desktop.engine.promote_playback_transfer(file.id, &file.hash, &source, &target).await,
                _ => desktop.engine.recover_playback_transfer(file.id, &file.hash, &source, action).await,
            };
            let _ = sender.send(operation.map(|()| action).map_err(|e| e.to_string()));
            repaint.request_repaint();
        });
    }
}
