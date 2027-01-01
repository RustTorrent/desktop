use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::ffi::{CStr, c_char};
use std::ptr;
use std::time::{Duration, Instant};

use super::{
    NativePlayer, Track,
    ffi::{Api, AudioTrack, Handle, MediaTrack},
};

// libvlc_track_type_t in libvlc_media.h.
const AUDIO: i32 = 0;
const TEXT: i32 = 2;
const MAX_STREAMS: u32 = 4096;

#[derive(Default)]
struct Tags {
    language: Option<String>,
    description: Option<String>,
    format: Option<String>,
}

#[derive(Default)]
pub(super) struct Cache {
    streams: HashMap<(i32, i32), Tags>,
    refreshed: Option<Instant>,
}

impl Cache {
    pub(super) fn annotate(
        &mut self,
        player: &NativePlayer,
        audio: &mut [Track],
        subtitles: &mut [Track],
    ) {
        let eligible = |kind, id| {
            id >= 0
                && (kind != TEXT
                    || player
                        .embedded_subtitles
                        .get()
                        .is_none_or(|ids| ids.contains(&id)))
        };
        let offered = audio
            .iter()
            .map(|t| (AUDIO, t.id))
            .chain(subtitles.iter().map(|t| (TEXT, t.id)))
            .filter(|&(kind, id)| eligible(kind, id));
        if offered.clone().next().is_none() {
            return;
        }

        // The ES menu can appear before the demuxer publishes the tags. Retry
        // promptly while a selectable language is missing; stable tracks only
        // need an occasional refresh (some containers update their metadata).
        let missing = offered
            .clone()
            .any(|key| self.streams.get(&key).is_none_or(|s| s.language.is_none()));
        let interval = if missing {
            Duration::from_millis(350)
        } else {
            Duration::from_secs(15)
        };
        if self.refreshed.is_none_or(|last| last.elapsed() >= interval) {
            self.streams = read_streams(&player.api, player.media);
            self.refreshed = Some(Instant::now());
        }
        self.apply(AUDIO, audio, None);
        self.apply(TEXT, subtitles, player.embedded_subtitles.get());
    }

    fn apply(&self, kind: i32, tracks: &mut [Track], allowed: Option<&HashSet<i32>>) {
        for track in tracks {
            if allowed.is_some_and(|ids| !ids.contains(&track.id)) {
                continue;
            }
            if let Some(tags) = self.streams.get(&(kind, track.id)) {
                track.language.clone_from(&tags.language);
                track.description.clone_from(&tags.description);
                track.format.clone_from(&tags.format);
            }
        }
    }
}

fn read_streams(api: &Api, media: Handle) -> HashMap<(i32, i32), Tags> {
    let mut first: *mut *mut MediaTrack = ptr::null_mut();
    let count = unsafe { (api.media_tracks_get)(media, &mut first) };
    let mut tags = HashMap::new();
    if !first.is_null() {
        // VLC owns the array, each pointer and the strings until the matching
        // release. Always pass the original count back, even if we skip it.
        unsafe {
            if count <= MAX_STREAMS {
                for &raw in std::slice::from_raw_parts(first, count as usize) {
                    let Some(entry) = raw.as_ref() else { continue };
                    if entry.id < 0 || !matches!(entry.kind, AUDIO | TEXT) {
                        continue;
                    }
                    match tags.entry((entry.kind, entry.id)) {
                        Entry::Vacant(v) => {
                            v.insert(stream_tags(entry, api.media_get_codec_description));
                        }
                        Entry::Occupied(mut existing) => {
                            // Contradictory ES identifiers cannot safely identify a track.
                            existing.insert(Tags::default());
                        }
                    }
                }
            }
            (api.media_tracks_release)(first, count);
        }
    }
    tags
}

// The union and its strings belong to the current media_tracks_get result.
// Copy the reported channel count without guessing speaker placement.
unsafe fn stream_tags(
    entry: &MediaTrack,
    codec_description: unsafe extern "C" fn(i32, u32) -> *const c_char,
) -> Tags {
    let channels = if entry.kind == AUDIO {
        unsafe { entry.details.cast::<AudioTrack>().as_ref() }
            .map(|audio| audio.channels)
            .filter(|&count| count > 0)
            .map(|count| match count {
                1 => crate::i18n::tr("1 canal").to_owned(),
                _ => crate::i18n::tf("{0} canales", &[&count]),
            })
    } else {
        None
    };
    let codec = if entry.kind == TEXT && entry.codec.to_ne_bytes() == *b"subt" {
        Some(crate::i18n::tr("Subtítulos de texto").to_owned())
    } else {
        unsafe { copy_tag(codec_description(entry.kind, entry.codec), 160) }
    };
    let format = match (channels, codec) {
        (Some(channels), Some(codec)) => Some(format!("{channels} · {codec}")),
        (channels, codec) => channels.or(codec),
    };
    Tags {
        language: unsafe { copy_tag(entry.language, 64) },
        description: unsafe { copy_tag(entry.description, 512) },
        format,
    }
}

unsafe fn copy_tag(raw: *const c_char, limit: usize) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(raw) }.to_str().ok()?.trim();
    (!text.is_empty() && text.len() <= limit).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i32) -> Track {
        Track {
            id,
            name: format!("Track {id}"),
            language: None,
            description: None,
            format: None,
        }
    }

    #[test]
    fn native_stream_info_keeps_format_separate_from_language_and_role_evidence() {
        unsafe extern "C" fn codec(kind: i32, code: u32) -> *const c_char {
            match (kind, code.to_ne_bytes()) {
                (AUDIO, [b'u', b'8', b' ', b' ']) => c"PCM U8".as_ptr(),
                (TEXT, [b's', b'u', b'b', b't']) => c"Text subtitles with various tags".as_ptr(),
                _ => ptr::null(),
            }
        }
        let mut channels = AudioTrack { channels: 6, rate: 48_000 };
        // Mirror the native MKV demuxer's C result before media_tracks_release.
        let mut raw: MediaTrack = unsafe { std::mem::zeroed() };
        raw.kind = AUDIO;
        raw.codec = u32::from_ne_bytes(*b"u8  ");
        raw.language = c"es-MX".as_ptr();
        raw.description = c"Audio-Description".as_ptr();
        raw.details = ptr::from_mut(&mut channels).cast();
        let tags = unsafe { stream_tags(&raw, codec) };
        assert_eq!(tags.language.as_deref(), Some("es-MX"));
        assert_eq!(tags.description.as_deref(), Some("Audio-Description"));
        assert_eq!(tags.format.unwrap(), format!("{} · PCM U8", crate::i18n::tf("{0} canales", &[&6])));

        raw.kind = TEXT;
        raw.codec = u32::from_ne_bytes(*b"subt");
        raw.details = ptr::null_mut();
        raw.description = ptr::null();
        let tags = unsafe { stream_tags(&raw, codec) };
        assert!(tags.description.is_none());
        assert_eq!(tags.format.as_deref(), Some(crate::i18n::tr("Subtítulos de texto")));

        raw.codec = 0;
        assert!(unsafe { stream_tags(&raw, codec) }.format.is_none());
    }

    #[test]
    fn matches_elementary_stream_kind_and_id_and_excludes_attached_subtitles() {
        let mut cache = Cache::default();
        for (kind, id, language) in [(AUDIO, 0, "fra"), (TEXT, 0, "eng"), (TEXT, 5, "spa")] {
            cache.streams.insert(
                (kind, id),
                Tags {
                    language: Some(language.to_owned()),
                    description: None,
                    format: None,
                },
            );
        }
        let mut audio = [track(-1), track(5), track(0)];
        let mut text = [track(5), track(0), track(-1)];
        cache.apply(AUDIO, &mut audio, None);
        cache.apply(TEXT, &mut text, Some(&HashSet::from([0])));
        assert_eq!(audio.map(|t| t.language), [None, None, Some("fra".into())]);
        assert_eq!(text.map(|t| t.language), [None, Some("eng".into()), None]);
    }
}
