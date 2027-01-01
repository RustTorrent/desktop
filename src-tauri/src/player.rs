mod ffi;
pub(crate) mod language;
mod navigation;
pub(crate) mod paused_frame;
mod renderer;
mod track_metadata;
mod video;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use url::Url;

use ffi::{Api, Description, Handle};
pub(crate) use navigation::{Chapter, Chapters, DelayChange, DelayTrack};
pub(crate) use renderer::Renderer;
use video::Mailbox;
pub use video::VideoFrame;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayState {
    Opening,
    Buffering,
    Playing,
    Paused,
    Ended,
    Stopped,
    Error,
}

#[derive(Clone, Copy, Debug)]
pub struct PlaybackStatus {
    pub state: PlayState,
    pub time_ms: i64,
    pub length_ms: i64,
    pub seekable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub id: i32,
    pub name: String,
    pub language: Option<String>,
    pub description: Option<String>,
    pub format: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Tracks {
    pub audio: Vec<Track>,
    pub subtitles: Vec<Track>,
    pub audio_id: i32,
    pub subtitle_id: i32,
    pub audio_delay_ms: i64,
    pub subtitle_delay_ms: i64,
}

fn local_media(url: &str) -> Result<CString> {
    let source = Url::parse(url).context("El enlace de reproducción local no es válido.")?;
    let token = source
        .path()
        .strip_prefix("/media/")
        .and_then(|s| uuid::Uuid::parse_str(s).ok());
    ensure!(
        source.scheme() == "http"
            && source.host_str() == Some("127.0.0.1")
            && source.port().is_some()
            && source.username().is_empty()
            && source.password().is_none()
            && source.query().is_none()
            && source.fragment().is_none()
            && token.is_some(),
        "El reproductor necesita el enlace local de la descarga."
    );
    Ok(CString::new(source.as_str())?)
}

pub struct NativePlayer {
    api: Arc<Api>,
    instance: Handle,
    media: Handle,
    player: Handle,
    track_metadata: RefCell<track_metadata::Cache>,
    // Once a sidecar is submitted, newly appearing SPU IDs might belong to it.
    embedded_subtitles: OnceCell<HashSet<i32>>,
    subtitle_redraw: Cell<bool>,
    // The box keeps the callback address stable when this Rust object moves.
    mailbox: Box<Mailbox>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PacketClock {
    Matroska,
    Avi { bottom_up: bool },
}

pub(crate) struct MediaInput<'a> {
    pub url: &'a str,
    pub complete: bool,
    pub start: Option<(i64, bool)>,
    pub packet_clock: Option<PacketClock>,
}

// The player is owned by a single controller. libVLC creates and joins its own worker
// threads. The C callbacks only touch the shared, mutex-protected frame mailbox.
unsafe impl Send for NativePlayer {}

fn prefetch_options(complete_at_open: bool, timed_start: bool, local_output: bool) -> &'static [&'static CStr] {
    // On the loopback stream a speculative read can block on a missing piece
    // before the demuxer reads the index or presents the available opening.
    if local_output && (timed_start || !complete_at_open) {
        &[c"--prefetch-buffer-size=256", c"--prefetch-read-size=65536"]
    } else {
        &[]
    }
}

impl NativePlayer {
    pub fn prepare_for_display(
        resource_dir: &Path,
        input: MediaInput<'_>,
        monitor: [u32; 2],
        target: Option<&Renderer>,
        muted: bool,
    ) -> Result<Self> {
        let url = local_media(input.url)?;
        let api = Arc::new(
            Api::load(resource_dir)
                .inspect_err(|_| crate::diagnostics::media_engine_load_failed())?,
        );
        let mut args = vec![
            c"--ignore-config",
            c"--quiet",
            c"--intf=dummy",
            c"--no-video-title-show",
            c"--no-media-library",
            c"--no-metadata-network-access",
            c"--no-sub-autodetect-file",
            c"--network-caching=450",
            #[cfg(windows)]
            ffi::plugin_index_option(resource_dir),
        ];
        args.extend_from_slice(prefetch_options(input.complete, input.start.is_some(), target.is_none()));
        if matches!(input.packet_clock, Some(PacketClock::Avi { bottom_up: true })) {
            // avformat passes uncompressed DIB rows in storage order. Transform
            // video before the native compositor adds subtitles and overlays.
            args.extend([c"--video-filter=transform", c"--transform-type=vflip"]);
        }
        let args: Vec<_> = args.into_iter().map(CStr::as_ptr).collect();
        unsafe {
            let instance = (api.new)(args.len() as i32, args.as_ptr());
            ensure!(
                !instance.is_null(),
                "No se pudo iniciar el motor multimedia."
            );
            let media = (api.media_new_location)(instance, url.as_ptr());
            if media.is_null() {
                (api.release)(instance);
                anyhow::bail!("No se pudo abrir la pista de la descarga.");
            }
            (api.media_add_option)(media, c":sout-chromecast-show-perf-warning=0".as_ptr());
            if let Some(clock) = input.packet_clock {
                // Only verified containers select a packet clock. Keep automatic
                // demux as a fallback if this reader cannot open the input.
                let format = match clock {
                    PacketClock::Matroska => c":avformat-format=matroska",
                    PacketClock::Avi { .. } => c":avformat-format=avi",
                };
                (api.media_add_option)(media, c":demux=avformat,any".as_ptr());
                (api.media_add_option)(media, format.as_ptr());
            }
            if let Some((at, paused)) = input.start {
                let at = at.max(0);
                let option = CString::new(format!(":start-time={}.{:03}", at / 1000, at % 1000))
                    .expect("numeric time");
                (api.media_add_option)(media, option.as_ptr());
                if paused {
                    (api.media_add_option)(media, c":start-paused".as_ptr());
                }
            }
            let player = (api.media_player_new_from_media)(media);
            if player.is_null() {
                (api.media_release)(media);
                (api.release)(instance);
                anyhow::bail!("No se pudo preparar la reproducción.");
            }
            let mut mailbox = Box::new(Arc::new(Mutex::new(video::Frames::new(monitor))));
            let opaque = (&mut *mailbox as *mut Mailbox).cast();
            (api.video_set_callbacks)(
                player,
                Some(video::lock),
                Some(video::unlock),
                Some(video::display),
                opaque,
            );
            (api.video_set_format_callbacks)(player, video::setup, video::cleanup);
            let opened = Self {
                api,
                instance,
                media,
                player,
                track_metadata: Default::default(),
                embedded_subtitles: Default::default(),
                subtitle_redraw: Cell::new(false),
                mailbox,
            };
            if target.is_some() {
                opened.set_renderer(target)?;
            }
            opened.set_mute(muted);
            Ok(opened)
        }
    }

    pub fn play(&self) -> Result<()> {
        ensure!(
            unsafe { (self.api.media_player_play)(self.player) } == 0,
            "No se pudo iniciar la reproducción."
        );
        Ok(())
    }

    pub fn frame(&self, after: u64) -> Option<VideoFrame> {
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_after(after)
    }

    pub fn status(&self) -> PlaybackStatus {
        unsafe {
            let state = match (self.api.media_player_get_state)(self.player) {
                0 | 1 => PlayState::Opening,
                2 => PlayState::Buffering,
                3 => PlayState::Playing,
                4 => PlayState::Paused,
                5 => PlayState::Stopped,
                6 => PlayState::Ended,
                _ => PlayState::Error,
            };
            PlaybackStatus {
                state,
                time_ms: (self.api.media_player_get_time)(self.player).max(0),
                length_ms: (self.api.media_player_get_length)(self.player).max(0),
                seekable: (self.api.media_player_is_seekable)(self.player) != 0,
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        unsafe {
            (self.api.media_player_set_pause)(self.player, paused as i32);
        }
    }

    pub fn seek(&self, milliseconds: i64) -> Result<()> {
        let status = self.status();
        ensure!(
            status.seekable,
            "Todavía no se puede avanzar en este archivo."
        );
        let time = if status.length_ms > 0 {
            milliseconds.min(status.length_ms)
        } else {
            milliseconds
        };
        unsafe {
            (self.api.media_player_set_time)(self.player, time.max(0));
        }
        Ok(())
    }

    pub fn set_speed(&self, speed: f32) -> Result<()> {
        ensure!(
            (0.25..=4.0).contains(&speed),
            "Velocidad de reproducción no válida."
        );
        ensure!(
            unsafe { (self.api.media_player_set_rate)(self.player, speed) } == 0,
            "No se pudo cambiar la velocidad."
        );
        Ok(())
    }

    pub fn set_volume(&self, percent: i32) -> Result<()> {
        ensure!(
            (0..=100).contains(&percent),
            "El volumen debe estar entre 0 y 100."
        );
        ensure!(
            unsafe { (self.api.audio_set_volume)(self.player, percent) } == 0,
            "No se pudo cambiar el volumen."
        );
        Ok(())
    }

    pub fn set_mute(&self, mute: bool) {
        unsafe {
            (self.api.audio_set_mute)(self.player, mute as i32);
        }
    }

    pub fn tracks(&self) -> Tracks {
        unsafe {
            let mut audio = self.describe((self.api.audio_get_track_description)(self.player));
            let mut subtitles = self.describe((self.api.video_get_spu_description)(self.player));
            self.track_metadata.borrow_mut().annotate(self, &mut audio, &mut subtitles);
            Tracks {
                audio,
                subtitles,
                audio_id: (self.api.audio_get_track)(self.player),
                subtitle_id: (self.api.video_get_spu)(self.player),
                audio_delay_ms: (self.api.audio_get_delay)(self.player) / 1000,
                subtitle_delay_ms: (self.api.video_get_spu_delay)(self.player) / 1000,
            }
        }
    }

    // The list and all names are allocated and released by libVLC.
    unsafe fn describe(&self, first: *mut Description) -> Vec<Track> {
        let mut tracks = Vec::new();
        let mut item = first;
        unsafe {
            while let Some(description) = item.as_ref() {
                let name = if description.id == -1 {
                    crate::i18n::tr("Desactivados").into()
                } else if description.name.is_null() {
                    crate::i18n::tf("Pista {0}", &[&description.id])
                } else {
                    CStr::from_ptr(description.name)
                        .to_string_lossy()
                        .into_owned()
                };
                tracks.push(Track {
                    id: description.id,
                    name,
                    language: None,
                    description: None,
                    format: None,
                });
                item = description.next;
            }
            if !first.is_null() {
                (self.api.track_description_list_release)(first);
            }
        }
        tracks
    }

    pub fn set_audio(&self, id: i32) -> Result<()> {
        ensure!(
            unsafe { (self.api.audio_set_track)(self.player, id) } == 0,
            "La pista de audio ya no está disponible."
        );
        Ok(())
    }

    pub fn set_subtitle(&self, id: i32) -> Result<()> {
        ensure!(
            unsafe { (self.api.video_set_spu)(self.player, id) } == 0,
            "La pista de subtítulos ya no está disponible."
        );
        self.subtitle_redraw.set(true);
        Ok(())
    }

    pub(crate) fn take_subtitle_redraw(&self) -> bool {
        self.subtitle_redraw.replace(false)
    }

    pub fn add_subtitle(&self, file: &Path, select: bool) -> Result<()> {
        let ext = file
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            file.is_absolute()
                && file.is_file()
                && matches!(ext.as_str(), "srt" | "ass" | "ssa" | "vtt"),
            "Elige un archivo de subtítulos SRT, ASS, SSA o VTT."
        );
        let uri = Url::from_file_path(file)
            .map_err(|_| anyhow::anyhow!("La ruta de subtítulos no es válida."))?;
        let location = CString::new(uri.as_str())?;
        let embedded = self.embedded_subtitles.get().is_none().then(|| unsafe {
            self.describe((self.api.video_get_spu_description)(self.player))
                .into_iter().filter_map(|t| (t.id >= 0).then_some(t.id)).collect()
        });
        ensure!(
            unsafe { (self.api.media_player_add_slave)(self.player, 0, location.as_ptr(), select) }
                == 0,
            "No se pudieron cargar los subtítulos."
        );
        if let Some(ids) = embedded {
            let _ = self.embedded_subtitles.set(ids);
        }
        self.subtitle_redraw.set(true);
        Ok(())
    }
}

impl Drop for NativePlayer {
    fn drop(&mut self) {
        // Stop synchronously on the player worker before freeing callback state or unloading the library.
        unsafe {
            (self.api.media_player_stop)(self.player);
            (self.api.media_player_release)(self.player);
            (self.api.media_release)(self.media);
            (self.api.release)(self.instance);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_read_ahead_depends_on_the_local_files_verified_state() {
        let bounded = [c"--prefetch-buffer-size=256", c"--prefetch-read-size=65536"];
        assert_eq!(prefetch_options(false, false, true), bounded);
        assert!(prefetch_options(true, false, true).is_empty());
        for complete in [true, false] {
            assert_eq!(prefetch_options(complete, true, true), bounded);
            for timed in [true, false] {
                assert!(prefetch_options(complete, timed, false).is_empty());
            }
        }
    }

    #[test]
    fn accepts_only_loopback_media_grants() {
        let token = uuid::Uuid::new_v4();
        assert!(local_media(&format!("http://127.0.0.1:41234/media/{token}")).is_ok());
        for url in [
            format!("https://example.org/media/{token}"),
            format!("http://example.org:41234/media/{token}"),
            format!("http://127.0.0.1:41234/list/{token}"),
            format!("http://user@127.0.0.1:41234/media/{token}"),
            "file:///C:/Windows/win.ini".into(),
        ] {
            assert!(local_media(&url).is_err());
        }
    }
}
