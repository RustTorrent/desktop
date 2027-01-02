use crate::i18n::tr;
mod airplay;
mod cast;
mod controls;
mod decoder;
mod preferences;
#[cfg(windows)]
mod display_power;
mod queue;
mod reading;
mod seek_picker;
mod subtitle_selection;
mod subtitles;
mod shortcuts;
mod timeline;
mod tracks;
mod overlay;
mod playlist_history;
mod preparation;

pub(crate) use airplay::finish_remote_playback;
pub(crate) use controls::time as playback_time;
pub(crate) use controls::TransportAction;
pub(crate) use decoder::{forget_saved_position, saved_positions};
pub(crate) use preferences::{Reopen, ViewingOptions};
pub(crate) use queue::{LibraryStart, Queue};
pub(crate) use seek_picker::display_time as playback_timestamp;

pub(crate) fn autoplay_help() -> &'static str {
    tr("Si la descarga está activa, RustTorrent prepara el inicio del siguiente archivo durante los últimos segundos de reproducción.")
}

pub(crate) fn window_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("rusttorrent-player")
}

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Align2, Color32, Frame, Key, Layout, Rect, RichText, Sense, TextureHandle,
    TextureOptions, Ui, Vec2, vec2,
};

use crate::{
    Desktop, WatchFile,
    player::{PlayState, PlaybackStatus, Tracks},
};
use controls::{Icon, MUTED, PANEL, SCREEN, TEXT, button, set_style, time};
use decoder::{Command, Decoder, Event, StartingPoint};

impl WatchFile {
    fn matroska_video(&self) -> bool {
        !self.audio_only && std::path::Path::new(&self.name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ["mkv", "webm", "mk3d"].iter().any(|format| ext.eq_ignore_ascii_case(format)))
    }
}

#[derive(Default)]
struct LocalTimeline {
    confirmed_length: Option<i64>,
    reopening: bool,
    last_presented: Option<i64>,
    return_to: Option<i64>,
    return_picture: Option<PausedPicture>,
}

struct PausedPicture {
    texture: TextureHandle,
    pts_us: Option<i64>,
}

struct PictureOpening {
    at: Instant,
    first: Option<Duration>,
    local_video: bool,
    keep_first_still: bool,
}

impl PictureOpening {
    fn new(local_video: bool) -> Self {
        Self { at: Instant::now(), first: None, local_video, keep_first_still: false }
    }

    fn received(&mut self, delivered: Instant) {
        if self.local_video {
            self.first.get_or_insert_with(|| delivered.saturating_duration_since(self.at));
        }
    }

    fn leave_local_output(&mut self) {
        if self.first.is_none() { self.local_video = false; }
        self.keep_first_still = false;
    }
}

impl LocalTimeline {
    fn observe(&mut self, status: PlaybackStatus) {
        if status.seekable && status.length_ms > 0 {
            self.confirmed_length = Some(status.length_ms);
        }
    }

    fn restore(&mut self, same_local_input: bool) {
        if same_local_input {
            self.reopening = true;
        } else {
            *self = Self::default();
        }
    }

    fn fallback(&self, status: Option<&PlaybackStatus>) -> Option<i64> {
        self.confirmed_length.filter(|_| self.reopening && status.is_some_and(|s| {
            !matches!(s.state, PlayState::Ended | PlayState::Stopped | PlayState::Error)
        }))
    }

    fn remember_presentation(&mut self, status: PlaybackStatus, pending: bool) {
        // The displayed cursor can be a hover, a drag or an optimistic seek.
        // Only record the decoder clock on an established local timeline.
        if !pending && !self.reopening && status.seekable
            && matches!(status.state, PlayState::Paused | PlayState::Playing)
            && (0..status.length_ms).contains(&status.time_ms)
        {
            self.last_presented = Some(status.time_ms);
        }
    }

    fn begin_seek(&mut self, already_seeking: bool) {
        if !already_seeking {
            self.return_to = self.last_presented.take();
        }
    }

    fn finish_seek(&mut self) {
        self.return_to = None;
        self.return_picture = None;
        self.reopening = false;
    }

    fn take_seek_origin(&mut self, rejected: i64) -> i64 {
        // If reopening the origin also fails, it must not become its own fallback.
        let origin = [self.return_to.take(), self.last_presented.take()]
            .into_iter().flatten().find(|&at| at != rejected);
        self.finish_seek();
        origin.unwrap_or(0)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum InspectorTarget {
    File,
    Recovery,
    Trackers,
    Peers { offset: Option<u64> },
}

pub(crate) struct InspectorRequest {
    pub file: Arc<WatchFile>,
    pub target: InspectorTarget,
    read_source: Option<std::sync::Weak<librqbit::ManagedTorrent>>,
}

impl InspectorRequest {
    pub(crate) fn is_current(&self, engine: &crate::engine::Engine) -> bool {
        engine.checked_handle(self.file.id, &self.file.hash).is_ok_and(|handle| {
            self.read_source.as_ref().is_none_or(|source| source.ptr_eq(&Arc::downgrade(&handle)))
        })
    }
}

pub(crate) struct Watch {
    airplay: airplay::AirPlay,
    cast: cast::CastState,
    guide: crate::guide::Guide,
    #[cfg(windows)]
    media: Option<crate::windows_media::MediaControls>,
    #[cfg(windows)]
    display_power: display_power::DisplayPower,
    ctx: egui::Context,
    file: Arc<WatchFile>,
    queue: Queue,
    queue_open: bool,
    queue_search: queue::Search,
    playlist_history: playlist_history::PlaylistHistory,
    preparation: preparation::AutoplayPreparation,
    reveal_current: bool,
    options: ViewingOptions,
    options_revision: u64,
    desktop: Arc<Desktop>,
    decoder: Decoder,
    reading: reading::Reading,
    resume_at: Option<i64>,
    requested_start: Option<StartingPoint>,
    local_file_ended: bool,
    focus_resume: bool,
    status: Option<PlaybackStatus>,
    local_timeline: LocalTimeline,
    pause_request: Option<bool>,
    tracks: Option<Tracks>,
    track_browser: tracks::Browser,
    sync_panel: tracks::SyncPanel,
    remember_track_languages: Option<bool>,
    chapters: crate::player::Chapters,
    frame: Option<TextureHandle>,
    opening: PictureOpening,
    statistics: overlay::Statistics,
    received_frames: u64,
    frame_pts_us: Option<i64>,
    speed: f32,
    volume: i32,
    muted: bool,
    scrub: timeline::Scrub,
    seek_picker: Option<seek_picker::SeekPicker>,
    scenes: seek_picker::Scenes,
    subtitle_selection: subtitle_selection::Selection,
    pending_seek: Option<(i64, Instant)>,
    fullscreen: bool,
    pub(crate) detached: bool,
    activate_on_create: bool,
    pub(crate) inspect_transfer: Option<InspectorRequest>,
    pinned: bool,
    control_visibility: controls::Visibility,
    last_focus: Option<egui::Id>,
    click_deadline: Option<Instant>,
    message: Option<String>,
    failure: Option<String>,
}

impl Watch {
    pub(crate) fn new(
        queue: Queue,
        desktop: &Arc<Desktop>,
        ctx: &egui::Context,
        _frame: &eframe::Frame,
    ) -> Self {
        let file = queue.items[queue.current].clone();
        let opening = PictureOpening::new(!file.audio_only);
        let scene = match queue.start {
            Some(LibraryStart::Scene(ms)) => Some(decoder::InputStart::scene(ms)),
            _ => None,
        };
        let decoder = Decoder::for_transfer(file.clone(), queue.source.clone(), desktop.clone(), ctx, None, scene);
        let playlist_history = playlist_history::PlaylistHistory::new(
            desktop.state_dir.join("reproductor.json"),
            file.hash.clone(),
        );
        let (options, options_revision) = ViewingOptions::snapshot(&desktop.state_dir);
        Self {
            airplay: Default::default(),
            #[cfg(windows)]
            media: crate::windows_media::MediaControls::attach(_frame, ctx),
            #[cfg(windows)]
            display_power: Default::default(),
            ctx: ctx.clone(),
            cast: Default::default(),
            file,
            requested_start: matches!(queue.start, Some(LibraryStart::Resume(_))).then_some(StartingPoint::Saved),
            local_file_ended: false,
            queue,
            queue_open: false,
            queue_search: Default::default(),
            playlist_history,
            preparation: Default::default(),
            guide: Default::default(),
            reveal_current: false,
            options,
            options_revision,
            desktop: desktop.clone(),
            decoder,
            reading: Default::default(),
            resume_at: None,
            focus_resume: false,
            status: None,
            local_timeline: LocalTimeline::default(),
            pause_request: None,
            tracks: None,
            track_browser: Default::default(),
            sync_panel: Default::default(),
            remember_track_languages: None,
            chapters: Default::default(),
            frame: None,
            opening,
            statistics: Default::default(),
            received_frames: 0,
            frame_pts_us: None,
            speed: 1.0,
            volume: 85,
            muted: false,
            scrub: Default::default(),
            seek_picker: None,
            scenes: Default::default(),
            subtitle_selection: Default::default(),
            pending_seek: None,
            fullscreen: false,
            detached: false,
            activate_on_create: true,
            inspect_transfer: None,
            pinned: false,
            control_visibility: Default::default(),
            last_focus: None,
            click_deadline: None,
            message: None,
            failure: None,
        }
    }

    fn switch_to(&mut self, pos: usize, ctx: &egui::Context) {
        if self.queue.select(pos) {
            self.queue_search.invalidate();
        }
        self.file = self.queue.items[self.queue.current].clone();
        self.scenes = Default::default();
        self.subtitle_selection = Default::default();
        self.click_deadline = None;
        self.control_visibility = Default::default();
        self.reveal_current = true;
        self.restart(ctx);
        ctx.request_repaint();
    }

    fn save_view(&mut self, changed: ViewingOptions) {
        match ViewingOptions::save_changes(&self.desktop.state_dir, self.options, changed) {
            Ok(stored) => (self.options, self.options_revision) = stored,
            Err(error) => {
                self.message = Some(crate::i18n::tf(
                    "No se pudo guardar la preferencia: {0}",
                    &[&error],
                ))
            }
        }
        if !self.options.autoplay {
            self.preparation.clear();
        }
    }

    fn restart(&mut self, ctx: &egui::Context) {
        self.restart_from(ctx, None);
    }

    fn replay_or_retry(&mut self, ctx: &egui::Context) {
        if self.local_output() && self.failure.is_none() && self.state() == Some(&PlayState::Ended) {
            self.restart_input(ctx, Some(self.decoder.replay()));
        } else {
            self.restart(ctx);
        }
    }

    fn restart_from(&mut self, ctx: &egui::Context, point: Option<decoder::RecoveryPoint>) {
        let start = point.map(|at| self.decoder.restore(at));
        self.restart_input(ctx, start);
    }

    fn restart_input(&mut self, ctx: &egui::Context, start: Option<decoder::InputStart>) {
        #[cfg(windows)]
        self.display_power.release();
        self.sync_panel = Default::default();
        // A replay keeps the input's tracks but starts a clean timeline. Treating
        // it as a seek would leave the final picture and a pending 0:00 on screen.
        let keep_selection = start.is_some();
        let point = start.as_ref().and_then(decoder::InputStart::point);
        self.preparation.clear();
        self.scrub.cancel(ctx);
        self.opening = PictureOpening::new(!self.file.audio_only && self.cast.receiver.is_none());
        let same_local_input = point.is_some() && !self.airplay_running() && self.cast.receiver.is_none();
        self.local_timeline.restore(same_local_input);
        self.close_airplay(false);
        self.cast.close_search();
        self.remember_track_languages = None;
        self.decoder = Decoder::for_transfer(
            self.file.clone(),
            self.queue.source.clone(),
            self.desktop.clone(),
            ctx,
            self.cast.receiver.clone(),
            start,
        );
        self.restore_torrent_subtitle(keep_selection);
        self.reading = Default::default();
        self.pause_request = point.map(|p| p.paused);
        if let Some(point) = point {
            self.reading.position = point;
            self.reading.waiting_preview = same_local_input;
            if same_local_input {
                self.status = Some(PlaybackStatus {
                    state: PlayState::Opening, time_ms: point.time_ms, length_ms: 0, seekable: false,
                });
            }
        }
        self.resume_at = None;
        self.requested_start = None;
        self.local_file_ended = false;
        self.message = None;
        self.failure = None;
        // Even a same-position recovery creates a new native track catalogue.
        self.tracks = None;
        if point.is_none() {
            self.frame = None;
            self.received_frames = 0;
            self.frame_pts_us = None;
            self.status = None;
            self.track_browser = Default::default();
            self.chapters = Default::default();
        }
        if !same_local_input {
            self.seek_picker = None;
        }
        self.pending_seek = point.map(|p| (p.time_ms, Instant::now()));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_scenes(ctx);
        if self.airplay_running() {
            self.local_timeline.restore(false);
            self.opening.leave_local_output();
        }
        if self.queue.refresh(&self.desktop.engine) {
            self.preparation.clear();
            self.queue_search.invalidate();
            self.reveal_current = true;
        }
        if ViewingOptions::revision() != self.options_revision {
            (self.options, self.options_revision) =
                ViewingOptions::snapshot(&self.desktop.state_dir);
            if !self.options.autoplay {
                self.preparation.clear();
            }
        }
        self.poll_airplay();
        if self.recover_rechecked_input(ctx) {
            self.preparation.clear();
            return;
        }
        for event in self.decoder.events() {
            match event {
                Event::LocalFileEnded => self.local_file_ended = true,
                Event::TorrentSubtitleAdded(index) => self.subtitle_selection.attached(Some(index)),
                Event::OtherSubtitleSelected => self.subtitle_selection.attached(None),
                Event::TorrentSubtitleFailed(index, reason) => self.subtitle_failed(index, reason),
                Event::ReopenAt(mut point) => {
                    point.paused = self.pause_request.unwrap_or(point.paused);
                    if let Some((latest, _)) = self.pending_seek {
                        point.time_ms = latest;
                    }
                    self.restart_from(ctx, Some(point));
                    return;
                }
                Event::ReopenAfterRejectedSeek(rejected) => {
                    let newer = self.pending_seek.map(|(at, _)| at).filter(|&at| at != rejected);
                    let time_ms = newer.unwrap_or_else(|| self.local_timeline.take_seek_origin(rejected));
                    let paused = self.pause_request.unwrap_or(self.reading.position.paused);
                    self.restart_from(ctx, Some(decoder::RecoveryPoint { time_ms, paused }));
                    if newer.is_none() {
                        self.message = Some(crate::i18n::tf("No se pudo ir a {0}. Volviendo a {1}.",
                            &[&controls::time(rejected), &controls::time(time_ms)]));
                    }
                    return;
                }
                Event::ResumeAvailable(at) => {
                    if let Some(point) = self
                        .options
                        .reopen
                        .starting_point(self.requested_start.take())
                    {
                        if matches!(point, StartingPoint::Saved) {
                            self.reading.position.time_ms = at;
                        }
                        self.decoder.start(point);
                    } else {
                        self.resume_at = Some(at);
                        self.focus_resume = true;
                        self.guide.close();
                    }
                }
                Event::Settings {
                    volume,
                    muted,
                } => {
                    self.volume = volume;
                    self.muted = muted;
                }
                Event::SpeedChanged(speed) => self.speed = speed,
                Event::FirstPicture(at) => self.opening.received(at),
                Event::SeekSettled(at) => {
                    if !self.airplay_running() && self.pending_seek.is_some_and(|(target, _)| target == at) {
                        self.pending_seek = None;
                        self.local_timeline.finish_seek();
                        self.reading.seek_confirmed();
                    }
                }
                Event::SeekRejected(at, reason) => {
                    if !self.airplay_running() && self.pending_seek.is_some_and(|(target, _)| target == at) {
                        self.pending_seek = None;
                        self.local_timeline.finish_seek();
                        self.reading.waiting_preview = false;
                        if let Some(status) = self.status {
                            self.reading.position.time_ms = status.time_ms.max(0);
                        }
                        self.message = Some(crate::i18n::message(&reason));
                    }
                }
                Event::Status(s) => {
                    if !self.airplay_running() && self.cast.receiver.is_none() {
                        self.local_timeline.observe(s);
                    }
                    if s.state == PlayState::Error
                        && self.status.is_none_or(|old| old.state != PlayState::Error)
                        && !self.transfer_blocked()
                    {
                        crate::diagnostics::playback_failed();
                    }
                    if self.airplay_running() && matches!(s.state, PlayState::Playing) {
                        let _ = self.decoder.commands.send(Command::Pause(true));
                    }
                    if matches!(s.state, PlayState::Ended)
                        && self.cast.receiver.is_some() && !self.airplay_running()
                        && self.options.autoplay
                        && !self.transfer_blocked()
                        && let Some(next) = self.queue.next()
                    {
                        self.switch_to(next, ctx);
                        return;
                    }
                    if self.cast.receiver.is_some() && !self.airplay_running()
                        && let Some((at, since)) = self.pending_seek
                        && ((s.time_ms - at).abs() < 1_000
                            || since.elapsed() > Duration::from_secs(3)
                                && matches!(s.state, PlayState::Playing | PlayState::Paused)
                                && !self.transfer_blocked())
                    {
                        self.pending_seek = None;
                    }
                    if matches!(s.state, PlayState::Playing | PlayState::Paused) {
                        if s.state == PlayState::Playing && self.pause_request != Some(true) && self.pending_seek.is_none() {
                            self.reading.presentation_time(s.time_ms);
                        }
                        if s.time_ms > 0 && (s.state == PlayState::Paused || self.pause_request != Some(true)) {
                            self.reading.position.time_ms =
                                self.pending_seek.map_or(s.time_ms, |v| v.0);
                        }
                        self.reading.position.paused = self.pause_request.unwrap_or(s.state == PlayState::Paused);
                    }
                    self.status = Some(s);
                }
                Event::Tracks(t) => {
                    if self.tracks.as_ref().is_some_and(|old| old.audio != t.audio || old.subtitles != t.subtitles) {
                        self.track_browser.invalidate();
                    }
                    self.tracks = Some(t);
                }
                Event::RememberTrackLanguages(enabled) => self.remember_track_languages = Some(enabled),
                Event::Chapters(chapters) => {
                    if self.chapters.title != chapters.title {
                        self.scrub.cancel(ctx);
                    }
                    self.chapters = chapters;
                }
                Event::Renderers(result) => self.cast.found(result),
                Event::Renderer(receiver) => {
                    self.scrub.cancel(ctx);
                    self.local_timeline.restore(false);
                    if receiver.is_some() { self.opening.leave_local_output(); }
                    self.cast.receiver = receiver;
                    self.frame = None;
                }
                Event::Notice(note) => self.message = Some(crate::i18n::message(&note)),
                Event::Failed(reason) => {
                    if !self.transfer_blocked() {
                        crate::diagnostics::playback_failed();
                    }
                    self.failure = Some(crate::i18n::message(&reason));
                }
            }
        }
        let requested = self.pending_seek.map(|(at, _)| at);
        let next_frame = self.decoder.next_frame(requested);
        let new_picture = next_frame.is_some();
        if let Some(frame) = next_frame {
            self.received_frames = self.received_frames.saturating_add(1);
            // Album artwork cannot confirm that the requested audio range is readable.
            if !self.file.audio_only {
                self.reading.frame_received(Instant::now(), frame.media_pts_us);
            }
            // A native seek may decode a neighbouring frame at the same timestamp.
            // Consume its pause acknowledgement but keep the exact original pixels.
            if !std::mem::take(&mut self.opening.keep_first_still) {
                self.frame_pts_us = frame.media_pts_us;
                let image = egui::ColorImage::from_rgba_premultiplied([frame.width, frame.height], &frame.rgba);
                let origin = self.local_timeline.return_picture.as_ref();
                match &mut self.frame {
                    // TextureHandle clones share their pixels. Allocate a second texture
                    // only if the seek actually paints over the paused origin.
                    Some(texture) if origin.is_none_or(|p| p.texture.id() != texture.id()) => {
                        texture.set(image, TextureOptions::LINEAR);
                    }
                    _ => self.frame = Some(ctx.load_texture("fotograma", image, TextureOptions::LINEAR)),
                }
            }
        }
        self.poll_reading(ctx);
        #[cfg(windows)]
        self.update_display_power(ctx, new_picture);
        if self.local_output() && self.failure.is_none() && self.resume_at.is_none()
            && self.reading.notice.is_none() && !self.reading.waiting_preview
            && let Some(status) = self.status
            && (new_picture || self.file.audio_only || status.state == PlayState::Paused && self.frame.is_some())
        {
            let awaiting_position = self.pending_seek.is_some() || self.decoder.opening_target().is_some();
            self.local_timeline.remember_presentation(status, awaiting_position);
        }
        if self.options.autoplay && let Some(next) = self.next_after_local_end() {
            self.switch_to(next, ctx);
        }
    }

    fn next_after_local_end(&self) -> Option<usize> {
        if self.local_file_ended
            && self.status.is_some_and(|s| s.state == PlayState::Ended)
            && self.pending_seek.is_none() && self.failure.is_none()
            && self.cast.receiver.is_none() && !self.airplay_running() && !self.transfer_blocked()
        {
            self.queue.next()
        } else {
            None
        }
    }

    fn transfer_blocked(&self) -> bool {
        self.reading.notice.is_some()
            || self.decoder.read_activity().is_some_and(|probe| probe.blocks_completion())
    }

    pub(crate) fn start_existing(&mut self, start: Option<LibraryStart>, ctx: &egui::Context) {
        // Including an episode again restores its queue entry, but it cannot
        // revive the old stream. A disk recheck owns its own recovery instead.
        let local = self.local_output();
        let revoked = match self.decoder.read_activity() {
            Some(reader) if local && reader.revoked() => {
                if reader.recheck_source().is_some() {
                    return;
                }
                true
            }
            _ => false,
        };
        let Some(start) = start else {
            if revoked {
                self.restart_input(ctx, None);
            }
            return;
        };
        let failed = self.failure.is_some() || self.state() == Some(&PlayState::Error);
        let saved_ms = match start {
            LibraryStart::Resume(at) => at,
            LibraryStart::Scene(at) => {
                // A video-only MKV can be showing pictures with a zero native
                // clock. Open the scene on a fresh input in that case.
                let missing_clock = self.file.matroska_video()
                    && self.status.is_some_and(|status| status.time_ms == 0)
                    && self.decoder.read_activity().is_some_and(|reader| reader.complete_at_open());
                if local && (revoked || failed || self.pending_seek.is_some() || self.resume_at.is_some()
                    || self.state() == Some(&PlayState::Ended)
                    || missing_clock || !self.can_seek())
                {
                    // Replacing a still-pending seek changes the destination, not the
                    // last scene that was presented. Keep its return action during reopen.
                    if self.pending_seek.is_none() {
                        self.local_timeline.finish_seek();
                    }
                    self.restart_input(ctx, Some(self.decoder.reopen_scene(at)));
                } else if self.can_seek() {
                    self.seek(at);
                    if self.state() == Some(&PlayState::Paused) {
                        self.set_paused(false);
                    }
                } else {
                    self.message = Some(tr("No se pudo abrir la escena en el tiempo guardado.").to_owned());
                }
                return;
            }
        };
        let changed_target = self.resume_at.is_none()
            && self.pending_read_position().is_some_and(|target| target != saved_ms);
        if local && (revoked || failed || changed_target) {
            self.local_timeline.finish_seek();
            self.restart_from(ctx, Some(decoder::RecoveryPoint { time_ms: saved_ms, paused: false }));
        } else if let Some(at) = self.resume_at.take() {
            self.reading.position.time_ms = at;
            self.opening.at = Instant::now();
            self.decoder.start(StartingPoint::Saved);
        } else if self.state().is_none() {
            self.requested_start = Some(StartingPoint::Saved);
        } else if self.state() == Some(&PlayState::Paused) {
            self.set_paused(false);
        }
    }

    fn command(&self, command: Command) {
        if !self.route_airplay(&command) {
            let _ = self.decoder.send(command);
        }
    }
    fn state(&self) -> Option<&PlayState> {
        let state = &self.playback_status()?.state;
        Some(if self.airplay_running() {
            state
        } else {
            decoder::transport_state(state, self.pause_request)
        })
    }

    fn set_paused(&mut self, paused: bool) {
        if paused {
            #[cfg(windows)]
            self.display_power.release();
            self.preparation.clear();
        } else {
            self.opening.keep_first_still = false;
        }
        if !self.route_airplay(&Command::Pause(paused)) {
            self.pause_request = Some(paused);
            self.reading.set_paused(paused);
            let _ = self.decoder.commands.send(Command::Pause(paused));
        }
    }
    fn can_seek(&self) -> bool {
        self.playback_status()
            .is_some_and(|s| s.seekable && s.length_ms > 0)
            || self.local_seek_length().is_some()
    }
    fn local_seek_length(&self) -> Option<i64> {
        if self.airplay_running() || self.cast.receiver.is_some() {
            return None;
        }
        self.local_timeline.fallback(self.status.as_ref())
    }
    fn length(&self) -> i64 {
        self.playback_status().map(|s| s.length_ms).filter(|len| *len > 0)
            .or_else(|| self.local_seek_length()).unwrap_or(0)
    }
    fn at(&self) -> i64 {
        self.pending_read_position()
            .unwrap_or_else(|| {
                if (self.reading.notice.is_some() || self.pause_request == Some(true))
                    && self.cast.receiver.is_none()
                    && !self.airplay_running()
                {
                    self.reading.position.time_ms
                } else if matches!(self.state(), Some(PlayState::Ended)) {
                    self.length()
                } else {
                    self.playback_status()
                        .map_or(self.reading.position.time_ms, |s| s.time_ms.max(0))
                }
            })
    }
    fn seek(&mut self, target: i64) {
        if self.can_seek() {
            let at = timeline::seek_target(target, self.length());
            self.dispatch_seek(Command::Seek { at, stalled_origin: self.stalled_seek_origin() });
        }
    }

    fn stalled_seek_origin(&self) -> Option<u64> {
        self.reading.stalled_offset.filter(|_| self.pending_seek.is_none() && self.local_output())
    }

    fn dispatch_seek(&mut self, command: Command) {
        self.preparation.clear();
        self.opening.keep_first_still = false;
        let target = command.destination();
        self.local_file_ended = false;
        if self.local_output() && self.chapters.title <= 0 && command.reopen_destination(self.chapters.title).is_some() {
            self.local_timeline.begin_seek(self.pending_seek.is_some());
            if self.pending_seek.is_none() && self.local_timeline.return_to.is_some()
                && self.state() == Some(&PlayState::Paused) && !self.file.audio_only
            {
                self.local_timeline.return_picture = self.frame.clone().map(|texture| PausedPicture {
                    texture, pts_us: self.frame_pts_us,
                });
            }
        } else {
            // A fresh input opens its primary title. A time from a different
            // edition or remote renderer cannot identify the original picture.
            self.local_timeline.finish_seek();
            self.local_timeline.last_presented = None;
        }
        self.command(command);
        if let Some(at) = target {
            self.reading.seek_to(at, self.local_output());
            self.pending_seek = Some((at, Instant::now()));
        }
    }

    fn seek_return_time(&self) -> Option<i64> {
        let (target, _) = self.pending_seek?;
        self.local_timeline.return_to.filter(|&at| at != target && self.local_output())
    }

    fn return_from_seek(&mut self, ctx: &egui::Context) {
        if let Some(time_ms) = self.seek_return_time() {
            let picture = self.local_timeline.return_picture.take();
            self.local_timeline.finish_seek();
            let paused = self.pause_request.unwrap_or(self.reading.position.paused);
            // Drop the input that is waiting on the abandoned range, including
            // any delayed frame or clock events it may still be producing.
            self.restart_from(ctx, Some(decoder::RecoveryPoint { time_ms, paused }));
            if paused && let Some(picture) = picture {
                self.frame = Some(picture.texture);
                self.frame_pts_us = picture.pts_us;
                self.opening.keep_first_still = true;
            }
            if paused && self.file.audio_only {
                // This cursor was already confirmed. A blocked read-ahead in
                // the new input is no reason to resume the torrent in pause.
                self.reading.waiting_preview = false;
                // Keep its verified origin if the user seeks again before
                // the audio decoder has acknowledged the reopened cursor.
                self.local_timeline.return_to = Some(time_ms);
            }
        }
    }

    fn toggle(&mut self, ctx: &egui::Context) {
        match self.transport_action() {
            Some(TransportAction::Replay) => self.replay_or_retry(ctx),
            Some(TransportAction::Play) => self.set_paused(false),
            Some(TransportAction::Pause) => self.set_paused(true),
            None => (),
        }
    }

    fn local_output(&self) -> bool {
        self.cast.receiver.is_none() && !self.airplay_running()
    }

    fn transport_action(&self) -> Option<TransportAction> {
        TransportAction::for_state(self.state().copied(), self.local_output())
    }

    fn volume(&mut self, volume: i32) {
        self.volume = volume.clamp(0, 100);
        if self.muted && self.volume > 0 {
            self.muted = false;
            self.command(Command::Mute(false));
        }
        self.command(Command::Volume(self.volume));
    }

    pub(crate) fn current_file(&self) -> Arc<WatchFile> {
        self.file.clone()
    }

    pub(crate) fn transfer_is_current(&self) -> bool {
        self.queue.is_current(&self.desktop.engine)
    }

    fn request_transfer_inspector(&mut self, ctx: &egui::Context) {
        self.open_inspector(ctx, InspectorTarget::File);
    }

    fn open_inspector(&mut self, ctx: &egui::Context, target: InspectorTarget) {
        let read_source = match target {
            InspectorTarget::File | InspectorTarget::Recovery => None,
            InspectorTarget::Trackers | InspectorTarget::Peers { .. } => {
                let Some(reader) = self.decoder.read_activity() else { return };
                Some(reader.source())
            }
        };
        self.inspect_transfer = Some(InspectorRequest { file: self.current_file(), target, read_source });
        if !self.detached {
            self.set_detached(ctx, true);
        } else if self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(crate) fn set_detached(&mut self, ctx: &egui::Context, detached: bool) {
        #[cfg(windows)]
        self.display_power.release();
        self.scrub.cancel(ctx);
        if self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
        self.detached = detached;
        self.activate_on_create = true;
        self.click_deadline = None;
        self.control_visibility = Default::default();
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(crate) fn detach_for_library(&mut self, ctx: &egui::Context) {
        self.set_detached(ctx, true);
        // Changing this option on an existing viewport would recreate its native window.
        self.activate_on_create = false;
    }

    pub(crate) fn show_detached(&mut self, ctx: &egui::Context, yield_pin: bool) -> bool {
        let name = self
            .file
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&self.file.name);
        let window = egui::ViewportBuilder::default()
            .with_title(format!("{name} · RustTorrent"))
            .with_active(self.activate_on_create)
            .with_inner_size([888., 540.])
            .with_min_inner_size([600., 350.])
            // Keep the pin preference while the library needs the foreground.
            .with_window_level(if self.pinned && !yield_pin {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            });
        ctx.show_viewport_immediate(window_id(), window, |child, class| {
            if class == egui::ViewportClass::Embedded {
                self.set_detached(ctx, false);
                return false;
            }
            child.input(|i| i.viewport().close_requested()) || self.show(child)
        })
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, fullscreen: bool) {
        self.scrub.cancel(ctx);
        self.fullscreen = fullscreen;
        self.control_visibility = Default::default();
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
    }

    fn shortcuts(&mut self, ctx: &egui::Context) -> bool {
        shortcuts::guard_activation(ctx);
        if egui::Popup::is_any_open(ctx) {
            return false;
        }
        let field = queue::Search::id();
        if self.queue_search.visible(self.queue.items.len())
            && shortcuts::take(ctx, egui::Modifiers::COMMAND, Key::F)
        {
            self.queue_open = true;
            self.reveal_current = true;
            ctx.memory_mut(|m| m.request_focus(field));
            return false;
        }
        let pressed = |k| shortcuts::take(ctx, egui::Modifiers::NONE, k);
        if shortcuts::dismiss_overlay(ctx, &mut self.statistics, &mut self.queue_open,
            &mut self.queue_search, self.queue.items.len(), &mut self.reveal_current) {
            return false;
        }
        if self.queue_open && ctx.memory(|m| m.has_focus(field)) {
            return false;
        }
        if shortcuts::take(ctx, egui::Modifiers::COMMAND, Key::G) {
            self.open_seek_picker(ctx);
            return false;
        }
        if shortcuts::take(ctx, egui::Modifiers::COMMAND, Key::B) {
            self.open_scene_editor(ctx);
            return false;
        }
        if pressed(Key::Escape) {
            if self.fullscreen {
                self.set_fullscreen(ctx, false);
            } else {
                return true;
            }
        }
        if pressed(Key::F) {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        if pressed(Key::PageDown)
            && let Some(next) = self.queue.next()
        {
            self.switch_to(next, ctx);
        }
        if pressed(Key::PageUp)
            && let Some(prev) = self.queue.current.checked_sub(1)
        {
            self.switch_to(prev, ctx);
        }
        if self.queue_open && ctx.memory(|m| m.focused().is_some()) {
            return false;
        }
        if pressed(Key::Space) {
            self.toggle(ctx);
        }
        if !self.scrub.owns_pointer(ctx) {
            if !self.statistics.is_open() && self.can_seek() {
                let previous = shortcuts::take(ctx, egui::Modifiers::COMMAND, Key::PageUp);
                let next = shortcuts::take(ctx, egui::Modifiers::COMMAND, Key::PageDown);
                if previous != next
                    && let Some(chapter) = self.chapters.adjacent_boundary(self.at(), next, self.length())
                {
                    self.select_chapter(chapter.index, chapter.start_ms);
                }
                if shortcuts::take(ctx, egui::Modifiers::SHIFT, Key::ArrowLeft) {
                    self.seek(self.at().saturating_sub(1_000));
                }
                if shortcuts::take(ctx, egui::Modifiers::SHIFT, Key::ArrowRight) {
                    self.seek(self.at().saturating_add(1_000));
                }
            }
            if pressed(Key::ArrowLeft) || pressed(Key::J) {
                self.seek(self.at() - i64::from(self.options.short_seek_seconds) * 1_000);
            }
            if pressed(Key::ArrowRight) || pressed(Key::L) {
                self.seek(self.at().saturating_add(i64::from(self.options.short_seek_seconds) * 1_000));
            }
        }
        if self.airplay_running() {
            return false;
        }
        if pressed(Key::ArrowUp) {
            self.volume(self.volume + 5);
        }
        if pressed(Key::ArrowDown) {
            self.volume(self.volume - 5);
        }
        if pressed(Key::M) {
            self.muted = !self.muted;
            self.command(Command::Mute(self.muted));
        }
        false
    }

    fn guard_scrub(&mut self, ctx: &egui::Context, modal_open: bool) -> bool {
        if modal_open || egui::Popup::is_any_open(ctx)
            || ctx.input(|i| !i.focused || i.events.contains(&egui::Event::WindowFocused(false)))
        {
            self.scrub.cancel(ctx);
            return false;
        }
        if self.scrub.owns_pointer(ctx) && shortcuts::take(ctx, egui::Modifiers::NONE, Key::Escape) {
            self.scrub.cancel(ctx);
            return true;
        }
        false
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) -> bool {
        let now = Instant::now();
        self.control_visibility.observe(ctx, now);
        // Polling can finish or replace the file. Keep that key press in the
        // editor even if the new file has no tracks to synchronize.
        let syncing = self.sync_panel.active();
        let returning_from_sync = self.sync_panel == tracks::SyncPanel::Returning;
        let modal_open = syncing || self.guide.active() || self.seek_picker.is_some()
            || self.resume_at.is_some() || self.subtitle_selection.picker.open;
        let returning_from_subtitles = self.subtitle_selection.picker.return_to_player && !modal_open;
        self.subtitle_selection.picker.return_to_player = returning_from_subtitles;
        let mut restore_focus = shortcuts::guard_escape(ctx, self.last_focus, modal_open);
        if self.guard_scrub(ctx, modal_open) {
            restore_focus = self.last_focus;
        }
        self.poll(ctx);
        self.poll_subtitles(ctx);
        #[cfg(windows)]
        self.system_controls(ctx);
        if !syncing && self.resume_at.is_none()
            && self.seek_picker.is_none()
            && !self.subtitle_selection.picker.open
            && shortcuts::take(ctx, egui::Modifiers::NONE, Key::F1)
        {
            self.guide.start(true);
        }
        if !syncing && self.resume_at.is_none()
            && self.seek_picker.is_none()
            && !self.subtitle_selection.picker.open
            && !self.guide.active()
            && self.shortcuts(ctx)
        {
            return true;
        }
        if let Some(note) = self.playlist_history.poll(self.queue_open, &self.desktop.runtime, ctx) {
            self.message = Some(tr(note).to_owned());
        }
        let local_video = self.local_output() && !self.file.audio_only && self.frame.is_some();
        let can_fade = !syncing && !returning_from_sync && !self.options.keep_controls_visible
            && (local_video || self.fullscreen && (self.file.audio_only || !self.local_output()))
            && matches!(self.state(), Some(PlayState::Playing))
            && self.failure.is_none() && self.message.is_none() && self.reading.notice.is_none()
            && self.pending_seek.is_none() && !self.scrub.active()
            && !self.guide.active() && self.resume_at.is_none() && self.seek_picker.is_none()
            && !self.subtitle_selection.picker.open && !self.queue_open && !self.statistics.is_open()
            && !egui::Popup::is_any_open(ctx);
        let screen = ctx.screen_rect();
        let over_controls = ctx.input(|i| i.pointer.hover_pos().is_some_and(|p|
            controls::bar_rect(screen, true).contains(p) || controls::bar_rect(screen, false).contains(p)));
        let opacity = self.control_visibility.opacity(ctx, now, can_fade, over_controls);
        if opacity == 0. {
            self.control_visibility.focus_picture_if_hidden(ctx, screen);
        }
        let controls = egui::Id::new("ventana-multimedia");
        ctx.accesskit_node_builder(controls, |n| n.set_role(egui::accesskit::Role::Group));
        let mut back = ctx.with_accessibility_parent(controls, || self.panels(ctx, opacity));
        if let Some(at) = self.resume_at {
            ctx.accesskit_node_builder(controls, |n| n.set_hidden());
            back |= self.resume_dialog(ctx, at);
        } else if self.seek_picker.is_some() {
            ctx.accesskit_node_builder(controls, |n| n.set_hidden());
            self.show_seek_picker(ctx);
        } else if self.subtitle_selection.picker.open {
            ctx.accesskit_node_builder(controls, |n| n.set_hidden());
            self.show_torrent_subtitles(ctx);
        } else if self.sync_panel.active() {
            ctx.accesskit_node_builder(controls, |n| n.set_hidden());
            self.show_sync_panel(ctx);
        } else if self.guide.active() {
            ctx.accesskit_node_builder(controls, |n| n.set_hidden());
            self.guide
                .show_with_skip(ctx, self.options.short_seek_seconds);
        }
        if back && self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
        if self.sync_panel == tracks::SyncPanel::Returning {
            self.last_focus = ctx.memory(|m| m.focused());
            if returning_from_sync {
                self.sync_panel = Default::default();
            }
        } else if self.subtitle_selection.picker.return_to_player {
            self.last_focus = ctx.memory(|m| m.focused());
            if returning_from_subtitles {
                self.subtitle_selection.picker.return_to_player = false;
            }
        } else {
            self.last_focus = shortcuts::restore_focus(ctx, restore_focus);
        }
        back
    }

    fn resume_dialog(&mut self, ctx: &egui::Context, at: i64) -> bool {
        let mut back = false;
        let mut choice = None;
        egui::Modal::new(egui::Id::new("elegir-posicion"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .stroke(egui::Stroke::new(1., controls::LINE))
                    .corner_radius(6)
                    .inner_margin(16),
            )
            .show(ctx, |ui| {
                set_style(ui);
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(200., 350.));
                ui.horizontal(|ui| {
                    ui.heading(tr("Reanudar reproducción"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        back = button(
                            ui,
                            Icon::Dismiss,
                            tr("Volver a transferencias (Esc)"),
                            false,
                        )
                        .clicked();
                    });
                });
                let name = self.file.name.rsplit('/').next().unwrap_or(&self.file.name);
                ui.add(egui::Label::new(RichText::new(name).color(MUTED)).truncate())
                    .on_hover_text(&self.file.name);
                ui.add_space(10.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = crate::i18n::tf("Continuar desde {0}", &[&time(at)]);
                    let resume = ui.add(
                        egui::Button::new(RichText::new(label).color(Color32::WHITE))
                            .fill(controls::OXIDE)
                            .min_size(vec2(0., 30.)),
                    );
                    if std::mem::take(&mut self.focus_resume) {
                        resume.request_focus();
                    }
                    if resume.clicked() {
                        choice = Some(StartingPoint::Saved);
                    }
                    if ui
                        .add(egui::Button::new(tr("Desde el principio")).min_size(vec2(0., 30.)))
                        .clicked()
                    {
                        choice = Some(StartingPoint::Beginning);
                    }
                });
            });
        if let Some(choice) = choice {
            self.resume_at = None;
            self.opening.at = Instant::now();
            if matches!(choice, StartingPoint::Saved) {
                self.reading.position.time_ms = at;
            }
            self.decoder.start(choice);
        }
        back || shortcuts::take(ctx, egui::Modifiers::NONE, Key::Escape)
    }

    fn header(&mut self, ui: &mut Ui) -> bool {
        let mut back = false;
        ui.horizontal(|ui| {
            if button(ui, Icon::Back, tr("Volver a transferencias (Esc)"), false).clicked() {
                back = true;
            }
            let file = self.file.clone();
            let name = file.name.rsplit(['/', '\\']).next().unwrap_or(&file.name);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.detached
                    && button(ui, Icon::Pin, tr("Mantener encima"), self.pinned).clicked()
                {
                    self.pinned = !self.pinned;
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
                let (icon, label) = if self.detached {
                    (Icon::Dock, tr("Acoplar a la biblioteca"))
                } else {
                    (Icon::Detach, tr("Reproducir en una ventana separada"))
                };
                if !ui.ctx().embed_viewports()
                    && crate::guide::target(
                        crate::guide::Spot::PlayerWindow,
                        button(ui, icon, label, self.detached),
                    )
                    .clicked()
                {
                    self.set_detached(ui.ctx(), !self.detached);
                }
                if crate::guide::button(ui).clicked() {
                    self.guide.start(true);
                }
                self.cast_button(ui);
                if self.queue.items.len() > 1 || self.queue_open {
                    if crate::guide::target(
                        crate::guide::Spot::Playlist,
                        controls::playlist_button(ui, self.queue_open),
                    )
                    .clicked()
                    {
                        self.queue_open = !self.queue_open;
                        self.reveal_current = self.queue_open;
                        if !self.queue_open {
                            self.queue_search.clear();
                        }
                    }
                }
                if !self.file.audio_only {
                    let menu = ui.menu_button(tr("Imagen"), |ui| {
                        for (fill, label) in [
                            (false, tr("Ajustar a la ventana")),
                            (true, tr("Llenar y recortar")),
                        ] {
                            if ui
                                .selectable_label(self.options.fill == fill, label)
                                .clicked()
                            {
                                self.save_view(ViewingOptions {
                                    fill,
                                    ..self.options
                                });
                                ui.close();
                            }
                        }
                        ui.separator();
                        let mut keep_controls_visible = self.options.keep_controls_visible;
                        if ui.checkbox(&mut keep_controls_visible, tr("Mantener los controles visibles")).changed() {
                            self.save_view(ViewingOptions { keep_controls_visible, ..self.options });
                        }
                        overlay::statistics_item(ui, self.statistics.is_open())
                    });
                    if menu.inner == Some(true) {
                        self.statistics.toggle(ui.ctx(), menu.response.id);
                    }
                    crate::guide::mark(ui.ctx(), crate::guide::Spot::Picture, menu.response.rect);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(name).color(TEXT).strong().size(16.0))
                            .truncate(),
                    )
                    .on_hover_text(&file.name);
                });
            });
        });
        back
    }

    fn change_next_file(&mut self, file: usize, choose: bool, ctx: &egui::Context) {
        let changed = if choose {
            self.queue.set_next_file(file)
        } else {
            self.queue.next_file_choice() == Some(file) && self.queue.clear_next_file()
        };
        if changed {
            if self.local_output() && let Some(reads) = self.decoder.read_activity() {
                self.update_next_file_preparation(Instant::now(), reads.state(), &reads);
            } else {
                self.preparation.clear();
            }
            ctx.request_repaint();
        }
    }

    fn playlist_overlay(&mut self, ui: &mut Ui, rect: Rect) {
        let mut pane = overlay::playlist_pane(ui, rect);
        Frame::new()
            .fill(Color32::from_black_alpha(222))
            .inner_margin(10)
            .corner_radius(6)
            .show(&mut pane, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr("Lista de reproducción"))
                            .strong()
                            .size(16.)
                            .color(TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} / {}",
                                self.queue.current + 1,
                                self.queue.items.len()
                            ))
                            .color(MUTED),
                        );
                    });
                });
                let mut autoplay = self.options.autoplay;
                let toggle = ui.checkbox(&mut autoplay, tr("Reproducir el siguiente"));
                ui.ctx().accesskit_node_builder(toggle.id, |node| node.set_description(autoplay_help()));
                if toggle.on_hover_text(autoplay_help()).changed() {
                    self.save_view(ViewingOptions {
                        autoplay,
                        ..self.options
                    });
                }
                if let Some(file) = self.queue.next_file_choice()
                    && let Some(pos) = self.queue.next()
                    && overlay::chosen_next(ui, &self.queue.items[pos].name)
                {
                    self.change_next_file(file, false, ui.ctx());
                }
                ui.add_space(4.);
                ui.separator();
                let action = self.queue.show(
                    ui, &mut self.queue_search, std::mem::take(&mut self.reveal_current),
                    &self.playlist_history.files,
                );
                match action {
                    Some(queue::QueueAction::Play(pos)) => self.switch_to(pos, ui.ctx()),
                    Some(queue::QueueAction::PlayFrom(pos, StartingPoint::Beginning))
                        if pos == self.queue.current && self.local_output() =>
                    {
                        self.restart_input(ui.ctx(), Some(self.decoder.replay()));
                    }
                    Some(queue::QueueAction::PlayFrom(pos, start)) => {
                        self.switch_to(pos, ui.ctx());
                        self.requested_start = Some(start);
                    }
                    Some(queue::QueueAction::Forget(pos)) => {
                        self.playlist_history.forget(self.queue.items[pos].index, &self.desktop.runtime, ui.ctx());
                    }
                    Some(queue::QueueAction::ChooseNext(file)) => self.change_next_file(file, true, ui.ctx()),
                    Some(queue::QueueAction::ClearNext(file)) => self.change_next_file(file, false, ui.ctx()),
                    None => {}
                }
            });
        self.statistics.remember_playlist_control(&pane);
    }

    fn panels(&mut self, ctx: &egui::Context, opacity: f32) -> bool {
        let mut back = false;
        if self.fullscreen && opacity == 0. && ctx.input(|i| i.pointer.hover_pos().is_some()) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(SCREEN))
            .show(ctx, |ui| {
                set_style(ui);
                let screen = ui.max_rect();
                self.picture(ui);
                // In a short window even the seek bar can cross the subtitle.
                // Keep the video rect unchanged and leave its lower edge clear.
                if self.sync_panel.active() {
                    self.show_reading_overlay(ui, screen);
                    return;
                }
                if !self.queue_open && !self.statistics.is_open() && self.message.is_none() && !self.options.autoplay
                    && let Some(pos) = self.next_after_local_end()
                    && overlay::next_file(ui, screen, &self.queue.items[pos].name).clicked()
                {
                    self.switch_to(pos, ctx);
                }
                // Use the same partition for this entire frame, including the frame
                // in which a toolbar click opens or closes the playlist.
                let mut available = screen;
                if self.queue_open {
                    let queue = overlay::playlist_rect(screen);
                    available.max.x = queue.left();
                    self.playlist_overlay(ui, queue);
                } else {
                    self.statistics.playlist_control = None;
                }
                // Keep the window's controls available to Narrator while the picture is clear.
                // A focus or invoke request restores their ink on the same frame.
                if opacity > 0. || !self.fullscreen {
                    let previous_opacity = ui.opacity();
                    ui.multiply_opacity(opacity);
                    let top = controls::overlay_edge(ui, screen, true);
                    let mut head = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("player-header")
                            .max_rect(top),
                    );
                    controls::bar_style(&mut head);
                    back = self.header(&mut head);
                    let bottom = controls::overlay_edge(ui, screen, false);
                    let mut transport = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("player-transport")
                            .max_rect(bottom),
                    );
                    controls::bar_style(&mut transport);
                    self.transport(&mut transport, screen);
                    ui.set_opacity(previous_opacity);
                }
                let notice = self.show_reading_overlay(ui, available);
                if self.statistics.is_open() {
                    self.show_statistics(ui, screen, available, notice);
                }
            });
        back
    }

    #[cfg(windows)]
    fn system_controls(&mut self, ctx: &egui::Context) {
        use crate::windows_media::Press;
        while let Some(press) = self.media.as_ref().and_then(|media| media.next_press()) {
            match press {
                Press::Play if self.failure.is_some() => self.restart(ctx),
                Press::Play => match self.state() {
                    Some(PlayState::Paused) => self.set_paused(false),
                    Some(PlayState::Ended | PlayState::Stopped | PlayState::Error) => self.replay_or_retry(ctx),
                    _ => {}
                },
                Press::Pause if self.transport_action() == Some(TransportAction::Pause) => self.set_paused(true),
                Press::Toggle if self.failure.is_some() => self.restart(ctx),
                Press::Toggle => self.toggle(ctx),
                Press::Next => {
                    if let Some(pos) = self.queue.next() {
                        self.switch_to(pos, ctx);
                    }
                }
                Press::Previous => {
                    if let Some(pos) = self.queue.current.checked_sub(1) {
                        self.switch_to(pos, ctx);
                    }
                }
                Press::Pause => {}
            }
        }
        let state = if self.failure.is_some() {
            Some(PlayState::Error)
        } else {
            self.state().copied()
        };
        let local = self.local_output();
        if let Some(media) = &mut self.media {
            media.publish(
                &self.file,
                state,
                local,
                self.queue.current != 0,
                self.queue.next().is_some(),
            );
        }
    }

    fn picture(&mut self, ui: &mut Ui) {
        if self.airplay_picture(ui) {
            return;
        }
        let can_mark = self.scene_time().is_some();
        let (screen, response, action) = overlay::surface(ui, &mut self.statistics, can_mark);
        match action {
            Some(overlay::SurfaceAction::SaveScene) => self.open_scene_editor(ui.ctx()),
            Some(overlay::SurfaceAction::ShowFile) => self.request_transfer_inspector(ui.ctx()),
            None => {}
        }
        self.subtitle_selection.picker.focus_player_control(&response);
        if response.secondary_clicked() {
            self.click_deadline = None;
        }
        if response.double_clicked() {
            self.click_deadline = None;
            self.set_fullscreen(ui.ctx(), !self.fullscreen);
        } else if response.clicked() && self.failure.is_none() {
            let delay = ui.ctx().options(|options| {
                Duration::from_secs_f64(options.input_options.max_double_click_delay)
            });
            self.click_deadline = Some(Instant::now() + delay);
            ui.ctx().request_repaint_after(delay);
        } else if self
            .click_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.click_deadline = None;
            self.toggle(ui.ctx());
        }
        if self.cast.receiver.is_none()
            && let Some(frame) = &self.frame
        {
            ui.painter()
                .with_clip_rect(screen.intersect(ui.clip_rect()))
                .image(
                    frame.id(),
                    overlay::picture_rect(screen, frame.size_vec2(), self.options.fill),
                    Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    Color32::WHITE,
                );
        }
        if self.reading.notice.is_some() {
            return;
        }
        let revoked = self.decoder.read_activity().is_some_and(|reader| reader.revoked());
        let excluded = revoked && self.queue.current_excluded;
        let error = if excluded {
            Some(tr("Incluye este archivo en la descarga para reproducirlo."))
        } else {
            self.failure.as_deref().or_else(|| {
                (revoked || matches!(self.state(), Some(PlayState::Error)))
                    .then_some(tr("No se pudo leer este archivo de audio o vídeo."))
            })
        };
        if let Some(reason) = error {
            let rect = Rect::from_center_size(
                screen.center(),
                vec2(screen.width().min(500.) - 24., screen.height().min(146.)),
            );
            let reason = reason.to_owned();
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(16)
                    .corner_radius(4)
                    .show(ui, |ui| {
                        ui.set_min_width((rect.width() - 32.).max(60.));
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(reason).color(TEXT));
                            ui.add_space(8.);
                            if excluded {
                                if let Some(next) = self.queue.next()
                                    && ui.button(tr("Reproducir el siguiente")).clicked()
                                {
                                    self.switch_to(next, ui.ctx());
                                }
                            } else if ui.button(tr("Reintentar")).clicked() {
                                self.restart(ui.ctx());
                            }
                        });
                    });
            });
            return;
        }
        if let Some(target) = &self.cast.receiver {
            ui.painter().text(
                screen.center(),
                Align2::CENTER_CENTER,
                crate::i18n::tf("Salida en {0}", &[&target.name]),
                egui::FontId::proportional(17.),
                TEXT,
            );
        } else if self.frame.is_none() {
            if self.file.audio_only && matches!(self.state(), Some(PlayState::Playing | PlayState::Paused)) {
                controls::icon(
                    ui,
                    Rect::from_center_size(screen.center() - vec2(0., 34.), vec2(36., 36.)),
                    if self.muted {
                        Icon::Muted
                    } else {
                        Icon::Speaker
                    },
                    MUTED,
                );
                let (folder, name) = self
                    .file
                    .name
                    .rsplit_once('/')
                    .unwrap_or(("", &self.file.name));
                let area = Rect::from_min_max(
                    egui::pos2(screen.left() + 16., screen.center().y),
                    screen.right_bottom() - vec2(16., 0.),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add(
                            egui::Label::new(RichText::new(name).color(TEXT).size(20.))
                                .truncate(),
                        );
                        if !folder.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(folder).color(MUTED)).truncate(),
                            );
                        }
                    });
                });
            } else {
                overlay::before_first_frame(ui, screen, self.state().copied(), self.opening.at.elapsed());
            }
        }
    }

    fn volume_controls(&mut self, ui: &mut Ui, narrow: bool) {
        let symbol = if self.muted || self.volume == 0 {
            Icon::Muted
        } else {
            Icon::Speaker
        };
        let label = if self.muted {
            tr("Activar sonido (M)")
        } else {
            tr("Silenciar (M)")
        };
        if button(ui, symbol, label, false).clicked() {
            self.muted = !self.muted;
            self.command(Command::Mute(self.muted));
        }
        if !narrow {
            ui.spacing_mut().slider_width = 70.;
            let mut value = self.volume;
            let slider = ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 14.;
                ui.add(egui::Slider::new(&mut value, 0..=100).show_value(false).trailing_fill(true))
            }).inner;
            slider.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Slider, true, tr("Volumen"))
            });
            if slider.changed() {
                self.volume(value);
            }
            slider.on_hover_text(crate::i18n::tf("Volumen {0} %", &[&self.volume]));
        }
    }

    fn transport(&mut self, ui: &mut Ui, screen: Rect) {
        let len = self.length();
        let at = self.at();
        let step = i64::from(self.options.short_seek_seconds) * 1_000;
        let enabled = self.can_seek() && self.failure.is_none() && self.resume_at.is_none()
            && self.seek_picker.is_none() && !self.guide.active() && !self.subtitle_selection.picker.open;
        ui.spacing_mut().interact_size.y = 14.;
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = ui.available_width();
            let (slider, commit) = timeline::slider(ui, screen, &mut self.scrub, at, len, enabled, step, &self.scenes.entries, &self.chapters);
            crate::guide::mark(ui.ctx(), crate::guide::Spot::Timeline, slider.rect);
            if let Some((cursor, chapter)) = commit {
                if let Some(index) = chapter {
                    self.select_chapter(index, cursor);
                } else {
                    self.seek(cursor);
                }
            }
        });
        ui.spacing_mut().interact_size.y = 28.;
        let narrow = ui.available_width() < 500.;
        ui.horizontal(|ui| {
            let action = self.transport_action();
            let (symbol, label) = action.unwrap_or(TransportAction::Play).control();
            if ui
                .add_enabled_ui(
                    action.is_some() && self.failure.is_none(),
                    |ui| {
                        crate::guide::target(
                            crate::guide::Spot::Transport,
                            button(ui, symbol, label, true),
                        )
                        .clicked()
                    },
                )
                .inner
            {
                self.toggle(ui.ctx());
            }
            ui.add_enabled_ui(self.can_seek(), |ui| {
                let seconds = self.options.short_seek_seconds;
                if button(
                    ui,
                    Icon::Rewind,
                    &crate::i18n::tf("Retroceder {0} s (←)", &[&seconds]),
                    false,
                )
                .clicked()
                {
                    self.seek(at - step);
                }
                if button(
                    ui,
                    Icon::Advance,
                    &crate::i18n::tf("Avanzar {0} s (→)", &[&seconds]),
                    false,
                )
                .clicked()
                {
                    self.seek(at.saturating_add(step));
                }
            });
            ui.separator();
            // The clock grows when the header arrives or an hour rolls over.
            // Keep volume and mute fixed under the pointer throughout playback.
            if !self.airplay_running() {
                self.volume_controls(ui, narrow);
            }
            let caption = time(self.scrub.preview().unwrap_or(at));
            let jump = ui.add_enabled(
                self.can_seek(),
                egui::Button::new(
                    RichText::new(if len > 0 {
                        format!("{caption} / {}", time(len))
                    } else {
                        caption.clone()
                    })
                    .monospace()
                    .size(12.)
                    .color(TEXT),
                )
                .frame(false),
            );
            jump.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    self.can_seek(),
                    crate::i18n::tf("Ir a un momento (Ctrl+G) · {0}", &[&caption]),
                )
            });
            if jump.on_hover_text(tr("Ir a un momento (Ctrl+G)")).clicked() {
                self.open_seek_picker(ui.ctx());
            }
            if self.airplay_running() {
                self.airplay_return_button(ui);
                return;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (symbol, caption) = if self.fullscreen {
                    (Icon::Restore, tr("Salir de pantalla completa (F)"))
                } else {
                    (Icon::Full, tr("Pantalla completa (F)"))
                };
                if button(ui, symbol, caption, false).clicked() {
                    self.set_fullscreen(ui.ctx(), !self.fullscreen);
                }
                self.track_menu(ui);
                ui.menu_button(format!("{}×", rate_label(self.speed)), |ui| {
                    ui.label(RichText::new(tr("Velocidad")).small().color(MUTED));
                    for speed in [0.5, 0.75, 1., 1.25, 1.5, 1.75, 2.] {
                        if ui
                            .selectable_label(
                                self.speed == speed,
                                format!("{}×", rate_label(speed)),
                            )
                            .clicked()
                        {
                            self.command(Command::Speed(speed));
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(tr("Velocidad de reproducción"));
            });
        });
    }

}

fn rate_label(speed: f32) -> String {
    crate::i18n::decimal(speed)
}

#[cfg(test)]
mod timeline_tests {
    use super::*;

    #[test]
    fn only_reopening_the_same_local_file_retains_a_confirmed_timeline() {
        let confirmed = PlaybackStatus { state: PlayState::Playing, time_ms: 7_000, length_ms: 72_000, seekable: true };
        let opening = PlaybackStatus { state: PlayState::Opening, time_ms: 48_000, length_ms: 0, seekable: false };
        let mut timeline = LocalTimeline::default();
        timeline.restore(true);
        timeline.observe(opening);
        assert_eq!(timeline.fallback(Some(&opening)), None);
        timeline.observe(confirmed);
        timeline.restore(true);
        timeline.observe(opening);
        timeline.observe(PlaybackStatus { state: PlayState::Buffering, ..opening });
        assert_eq!(timeline.fallback(Some(&opening)), Some(72_000));
        assert_eq!(timeline.fallback(Some(&PlaybackStatus { state: PlayState::Error, ..opening })), None);
        timeline.restore(false);
        assert_eq!(timeline.fallback(Some(&opening)), None);
    }

    #[test]
    fn successive_unavailable_seeks_keep_the_presented_origin_across_an_input_restart() {
        let paused = PlaybackStatus { state: PlayState::Paused, time_ms: 6_800, length_ms: 72_000, seekable: true };
        let mut timeline = LocalTimeline::default();
        timeline.remember_presentation(paused, false);
        timeline.begin_seek(false);
        timeline.remember_presentation(PlaybackStatus { time_ms: 32_000, ..paused }, true);
        timeline.restore(true);
        timeline.begin_seek(true);
        timeline.remember_presentation(PlaybackStatus { time_ms: 48_000, ..paused }, true);
        assert_eq!(timeline.return_to, Some(6_800));
        assert_eq!(timeline.last_presented, None);

        timeline.finish_seek();
        timeline.restore(true);
        timeline.begin_seek(true);
        assert_eq!(timeline.return_to, None, "returning cannot create another return");
        timeline.finish_seek();
        timeline.remember_presentation(PlaybackStatus { time_ms: 7_200, ..paused }, false);
        timeline.begin_seek(false);
        assert_eq!(timeline.return_to, Some(7_200));
        timeline.restore(false);
        assert_eq!(timeline.return_to, None, "another file or output starts a new timeline");
    }

    #[test]
    fn a_rejected_seek_returns_once_to_a_previously_presented_position() {
        let mut timeline = LocalTimeline { return_to: Some(7_200), reopening: true, ..Default::default() };
        assert_eq!(timeline.take_seek_origin(60_000), 7_200);
        assert_eq!(timeline.return_to, None);
        assert!(!timeline.reopening);
        assert_eq!(timeline.take_seek_origin(7_200), 0);

        timeline.return_to = Some(60_000);
        timeline.last_presented = Some(9_400);
        assert_eq!(timeline.take_seek_origin(60_000), 9_400);
        assert_eq!(timeline.last_presented, None);
    }

    #[test]
    fn opening_buffering_and_end_timestamps_cannot_become_a_return_point() {
        let status = PlaybackStatus { state: PlayState::Opening, time_ms: 48_000, length_ms: 72_000, seekable: true };
        let mut timeline = LocalTimeline::default();
        for unconfirmed in [
            status,
            PlaybackStatus { state: PlayState::Buffering, ..status },
            PlaybackStatus { state: PlayState::Ended, ..status },
            PlaybackStatus { state: PlayState::Playing, time_ms: 72_000, ..status },
            PlaybackStatus { state: PlayState::Paused, seekable: false, ..status },
        ] {
            timeline.remember_presentation(unconfirmed, false);
        }
        timeline.begin_seek(false);
        assert_eq!(timeline.return_to, None);
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.display_power.release();
        self.close_airplay(false);
        if self.fullscreen {
            let id = if self.detached {
                window_id()
            } else {
                egui::ViewportId::ROOT
            };
            self.ctx
                .send_viewport_cmd_to(id, egui::ViewportCommand::Fullscreen(false));
        }
    }
}
