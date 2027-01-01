use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use eframe::egui;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    Desktop, WatchFile,
    player::{
        Chapters, DelayChange, DelayTrack, MediaInput, NativePlayer, PacketClock, PlayState,
        PlaybackStatus, Tracks, VideoFrame,
    },
    stream::ReadActivity,
};
mod languages;
mod matroska;
mod saved_start;
mod still;
mod subtitles;
use languages::Languages;
use saved_start::{OpeningTarget, SavedStart, StartAction};
use subtitles::TorrentSubtitles;

pub(super) enum Command {
    FindRenderers(bool),
    Renderer(Option<Arc<crate::player::Renderer>>),
    Pause(bool),
    Seek { at: i64, stalled_origin: Option<u64> },
    Chapter { title: i32, index: i32, start_ms: Option<i64>, stalled_origin: Option<u64> },
    Delay(DelayTrack, DelayChange),
    Volume(i32),
    Mute(bool),
    Speed(f32),
    Audio(i32),
    Subtitle(i32),
    RememberTrackLanguages(bool),
    OpenSubtitle(PathBuf),
    TorrentSubtitle(usize),
    Close,
}

impl Command {
    fn replaces_opening_target(&self) -> bool {
        matches!(self, Self::Seek { .. } | Self::Chapter { .. } | Self::Renderer(_) | Self::Close)
    }

    pub(super) fn destination(&self) -> Option<i64> {
        match self {
            Self::Seek { at, .. } => Some(*at),
            Self::Chapter { start_ms, .. } => *start_ms,
            _ => None,
        }
    }

    // A fresh input opens its primary title. A chapter on another edition must
    // stay on the native title/index path, even if its offset is known.
    pub(super) fn reopen_destination(&self, current_title: i32) -> Option<i64> {
        match self {
            Self::Chapter { title, .. } if *title > 0 || (current_title >= 0 && *title != current_title) => None,
            _ => self.destination(),
        }
    }

    fn stalled_origin(&self) -> Option<u64> {
        match self {
            Self::Seek { stalled_origin, .. } | Self::Chapter { stalled_origin, .. } => *stalled_origin,
            _ => None,
        }
    }
}

pub(super) enum Event {
    ReopenAt(RecoveryPoint),
    ReopenAfterRejectedSeek(i64),
    Renderers(Result<Vec<Arc<crate::player::Renderer>>, String>),
    Renderer(Option<Arc<crate::player::Renderer>>),
    ResumeAvailable(i64),
    FirstPicture(Instant),
    LocalFileEnded,
    TorrentSubtitleAdded(usize),
    TorrentSubtitleFailed(usize, String),
    OtherSubtitleSelected,
    RememberTrackLanguages(bool),
    Settings {
        volume: i32,
        muted: bool,
    },
    SpeedChanged(f32),
    Status(PlaybackStatus),
    SeekSettled(i64),
    SeekRejected(i64, String),
    Tracks(Tracks),
    Chapters(Chapters),
    Notice(String),
    Failed(String),
}

#[derive(Clone, Copy)]
enum SeekTarget {
    User(i64),
    Saved(i64),
}

// A seek (including a reopened input at :start-time) can produce an immediate
// EOF. Require playback on the new timeline before treating it as watched.
#[derive(Default)]
struct LocalPlayback {
    after_seek: bool,
    frame_floor: u64,
    last_sample: Option<(i64, u64)>,
    advanced: bool,
    saw_end: bool,
}

impl LocalPlayback {
    fn new_timeline(frame_floor: u64) -> Self {
        Self { after_seek: true, frame_floor, ..Self::default() }
    }

    fn observe(&mut self, native: PlaybackStatus, ready: bool, sequence: u64) -> bool {
        if !ready {
            // A seek or a frozen preview can itself produce pictures.
            self.frame_floor = sequence;
            self.last_sample = None;
        }
        match native.state {
            PlayState::Playing if ready && native.time_ms >= 0 => {
                self.saw_end = false;
                self.advanced |= self.last_sample.is_some_and(|(time, frame)| {
                    native.time_ms > time || (frame > self.frame_floor && sequence > frame)
                });
                self.last_sample = Some((native.time_ms, sequence));
            }
            PlayState::Ended => {
                // A short clip can finish between our status polls. A decoded
                // picture or a positive final clock on such a clip still proves
                // presentation. Just opening an empty/broken input does not.
                let short_final_clock = (1..=120).contains(&native.length_ms)
                    && native.time_ms >= native.length_ms;
                let presented = if self.after_seek {
                    self.advanced
                } else {
                    self.last_sample.is_some() || sequence > self.frame_floor || short_final_clock
                };
                let genuine = ready && !self.saw_end && presented;
                *self = Self { saw_end: true, ..Self::new_timeline(sequence) };
                return genuine;
            }
            PlayState::Error | PlayState::Stopped => *self = Self::new_timeline(sequence),
            _ => {}
        }
        false
    }
}

impl SeekTarget {
    fn time(self) -> i64 {
        match self { Self::User(at) | Self::Saved(at) => at }
    }
}

fn update_seek_clock(target: Option<SeekTarget>, status: &mut PlaybackStatus) -> i64 {
    let Some(target) = target else {
        return status.time_ms;
    };
    let (at, history_floor) = match target {
        SeekTarget::User(at) => (at, 0),
        SeekTarget::Saved(at) => (at, at),
    };
    // VLC may first report the requested time while playing, then the previous
    // frame's PTS when paused. Retain the latest target across both observations.
    if matches!(status.state, PlayState::Playing | PlayState::Paused)
        && (1..=50).contains(&at.saturating_sub(status.time_ms))
    {
        status.time_ms = at;
    }
    // While an asynchronous restore is pending, an earlier sample must not
    // overwrite the bookmark. An explicit seek replaces the saved target.
    status.time_ms.max(history_floor)
}

#[derive(Clone, Copy, Default)]
pub(super) struct RecoveryPoint {
    pub time_ms: i64,
    pub paused: bool,
}

// RIFF + LIST hdrl + AVIMAINHEADER. The default AVI clock may advance a
// whole second before acknowledging a start position on a partial input.
const AVI_PREFIX: usize = 32 + 56;

fn indexed_avi(bytes: &[u8], file_size: u64) -> bool {
    if bytes.len() < AVI_PREFIX { return false; }
    let word = |start| u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap());
    let riff_end = u64::from(word(4)) + 8;
    let header_end = u64::from(word(16)) + 20;
    &bytes[..4] == b"RIFF"
        && &bytes[8..16] == b"AVI LIST"
        && &bytes[20..28] == b"hdrlavih"
        && word(28) == 56
        && header_end >= AVI_PREFIX as u64 && header_end < riff_end && riff_end <= file_size
        && word(44) & 0x10 != 0 // AVIF_HASINDEX
        && word(56) > 0 && word(64) > 0 && word(68) > 0 // streams, width, height
}

// RIFF chunks have an eight-byte header and pad odd payloads to a word.
// Never scan arbitrary packet data for a codec name.
fn avi_chunk<'a>(input: &mut &'a [u8]) -> Option<([u8; 4], &'a [u8])> {
    let (header, rest) = input.split_at_checked(8)?;
    let size = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
    let (body, rest) = rest.split_at_checked(size)?;
    *input = rest.get(size % 2..)?;
    Some((header[..4].try_into().ok()?, body))
}

fn avi_clock(bytes: &[u8], file_size: u64) -> Option<PacketClock> {
    if !indexed_avi(bytes, file_size) { return None; }
    let end = 20usize.checked_add(u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize)?;
    let mut header = bytes.get(AVI_PREFIX..end)?;
    let mut orientation = None;
    let mut streams = 0;
    while !header.is_empty() {
        let (kind, body) = avi_chunk(&mut header)?;
        if &kind != b"LIST" || !body.starts_with(b"strl") { continue; }
        streams += 1;
        let mut stream = &body[4..];
        let (kind, info) = avi_chunk(&mut stream)?;
        if &kind != b"strh" || info.len() < 56 { return None; }
        if !info.starts_with(b"vids") { continue; }
        let (kind, format) = avi_chunk(&mut stream)?;
        if &kind != b"strf" || format.len() < 40 { return None; }
        let height = i32::from_le_bytes(format[8..12].try_into().ok()?);
        let compression = u32::from_le_bytes(format[16..20].try_into().ok()?);
        // A positive-height BI_RGB bitmap starts with the bottom row. An
        // encoded stream (e.g. Xvid) already has its own decoder orientation.
        let bottom_up = compression == 0 && height > 0;
        if orientation.is_some_and(|previous| previous != bottom_up) { return None; }
        orientation = Some(bottom_up);
    }
    if streams != u32::from_le_bytes(bytes[56..60].try_into().ok()?) { return None; }
    Some(PacketClock::Avi { bottom_up: orientation? })
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PausedPreview {
    #[default]
    None,
    AwaitingSavedFrame(i64),
    WaitingForFrame(i64),
    WaitingForPause(i64),
    Aligning { at: i64, deadline: Instant },
    Frozen(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameAction { Publish, PublishAndPause, KeepStill }

impl PausedPreview {
    fn time(self) -> Option<i64> {
        match self {
            Self::WaitingForFrame(at) | Self::WaitingForPause(at)
            | Self::Aligning { at, .. } | Self::Frozen(at) => Some(at),
            Self::None | Self::AwaitingSavedFrame(_) => None,
        }
    }

    fn saved_start_ready(at: i64, audio_only: bool, paused: bool) -> Self {
        match (audio_only, paused) {
            (true, _) => Self::None,
            (false, true) => Self::WaitingForFrame(at),
            (false, false) => Self::AwaitingSavedFrame(at),
        }
    }

    /// Return whether the physical transport can be changed now. A media
    /// clock can reach the bookmark before the first picture's pieces arrive.
    fn request_pause(&mut self, paused: bool) -> bool {
        match *self {
            Self::AwaitingSavedFrame(at) | Self::WaitingForFrame(at) => {
                *self = if paused { Self::WaitingForFrame(at) } else { Self::AwaitingSavedFrame(at) };
                !paused
            }
            _ => {
                if !paused { *self = Self::None; }
                true
            }
        }
    }

    fn frame_arrived(&mut self, redraw_subtitles: bool) -> FrameAction {
        match *self {
            Self::WaitingForFrame(at) => {
                *self = Self::WaitingForPause(at);
                FrameAction::PublishAndPause
            }
            Self::AwaitingSavedFrame(_) => {
                *self = Self::None;
                FrameAction::Publish
            }
            // libVLC's display callback can outlive set_pause and its acknowledgement.
            // Keep the picture that actually caused the paused restore to complete.
            Self::Frozen(_) if redraw_subtitles => FrameAction::Publish,
            Self::WaitingForPause(_) | Self::Aligning { .. } | Self::Frozen(_) => FrameAction::KeepStill,
            Self::None => FrameAction::Publish,
        }
    }

    fn acknowledged(&mut self, state: PlayState) -> Option<i64> {
        if state == PlayState::Paused && let Self::WaitingForPause(at) = *self {
            *self = Self::Frozen(at);
            return Some(at);
        }
        None
    }

    // A timed open starts the transport running. Even a small clock drift can
    // put several pictures between the requested frame and the pause callback.
    // Only the paused seek can replace the candidate, and only once.
    fn aligned_frame(
        &mut self, now: Instant, candidate: &mut Option<VideoFrame>,
        fresh: Option<VideoFrame>, status: impl FnOnce() -> PlaybackStatus,
    ) -> Option<VideoFrame> {
        let Self::Aligning { at, deadline } = *self else {
            if !matches!(self, Self::WaitingForPause(_)) { *candidate = None; }
            return fresh;
        };
        if let Some(frame) = fresh {
            let native = status();
            if native.state == PlayState::Paused && native.time_ms == at {
                *self = Self::Frozen(at);
                *candidate = None;
                return Some(frame);
            }
        }
        // Some inputs accept set_time but never repaint while paused.
        if now >= deadline {
            *self = Self::Frozen(at);
            return candidate.take();
        }
        None
    }

    // A picture or pause callback already in flight belongs to the old scene.
    // Open a fresh input at a known replacement time so it cannot consume that callback.
    fn replacement(
        &mut self, at: i64, recovering: bool, partial_native_video: bool,
        transport: impl FnOnce() -> (bool, bool),
    ) -> Option<RecoveryPoint> {
        let ordinary = !recovering && *self == Self::None;
        if ordinary && !partial_native_video {
            return None;
        }
        let (seekable, paused) = transport();
        // A paused native input can echo set_time and its previous picture
        // without issuing a range read. A fresh input has its own callbacks
        // and opens the requested scene even when the next piece is unavailable.
        let needs_own_input = partial_native_video && paused;
        if !needs_own_input && (ordinary || (seekable && matches!(self, Self::None | Self::Frozen(_)))) {
            *self = Self::None;
            return None;
        }
        *self = Self::None;
        Some(RecoveryPoint { time_ms: at, paused })
    }
}

pub(super) fn transport_state(state: &PlayState, request: Option<bool>) -> &PlayState {
    match (request, state) {
        (Some(true), PlayState::Opening | PlayState::Buffering | PlayState::Playing) => &PlayState::Paused,
        (Some(false), PlayState::Paused) => &PlayState::Playing,
        _ => state,
    }
}

struct PauseIntent {
    requested: Option<bool>,
    last_sent: Option<Instant>,
}

impl PauseIntent {
    fn should_retry(&mut self, state: PlayState, now: Instant, waiting_for_frame: bool) -> bool {
        // libVLC can accept the API call while its HTTP input is waiting, then
        // return to Playing when the missing piece arrives. Reapply the intent
        // once the input can act on it. A paused seek gets its first frame first.
        let mismatch = matches!((self.requested, state), (Some(true), PlayState::Playing) | (Some(false), PlayState::Paused));
        if waiting_for_frame || !mismatch
            || self.last_sent.is_some_and(|last| now.duration_since(last) < Duration::from_millis(300))
        {
            return false;
        }
        self.last_sent = Some(now);
        true
    }

    fn paused(&self, raw: PlayState) -> bool {
        self.requested.unwrap_or(raw == PlayState::Paused)
    }
}

#[derive(Clone)]
enum SubtitleChoice {
    Stream(i32),
    // A subtitle path belongs only to this playback session. Native track
    // numbers can change every time the decoder opens the same movie.
    File(PathBuf),
}

#[derive(Clone, Default)]
struct TrackChoices {
    audio: Option<i32>,
    subtitle: Option<SubtitleChoice>,
    external: Vec<PathBuf>,
    torrent: Option<Arc<crate::engine::SubtitleSnapshot>>,
    audio_delay: Option<i64>,
    subtitle_delay: Option<i64>,
}

enum InputTarget {
    Scene(i64),
    Recovery(RecoveryPoint, ProgressSession),
    Beginning { paused: bool },
    Replay,
}

pub(super) struct InputStart {
    target: InputTarget,
    choices: Option<Arc<Mutex<TrackChoices>>>,
}

impl InputStart {
    pub(super) fn scene(at: i64) -> Self {
        Self { target: InputTarget::Scene(at), choices: None }
    }

    pub(super) fn point(&self) -> Option<RecoveryPoint> {
        Some(match self.target {
            InputTarget::Scene(time_ms) => RecoveryPoint { time_ms, paused: false },
            InputTarget::Recovery(point, _) => point,
            InputTarget::Beginning { paused } => RecoveryPoint { time_ms: 0, paused },
            InputTarget::Replay => return None,
        })
    }
}

#[derive(Default)]
struct LanguageProbe {
    catalogue_since: Option<Instant>,
}

impl LanguageProbe {
    fn active(&self, now: Instant) -> bool {
        self.catalogue_since.is_none_or(|at| now.duration_since(at) < Duration::from_secs(10))
    }

    fn observe(&mut self, now: Instant, ready: bool, catalogue_changed: bool) -> bool {
        if !ready {
            self.catalogue_since = None;
            return false;
        }
        if catalogue_changed || self.catalogue_since.is_none() {
            self.catalogue_since = Some(now);
        }
        self.active(now)
    }
}

struct RestoreTracks {
    choices: TrackChoices,
    attempts: u8,
    next: Instant,
}

impl RestoreTracks {
    fn new(mut choices: TrackChoices) -> Self {
        // Restore the chosen file first. Attach each other file without
        // selecting it, even when the chosen one is no longer on disk.
        if let Some(SubtitleChoice::File(chosen)) = &choices.subtitle
            && let Some(i) = choices.external.iter().position(|path| path == chosen)
        {
            choices.external[..=i].rotate_right(1);
        }
        choices.external.reverse();
        Self { choices, attempts: 0, next: Instant::now() }
    }

    fn apply(&mut self, player: &NativePlayer, now: Instant, subtitles: &mut TorrentSubtitles,
        send: &impl Fn(Event)) -> bool {
        self.next = now + Duration::from_millis(300);
        let choices = &mut self.choices;
        if !subtitles.awaiting_selection() && let Some(path) = choices.external.pop() {
            let select = matches!(&choices.subtitle, Some(SubtitleChoice::File(file)) if *file == path);
            // An unavailable inactive attachment is harmless. Resolve the
            // selected path against the new catalogue below, including errors.
            let _ = subtitles.open_file(player, &path, select);
        }
        let tracks = player.tracks();
        let selecting_subtitle = subtitles.awaiting_selection() || !choices.external.is_empty();
        if selecting_subtitle {
            self.next = now + Duration::from_millis(80);
        } else {
            self.attempts += 1;
        }
        if let Some(id) = choices.audio
            && (id == -1 || tracks.audio.iter().any(|t| t.id == id))
        {
            if tracks.audio_id == id {
                choices.audio = None;
                if id == -1 { choices.audio_delay = None; }
            } else {
                let _ = player.set_audio(id);
            }
        }
        if !selecting_subtitle && let Some(SubtitleChoice::File(file)) = &choices.subtitle {
            let id = subtitles.external_id(file).unwrap_or_else(|| {
                send(Event::Notice(crate::i18n::tr("El archivo de subtítulos ya no está disponible.").into()));
                -1
            });
            choices.subtitle = Some(SubtitleChoice::Stream(id));
        }
        if !selecting_subtitle && let Some(SubtitleChoice::Stream(id)) = choices.subtitle
            && (id == -1 || tracks.subtitles.iter().any(|t| t.id == id))
        {
            if tracks.subtitle_id == id {
                choices.subtitle = None;
                if id == -1 { choices.subtitle_delay = None; }
            } else {
                let _ = player.set_subtitle(id);
            }
        }
        // Track changes take effect after set_* returns. Apply offsets only
        // once the selected track is observable, never to the outgoing one.
        if choices.audio.is_none()
            && tracks.audio_id >= 0
            && let Some(ms) = choices.audio_delay
            && player
                .adjust_delay(DelayTrack::Audio, DelayChange::Set(ms))
                .is_ok()
        {
            choices.audio_delay = None;
        }
        if !selecting_subtitle && choices.subtitle.is_none()
            && tracks.subtitle_id >= 0
            && let Some(ms) = choices.subtitle_delay
            && player
                .adjust_delay(DelayTrack::Subtitles, DelayChange::Set(ms))
                .is_ok()
        {
            choices.subtitle_delay = None;
        }
        // Streams may be discovered after libVLC has entered Playing. A missing
        // or removed track must not keep this probe running during the whole film.
        self.attempts >= 24
            || (!selecting_subtitle && choices.audio.is_none()
                && choices.subtitle.is_none()
                && choices.audio_delay.is_none()
                && choices.subtitle_delay.is_none())
    }
}

#[derive(Default)]
struct Presentation {
    first: Option<(i64, u64)>,
}

impl Presentation {
    const CAPTURE_MS: u64 = 2_500;

    fn reached(
        &mut self,
        target: i64,
        before: Option<i64>,
        raw: PlaybackStatus,
        sequence: u64,
        audio_only: bool,
    ) -> bool {
        let near_target = raw.time_ms.abs_diff(target) <= Self::CAPTURE_MS;
        if raw.state != PlayState::Playing || raw.time_ms < 0
            || (!near_target && before.is_some_and(|old| old > target && raw.time_ms >= old))
        {
            self.first = None;
            return false;
        }
        if let Some((start, first_frame)) = self.first {
            let advance = raw.time_ms.saturating_sub(start);
            // VLC can report its clock in 1.5 s steps. The first sample locates
            // the seek; the next proves playback even after it leaves that window.
            if (0..=2_500).contains(&advance) {
                return advance >= 160 && (audio_only || sequence != first_frame);
            }
        }
        // A new input opened at :start-time has no pre-seek pictures. Its first
        // native timestamp can arrive several seconds into the requested scene.
        let fresh_input = before.is_none() && raw.time_ms >= target && (audio_only || sequence != 0);
        self.first = (near_target || fresh_input).then_some((raw.time_ms, sequence));
        false
    }
}

struct StalledSeek {
    reads: crate::stream::PendingReads,
    since: Instant,
    point: RecoveryPoint,
}

impl StalledSeek {
    fn new(reads: crate::stream::PendingReads, time_ms: i64, paused: bool) -> Self {
        Self {
            reads,
            since: Instant::now(),
            point: RecoveryPoint {
                time_ms,
                paused,
            },
        }
    }
}

struct SeekClock {
    target: SeekTarget,
    before: Option<i64>,
    since_ready: Instant,
    landed: bool,
    presented: bool,
    reported: bool,
    presentation: Presentation,
    frame_at_seek: Option<u64>,
    paused_retry: Option<PausedSeekRetry>,
}

struct PausedSeekRetry {
    frame_at_seek: u64,
    blocked: Option<(u64, Instant)>,
}

impl SeekClock {
    fn new(target: SeekTarget, before: Option<i64>) -> Self {
        Self {
            target,
            before,
            since_ready: Instant::now(),
            landed: false,
            presented: false,
            reported: false,
            presentation: Presentation::default(),
            frame_at_seek: None,
            paused_retry: None,
        }
    }

    fn direct(at: i64, before: i64, paused_video_frame: Option<u64>) -> Self {
        let mut clock = Self::new(SeekTarget::User(at), Some(before));
        clock.frame_at_seek = paused_video_frame;
        clock.paused_retry = paused_video_frame.map(|frame_at_seek| PausedSeekRetry { frame_at_seek, blocked: None });
        clock
    }

    fn retry_blocked_preview(
        &mut self,
        native: PlaybackStatus,
        sequence: u64,
        missing_offset: Option<u64>,
        now: Instant,
    ) -> Option<RecoveryPoint> {
        let retry = self.paused_retry.as_mut()?;
        // Paused VLC can display the scene and then block reading a later range.
        // Its in-place pictures carry no PTS. Only the fresh input may confirm
        // the bookmark, after it displays its own picture and acknowledges pause.
        let paused_with_picture = !self.presented && !self.reported && native.seekable
            && native.state == PlayState::Paused && sequence > retry.frame_at_seek;
        let Some(offset) = missing_offset.filter(|_| paused_with_picture) else {
            retry.blocked = None;
            return None;
        };
        match retry.blocked {
            Some((previous, since)) if previous == offset => {
                if now.duration_since(since) < Duration::from_millis(850) {
                    return None;
                }
            }
            _ => {
                retry.blocked = Some((offset, now));
                return None;
            }
        }
        self.paused_retry = None;
        Some(RecoveryPoint { time_ms: self.target.time(), paused: true })
    }

    fn confirm_presentation(
        &mut self, status: PlaybackStatus, sequence: u64, audio_only: bool, old_read_pending: bool,
    ) -> bool {
        let (SeekTarget::User(at) | SeekTarget::Saved(at)) = self.target;
        // A one-second jump fits entirely inside the normal 2.5 s capture
        // window. While the same pre-seek read is stuck, buffered frames can
        // still advance the old clock, even after VLC briefly echoes the target.
        let raw = status.time_ms;
        if old_read_pending && let Some(before) = self.before
            && before >= 0 && raw.abs_diff(before) <= Presentation::CAPTURE_MS
        {
            let old_scene = if before > at {
                raw >= before
            } else {
                before < at && (raw <= before || raw < at.saturating_sub(100))
            };
            if old_scene {
                self.presentation = Presentation::default();
                return false;
            }
        }
        if self.presentation.reached(at, self.before, status, sequence, audio_only) {
            // A later HTTP read can still be waiting while VLC plays the requested scene.
            self.landed = true;
            self.presented = true;
            return true;
        }
        false
    }

    fn confirm_paused_picture(&mut self, native: PlaybackStatus, sequence: u64, missing_piece: bool) {
        // In-place video callbacks carry no PTS. Require a new picture and a
        // settled native timestamp at the destination. A blocked partial input
        // uses a fresh, frame-confirmed preview instead.
        if !missing_piece && self.landed && native.state == PlayState::Paused
            && native.time_ms.abs_diff(self.target.time()) <= 250
            && self.frame_at_seek.is_some_and(|frame| sequence > frame)
        {
            self.presented = true;
        }
    }

    fn settled(&mut self, native: PlaybackStatus, preview: PausedPreview) -> Option<i64> {
        let at = self.target.time();
        let presented = match preview {
            PausedPreview::Frozen(frame) => frame == at && native.state == PlayState::Paused,
            PausedPreview::None => self.presented,
            _ => false,
        };
        // A fresh input at byte zero can already be presenting sequentially
        // before its demuxer publishes a duration or supports seeking.
        let needs_seek_info = !matches!(self.target, SeekTarget::Saved(0));
        if self.reported || !presented
            || needs_seek_info && (!native.seekable || native.length_ms <= 0)
            || !matches!(native.state, PlayState::Playing | PlayState::Paused)
        {
            return None;
        }
        self.landed = true;
        self.presented = true;
        self.reported = true;
        Some(at)
    }

    fn paused_audio_cursor(&mut self, native: PlaybackStatus, blocked: bool) -> Option<i64> {
        // Paused audio has no display callback. The UI can release the cursor
        // once the seek is accepted; history still waits for audible progress.
        let at = self.target.time();
        if self.reported || blocked || !self.landed || !native.seekable || native.length_ms <= 0
            || native.state != PlayState::Paused || native.time_ms.abs_diff(at) > 250
        {
            return None;
        }
        self.reported = true;
        Some(at)
    }

    fn bookmark_ready(&self) -> bool {
        self.reported && self.presented
    }

    fn sample(&mut self, status: &mut PlaybackStatus, missing_piece: bool, now: Instant) -> i64 {
        let (SeekTarget::User(at) | SeekTarget::Saved(at)) = self.target;
        if !self.landed {
            let active = matches!(status.state, PlayState::Paused | PlayState::Playing);
            let raw = status.time_ms;
            let before = self.before.unwrap_or(0);
            let crossed = raw.abs_diff(at) < 2_000
                && ((before < at && raw >= at) || (before > at && raw <= at));
            let near = raw.abs_diff(at) <= 100;
            if missing_piece || !active {
                self.since_ready = now;
            }
            if active && raw >= 0 && (near || crossed) {
                // VLC can report the requested PTS immediately and briefly fall
                // back to the previous frame before the requested piece arrives.
                self.landed = !missing_piece
                    && now.duration_since(self.since_ready) >= Duration::from_millis(650);
            } else {
                // Some formats can only seek to nearby keyframes. Return to the
                // decoder clock once it has had time to present the available data.
                if now.duration_since(self.since_ready) < Duration::from_secs(3) {
                    status.time_ms = at;
                    return at;
                }
                self.landed = true;
            }
        }
        update_seek_clock(Some(self.target), status)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct History {
    speed: f32,
    volume: i32,
    muted: bool,
    files: Vec<(String, i64)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    finished: Vec<String>,
    #[serde(flatten)]
    other: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(skip)]
    generation: u64,
}

impl Default for History {
    fn default() -> Self {
        Self {
            speed: 1.0,
            volume: 85,
            muted: false,
            files: Vec::new(),
            finished: Vec::new(),
            other: Default::default(),
            generation: 0,
        }
    }
}

impl History {
    fn start_over_if_playing(
        &mut self,
        key: &str,
        waiting: &mut Option<Presentation>,
        status: PlaybackStatus,
        sequence: u64,
        audio_only: bool,
    ) -> bool {
        if !waiting.as_mut().is_some_and(|proof| proof.reached(0, None, status, sequence, audio_only)) {
            return false;
        }
        *waiting = None;
        self.files.retain(|(file, _)| file != key);
        true
    }
    fn read(path: &Path) -> Result<Self> {
        Ok(serde_json::from_reader(fs::File::open(path)?)?)
    }

    fn existing(path: &Path) -> Result<Option<Self>> {
        match fs::File::open(path) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn read_or_default(path: &Path) -> Result<Self> {
        Ok(Self::existing(path)?.unwrap_or_default())
    }

    fn load(path: &Path) -> (Self, bool) {
        let loaded = Self::read(path);
        let saved = loaded.is_ok();
        let mut history = loaded.unwrap_or_default();
        if !(0.5..=2.0).contains(&history.speed) {
            history.speed = 1.0;
        }
        history.volume = history.volume.clamp(0, 100);
        (history, saved)
    }

    fn position(&self, key: &str) -> Option<i64> {
        self.files
            .iter()
            .rev()
            .find(|(k, t)| k == key && *t >= 10_000)
            .map(|(_, t)| *t)
    }

    fn remember(&mut self, key: &str, time: i64, length: i64, ended: bool) {
        if length <= 0 {
            return;
        }
        if !ended && length >= 60_000 && (10_000..length - 8_000).contains(&time) {
            self.set_progress(key, Some(FileProgress::Resume(time)));
        } else {
            self.files.retain(|(k, _)| k != key);
        }
    }

    fn checkpoint(&mut self, key: &str, time: i64, length: i64, ended: bool, replayed: bool) {
        if replayed || self.progress(key) != Some(FileProgress::Finished) {
            self.remember(key, time, length, ended);
        }
    }

    fn progress(&self, key: &str) -> Option<FileProgress> {
        self.position(key).map(FileProgress::Resume).or_else(|| {
            self.finished.iter().any(|k| k == key).then_some(FileProgress::Finished)
        })
    }

    fn set_progress(&mut self, key: &str, progress: Option<FileProgress>) {
        self.files.retain(|(k, _)| k != key);
        self.finished.retain(|k| k != key);
        match progress {
            Some(FileProgress::Resume(time)) => self.files.push((key.to_owned(), time)),
            Some(FileProgress::Finished) => self.finished.push(key.to_owned()),
            None => {}
        }
        self.files.drain(..self.files.len().saturating_sub(BOOKMARK_LIMIT));
        self.finished.drain(..self.finished.len().saturating_sub(FINISHED_LIMIT));
    }
}

const BOOKMARK_LIMIT: usize = 100;
const FINISHED_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileProgress {
    Resume(i64),
    Finished,
}

// One candidate per input. An unproven seek leaves the preceding sample in
// place, including when a fresh input must open to read the requested scene.
#[derive(Default)]
struct PlaybackBookmark {
    sample: Option<(i64, i64, bool)>,
}

impl PlaybackBookmark {
    fn observe(&mut self, status: PlaybackStatus, time: i64, seek: Option<&SeekClock>, replayed: bool) {
        if matches!(status.state, PlayState::Playing | PlayState::Paused)
            && status.length_ms > 0 && time >= 0 && seek.is_none_or(SeekClock::bookmark_ready)
        {
            self.sample = Some((time, status.length_ms, replayed));
        }
    }

    fn apply(&self, history: &mut History, key: &str, ended: bool) {
        if let Some((time, length, replayed)) = self.sample {
            history.checkpoint(key, time, length, ended, replayed);
        }
    }
}

pub(super) fn file_progress(
    path: &Path,
    hash: &str,
) -> Result<std::collections::HashMap<usize, FileProgress>> {
    let history = History::read_or_default(path)?;
    let index = |key: &str| {
        let (owner, index) = key.split_once('/')?;
        if owner != hash || (index.starts_with('0') && index.len() > 1)
            || !index.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        index.parse::<usize>().ok()
    };
    let mut markers = std::collections::HashMap::new();
    for key in history.finished {
        if let Some(index) = index(&key) {
            markers.insert(index, FileProgress::Finished);
        }
    }
    for (key, time) in history.files {
        if time >= 10_000 && let Some(index) = index(&key) {
            markers.insert(index, FileProgress::Resume(time));
        }
    }
    Ok(markers)
}

static PROGRESS_REVISION: AtomicU64 = AtomicU64::new(0);

pub(super) fn progress_revision() -> u64 {
    PROGRESS_REVISION.load(Ordering::Acquire)
}

pub(crate) fn saved_positions(path: &Path) -> Result<Vec<(String, i64)>> {
    Ok(History::read(path)?.files)
}

// An automatic recovery replaces the decoder but continues the same viewing
// session. An explicit open gets a new session, even for the same file.
#[derive(Clone, Default)]
struct ProgressSession {
    forgotten: Arc<AtomicBool>,
}

#[derive(Clone, Copy)]
enum Checkpoint {
    Playing,
    Final,
}

#[derive(Default)]
struct HistoryWriter {
    active: Option<(PathBuf, String, ProgressSession)>,
    generation: u64,
    settings: (i32, bool, f32),
    // Last local checkpoint, not the current state of another writer's file.
    // None means we have yet to read or create the profile successfully.
    saved_progress: Option<Option<FileProgress>>,
}

static HISTORY_WRITER: Mutex<HistoryWriter> = Mutex::new(HistoryWriter {
    active: None,
    generation: 0,
    settings: (85, false, 1.0),
    saved_progress: None,
});

impl HistoryWriter {
    #[cfg(test)]
    fn open(&mut self, path: &Path, key: &str) -> History {
        self.open_session(path, key, ProgressSession::default())
    }

    fn open_session(&mut self, path: &Path, key: &str, session: ProgressSession) -> History {
        self.active = Some((path.to_owned(), key.to_owned(), session));
        self.generation = self.generation.wrapping_add(1);
        let (mut player, saved) = History::load(path);
        player.generation = self.generation;
        self.settings = (player.volume, player.muted, player.speed);
        self.saved_progress = saved.then(|| player.progress(key));
        player
    }

    fn forget(&mut self, path: &Path, key: &str) -> Result<()> {
        let mut history = History::read(path)?;
        if history.progress(key).is_some() {
            history.set_progress(key, None);
            crate::folders::write_background_json(path, &history)?;
            PROGRESS_REVISION.fetch_add(1, Ordering::Release);
        }
        if let Some((p, k, session)) = &self.active && p == path && k == key {
            session.forgotten.store(true, Ordering::Release);
            self.saved_progress = Some(None);
        }
        Ok(())
    }

    fn save_for_transfer(
        &mut self,
        engine: &crate::engine::Engine,
        transfer: &Arc<librqbit::ManagedTorrent>,
        path: &Path,
        key: &str,
        player: &History,
        checkpoint: Checkpoint,
    ) -> Result<bool> {
        if !engine.handle(transfer.id()).is_ok_and(|current| Arc::ptr_eq(transfer, &current)) {
            return Ok(false);
        }
        // Only EOF and teardown can spend the retry budget. Interactive
        // checkpoints run on the frame loop and must never sleep on a lock.
        #[cfg(windows)]
        if matches!(checkpoint, Checkpoint::Final) {
            return self.save_with(path, key, player, |disk| {
                crate::folders::write_checked_background_json(path, disk, |replace| {
                    engine.commit_if_current(transfer, replace)
                })
            });
        }
        #[cfg(not(windows))]
        let _ = checkpoint;
        self.save(path, key, player)
    }

    fn save(&mut self, path: &Path, key: &str, player: &History) -> Result<bool> {
        self.save_with(path, key, player, |disk| {
            crate::folders::write_json(path, disk)?;
            Ok(true)
        })
    }

    fn save_with(
        &mut self,
        path: &Path,
        key: &str,
        player: &History,
        publish: impl FnOnce(&History) -> Result<bool>,
    ) -> Result<bool> {
        let Some((p, k, session)) = &self.active else { return Ok(false) };
        if player.generation != self.generation || p != path || k != key {
            return Ok(false);
        }
        let progress = player.progress(key);
        // A failed initial read leaves a default, empty player. An unchanged
        // empty checkpoint is never an instruction to erase a real position.
        let update_progress = !session.forgotten.load(Ordering::Acquire)
            && self.saved_progress.unwrap_or_default() != progress;
        let settings = (player.volume, player.muted, player.speed);
        if self.saved_progress.is_some() && !update_progress && self.settings == settings {
            return Ok(false);
        }
        // Merge only fields changed by this player into the latest disk copy.
        let existing = History::existing(path)?;
        let create = existing.is_none();
        let mut disk = existing.unwrap_or_default();
        let changed = update_progress && disk.progress(key) != progress;
        if changed {
            disk.set_progress(key, progress);
        }
        let disk_settings = (disk.volume, disk.muted, disk.speed);
        if self.settings.0 != player.volume { disk.volume = player.volume; }
        if self.settings.1 != player.muted { disk.muted = player.muted; }
        if self.settings.2 != player.speed { disk.speed = player.speed; }
        if (changed || create || disk_settings != (disk.volume, disk.muted, disk.speed))
            && !publish(&disk)?
        {
            return Ok(false);
        }
        self.settings = settings;
        self.saved_progress = Some(progress);
        if changed {
            PROGRESS_REVISION.fetch_add(1, Ordering::Release);
        }
        Ok(changed)
    }
}

fn writer() -> std::sync::MutexGuard<'static, HistoryWriter> {
    HISTORY_WRITER.lock().unwrap_or_else(|e| e.into_inner())
}

fn try_checkpoint(lock: &Mutex<HistoryWriter>) -> Option<std::sync::MutexGuard<'_, HistoryWriter>> {
    match lock.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

pub(crate) fn forget_saved_position(path: &Path, key: &str) -> Result<()> {
    writer().forget(path, key)
}

// An old decoder can still be releasing an audio device when another file is opened.
// Queue opens before taking a blocking worker. A discarded input can leave the
// queue even if the native audio device is still shutting down.
static DECODER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
// Each integration test drives a desktop session. Take turns before starting its
// timeout: production intentionally exposes just one native decoder per process.
#[cfg(test)]
static TEST_PLAYBACK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) struct Decoder {
    pub commands: mpsc::Sender<Command>,
    start_choice: mpsc::Sender<StartingPoint>,
    final_position: Arc<Mutex<Option<(i64, i64, bool)>>>,
    events: Arc<Mutex<Vec<Event>>>,
    latest: Arc<Mutex<Option<DecodedFrame>>>,
    cancelled: CancellationToken,
    header_probe: CancellationToken,
    opening_target: Arc<OpeningTarget>,
    activity: Arc<Mutex<Option<ReadActivity>>>,
    choices: Arc<Mutex<TrackChoices>>,
    session: ProgressSession,
}

struct DecodedFrame {
    destination: Option<i64>,
    video: VideoFrame,
}

fn discard_queued_frame(sequence: &mut u64, take: impl FnOnce(u64) -> Option<VideoFrame>) -> u64 {
    if let Some(frame) = take(*sequence) {
        *sequence = frame.sequence;
    }
    *sequence
}

impl DecodedFrame {
    fn for_request(self, requested: Option<i64>) -> Option<VideoFrame> {
        // The UI can request B while the worker still has a frame from A in the mailbox.
        (requested.is_none() || requested == self.destination).then_some(self.video)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartingPoint {
    Saved,
    Beginning,
}

async fn open_source(
    engine: &crate::engine::Engine, file: &WatchFile, stop: &CancellationToken,
) -> Result<Option<(String, ReadActivity)>> {
    stop.run_until_cancelled(engine.observed_media_url(file.id, file.index, &file.hash))
        .await.transpose()
}

impl Decoder {
    #[cfg(test)]
    pub(super) fn spawn(
        file: Arc<WatchFile>, desktop: Arc<Desktop>, ctx: &egui::Context,
        target: Option<Arc<crate::player::Renderer>>, start: Option<InputStart>,
    ) -> Self {
        let source = desktop.engine.checked_handle(file.id, &file.hash)
            .map(|handle| Arc::downgrade(&handle)).unwrap_or_default();
        Self::for_transfer(file, source, desktop, ctx, target, start)
    }

    pub(super) fn for_transfer(
        file: Arc<WatchFile>,
        source: std::sync::Weak<librqbit::ManagedTorrent>,
        desktop: Arc<Desktop>,
        ctx: &egui::Context,
        target: Option<Arc<crate::player::Renderer>>,
        start: Option<InputStart>,
    ) -> Self {
        let scale = ctx.pixels_per_point();
        let monitor = ctx
            .input(|i| i.viewport().monitor_size)
            .map_or([1920, 1080], |size| {
                [
                    (scale * size.x).round() as u32,
                    (scale * size.y).round() as u32,
                ]
            });
        let (commands, inbox) = mpsc::channel();
        let (start_choice, chosen) = mpsc::channel();
        let final_position = Arc::new(Mutex::new(None));
        let final_remote = final_position.clone();
        let events = Arc::new(Mutex::new(Vec::new()));
        let out = events.clone();
        let latest = Arc::new(Mutex::new(None));
        let cancelled = CancellationToken::new();
        let header_probe = cancelled.child_token();
        let inspect_header = header_probe.clone();
        let opening_target = Arc::new(OpeningTarget::default());
        let requested_opening = opening_target.clone();
        let ui = ctx.clone();
        let shared_frame = latest.clone();
        let stop = cancelled.clone();
        let activity = Arc::new(Mutex::new(None));
        let reader = activity.clone();
        let mut session = ProgressSession::default();
        let (scene_ms, recovery, explicit_beginning) = match start.as_ref().map(|s| &s.target) {
            Some(InputTarget::Scene(at)) => (Some(*at), None, false),
            Some(InputTarget::Recovery(point, previous)) => {
                session = previous.clone();
                (None, Some(*point), false)
            }
            Some(InputTarget::Beginning { paused }) => (None, Some(RecoveryPoint { time_ms: 0, paused: *paused }), true),
            Some(InputTarget::Replay) => (None, None, true),
            None => (None, None, false),
        };
        // The library already chose this scene. Publish it before the worker
        // takes the decoder slot so a second library request can supersede it.
        if target.is_none() && let Some(at) = scene_ms {
            opening_target.choose(at);
        }
        let saved_choices = start.and_then(|s| s.choices);
        let keep_tracks = saved_choices.is_some();
        let choices = saved_choices.unwrap_or_default();
        let track_choices = choices.clone();
        let progress_session = session.clone();
        let runtime = desktop.runtime.clone();
        let run = move |_slot: tokio::sync::MutexGuard<'static, ()>| {
            if stop.is_cancelled() {
                return;
            }
            let send = |event: Event| {
                let mut events = out.lock().unwrap_or_else(|e| e.into_inner());
                // A minimized window needs only the latest state of each type.
                events.retain(|old| std::mem::discriminant(old) != std::mem::discriminant(&event));
                events.push(event);
                drop(events);
                ui.request_repaint();
            };
            let result = (|| -> Result<()> {
                let handle = desktop.engine.handle(file.id)?;
                ensure!(
                    source.ptr_eq(&Arc::downgrade(&handle)),
                    "Esta transferencia ha cambiado."
                );
                let history_path = desktop.state_dir.join("reproductor.json");
                let key = format!("{}/{}", file.hash, file.index);
                let mut history = writer().open_session(&history_path, &key, progress_session);
                let save_final = |history: &History| writer().save_for_transfer(
                    &desktop.engine, &handle, &history_path, &key, history, Checkpoint::Final,
                );
                let mut resume = if recovery.is_some() || explicit_beginning {
                    None
                } else {
                    scene_ms.or_else(|| history.position(&key))
                };
                let mut preview = recovery.filter(|p| p.paused && !file.audio_only)
                    .map_or(PausedPreview::None, |p| PausedPreview::WaitingForFrame(p.time_ms));
                let mut pause = PauseIntent {
                    requested: recovery.map(|point| point.paused),
                    last_sent: None,
                };
                // A completed file has no bookmark to protect. Even very short
                // replays must be allowed to report their own natural end.
                let mut waiting_for_beginning = (explicit_beginning && history.position(&key).is_some())
                    .then(Presentation::default);
                if let Some(at) = resume && scene_ms.is_none() {
                    send(Event::ResumeAvailable(at));
                    // Dropping the player closes this channel. No streaming, audio device
                    // or codec initialization is needed while the user is deciding.
                    match chosen.recv() {
                        Ok(StartingPoint::Saved) => {}
                        Ok(StartingPoint::Beginning) => {
                            resume = None;
                            waiting_for_beginning = Some(Presentation::default());
                        }
                        Err(_) => return Ok(()),
                    }
                    if stop.is_cancelled() {
                        return Ok(());
                    }
                }
                if target.is_none() && let Some(at) = resume {
                    requested_opening.choose(at);
                }
                let Some((url, observation)) = desktop.runtime.block_on(open_source(&desktop.engine, &file, &stop))? else {
                    return Ok(());
                };
                let complete_at_open = observation.complete_at_open();
                let partial_native_video_bytes = (!complete_at_open && !file.audio_only && !file.matroska_video())
                    .then(|| observation.file_bytes());
                ensure!(
                    Arc::ptr_eq(&handle, &desktop.engine.handle(file.id)?),
                    "Esta transferencia ha cambiado."
                );
                {
                    let mut probe = reader.lock().unwrap_or_else(|e| e.into_inner());
                    if stop.is_cancelled() {
                        return Ok(());
                    }
                    *probe = Some(observation.clone());
                }
                ui.request_repaint();
                let pending_reads = || {
                    reader
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .map(ReadActivity::pending_reads)
                };
                let first_piece = handle.prioritize_stream_start(file.index);
                let header = if target.is_none() && file.matroska_video() {
                    desktop.runtime.block_on(
                        inspect_header.run_until_cancelled(observation.opening_prefix(matroska::PREFIX_LIMIT))
                    ).flatten()
                } else {
                    None
                };
                let preview_track = header.as_ref().and_then(|(bytes, length)|
                    matroska::preview::PreviewTrack::from_prefix(bytes, *length));
                let layout = header.as_ref().and_then(|(bytes, length)|
                    matroska::inspect_header(bytes, *length));
                let mut still = still::Still::new(preview_track,
                    header.as_ref().map(|(bytes, size)| (bytes.as_slice(), *size)));
                drop(header);
                let mut still_at = recovery.filter(|p| p.paused).map(|p| p.time_ms);
                let mut sidecars = {
                    let choices = track_choices.lock().unwrap_or_else(|e| e.into_inner());
                    !choices.external.is_empty() || choices.torrent.is_some()
                };
                let partial_recovery = recovery.filter(|p| p.paused && p.time_ms > 0 && target.is_none() && partial_native_video_bytes.is_some());
                let packet_clock = if layout.as_ref().is_some_and(|mkv| mkv.packet_clock) {
                    Some(PacketClock::Matroska)
                } else if partial_recovery.is_some() {
                    // Read only bytes already verified on disk. Never block on
                    // another piece or infer a demuxer from the file name.
                    let prefix = observation.verified_window(0, 64 * 1024);
                    desktop.runtime.block_on(stop.run_until_cancelled(prefix))
                        .flatten().and_then(|bytes| avi_clock(&bytes, observation.file_bytes()))
                } else {
                    None
                };
                let mut avi_candidate = None;
                if let Some(point) = partial_recovery {
                    resume = Some(point.time_ms);
                }
                let mut saved_start = resume.filter(|_| target.is_none()).map(|at| {
                    let point = if partial_recovery.is_some() || scene_ms.is_some() {
                        super::LibraryStart::Scene(at)
                    } else {
                        super::LibraryStart::Resume(at)
                    };
                    SavedStart::new(point)
                });
                let start = recovery.filter(|p| !explicit_beginning || p.paused && file.audio_only)
                    .map(|point| (point.time_ms, point.paused && file.audio_only))
                    .or_else(|| saved_start.as_ref().map(|start| (start.time_ms(), false)));
                // The native input can ask for Cues before its first frame, or
                // later when taking over a paused preview. Decide before open,
                // including replacement inputs created by a local seek.
                if !complete_at_open && let Some(offset) = layout.and_then(|mkv| mkv.cues_offset) {
                    let local_fallback = recovery.is_some() || start.is_none_or(|(ms, _)| ms == 0);
                    observation.set_optional_index(offset, local_fallback);
                }
                // Drop the worker's lease before starting the decoder. Closing the
                // window must revoke outstanding reads before native teardown.
                if stop.is_cancelled() || observation.revoked() { return Ok(()); }
                drop(observation);
                // Keep slave files alive until libVLC has stopped and released
                // its Windows file handles, including inactive subtitle tracks.
                let mut torrent_subtitles = TorrentSubtitles::default();
                let player = NativePlayer::prepare_for_display(
                    &desktop.resources,
                    MediaInput { url: &url, complete: complete_at_open, start, packet_clock },
                    monitor,
                    target.as_deref(),
                    history.muted || pause.requested == Some(true) || saved_start.is_some(),
                )?;
                if stop.is_cancelled() {
                    return Ok(());
                }
                player.play()?;
                drop(first_piece);
                let mut discovery = None;
                let _ = player.set_volume(history.volume);
                player.set_mute(history.muted || pause.requested == Some(true) || saved_start.is_some());
                send(Event::Settings {
                    volume: history.volume,
                    muted: history.muted,
                });
                send(Event::SpeedChanged(1.0));
                let mut initial_rate = history.speed != 1.0;
                let apply_speed = |speed| -> Result<()> {
                    player.set_speed(speed)?;
                    if let Some(activity) = reader.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        activity.update_reserve_speed(speed);
                    }
                    send(Event::SpeedChanged(speed));
                    Ok(())
                };
                let mut sequence = 0;
                let mut first_picture = true;
                let mut saved = Instant::now();
                let mut last_status = None;
                let mut last_tracks = None;
                let mut published_status = None;
                let mut published_tracks: Option<Tracks> = None;
                let mut chapters = Chapters::default();
                let mut bookmark = PlaybackBookmark::default();
                let mut seek_target =
                    recovery.filter(|_| saved_start.is_none()).map(|p| SeekClock::new(SeekTarget::Saved(p.time_ms), None));
                let mut stalled_seek: Option<StalledSeek> = None;
                let mut casting = target.is_some();
                let mut restore_tracks = keep_tracks.then(|| RestoreTracks::new(
                    track_choices.lock().unwrap_or_else(|e| e.into_inner()).clone()));
                let mut languages = match Languages::open(&desktop.state_dir, &file.hash) {
                    Ok(mut saved) => {
                        if let Some(restore) = &restore_tracks {
                            // Per-input IDs and any manually attached subtitles belong
                            // to the same file being reopened. Keep their exact choices.
                            if restore.choices.audio.is_some() { saved.cancel_audio(); }
                            if restore.choices.subtitle.is_some() || restore.choices.torrent.is_some()
                                || !restore.choices.external.is_empty() { saved.cancel_subtitle(); }
                        }
                        send(Event::RememberTrackLanguages(saved.enabled()));
                        Some(saved)
                    }
                    Err(error) => {
                        send(Event::Notice(crate::i18n::tf("No se pudo cargar la preferencia: {0}", &[&error])));
                        None
                    }
                };
                let mut language_probe = LanguageProbe::default();
                let mut deferred_subtitle = None;
                let mut ended = false;
                let mut local = if recovery.is_some() || saved_start.is_some() {
                    LocalPlayback::new_timeline(sequence)
                } else {
                    LocalPlayback::default()
                };
                let mut checkpoint_pending = false;
                let mut report_checkpoint_error = false;
                let mut wait = Duration::ZERO;
                loop {
                    if stop.is_cancelled() {
                        break;
                    }
                    if torrent_subtitles.poll_file(&player, Instant::now()) {
                        last_tracks = None;
                    }
                    let deferred = if torrent_subtitles.pending_identification() { None } else { deferred_subtitle.take() };
                    match deferred.map(Ok).unwrap_or_else(|| inbox.recv_timeout(wait)) {
                        Ok(Command::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Ok(command) => {
                            if command.replaces_opening_target() {
                                requested_opening.clear();
                                if file.matroska_video() {
                                    let local_preview = !casting && matches!(command, Command::Seek { .. })
                                        && pause.paused(player.status().state);
                                    if let Some(probe) = reader.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                                        probe.allow_index_fallback(local_preview);
                                    }
                                }
                            }
                            if matches!(command, Command::Pause(false)) {
                                still.resume();
                                still_at = None;
                            } else if matches!(command, Command::Pause(true)) {
                                still.interrupt_handoff(true);
                            } else if matches!(command, Command::Seek { .. } | Command::Chapter { .. }
                                | Command::Renderer(_) | Command::OpenSubtitle(_) | Command::TorrentSubtitle(_)
                                | Command::Subtitle(_))
                            {
                                still.reset();
                                still_at = None;
                            }
                            if let Some(preferences) = &mut languages {
                                match &command {
                                    Command::Audio(_) => preferences.cancel_audio(),
                                    Command::Subtitle(_) | Command::OpenSubtitle(_) | Command::TorrentSubtitle(_) =>
                                        preferences.cancel_subtitle(),
                                    _ => (),
                                }
                            }
                            if matches!(command, Command::Subtitle(_) | Command::OpenSubtitle(_) | Command::TorrentSubtitle(_)) {
                                if let Some(r) = &mut restore_tracks {
                                    r.choices.subtitle = None;
                                    r.choices.subtitle_delay = None;
                                    r.choices.external.clear();
                                    r.choices.torrent = None;
                                }
                                deferred_subtitle = None;
                                if !matches!(command, Command::TorrentSubtitle(_)) && torrent_subtitles.pending_identification() {
                                    // Learn the ID of the previously submitted slave before
                                    // another libVLC operation can change its selection.
                                    torrent_subtitles.cancel_request();
                                    deferred_subtitle = Some(command);
                                    continue;
                                }
                            }
                            if matches!(command, Command::Seek { .. } | Command::Chapter { .. } | Command::Renderer(_))
                                || (matches!(command, Command::Pause(false)) && pause.requested == Some(true))
                            {
                                player.take_subtitle_redraw();
                                local = LocalPlayback::new_timeline(sequence);
                            }
                            let destination = command.destination();
                            let reopen_at = command.reopen_destination(chapters.title).filter(|_| !casting);
                            let index_probe = reopen_at.filter(|_| file.matroska_video())
                                .and_then(|_| reader.lock().unwrap_or_else(|e| e.into_inner()).clone());
                            if let (Some(time_ms), Some(probe)) = (reopen_at, index_probe)
                                && desktop.runtime.block_on(stop.run_until_cancelled(probe.retry_index_on_seek())) == Some(true)
                            {
                                // The demuxer keeps a partial index after a skipped lookup.
                                // A new positioned input can request the complete one.
                                send(Event::ReopenAt(RecoveryPoint { time_ms, paused: pause.paused(player.status().state) }));
                                break;
                            }
                            if saved_start.is_some() && pause.requested == Some(true)
                                && let Some(at) = reopen_at
                            {
                                // A target chosen while the first picture is still loading
                                // must not freeze a callback from the previous scene.
                                send(Event::ReopenAt(RecoveryPoint { time_ms: at, paused: true }));
                                break;
                            }
                            if let Some(at) = reopen_at {
                                let partial_native_video = partial_native_video_bytes.is_some_and(|size| {
                                    chapters.title <= 0
                                        && handle.with_file_verified_bytes(|bytes| bytes.get(file.index).is_some_and(|&have| have < size)) == Some(true)
                                });
                                if let Some(point) = preview.replacement(at, recovery.is_some(), partial_native_video, || {
                                    let native = player.status();
                                    (native.seekable, pause.paused(native.state))
                                }) {
                                    send(Event::ReopenAt(point));
                                    break;
                                }
                            }
                            if matches!(command, Command::Pause(_) | Command::Seek { .. } | Command::Chapter { .. } | Command::Renderer(_))
                                && let Some(probe) = reader.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                            {
                                probe.release_reserve();
                            }
                            if let Some((at, offset)) = reopen_at.zip(command.stalled_origin())
                                && reader.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                                    .is_some_and(|probe| probe.still_downloading_at(offset))
                            {
                                // The old HTTP read can still be stuck after a chapter or
                                // time change. Open the requested scene on a fresh input.
                                send(Event::ReopenAt(RecoveryPoint { time_ms: at, paused: pause.paused(player.status().state) }));
                                break;
                            }
                            let mut direct_seek = |at: Option<i64>, before: PlaybackStatus| {
                                // A callback may have published after the last UI poll. It
                                // belongs to the old scene even if VLC immediately reports
                                // the requested time when the seek command returns.
                                let frame = (!casting && !file.audio_only).then(|| {
                                    discard_queued_frame(&mut sequence, |last| player.frame(last))
                                });
                                at.map(|at| {
                                    let mut clock = SeekClock::direct(at, before.time_ms, frame);
                                    if reopen_at.is_none() || chapters.title > 0 || !pause.paused(before.state) {
                                        clock.paused_retry = None;
                                    }
                                    clock
                                })
                            };
                            let result = match command {
                                Command::FindRenderers(search) => {
                                    discovery = None;
                                    if search {
                                        match player.discover_renderers() {
                                            Ok(found) => discovery = Some((found, Instant::now())),
                                            Err(error) => {
                                                send(Event::Renderers(Err(error.to_string())))
                                            }
                                        }
                                    }
                                    Ok(())
                                }
                                Command::Renderer(target) => {
                                    player.set_renderer(target.as_deref()).map(|()| {
                                        casting = target.is_some();
                                        if let Some(clock) = &mut seek_target {
                                            clock.paused_retry = None;
                                        }
                                        if casting && saved_start.take().is_some() {
                                            player.set_mute(history.muted || pause.requested == Some(true));
                                        }
                                        preview = PausedPreview::None;
                                        send(Event::Renderer(target));
                                    })
                                }
                                Command::Pause(paused) => {
                                    pause.requested = Some(paused);
                                    if !paused && let Some(clock) = &mut seek_target {
                                        clock.paused_retry = None;
                                    }
                                    pause.last_sent = Some(Instant::now());
                                    player.set_mute(history.muted || paused || saved_start.is_some());
                                    if preview.request_pause(paused) && (!paused || saved_start.is_none()) {
                                        player.set_paused(paused);
                                    }
                                    if let Some(pending) = stalled_seek.as_mut() {
                                        pending.point.paused = paused;
                                    }
                                    Ok(())
                                }
                                Command::Seek { at, .. } => {
                                    resume = None;
                                    if saved_start.take().is_some() {
                                        player.set_mute(history.muted || pause.requested == Some(true));
                                    }
                                    let before = player.status();
                                    let old = pending_reads();
                                    let clock = direct_seek(Some(at), before);
                                    player.seek(at).map(|()| {
                                        if !casting && pause.paused(before.state) {
                                            still_at = Some(at);
                                        }
                                        stalled_seek = old
                                            .map(|reads| StalledSeek::new(reads, at, pause.paused(before.state)));
                                        seek_target = clock;
                                    })
                                }
                                Command::Chapter { title, index, start_ms, .. } => {
                                    resume = None;
                                    if saved_start.take().is_some() {
                                        player.set_mute(history.muted || pause.requested == Some(true));
                                    }
                                    let old = pending_reads();
                                    let before = player.status();
                                    let clock = direct_seek(start_ms, before);
                                    player.select_chapter(title, index).map(|()| {
                                        let at = start_ms;
                                        // Chapters with no published timestamp are navigated by VLC.
                                        // Their confirmation must never seek back to the old chapter.
                                        if at.is_none() && preview != PausedPreview::None {
                                            preview = PausedPreview::None;
                                            player.set_paused(pause.paused(before.state));
                                        }
                                        stalled_seek = old.zip(reopen_at).map(|(reads, time_ms)| {
                                            StalledSeek::new(reads, time_ms, pause.paused(before.state))
                                        });
                                        seek_target = clock;
                                    })
                                }
                                Command::Delay(track, change) => {
                                    player.adjust_delay(track, change).map(|()| {
                                        let mut c =
                                            track_choices.lock().unwrap_or_else(|e| e.into_inner());
                                        let tracks = player.tracks();
                                        match track {
                                            DelayTrack::Audio => {
                                                c.audio_delay = Some(tracks.audio_delay_ms);
                                                if let Some(r) = &mut restore_tracks {
                                                    r.choices.audio_delay = None;
                                                }
                                            }
                                            DelayTrack::Subtitles => {
                                                c.subtitle_delay = Some(tracks.subtitle_delay_ms);
                                                if let Some(r) = &mut restore_tracks {
                                                    r.choices.subtitle_delay = None;
                                                }
                                            }
                                        }
                                    })
                                }
                                Command::Volume(value) => player.set_volume(value).map(|_| {
                                    history.volume = value;
                                    checkpoint_pending = true;
                                }),
                                Command::Mute(mute) => {
                                    player.set_mute(
                                        mute || pause.requested == Some(true) || saved_start.is_some(),
                                    );
                                    history.muted = mute;
                                    checkpoint_pending = true;
                                    Ok(())
                                }
                                Command::Speed(value) => apply_speed(value).map(|_| {
                                    still.interrupt_handoff(false);
                                    history.speed = value;
                                    initial_rate = false;
                                    checkpoint_pending = true;
                                }),
                                Command::RememberTrackLanguages(enabled) => {
                                    if !casting && let Some(settings) = &mut languages {
                                        let result = settings.set_enabled(enabled, &player.tracks());
                                        send(Event::RememberTrackLanguages(settings.enabled()));
                                        result.map_err(|e| anyhow::anyhow!(crate::i18n::tf("No se pudo guardar la preferencia: {0}", &[&e])))
                                    } else { Ok(()) }
                                }
                                Command::Audio(id) => player.set_audio(id).and_then(|()| {
                                    track_choices
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .audio = Some(id);
                                    if let Some(r) = &mut restore_tracks {
                                        r.choices.audio = None;
                                    }
                                    if !casting && let Some(settings) = languages.as_mut().filter(|s| s.enabled()) {
                                        settings.remember_audio(&player.tracks(), id)?;
                                    }
                                    Ok(())
                                }),
                                Command::Subtitle(id) => player.set_subtitle(id).and_then(|()| {
                                    torrent_subtitles.cancel_request();
                                    let torrent = torrent_subtitles.for_track(id);
                                    let mut c = track_choices.lock().unwrap_or_else(|e| e.into_inner());
                                    c.subtitle = torrent.is_none().then(|| torrent_subtitles.choice(id));
                                    c.torrent = torrent.clone();
                                    send(torrent.map_or(Event::OtherSubtitleSelected, |s| Event::TorrentSubtitleAdded(s.index)));
                                    drop(c);
                                    if !casting && let Some(settings) = languages.as_mut().filter(|s| s.enabled()) {
                                        settings.remember_subtitle(&player.tracks(), id)?;
                                    }
                                    Ok(())
                                }),
                                Command::OpenSubtitle(path) => {
                                    torrent_subtitles.open_file(&player, &path, true).map(|()| {
                                        sidecars = true;
                                        torrent_subtitles.cancel_request();
                                        let mut c =
                                            track_choices.lock().unwrap_or_else(|e| e.into_inner());
                                        if !c.external.contains(&path) {
                                            c.external.push(path.clone());
                                        }
                                        c.subtitle = Some(SubtitleChoice::File(path));
                                        c.torrent = None;
                                        send(Event::OtherSubtitleSelected);
                                    })
                                }
                                Command::TorrentSubtitle(index) => {
                                    sidecars = true;
                                    if let Some(activity) = reader.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                                        torrent_subtitles.request(index, &desktop, &handle, activity);
                                    } else {
                                        send(Event::TorrentSubtitleFailed(index, "La reproducción ha cambiado.".into()));
                                    }
                                    Ok(())
                                }
                                Command::Close => unreachable!(),
                            };
                            if let Err(e) = result {
                                if let Some(at) = destination {
                                    send(Event::SeekRejected(at, e.to_string()));
                                } else {
                                    send(Event::Notice(e.to_string()));
                                }
                            }
                            last_status = None;
                            last_tracks = None;
                        }
                    }
                    let now = Instant::now();
                    let mut confirmed_seek = false;
                    let mut started_over = false;
                    if let Some(items) = discovery.as_ref().and_then(|(d, _)| d.changes()) {
                        send(Event::Renderers(Ok(items)));
                    }
                    if discovery
                        .as_ref()
                        .is_some_and(|(_, since)| since.elapsed() >= super::cast::SEARCH_TIME)
                    {
                        discovery = None;
                    }
                    let mut native_frame = None;
                    if saved_start.is_none() && let Some(frame) = player.frame(sequence) {
                        sequence = frame.sequence;
                        // A successful SPU edit may repaint the paused image once after
                        // acknowledgement. Consume its request on the next eligible picture.
                        if still_at.is_some() { still.remember_preroll(&frame); }
                        if matches!(preview, PausedPreview::Aligning { .. }) {
                            native_frame = Some(frame);
                        } else {
                            let redraw = !matches!(preview, PausedPreview::WaitingForPause(_)) && player.take_subtitle_redraw();
                            let action = preview.frame_arrived(redraw);
                            if action == FrameAction::PublishAndPause {
                                player.set_paused(true);
                            }
                            if action == FrameAction::PublishAndPause && matches!(packet_clock, Some(PacketClock::Avi { .. })) {
                                avi_candidate = Some(frame);
                            } else if action != FrameAction::KeepStill {
                                native_frame = Some(frame);
                            }
                        }
                    }
                    native_frame = preview.aligned_frame(now, &mut avi_candidate, native_frame, || player.status());
                    if still.resuming() && matches!(player.status().state, PlayState::Ended | PlayState::Stopped | PlayState::Error) {
                        // The last callback may still belong to decoder preroll.
                        still.ended();
                    }
                    if let Some(frame) = still.present(native_frame, now) {
                        let destination = seek_target.as_ref().map(|clock| clock.target.time());
                        *shared_frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(DecodedFrame {
                            destination, video: frame,
                        });
                        if first_picture && !casting && !file.audio_only {
                            first_picture = false;
                            send(Event::FirstPicture(Instant::now()));
                        }
                        ui.request_repaint();
                    }
                    if last_status
                        .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(120))
                    {
                        let native = player.status();
                        // The normal player owns the timeline, audio, subtitles and resume.
                        // Replace only a paused local picture, once its pieces can be read.
                        if pause.paused(native.state) && !casting && !sidecars
                            && let Some(at) = still_at
                        {
                            let probe = reader.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(source) = probe.as_ref().filter(|s| !s.revoked()) {
                                still.request(at, source, &stop, &desktop.runtime, &desktop.resources, monitor);
                                if let Some((at, frame)) = still.take() {
                                    *shared_frame.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(DecodedFrame { destination: Some(at), video: frame });
                                    ui.request_repaint();
                                }
                            } else {
                                still.reset();
                                still_at = None;
                            }
                        }
                        let mut s = native;
                        ended = native.state == PlayState::Ended && reader.lock().unwrap_or_else(|e| e.into_inner())
                            .as_ref().is_some_and(ReadActivity::permits_eof);
                        if let Some(opening) = &mut saved_start {
                            let at = opening.time_ms();
                            let blocked = if native.state == PlayState::Ended {
                                !ended
                            } else {
                                reader.lock().unwrap_or_else(|e| e.into_inner())
                                    .as_ref().is_none_or(|r| !r.permits_eof())
                            };
                            let action = opening.observe(native, now, blocked);
                            // This recovery already owns a fresh stream at the requested time.
                            // Waiting on it must not reopen the same input in a timer loop.
                            let old = if action == StartAction::Seek && partial_recovery.is_none() { pending_reads() } else { None };
                            match action {
                                StartAction::Wait => s.time_ms = at,
                                StartAction::Ready => {
                                    let paused = pause.requested == Some(true);
                                    let discard_preroll = opening.discard_preroll(paused, partial_recovery.is_some());
                                    saved_start = None;
                                    resume = None;
                                    seek_target = Some(SeekClock::new(SeekTarget::Saved(at), None));
                                    // An incomplete input may decode the opening frames before
                                    // locating the requested range. Keep the previous picture on
                                    // screen until a new callback follows the destination clock.
                                    if discard_preroll && native.state == PlayState::Playing {
                                        discard_queued_frame(&mut sequence, |last| player.frame(last));
                                    }
                                    preview = PausedPreview::saved_start_ready(at, file.audio_only, paused);
                                    if paused && file.audio_only {
                                        player.set_paused(true);
                                    }
                                    player.set_mute(history.muted || pause.requested == Some(true));
                                }
                                StartAction::Seek if player.seek(at).is_ok() => {
                                    stalled_seek = old.map(|reads| StalledSeek::new(reads, at, pause.paused(s.state)));
                                    s.time_ms = at;
                                }
                                StartAction::Seek | StartAction::Beginning => {
                                    ensure!(scene_ms.is_none(), "No se pudo abrir la escena en el tiempo guardado.");
                                    if partial_recovery.is_some() {
                                        send(Event::ReopenAfterRejectedSeek(at));
                                    } else {
                                        send(Event::ReopenAt(RecoveryPoint { time_ms: 0, paused: pause.paused(s.state) }));
                                    }
                                    break;
                                }
                            }
                        }
                        if pause.should_retry(s.state, now, saved_start.is_some() || matches!(preview, PausedPreview::WaitingForFrame(_))) {
                            player.set_paused(pause.requested == Some(true));
                        }
                        if let Some(at) = preview.acknowledged(s.state) {
                            if avi_candidate.is_some() {
                                discard_queued_frame(&mut sequence, |last| player.frame(last));
                                let deadline = if s.seekable && player.seek(at).is_ok() {
                                    now + Duration::from_millis(850)
                                } else {
                                    now
                                };
                                preview = PausedPreview::Aligning { at, deadline };
                            } else if s.seekable && s.time_ms.abs_diff(at) > 250 {
                                // The clock may advance between the display callback
                                // and VLC acknowledging pause. Align the paused cursor.
                                if player.seek(at).is_ok() {
                                    seek_target =
                                        Some(SeekClock::new(SeekTarget::User(at), Some(s.time_ms)));
                                }
                            }
                            player.set_mute(history.muted || pause.requested == Some(true));
                        }
                        let was_confirmed = seek_target.as_ref().is_some_and(SeekClock::bookmark_ready);
                        let old_read_pending = !casting
                            && stalled_seek.as_ref().is_some_and(|pending| pending.reads.still_waiting());
                        let presented = seek_target.as_mut().is_some_and(|clock| {
                            (!clock.bookmark_ready() || stalled_seek.is_some())
                                && clock.confirm_presentation(s, sequence, file.audio_only, old_read_pending)
                        });
                        if presented { requested_opening.clear(); }
                        if let Some(pending) = &stalled_seek {
                            if !old_read_pending || presented {
                                stalled_seek = None;
                            } else if now.duration_since(pending.since)
                                >= Duration::from_millis(850)
                            {
                                // libVLC's HTTP input automatically reopens a short read at the
                                // *old* offset. A fresh input with the desired start time lets its
                                // demuxer seek using the container's index instead.
                                send(Event::ReopenAt(pending.point));
                                break;
                            }
                        }
                        if matches!(s.state, PlayState::Playing | PlayState::Paused)
                            && let Some(restore) = &mut restore_tracks
                            && now >= restore.next
                        {
                            // The offset itself needs the restored subtitle to be
                            // active. Submit it before polling for active tracks.
                            if !casting && let Some(snapshot) = restore.choices.torrent.take() {
                                torrent_subtitles.restore(snapshot);
                            }
                            if restore.apply(&player, now, &mut torrent_subtitles, &send) {
                                restore_tracks = None;
                            }
                            last_tracks = None;
                        }
                        let history_time = if let Some(clock) = seek_target.as_mut() {
                            let (waiting, blocked) = if clock.bookmark_ready() { (None, false) } else {
                                let probe = reader.lock().unwrap_or_else(|e| e.into_inner());
                                (probe.as_ref().and_then(ReadActivity::waiting),
                                 probe.as_ref().is_none_or(|r| !r.permits_eof()))
                            };
                            let time = clock.sample(&mut s, if casting { waiting.is_some() } else { blocked }, now);
                            let missing_offset = waiting.filter(|w| w.state == crate::stream::TransferState::Downloading)
                                .map(|w| w.offset);
                            if casting {
                                // A renderer owns its pictures and supplies only a transport clock.
                                clock.presented |= clock.landed;
                            } else {
                                clock.confirm_paused_picture(native, sequence, blocked);
                            }
                            if let Some(at) = clock.settled(native, preview)
                                .or_else(|| file.audio_only.then(|| clock.paused_audio_cursor(native, blocked)).flatten()) {
                                requested_opening.clear();
                                send(Event::SeekSettled(at));
                            } else if let Some(point) = clock.retry_blocked_preview(native, sequence, missing_offset, now) {
                                send(Event::ReopenAt(point));
                                break;
                            }
                            confirmed_seek = !casting && !was_confirmed && clock.bookmark_ready();
                            time
                        } else {
                            s.time_ms
                        };
                        let ready = !casting && !stop.is_cancelled()
                            && resume.is_none() && waiting_for_beginning.is_none()
                            && pause.requested != Some(true) && preview == PausedPreview::None
                            && stalled_seek.is_none() && seek_target.as_ref().is_none_or(SeekClock::bookmark_ready)
                            && (native.state != PlayState::Ended || ended);
                        if local.observe(native, ready, sequence) {
                            bookmark = PlaybackBookmark::default();
                            if history.progress(&key) != Some(FileProgress::Finished) {
                                history.set_progress(&key, Some(FileProgress::Finished));
                                if let Err(error) = save_final(&history) {
                                    send(Event::Notice(crate::i18n::tf(
                                        "No se pudo guardar la preferencia: {0}", &[&error],
                                    )));
                                }
                            }
                            send(Event::LocalFileEnded);
                        }
                        let running = matches!(
                            s.state,
                            PlayState::Playing | PlayState::Buffering | PlayState::Opening
                        );
                        wait = Duration::from_millis(if running { 12 } else { 120 });
                        if matches!(s.state, PlayState::Playing | PlayState::Paused) {
                            started_over = pause.requested != Some(true)
                                && seek_target.as_ref().is_none_or(SeekClock::bookmark_ready)
                                && history.start_over_if_playing(&key, &mut waiting_for_beginning, native, sequence, file.audio_only || casting);
                            if resume.is_none() && waiting_for_beginning.is_none() {
                                let time = if casting { history_time } else { preview.time().unwrap_or(s.time_ms) };
                                let seek = if casting { None } else { seek_target.as_ref() };
                                bookmark.observe(native, time, seek, local.advanced);
                            }
                            if initial_rate {
                                if let Err(e) = apply_speed(history.speed) {
                                    send(Event::Notice(e.to_string()));
                                }
                                initial_rate = false;
                            }
                            if saved_start.is_none() && s.seekable
                                && s.length_ms > 0
                                && let Some(at) = resume.take()
                                && (10_000..s.length_ms - 8_000).contains(&at)
                            {
                                let at = at.clamp(0, s.length_ms - 1);
                                let old = pending_reads();
                                if let Err(e) = player.seek(at) {
                                    send(Event::Notice(e.to_string()));
                                } else {
                                    local = LocalPlayback::new_timeline(sequence);
                                    stalled_seek =
                                        old.map(|reads| StalledSeek::new(reads, at, pause.paused(s.state)));
                                    seek_target =
                                        Some(SeekClock::new(SeekTarget::Saved(at), Some(s.time_ms)));
                                    s.time_ms = at;
                                }
                            }
                        }
                        if let Some(at) = preview.time()
                            && !matches!(s.state, PlayState::Error | PlayState::Ended)
                        {
                            s.state = PlayState::Paused;
                            s.time_ms = at;
                        }
                        let values = (s.state, s.time_ms, s.length_ms, s.seekable);
                        if published_status != Some(values) {
                            send(Event::Status(s));
                            published_status = Some(values);
                        }
                        last_status = Some(now);
                    }
                    if torrent_subtitles.working() {
                        let revoked = casting || stop.is_cancelled() || reader.lock().unwrap_or_else(|e| e.into_inner())
                            .as_ref().is_none_or(ReadActivity::revoked);
                        if let Some((index, result)) = torrent_subtitles.poll(&player, revoked) {
                            match result {
                                Ok(snapshot) => {
                                    let mut c = track_choices.lock().unwrap_or_else(|e| e.into_inner());
                                    c.torrent = Some(snapshot);
                                    c.subtitle = None;
                                    send(Event::TorrentSubtitleAdded(index));
                                    last_tracks = None;
                                }
                                Err(error) => send(Event::TorrentSubtitleFailed(index, format!("{error:#}"))),
                            }
                        }
                    }
                    // Tracks can arrive after the first frame of a streaming input.
                    // A stalled input can publish its catalogue well after startup.
                    // Each new catalogue gets time for the decoder to accept a selection.
                    let selecting_language = !casting
                        && matches!(published_status, Some((PlayState::Playing | PlayState::Paused, ..)))
                        && languages.as_ref().is_some_and(Languages::pending);
                    let probing_language = selecting_language && language_probe.active(now);
                    let track_interval = if probing_language {
                        Duration::from_millis(250)
                    } else {
                        Duration::from_secs(2)
                    };
                    if last_tracks.is_none_or(|t| now.duration_since(t) >= track_interval) {
                        let tracks = player.tracks();
                        let catalogue_changed = selecting_language && published_tracks.as_ref().is_none_or(|previous|
                            previous.audio != tracks.audio || previous.subtitles != tracks.subtitles);
                        if language_probe.observe(now, selecting_language, catalogue_changed)
                            && let Some(settings) = &mut languages
                        {
                            if let Some(id) = settings.audio(&tracks) {
                                if tracks.audio_id == id {
                                    settings.cancel_audio();
                                }
                                if tracks.audio_id == id || player.set_audio(id).is_ok() {
                                    track_choices.lock().unwrap_or_else(|e| e.into_inner()).audio = Some(id);
                                }
                            }
                            if let Some(id) = settings.subtitle(&tracks) {
                                if tracks.subtitle_id == id {
                                    settings.cancel_subtitle();
                                }
                                if tracks.subtitle_id == id || player.set_subtitle(id).is_ok() {
                                    track_choices.lock().unwrap_or_else(|e| e.into_inner()).subtitle =
                                        Some(torrent_subtitles.choice(id));
                                }
                            }
                        }
                        if published_tracks.as_ref() != Some(&tracks) {
                            published_tracks = Some(tracks.clone());
                            send(Event::Tracks(tracks));
                        }
                        if player.refresh_chapters(&mut chapters) {
                            send(Event::Chapters(chapters.clone()));
                        }
                        last_tracks = Some(now);
                    }
                    // A background Forget may be waiting on a Windows reader.
                    // Keep decoding and fold edits into the next free checkpoint.
                    checkpoint_pending |= confirmed_seek || started_over
                        || (bookmark.sample.is_some() && saved.elapsed() >= Duration::from_secs(8));
                    report_checkpoint_error |= started_over;
                    if checkpoint_pending && let Some(mut guard) = try_checkpoint(&HISTORY_WRITER) {
                        if resume.is_none() && waiting_for_beginning.is_none() {
                            bookmark.apply(&mut history, &key, casting && ended);
                        }
                        let result = guard.save_for_transfer(
                            &desktop.engine, &handle, &history_path, &key, &history, Checkpoint::Playing,
                        );
                        drop(guard);
                        if let Err(error) = result && report_checkpoint_error {
                            send(Event::Notice(crate::i18n::tf("No se pudo guardar la preferencia: {0}", &[&error])));
                        }
                        checkpoint_pending = false;
                        report_checkpoint_error = false;
                        saved = now;
                    }
                }
                if let Some((at, length, ended)) = final_remote
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    // AirPlay can infer its own end from a disappearing receiver.
                    // Keep its existing resume behavior without declaring a local EOF.
                    history.checkpoint(&key, at, length, ended, false);
                } else if resume.is_none() && waiting_for_beginning.is_none() {
                    bookmark.apply(&mut history, &key, casting && ended);
                }
                let _ = save_final(&history);
                Ok(())
            })();
            requested_opening.clear();
            if let Err(e) = result && !stop.is_cancelled() {
                send(Event::Failed(format!("{e:#}")));
            }
        };
        let pending = cancelled.clone();
        runtime.spawn(async move {
            let Some(slot) = pending.run_until_cancelled(DECODER.lock()).await else { return };
            let mut worker = tokio::task::spawn_blocking(move || run(slot));
            if pending.run_until_cancelled(&mut worker).await.is_none() {
                // If the blocking pool hasn't started it, discard the queued work.
                // A running decoder releases the slot after its native teardown.
                worker.abort();
            }
        });
        Self {
            commands,
            start_choice,
            final_position,
            events,
            latest,
            cancelled,
            header_probe,
            opening_target,
            activity,
            choices,
            session,
        }
    }

    pub fn start(&self, point: StartingPoint) {
        let _ = self.start_choice.send(point);
    }

    pub fn send(&self, command: Command) -> Result<(), mpsc::SendError<Command>> {
        if command.replaces_opening_target() { self.opening_target.clear(); }
        // A local header may still be waiting for the torrent's very first
        // piece. Start renderer discovery as soon as the user asks for it.
        if matches!(command, Command::FindRenderers(true) | Command::Renderer(Some(_))) {
            self.header_probe.cancel();
        }
        self.commands.send(command)
    }

    pub fn finish_at(&self, status: PlaybackStatus, ended: bool) {
        *self
            .final_position
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((status.time_ms, status.length_ms, ended));
    }

    pub fn next_frame(&self, requested: Option<i64>) -> Option<VideoFrame> {
        self.latest.lock().ok()?.take()?.for_request(requested)
    }

    pub fn events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn read_activity(&self) -> Option<ReadActivity> {
        self.activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn restore(&self, point: RecoveryPoint) -> InputStart {
        InputStart {
            target: InputTarget::Recovery(point, self.session.clone()),
            choices: Some(self.choices.clone()),
        }
    }

    pub fn opening_target(&self) -> Option<i64> {
        self.opening_target.pending()
    }

    pub fn restart_at_beginning(&self, paused: bool) -> InputStart {
        InputStart { target: InputTarget::Beginning { paused }, choices: Some(self.choices.clone()) }
    }

    pub fn replay(&self) -> InputStart {
        InputStart { target: InputTarget::Replay, choices: Some(self.choices.clone()) }
    }

    pub fn reopen_scene(&self, at: i64) -> InputStart {
        InputStart { target: InputTarget::Scene(at), choices: Some(self.choices.clone()) }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.cancelled.cancel();
        self.activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let _ = self.commands.send(Command::Close);
    }
}

#[cfg(test)]
#[path = "decoder/packaged_test.rs"]
mod packaged_test;

#[cfg(test)]
mod matroska_packaged_test;

#[cfg(test)]
#[path = "decoder/bookmark_tests.rs"]
mod bookmark_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_avi_clock_requires_a_bounded_indexed_video_header() {
        let mut header = [0u8; AVI_PREFIX];
        header[..4].copy_from_slice(b"RIFF");
        header[8..16].copy_from_slice(b"AVI LIST");
        header[20..28].copy_from_slice(b"hdrlavih");
        for (offset, value) in [(4, 1016u32), (16, 128), (28, 56), (44, 16),
                                (56, 1), (64, 320), (68, 240)] {
            header[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert!(indexed_avi(&header, 1024));
        assert!(!indexed_avi(&header, 1023));
        for end in 0..AVI_PREFIX {
            assert!(!indexed_avi(&header[..end], 1024));
        }
        for offset in [0, 8, 12, 16, 20, 24, 28, 44, 56, 68] {
            let mut invalid = header;
            invalid[offset] = 0;
            assert!(!indexed_avi(&invalid, 1024));
        }
        header[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!indexed_avi(&header, 1024));
    }

    #[test]
    fn only_bottom_up_bitmaps_need_the_avi_transform() {
        fn chunk(kind: &[u8], payload: &[u8]) -> Vec<u8> {
            let mut out = [kind, &(payload.len() as u32).to_le_bytes(), payload].concat();
            if payload.len() % 2 != 0 { out.push(0); }
            out
        }
        fn stream(height: i32, compression: [u8; 4]) -> Vec<u8> {
            let mut info = [0; 56];
            info[..4].copy_from_slice(b"vids");
            let mut format = [0; 40];
            format[..4].copy_from_slice(&40u32.to_le_bytes());
            format[8..12].copy_from_slice(&height.to_le_bytes());
            format[16..20].copy_from_slice(&compression);
            let mut fields = b"strl".to_vec();
            fields.extend(chunk(b"strh", &info));
            fields.extend(chunk(b"strf", &format));
            chunk(b"LIST", &fields)
        }
        fn movie(tracks: &[Vec<u8>]) -> Vec<u8> {
            let mut main = [0; 56];
            main[12] = 0x10;
            main[24] = tracks.len() as u8;
            main[32] = 120;
            main[36] = 90;
            let mut list = b"hdrl".to_vec();
            list.extend(chunk(b"avih", &main));
            list.extend(chunk(b"JUNK", b"odd"));
            for track in tracks { list.extend(track); }
            let mut riff = b"AVI ".to_vec();
            riff.extend(chunk(b"LIST", &list));
            riff.extend(chunk(b"LIST", b"movi"));
            chunk(b"RIFF", &riff)
        }
        let bottom = movie(&[stream(90, [0; 4])]);
        let top = movie(&[stream(-90, [0; 4])]);
        let coded = movie(&[stream(90, *b"XVID")]);
        let mixed = movie(&[stream(90, [0; 4]), stream(90, *b"XVID")]);
        assert!(matches!(avi_clock(&bottom, 1024), Some(PacketClock::Avi { bottom_up: true })));
        for bytes in [top, coded] {
            assert!(matches!(avi_clock(&bytes, 1024), Some(PacketClock::Avi { bottom_up: false })));
        }
        assert!(avi_clock(&mixed, 1024).is_none());
        assert!(avi_clock(&bottom[..bottom.len() - 13], 1024).is_none());
        let mut broken = bottom;
        broken[AVI_PREFIX + 4..AVI_PREFIX + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(avi_clock(&broken, 1024).is_none());
    }

    fn avi_picture(sequence: u64) -> VideoFrame {
        VideoFrame { sequence, width: 1, height: 1, rgba: vec![0; 4], media_pts_us: None }
    }

    #[test]
    fn paused_alignment_only_publishes_a_fresh_picture_at_the_requested_clock() {
        let at = 12_345;
        let now = Instant::now();
        let mut preview = PausedPreview::Aligning { at, deadline: now + Duration::from_secs(1) };
        let mut candidate = Some(avi_picture(1));
        let mut clock = SeekClock::new(SeekTarget::Saved(at), None);
        let native = PlaybackStatus { state: PlayState::Paused, time_ms: at, length_ms: 90_000, seekable: true };
        assert!(clock.settled(native, preview).is_none());
        for stale in [PlaybackStatus { time_ms: at + 125, ..native },
                      PlaybackStatus { state: PlayState::Playing, ..native }] {
            assert!(preview.aligned_frame(now, &mut candidate, Some(avi_picture(2)), || stale).is_none());
        }
        let frame = preview.aligned_frame(now, &mut candidate, Some(avi_picture(3)), || native).unwrap();
        assert_eq!(frame.sequence, 3);
        assert!(candidate.is_none());
        assert_eq!(clock.settled(native, preview), Some(at));
        assert_eq!(preview.frame_arrived(false), FrameAction::KeepStill);
        assert_eq!(preview.frame_arrived(true), FrameAction::Publish);
    }

    #[test]
    fn paused_alignment_falls_back_once_and_releases_the_candidate_on_resume() {
        let deadline = Instant::now();
        for resume in [true, false] {
            let mut preview = PausedPreview::Aligning { at: 5_000, deadline };
            let mut candidate = Some(avi_picture(7));
            if resume { assert!(preview.request_pause(false)); }
            let frame = preview.aligned_frame(deadline, &mut candidate, None, || unreachable!());
            assert_eq!(frame.map(|f| f.sequence), (!resume).then_some(7));
            assert!(candidate.is_none());
            assert!(preview.aligned_frame(deadline, &mut candidate, None, || unreachable!()).is_none());
        }
    }

    #[test]
    fn late_track_metadata_reopens_a_bounded_selection_window() {
        let start = Instant::now();
        let mut probe = LanguageProbe::default();
        assert!(probe.observe(start, true, false));
        let late = start + Duration::from_secs(30);
        assert!(!probe.observe(late, true, false));
        assert!(probe.observe(late, true, true));
        assert!(probe.observe(late + Duration::from_secs(1), true, false));
        let stalled = late + Duration::from_secs(10);
        assert!(!probe.observe(stalled, true, false));
        // The UI may already have published new tracks while playback was buffering.
        assert!(!probe.observe(stalled, false, true));
        assert!(probe.observe(stalled + Duration::from_secs(8), true, false));
    }

    #[test]
    fn a_pause_before_the_saved_picture_freezes_it_in_either_clock_order() {
        let at = 48_000;
        for paused_before_ready in [true, false] {
            let mut preview = PausedPreview::saved_start_ready(at, false, paused_before_ready);
            if !paused_before_ready {
                assert!(preview.time().is_none());
                assert!(!preview.request_pause(true), "clock ready, picture still missing");
            }
            assert_eq!(preview.time(), Some(at));
            assert!(preview.request_pause(false));
            assert!(preview.time().is_none());
            assert!(!preview.request_pause(true));
            assert_eq!(preview.frame_arrived(false), FrameAction::PublishAndPause);
            assert_eq!(preview.frame_arrived(false), FrameAction::KeepStill);
            assert_eq!(preview.frame_arrived(true), FrameAction::KeepStill, "wait for the native pause acknowledgement");
            assert_eq!(preview.acknowledged(PlayState::Paused), Some(at));
            assert_eq!(preview.frame_arrived(false), FrameAction::KeepStill);
            assert_eq!(preview.frame_arrived(true), FrameAction::Publish, "subtitle redraw on the paused picture");
            assert_eq!(preview.frame_arrived(false), FrameAction::KeepStill, "later callbacks must not replace the still");
            assert_eq!(preview.time(), Some(at));
            assert!(preview.request_pause(false));
            assert_eq!(preview.frame_arrived(false), FrameAction::Publish);
        }
    }

    #[test]
    fn a_delivered_saved_picture_or_audio_only_bookmark_pauses_immediately() {
        let at = 48_000;
        let mut video = PausedPreview::saved_start_ready(at, false, false);
        assert_eq!(video.frame_arrived(false), FrameAction::Publish);
        assert!(video.request_pause(true));
        assert_eq!(video.acknowledged(PlayState::Paused), None);

        for paused in [true, false] {
            let mut audio = PausedPreview::saved_start_ready(at, true, paused);
            assert!(audio == PausedPreview::None);
            assert!(audio.request_pause(true));
        }

        let mut superseded = PausedPreview::saved_start_ready(at, false, false);
        let next = superseded.replacement(62_000, false, false, || (true, false)).unwrap();
        assert_eq!(next.time_ms, 62_000);
        assert!(!next.paused);
        assert_eq!(superseded.frame_arrived(false), FrameAction::Publish);
        assert!(superseded.request_pause(true));
    }

    #[test]
    fn a_new_seek_supersedes_the_old_frame_and_its_late_pause_callback() {
        let a = 32_000;
        let b = 48_000;
        for frame_already_arrived in [false, true] {
            let mut preview = PausedPreview::WaitingForFrame(a);
            if frame_already_arrived {
                assert_eq!(preview.frame_arrived(false), FrameAction::PublishAndPause);
            }
            // Both a normal saved opening and a recovered input can own this
            // callback. A second destination supersedes it in either case.
            let next = preview.replacement(b, false, false, || (true, true)).unwrap();
            assert_eq!(next.time_ms, b);
            assert!(next.paused);
            assert_eq!(preview.frame_arrived(false), FrameAction::Publish);
            assert_eq!(preview.acknowledged(PlayState::Paused), None);
            let mut new_input = PausedPreview::WaitingForFrame(next.time_ms);
            assert_eq!(new_input.frame_arrived(false), FrameAction::PublishAndPause);
            assert_eq!(new_input.acknowledged(PlayState::Paused), Some(b));
        }
        let mut playing = PausedPreview::None;
        assert!(playing.replacement(b, false, false, || panic!("ordinary transport")).is_none());
        assert!(!playing.replacement(b, true, false, || (false, false)).unwrap().paused);
        assert!(playing.replacement(b, true, false, || (true, false)).is_none());
    }

    #[test]
    fn only_a_chapter_with_a_known_start_can_reopen_at_a_time() {
        let chapter = |title, start_ms| Command::Chapter { title, index: 3, start_ms, stalled_origin: Some(2_000) };
        assert_eq!(chapter(0, None).reopen_destination(0), None);
        let local = chapter(0, Some(48_000));
        assert_eq!(local.reopen_destination(0).zip(local.stalled_origin()), Some((48_000, 2_000)));
        assert_eq!(local.reopen_destination(-1), Some(48_000)); // Reopened input is still discovering titles.
        let other = chapter(1, Some(48_000));
        assert_eq!(other.destination(), Some(48_000));
        assert_eq!(other.reopen_destination(0), None);
        assert_eq!(other.reopen_destination(1), None);
        assert_eq!(local.reopen_destination(1), None);
    }

    #[test]
    fn the_mailbox_does_not_count_an_old_frame_as_the_new_paused_preview() {
        let frame = |destination| DecodedFrame {
            destination,
            video: VideoFrame { sequence: 10, width: 1, height: 1, rgba: vec![0; 4], media_pts_us: None },
        };
        assert!(frame(None).for_request(Some(48_000)).is_none());
        assert!(frame(Some(32_000)).for_request(Some(48_000)).is_none());
        assert!(frame(Some(48_000)).for_request(Some(48_000)).is_some());
        assert!(frame(Some(48_000)).for_request(None).is_some());
    }

    #[test]
    fn a_projected_time_or_pending_picture_cannot_acknowledge_the_seek() {
        let at = 48_000;
        let native = PlaybackStatus { state: PlayState::Opening, time_ms: 0, length_ms: 0, seekable: false };
        let mut shown = native;
        let mut clock = SeekClock::new(SeekTarget::User(at), Some(32_000));
        clock.sample(&mut shown, true, Instant::now());
        assert_eq!(shown.time_ms, at);
        assert!(clock.settled(native, PausedPreview::None).is_none());
        clock.landed = true;
        let paused = PlaybackStatus { state: PlayState::Paused, time_ms: at, ..native };
        assert!(clock.settled(paused, PausedPreview::None).is_none());
        let ready = PlaybackStatus { seekable: true, length_ms: 70_000, ..paused };
        assert!(clock.settled(ready, PausedPreview::None).is_none());
        clock.presented = true;
        assert!(clock.settled(ready, PausedPreview::WaitingForPause(at)).is_none());
        assert_eq!(clock.settled(ready, PausedPreview::None), Some(at));
        assert!(clock.settled(ready, PausedPreview::None).is_none());
        // VLC may already be asking for a later piece after presenting the paused scene.
        let mut restored = SeekClock::new(SeekTarget::Saved(at), None);
        assert_eq!(restored.settled(ready, PausedPreview::Frozen(at)), Some(at));
    }

    #[test]
    fn blocked_paused_preview_reopens_once_and_requires_the_new_inputs_picture() {
        let at = 48_000;
        let native = PlaybackStatus { state: PlayState::Paused, time_ms: at, length_ms: 72_000, seekable: true };
        let wait = Some(20_840_448);
        let mut direct = SeekClock::direct(at, 2_000, Some(10));
        let start = direct.since_ready;
        let later = start + Duration::from_secs(1);
        assert!(direct.retry_blocked_preview(native, 10, wait, start).is_none());
        assert!(direct.retry_blocked_preview(native, 11, wait, later).is_none());
        assert!(direct.settled(native, PausedPreview::None).is_none());
        let held = later + Duration::from_millis(850);
        let point = direct.retry_blocked_preview(native, 12, wait, held).unwrap();
        assert!(point.paused);
        assert_eq!(point.time_ms, at);
        assert!(direct.retry_blocked_preview(native, 13, wait, held + Duration::from_secs(2)).is_none());
        let mut fresh = SeekClock::new(SeekTarget::Saved(at), None);
        let mut preview = PausedPreview::WaitingForFrame(at);
        assert!(fresh.retry_blocked_preview(native, 1, wait, held).is_none());
        assert!(fresh.retry_blocked_preview(native, 2, wait, held + Duration::from_secs(2)).is_none());
        assert!(fresh.settled(native, preview).is_none());
        assert_eq!(preview.frame_arrived(false), FrameAction::PublishAndPause);
        assert!(fresh.settled(native, preview).is_none());
        assert_eq!(preview.acknowledged(native.state), Some(at));
        assert_eq!(fresh.settled(native, preview), Some(at));
    }

    #[test]
    fn blocked_paused_preview_requires_the_same_stalled_offset_and_an_unsettled_local_seek() {
        let native = PlaybackStatus { state: PlayState::Paused, time_ms: 48_000, length_ms: 72_000, seekable: true };
        let wait = Some(128);
        let later_wait = Some(256);
        let mut clock = SeekClock::direct(48_000, 2_000, Some(10));
        let start = clock.since_ready;
        let later = start + Duration::from_secs(1);
        assert!(clock.retry_blocked_preview(native, 11, wait, start).is_none());
        assert!(clock.retry_blocked_preview(native, 12, later_wait, later).is_none());
        assert!(clock.retry_blocked_preview(native, 13, None, later + Duration::from_secs(1)).is_none());
        assert!(clock.retry_blocked_preview(native, 13, later_wait, later + Duration::from_secs(2)).is_none());
        let playing = PlaybackStatus { state: PlayState::Playing, ..native };
        assert!(clock.retry_blocked_preview(playing, 14, later_wait, later + Duration::from_secs(3)).is_none());
        assert!(clock.retry_blocked_preview(native, 15, later_wait, later + Duration::from_secs(4)).is_none());
        clock.presented = true;
        assert!(clock.retry_blocked_preview(native, 15, later_wait, later + Duration::from_secs(5)).is_none());
        let mut ordinary = SeekClock::direct(48_000, 2_000, None);
        assert!(ordinary.retry_blocked_preview(native, 11, wait, start).is_none());
        assert!(ordinary.retry_blocked_preview(native, 13, wait, later).is_none());
    }

    #[test]
    fn pause_while_buffering_survives_a_seek_and_can_be_cancelled_before_data_arrives() {
        let now = Instant::now();
        let mut pause = PauseIntent { requested: Some(true), last_sent: Some(now) };
        assert_eq!(*transport_state(&PlayState::Buffering, pause.requested), PlayState::Paused);
        assert!(pause.paused(PlayState::Playing));
        assert!(!pause.should_retry(PlayState::Buffering, now, false));
        let ready = now + Duration::from_secs(2);
        assert!(!pause.should_retry(PlayState::Playing, ready, true));
        assert!(pause.should_retry(PlayState::Playing, ready, false));
        assert!(!pause.should_retry(PlayState::Playing, ready, false));
        assert!(!pause.should_retry(PlayState::Paused, ready, false));
        pause.requested = Some(false);
        assert!(!pause.paused(PlayState::Paused));
        assert_eq!(*transport_state(&PlayState::Buffering, pause.requested), PlayState::Buffering);
        assert_eq!(*transport_state(&PlayState::Paused, pause.requested), PlayState::Playing);
        assert!(!pause.should_retry(PlayState::Playing, ready + Duration::from_secs(1), false));
        assert!(pause.should_retry(PlayState::Paused, ready + Duration::from_secs(1), false));
        assert_eq!(*transport_state(&PlayState::Error, Some(true)), PlayState::Error);
        assert_eq!(*transport_state(&PlayState::Ended, Some(true)), PlayState::Ended);
    }

    #[test]
    fn starting_from_beginning_keeps_the_bookmark_until_a_file_actually_plays() {
        let mut history = History::default();
        history.remember("film/0", 37_000, 72_000, false);
        let mut waiting = Some(Presentation::default());
        let mut status = PlaybackStatus {
            state: PlayState::Buffering,
            time_ms: 0,
            length_ms: 72_000,
            seekable: true,
        };
        assert!(!history.start_over_if_playing("film/0", &mut waiting, status, 0, false));
        status.state = PlayState::Paused;
        status.time_ms = 80;
        assert!(!history.start_over_if_playing("film/0", &mut waiting, status, 1, false));
        status.state = PlayState::Playing;
        assert!(!history.start_over_if_playing("film/0", &mut waiting, status, 1, false));
        status.time_ms = 400;
        assert!(!history.start_over_if_playing("film/0", &mut waiting, status, 1, false));
        assert_eq!(history.position("film/0"), Some(37_000));
        assert!(history.start_over_if_playing("film/0", &mut waiting, status, 2, false));
        assert_eq!(history.position("film/0"), None);
        assert!(!history.start_over_if_playing("film/0", &mut waiting, status, 3, false));
    }

    #[test]
    fn only_a_presented_fresh_beginning_can_settle_without_seek_metadata() {
        let mut start = SeekClock::new(SeekTarget::Saved(0), None);
        let mut other = SeekClock::new(SeekTarget::Saved(20_000), None);
        let mut status = PlaybackStatus { state: PlayState::Playing, time_ms: 0, length_ms: 0, seekable: false };
        assert!(start.settled(status, PausedPreview::None).is_none());
        assert!(!start.confirm_presentation(status, 1, false, false));
        status.time_ms = 180;
        assert!(start.confirm_presentation(status, 2, false, false));
        assert_eq!(start.settled(status, PausedPreview::None), Some(0));
        other.presented = true;
        assert!(other.settled(status, PausedPreview::None).is_none());
    }

    #[test]
    fn paused_seek_uses_the_requested_time_for_display_and_history() {
        let target = Some(SeekTarget::User(24_000));
        let mut status = PlaybackStatus {
            state: PlayState::Paused,
            time_ms: 2_500,
            length_ms: 72_000,
            seekable: true,
        };
        assert_eq!(update_seek_clock(target, &mut status), 2_500);
        status.time_ms = 23_990;
        assert_eq!(update_seek_clock(target, &mut status), 24_000);
        assert_eq!(status.time_ms, 24_000);
        status.state = PlayState::Playing;
        status.time_ms = 24_030;
        assert_eq!(update_seek_clock(target, &mut status), 24_030);
        assert_eq!(status.time_ms, 24_030);
    }

    #[test]
    fn a_seek_into_the_existing_decoder_buffer_needs_presentation_evidence() {
        let mut sample = PlaybackStatus {
            state: PlayState::Playing,
            time_ms: 48_000,
            length_ms: 90_000,
            seekable: true,
        };
        let mut p = Presentation::default();
        assert!(!p.reached(48_000, Some(8_000), sample, 9, false));
        assert!(!p.reached(48_000, Some(8_000), sample, 10, false));
        sample.time_ms += 200;
        assert!(!p.reached(48_000, Some(8_000), sample, 9, false));
        assert!(p.reached(48_000, Some(8_000), sample, 11, false));
        let mut audio = Presentation::default();
        assert!(!audio.reached(48_000, Some(8_000), sample, 0, true));
        sample.time_ms += 220;
        assert!(audio.reached(48_000, Some(8_000), sample, 0, true));
    }

    fn sample_while_reading_ahead(
        clock: &mut SeekClock,
        state: PlayState,
        raw: i64,
        frame: u64,
        audio: bool,
        now: Instant,
    ) -> i64 {
        let mut status = PlaybackStatus { state, time_ms: raw, length_ms: 90_000, seekable: true };
        clock.confirm_presentation(status, frame, audio, false);
        let history = clock.sample(&mut status, true, now);
        assert_eq!(history, status.time_ms);
        history
    }

    #[test]
    fn presenting_the_target_keeps_the_clock_moving_past_a_later_missing_piece() {
        for before in [8_000, 67_000] {
            let mut clock = SeekClock::new(SeekTarget::User(48_000), Some(before));
            let t = clock.since_ready;
            for (elapsed, pts, frame) in [(0, 48_000, 8), (240, 48_220, 9), (3100, 51_060, 24), (9000, 56_980, 48)] {
                assert_eq!(
                    sample_while_reading_ahead(&mut clock, PlayState::Playing, pts, frame, false, t + Duration::from_millis(elapsed)),
                    pts
                );
            }
            assert!(clock.landed);
        }
    }

    #[test]
    fn sparse_vlc_timestamps_from_a_reopened_input_can_cross_the_capture_window() {
        // Measured on a 48 s seek with a later HTTP range stalled at byte 20,840,448.
        // Also cover a busy worker first seeing the stream beyond the initial window.
        for first in [50_452, 51_952] {
            let mut clock = SeekClock::new(SeekTarget::Saved(48_000), None);
            let t = clock.since_ready;
            for (ms, pts, frame) in [(0, 0, 0), (4000, first, 18)] {
                sample_while_reading_ahead(&mut clock, PlayState::Playing, pts, frame, false, t + Duration::from_millis(ms));
                assert!(!clock.landed);
            }
            for (ms, pts, frame) in [(5522, first + 1500, 42), (7054, first + 3001, 66)] {
                assert_eq!(
                    sample_while_reading_ahead(&mut clock, PlayState::Playing, pts, frame, false, t + Duration::from_millis(ms)),
                    pts
                );
                assert!(clock.landed);
            }
        }
    }

    #[test]
    fn an_optimistic_seek_old_frames_and_a_paused_preview_do_not_confirm_playback() {
        let mut clock = SeekClock::new(SeekTarget::User(48_000), Some(8_000));
        let t = clock.since_ready;
        for (elapsed, state, pts, frame) in [
            (0, PlayState::Playing, 48_000, 10),
            (180, PlayState::Playing, 48_000, 11),
            (400, PlayState::Playing, 8_140, 12),
            (3400, PlayState::Playing, 8_600, 15),
            (4000, PlayState::Paused, 48_000, 16),
            (7000, PlayState::Paused, 48_000, 16),
        ] {
            assert_eq!(sample_while_reading_ahead(&mut clock, state, pts, frame, false, t + Duration::from_millis(elapsed)), 48_000);
            assert!(!clock.landed);
        }
        for (pts, frame) in [(48_000, 16), (48_240, 16)] {
            sample_while_reading_ahead(&mut clock, PlayState::Playing, pts, frame, false, t + Duration::from_secs(8));
            assert!(!clock.landed);
        }
    }

    #[test]
    fn audio_only_seek_confirms_from_a_moving_native_clock_after_resuming() {
        let mut clock = SeekClock::new(SeekTarget::User(48_000), Some(61_000));
        let t = clock.since_ready;
        for (elapsed, state, pts) in [(0, PlayState::Paused, 48_000), (500, PlayState::Paused, 48_000), (1000, PlayState::Playing, 48_000)] {
            sample_while_reading_ahead(&mut clock, state, pts, 0, true, t + Duration::from_millis(elapsed));
            assert!(!clock.landed);
        }
        for (elapsed, pts) in [(1320, 48_320), (5500, 52_500)] {
            assert_eq!(sample_while_reading_ahead(&mut clock, PlayState::Playing, pts, 0, true, t + Duration::from_millis(elapsed)), pts);
            assert!(clock.landed);
        }
    }

    #[test]
    fn pending_forward_and_backward_seeks_hold_the_requested_clock_until_data_arrives() {
        for before in [5_000, 61_000] {
            let mut clock = SeekClock::new(SeekTarget::User(48_000), Some(before));
            let start = clock.since_ready;
            let mut status = PlaybackStatus {
                state: PlayState::Playing,
                time_ms: 48_000,
                length_ms: 90_000,
                seekable: true,
            };
            assert_eq!(clock.sample(&mut status, false, start), 48_000);
            // The very first sample can be optimistic. A stalled demuxer can
            // return the old PTS for considerably longer than its network cache.
            for seconds in 1..12 {
                status.time_ms = before;
                assert_eq!(
                    clock.sample(&mut status, true, start + Duration::from_secs(seconds)),
                    48_000
                );
                assert_eq!(status.time_ms, 48_000);
            }
            status.time_ms = before;
            assert_eq!(
                clock.sample(&mut status, false, start + Duration::from_millis(11_150)),
                48_000
            );
            status.time_ms = 48_027;
            assert_eq!(
                clock.sample(&mut status, false, start + Duration::from_secs(12)),
                48_027
            );
            assert!(clock.landed);
        }
    }

    #[test]
    fn immediately_pausing_a_restored_bookmark_preserves_its_second() {
        let bookmark = Some(SeekTarget::Saved(37_000));
        let mut status = PlaybackStatus {
            state: PlayState::Playing,
            time_ms: 0,
            length_ms: 72_000,
            seekable: true,
        };
        assert_eq!(update_seek_clock(bookmark, &mut status), 37_000);
        status.time_ms = 37_000;
        assert_eq!(update_seek_clock(bookmark, &mut status), 37_000);
        status.state = PlayState::Paused;
        status.time_ms = 36_990;
        let saved = update_seek_clock(bookmark, &mut status);
        assert_eq!((status.time_ms, saved), (37_000, 37_000));
        let mut history = History::default();
        history.remember("film/0", saved, status.length_ms, false);
        assert_eq!(history.position("film/0"), Some(37_000));
        status.state = PlayState::Playing;
        status.time_ms = 37_032;
        assert_eq!(update_seek_clock(bookmark, &mut status), 37_032);
        status.time_ms = 18_000;
        assert_eq!(
            update_seek_clock(Some(SeekTarget::User(18_000)), &mut status),
            18_000
        );
    }

    #[test]
    fn resume_thresholds_include_ten_seconds_and_exclude_the_last_eight() {
        let mut history = History::default();
        for (time, length, expected) in [
            (10_000, 59_999, None),
            (9_999, 60_000, None),
            (10_000, 60_000, Some(10_000)),
            (51_999, 60_000, Some(51_999)),
            (52_000, 60_000, None),
        ] {
            history.remember("film/0", time, length, false);
            assert_eq!(history.position("film/0"), expected);
        }
    }

    #[test]
    fn only_a_local_eof_on_a_ready_timeline_signals_completion_once() {
        let at = |state, time_ms| PlaybackStatus { state, time_ms, length_ms: 12_000, seekable: true };
        let mut local = LocalPlayback::default();
        assert!(!local.observe(at(PlayState::Playing, 11_999), true, 0));
        assert!(!local.observe(at(PlayState::Paused, 12_000), true, 0));
        assert!(!local.observe(at(PlayState::Stopped, 12_000), true, 0));
        assert!(!local.observe(at(PlayState::Ended, 12_000), true, 0));
        let mut local = LocalPlayback::default();
        assert!(!local.observe(at(PlayState::Playing, 11_900), true, 0));
        assert!(local.observe(at(PlayState::Ended, 0), true, 0));
        assert!(!local.observe(at(PlayState::Ended, 0), true, 0));
        assert!(!LocalPlayback::default().observe(at(PlayState::Ended, 0), true, 0));
        assert!(LocalPlayback::default().observe(at(PlayState::Ended, 0), true, 1));
        let tiny = PlaybackStatus { length_ms: 80, ..at(PlayState::Ended, 80) };
        assert!(LocalPlayback::default().observe(tiny, true, 0));

        // A revoked reader, missing piece or remote renderer can look like EOF.
        let mut blocked = LocalPlayback::default();
        assert!(!blocked.observe(at(PlayState::Ended, 0), false, 3));
        assert!(!blocked.observe(at(PlayState::Ended, 0), true, 3));
        let mut seek = LocalPlayback::new_timeline(3);
        assert!(!seek.observe(at(PlayState::Playing, 11_980), true, 3));
        assert!(!seek.observe(at(PlayState::Ended, 0), true, 3));
        assert!(!seek.observe(at(PlayState::Playing, 6_000), true, 3));
        assert!(!seek.observe(at(PlayState::Playing, 6_400), true, 3));
        assert!(seek.observe(at(PlayState::Ended, 0), true, 3));
    }

    #[test]
    fn reopened_video_with_a_stationary_clock_needs_new_playing_frames() {
        let at = |state| PlaybackStatus { state, time_ms: 0, length_ms: 5916, seekable: true };
        for (new_frames, finished) in [(vec![], false), (vec![37], false), (vec![37, 40], true)] {
            let mut local = LocalPlayback::new_timeline(0);
            assert!(!local.observe(at(PlayState::Playing), false, 3));
            assert!(!local.observe(at(PlayState::Paused), false, 35));
            assert!(!local.observe(at(PlayState::Playing), true, 35));
            for frame in new_frames {
                assert!(!local.observe(at(PlayState::Playing), true, frame));
            }
            assert_eq!(local.observe(at(PlayState::Ended), true, 42), finished);
        }
    }

    #[test]
    fn finished_files_and_legacy_positions_merge_by_torrent_without_losing_preferences() -> Result<()> {
        use FileProgress::{Finished, Resume};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reproductor.json");
        assert!(file_progress(&path, "film")?.is_empty());
        std::fs::write(&path, br#"{"volume":44,"muted":true,"speed":1.5,"custom":"keep","files":[["film/0",23000],["other/0",30000],["film/1",8000],["film/01",18000]],"finished":["film/+1","film/00"]}"#)?;
        let mut writer = HistoryWriter::default();
        let mut player = writer.open(&path, "film/0");
        assert_eq!(file_progress(&path, "film")?, [(0, Resume(23_000))].into());
        // A new, valid preference persisted elsewhere must survive this EOF.
        let mut other = History::read(&path)?;
        other.volume = 61;
        crate::folders::write_json(&path, &other)?;
        player.set_progress("film/0", Some(Finished));
        assert!(writer.save(&path, "film/0", &player)?);
        assert!(!writer.save(&path, "film/0", &player)?);
        let disk = History::read(&path)?;
        assert_eq!((disk.volume, disk.muted, disk.speed), (61, true, 1.5));
        assert_eq!(disk.other["custom"], "keep");
        assert_eq!(file_progress(&path, "film")?, [(0, Finished)].into());
        assert_eq!(file_progress(&path, "other")?, [(0, Resume(30_000))].into());
        assert!(!saved_positions(&path)?.iter().any(|(key, _)| key == "film/0"));

        let mut next = writer.open(&path, "film/0");
        for (time, ended, played) in [(25_000, false, false), (95_000, false, true), (25_000, true, false)] {
            next.checkpoint("film/0", time, 100_000, ended, played);
            assert!(!writer.save(&path, "film/0", &next)?);
            assert_eq!(next.progress("film/0"), Some(Finished));
        }
        next.checkpoint("film/0", 18_000, 100_000, false, true);
        assert!(writer.save(&path, "film/0", &next)?);
        // Releasing the previous decoder cannot restore the finished marker.
        assert!(!writer.save(&path, "film/0", &player)?);
        assert_eq!(file_progress(&path, "film")?, [(0, Resume(18_000))].into());
        next.set_progress("film/0", Some(Finished));
        writer.save(&path, "film/0", &next)?;
        writer.forget(&path, "film/0")?;
        assert!(!writer.save(&path, "film/0", &next)?);
        assert!(file_progress(&path, "film")?.is_empty());
        Ok(())
    }

    #[test]
    fn recent_completions_are_bounded_without_evicting_legacy_bookmarks() {
        let mut history = History::default();
        for i in 0..=BOOKMARK_LIMIT {
            history.remember(&format!("book/{i}"), 20_000, 120_000, false);
        }
        history.finished = (0..FINISHED_LIMIT).map(|i| format!("film/{i}")).collect();
        history.set_progress(&format!("film/{FINISHED_LIMIT}"), Some(FileProgress::Finished));
        assert_eq!(history.files.len(), BOOKMARK_LIMIT);
        assert_eq!(history.finished.len(), FINISHED_LIMIT);
        assert_eq!(history.progress("film/0"), None);
        assert_eq!(history.progress("book/0"), None);
        assert_eq!(history.progress("book/1"), Some(FileProgress::Resume(20_000)));
        assert_eq!(history.progress("film/1"), Some(FileProgress::Finished));
    }

    #[test]
    fn an_unchanged_checkpoint_never_reopens_or_rewrites_the_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reproductor.json");
        let mut writer = HistoryWriter::default();
        let mut player = writer.open(&path, "film/0");
        assert!(!writer.save(&path, "film/0", &player)?);
        assert!(path.is_file());
        player.set_progress("film/0", Some(FileProgress::Finished));
        assert!(writer.save(&path, "film/0", &player)?);
        let good = fs::read(&path)?;
        fs::write(&path, b"unreadable profile")?;
        assert!(!writer.save(&path, "film/0", &player)?);
        assert_eq!(fs::read(&path)?, b"unreadable profile");
        player.volume = 27;
        assert!(writer.save(&path, "film/0", &player).is_err());
        fs::write(&path, good)?;
        assert!(!writer.save(&path, "film/0", &player)?);
        assert_eq!(History::read(&path)?.volume, 27);
        Ok(())
    }

    #[test]
    fn forgetting_a_bookmark_survives_old_decoder_writes_until_that_file_is_reopened() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reproductor.json");
        let mut initial = History::default();
        initial.remember("film/0", 25_000, 110_000, false);
        initial.remember("film/1", 49_000, 110_000, false);
        crate::folders::write_json(&path, &initial)?;
        let mut writer = HistoryWriter::default();
        let mut playing = writer.open(&path, "film/0");
        writer.forget(&path, "film/1")?;
        playing.remember("film/0", 36_000, 110_000, false);
        playing.volume = 34;
        writer.save(&path, "film/0", &playing)?;
        let disk = History::read(&path)?;
        assert_eq!(disk.files, [("film/0".into(), 36_000)]);
        assert_eq!(disk.volume, 34);
        writer.forget(&path, "film/0")?;
        playing.remember("film/0", 45_000, 110_000, false);
        writer.save(&path, "film/0", &playing)?;
        assert!(History::read(&path)?.files.is_empty());
        let mut reopened = writer.open(&path, "film/0");
        reopened.remember("film/0", 15_000, 110_000, false);
        writer.save(&path, "film/0", &reopened)?;
        assert_eq!(History::read(&path)?.files, [("film/0".into(), 15_000)]);
        Ok(())
    }

    fn saved_metainfo(name: &str) -> Vec<u8> {
        format!("d4:infod6:lengthi800000e4:name{}:{name}12:piece lengthi1048576e6:pieces20:01234567890123456789ee", name.len()).into_bytes()
    }

    async fn saved_media(name: &str) -> Result<(tempfile::TempDir, Arc<Desktop>, Arc<WatchFile>)> {
        saved_media_in(name, saved_metainfo(name)).await
    }

    async fn saved_media_in(name: &str, torrent: Vec<u8>) -> Result<(tempfile::TempDir, Arc<Desktop>, Arc<WatchFile>)> {
        use crate::{engine::Engine, network_settings::NetworkSettings};
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let downloads = dir.join("downloads");
        let engine = Engine::new(downloads.clone(), dir.join("session"), false).await?;
        let id = engine.add_bytes(torrent).await?;
        let hash = engine.handle(id)?.info_hash().as_string();
        let file = Arc::new(WatchFile {
            id,
            hash: hash.clone(),
            index: 0,
            name: name.into(),
            audio_only: name.ends_with(".wav"),
        });
        let history_path = dir.join("reproductor.json");
        let mut history = History::default();
        history.remember(&format!("{hash}/0"), 25_000, 100_000, false);
        crate::folders::write_json(&history_path, &history)?;
        let desktop = Arc::new(Desktop {
            engine,
            downloads,
            network: NetworkSettings::load(dir)?,
            runtime: tokio::runtime::Handle::current(),
            state_dir: dir.to_owned(),
            resources: dir.to_owned(),
            restart: false.into(),
        });
        Ok((temp, desktop, file))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resume_supersedes_an_opening_scene_even_before_the_decoder_gets_its_slot() -> Result<()> {
        use crate::watch::{LibraryStart, Queue, Watch};
        let _session = TEST_PLAYBACK.lock().await;
        let (_dir, desktop, file) = saved_media("harbour.mkv").await?;
        let engine = &desktop.engine;
        let handle = engine.handle(file.id)?;
        handle.wait_until_initialized().await?;
        engine.pause(file.id).await?;
        let ctx = egui::Context::default();
        for scene_ms in [0, 42_000] {
            let mut queue = Queue::for_transfer(&handle, &engine.files(file.id)?, &[0], None).unwrap();
            queue.start_at_scene(scene_ms);
            let slot = DECODER.lock().await;
            let mut watch = Watch::new(queue, &desktop, &ctx, &eframe::Frame::_new_kittest());
            watch.pinned = true;
            watch.detached = true;
            let original = watch.decoder.cancelled.clone();
            assert_eq!(watch.at(), scene_ms);
            assert!(watch.pending_seek.is_none() && watch.local_timeline.last_presented.is_none());
            watch.start_existing(Some(LibraryStart::Resume(25_000)), &ctx);
            assert!(original.is_cancelled());
            assert_eq!(watch.at(), 25_000);
            drop(slot);
            tokio::time::timeout(Duration::from_secs(8), async {
                while !watch.decoder.read_activity().and_then(|r| r.waiting()).is_some_and(|wait| wait.offset == 0) {
                    watch.poll(&ctx);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await?;
            let reader = watch.decoder.cancelled.clone();
            watch.start_existing(Some(LibraryStart::Resume(25_000)), &ctx);
            assert!(!reader.is_cancelled());
            assert_eq!(watch.at(), 25_000);
            assert!(watch.detached && watch.pinned && handle.is_paused());
            assert!(watch.local_timeline.last_presented.is_none());
            drop(watch);
            let _released = tokio::time::timeout(Duration::from_secs(5), DECODER.lock()).await?;
        }
        engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reselecting_an_open_episode_replaces_only_the_revoked_reader() -> Result<()> {
        use crate::watch::{LibraryStart, Queue, Watch};
        let _session = TEST_PLAYBACK.lock().await;
        let torrent = b"d4:infod5:filesld6:lengthi800000e4:pathl8:clip.mkveed6:lengthi800000e4:pathl8:next.mkveee4:name5:Serie12:piece lengthi1048576e6:pieces40:0123456789012345678901234567890123456789ee";
        let (_dir, desktop, file) = saved_media_in("clip.mkv", torrent.to_vec()).await?;
        let engine = &desktop.engine;
        let handle = engine.handle(file.id)?;
        handle.wait_until_initialized().await?;
        engine.pause(file.id).await?;
        let ctx = egui::Context::default();
        let mut queue = Queue::for_transfer(&handle, &engine.files(file.id)?, &[0, 1], Some(0)).unwrap();
        queue.start = Some(LibraryStart::Resume(25_000));
        let mut watch = Watch::new(queue, &desktop, &ctx, &eframe::Frame::_new_kittest());
        watch.detached = true;
        watch.pinned = true;
        let choices = watch.decoder.choices.clone();
        for request in [LibraryStart::Resume(25_000), LibraryStart::Resume(25_000), LibraryStart::Scene(43_000)] {
            tokio::time::timeout(Duration::from_secs(8), async {
                while !watch.decoder.read_activity().and_then(|r| r.waiting()).is_some_and(|wait| wait.offset == 0) {
                    watch.poll(&ctx);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await?;
            let lifetime = watch.decoder.read_activity().unwrap().lifetime();
            let old = watch.decoder.cancelled.clone();
            watch.start_existing(None, &ctx);
            watch.start_existing(Some(LibraryStart::Resume(25_000)), &ctx);
            assert!(!old.is_cancelled(), "A reader waiting for the header is still usable");
            engine.set_files_wanted(file.id, &file.hash, vec![0], false).await?;
            assert!(lifetime.is_cancelled());
            engine.set_files_wanted(file.id, &file.hash, vec![0], true).await?;
            if matches!(request, LibraryStart::Scene(_)) {
                watch.pending_seek = None;
                watch.status = Some(PlaybackStatus {
                    state: PlayState::Playing, time_ms: 25_000, length_ms: 100_000, seekable: true,
                });
            }
            watch.start_existing(Some(request), &ctx);
            assert!(old.is_cancelled());
            assert!(watch.detached && watch.pinned && handle.is_paused());
            assert!(Arc::ptr_eq(&choices, &watch.decoder.choices));
            assert_eq!(watch.at(), match request { LibraryStart::Resume(at) | LibraryStart::Scene(at) => at });
        }
        drop(watch);
        let _released = tokio::time::timeout(Duration::from_secs(5), DECODER.lock()).await?;
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_removed_decoders_final_checkpoint_cannot_overwrite_a_reimported_episode() -> Result<()> {
        let (dir, desktop, file) = saved_media("episode.mkv").await?;
        let engine = &desktop.engine;
        let original = engine.handle(file.id)?;
        original.wait_until_initialized().await?;
        let path = dir.path().join("reproductor.json");
        let key = format!("{}/0", file.hash);
        let mut writer = HistoryWriter::default();
        let mut history = writer.open(&path, &key);
        history.remember(&key, 48_000, 100_000, false);
        assert!(writer.save_for_transfer(engine, &original, &path, &key, &history, Checkpoint::Playing)?);
        engine.remove(file.id).await?;
        let readded = engine.add_bytes(saved_metainfo(&file.name)).await?;
        assert_eq!(readded, file.id);
        assert_eq!(engine.handle(readded)?.info_hash(), original.info_hash());
        let before = fs::read(&path)?;
        history.set_progress(&key, Some(FileProgress::Finished));
        assert!(!writer.save_for_transfer(engine, &original, &path, &key, &history, Checkpoint::Final)?);
        assert_eq!(fs::read(&path)?, before);
        assert_eq!(History::read(&path)?.position(&key), Some(48_000));
        engine.stop().await;
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reimport_between_final_checkpoint_attempts_cancels_the_old_save() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, desktop, file) = saved_media("episode.mkv").await?;
        let engine = &desktop.engine;
        let original = engine.handle(file.id)?;
        original.wait_until_initialized().await?;
        let path = dir.path().join("reproductor.json");
        let key = format!("{}/0", file.hash);
        let mut writer = HistoryWriter::default();
        let mut history = writer.open(&path, &key);
        history.remember(&key, 37_000, 90_000, false);
        assert!(writer.save(&path, &key, &history)?);
        let before = fs::read(&path)?;
        let mut reader = Some(fs::File::options().read(true).share_mode(3).open(&path)?);
        history.set_progress(&key, Some(FileProgress::Finished));
        history.volume = 32;
        let mut attempts = 0;
        let changed = writer.save_with(&path, &key, &history, |disk| {
            crate::folders::write_checked_background_json(&path, disk, |replace| {
                attempts += 1;
                if attempts == 2 {
                    drop(reader.take());
                    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(async {
                        engine.remove(file.id).await.unwrap();
                        let id = engine.add_bytes(saved_metainfo(&file.name)).await.unwrap();
                        assert_eq!(id, file.id);
                        assert_eq!(engine.handle(id).unwrap().info_hash(), original.info_hash());
                    }));
                }
                engine.commit_if_current(&original, replace)
            })
        })?;
        assert_eq!(attempts, 2);
        assert!(!changed);
        assert_eq!(fs::read(&path)?, before);
        assert_eq!(writer.saved_progress, Some(Some(FileProgress::Resume(37_000))));
        assert_eq!(writer.settings.0, 85);
        engine.stop().await;
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_blocked_final_checkpoint_leaves_the_last_saved_time_and_preferences_intact() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, desktop, file) = saved_media("episode.mkv").await?;
        let engine = &desktop.engine;
        let transfer = engine.handle(file.id)?;
        transfer.wait_until_initialized().await?;
        let path = dir.path().join("reproductor.json");
        let key = format!("{}/0", file.hash);
        let mut writer = HistoryWriter::default();
        let mut history = writer.open(&path, &key);
        history.remember(&key, 37_000, 90_000, false);
        assert!(writer.save(&path, &key, &history)?);
        let before = fs::read(&path)?;
        let reader = fs::File::options().read(true).share_mode(3).open(&path)?;
        history.remember(&key, 64_000, 90_000, false);
        history.muted = true;
        let mut close = || writer.save_for_transfer(engine, &transfer, &path, &key, &history, Checkpoint::Final);
        assert!(close().is_err());
        drop(reader);
        assert_eq!(fs::read(&path)?, before);
        assert!(close()?);
        let saved = History::read(&path)?;
        assert_eq!(saved.position(&key), Some(64_000));
        assert!(saved.muted);
        engine.stop().await;
        Ok(())
    }

    async fn wait_for_resume_prompt(decoder: &Decoder) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if decoder
                    .events()
                    .into_iter()
                    .any(|e| matches!(e, Event::ResumeAvailable(25_000)))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaving_the_resume_prompt_preserves_the_saved_position() -> Result<()> {
        let _session = TEST_PLAYBACK.lock().await;
        let (_temp, desktop, file) = saved_media("test.wav").await?;
        let history_path = desktop.state_dir.join("reproductor.json");
        let before = fs::read(&history_path)?;
        let ctx = egui::Context::default();
        let decoder = Decoder::spawn(file, desktop, &ctx, None, None);
        let worker_frame = Arc::downgrade(&decoder.latest);
        wait_for_resume_prompt(&decoder).await?;
        assert!(decoder.next_frame(None).is_none());
        drop(decoder);
        tokio::time::timeout(Duration::from_secs(8), async {
            while worker_frame.upgrade().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(fs::read(&history_path)?, before);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn discarded_opens_leave_the_queue_while_the_previous_decoder_still_owns_its_slot() -> Result<()> {
        let _session = TEST_PLAYBACK.lock().await;
        let (_temp, desktop, file) = saved_media("test.wav").await?;
        let ctx = egui::Context::default();
        let open = || Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, None);
        let previous = open();
        wait_for_resume_prompt(&previous).await?;
        let skipped = [open(), open(), open()];
        let workers = skipped.each_ref().map(|input| Arc::downgrade(&input.latest));
        let newest = open();
        drop(skipped);
        tokio::time::timeout(Duration::from_secs(4), async {
            while workers.iter().any(|frame| frame.strong_count() != 0) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await?;
        assert!(newest.events().is_empty());
        assert!(newest.read_activity().is_none());
        drop(previous);
        wait_for_resume_prompt(&newest).await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_the_player_cancels_a_source_waiting_for_a_library_mutation() -> Result<()> {
        let _session = TEST_PLAYBACK.lock().await;
        let (_temp, desktop, file) = saved_media("test.wav").await?;
        let mutation = desktop.engine.hold_library_mutation().await;
        let decoder = Decoder::spawn(file.clone(), desktop.clone(), &egui::Context::default(), None, None);
        wait_for_resume_prompt(&decoder).await?;
        let stop = decoder.cancelled.clone();
        let mut source = std::pin::pin!(open_source(&desktop.engine, &file, &stop));
        assert!(futures_util::poll!(source.as_mut()).is_pending());
        drop(decoder);
        assert!(tokio::time::timeout(Duration::from_secs(2), source).await??.is_none());
        drop(mutation);
        let (url, observation) = open_source(&desktop.engine, &file, &CancellationToken::new()).await?
            .expect("the replacement input gets a fresh grant");
        assert!(!url.is_empty() && !observation.revoked());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replay_opens_the_first_piece_without_a_prompt_or_erasing_unplayed_progress() -> Result<()> {
        let _session = TEST_PLAYBACK.lock().await;
        let (_temp, desktop, file) = saved_media("test.mkv").await?;
        let ctx = egui::Context::default();
        let open = |start| Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, start);
        let original = open(None);
        wait_for_resume_prompt(&original).await?;
        let start = original.replay();
        assert!(start.point().is_none());
        assert!(Arc::ptr_eq(start.choices.as_ref().unwrap(), &original.choices));
        drop(original);
        let replay = open(Some(start));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !replay.read_activity().and_then(|r| r.waiting()).is_some_and(|w| w.offset == 0) {
                assert!(!replay.events().iter().any(|e| matches!(e, Event::ResumeAvailable(_))));
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await?;
        assert!(replay.opening_target().is_none());
        drop(replay);
        let _released = tokio::time::timeout(Duration::from_secs(2), DECODER.lock()).await?;
        let key = format!("{}/{}", file.hash, file.index);
        assert_eq!(History::read(&desktop.state_dir.join("reproductor.json"))?.position(&key), Some(25_000));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_while_the_matroska_header_is_missing_releases_the_decoder() -> Result<()> {
        let _session = TEST_PLAYBACK.lock().await;
        let (_temp, desktop, file) = saved_media("test.mkv").await?;
        let input = Decoder::spawn(file, desktop, &egui::Context::default(), None, None);
        wait_for_resume_prompt(&input).await?;
        input.start(StartingPoint::Beginning);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !input.read_activity().and_then(|r| r.waiting()).is_some_and(|w| w.offset == 0) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await?;
        assert!(input.next_frame(None).is_none());
        assert!(input.opening_target().is_none());
        drop(input);
        let _released = tokio::time::timeout(Duration::from_secs(2), DECODER.lock()).await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_the_accepted_cold_opening_owns_the_destination_while_its_header_waits() -> Result<()> {
        let _session = TEST_PLAYBACK.lock().await;
        let (_temp, desktop, file) = saved_media("test.mkv").await?;
        let ctx = egui::Context::default();
        let open = |start| Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, start);
        for scene in [None, Some(0), Some(42_000)] {
            let input = open(scene.map(InputStart::scene));
            if scene.is_none() {
                wait_for_resume_prompt(&input).await?;
                assert!(input.opening_target().is_none());
                input.start(StartingPoint::Saved);
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while !input.read_activity().and_then(|r| r.waiting()).is_some_and(|wait| wait.offset == 0) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await?;
            assert_eq!(input.opening_target(), Some(scene.unwrap_or(25_000)));
            assert!(!input.read_activity().unwrap().first_piece_verified());
            let restart = input.restart_at_beginning(true);
            let point = restart.point().unwrap();
            assert_eq!((point.time_ms, point.paused), (0, true));
            assert!(Arc::ptr_eq(restart.choices.as_ref().unwrap(), &input.choices));
            input.send(Command::Pause(true)).unwrap();
            assert!(input.opening_target().is_some());
            input.send(Command::Seek { at: 1_500, stalled_origin: None }).unwrap();
            assert!(input.opening_target().is_none());
        }
        let _released = tokio::time::timeout(Duration::from_secs(2), DECODER.lock()).await?;
        assert_eq!(History::read(&desktop.state_dir.join("reproductor.json"))?.position(&format!("{}/{}", file.hash, file.index)), Some(25_000));
        Ok(())
    }

    #[test]
    fn remembers_long_files_individually_and_clears_finished_media() {
        let mut history = History::default();
        history.remember("film/1", 23_000, 180_000, false);
        history.remember("film/2", 28_000, 180_000, false);
        assert_eq!(history.position("film/1"), Some(23_000));
        history.remember("film/1", 171_000, 180_000, true);
        history.remember("clip", 16_000, 30_000, false);
        assert_eq!(history.position("film/1"), None);
        assert_eq!(history.position("clip"), None);
        assert_eq!(history.position("film/2"), Some(28_000));
    }
}
