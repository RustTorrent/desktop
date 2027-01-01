use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::player::{Track, Tracks, language::language_tag};

// libVLC exposes the stream language and title. Its user-facing track names
// can be translated or numbered differently on every input.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Main,
    Commentary,
    Description,
    Forced,
    Captions,
    ForcedCaptions,
}

#[derive(Clone, Copy)]
enum TrackKind {
    Audio,
    Subtitle,
}

fn role(kind: TrackKind, title: Option<&str>) -> Option<Role> {
    let title = title.unwrap_or_default().to_lowercase();
    let words: Vec<_> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let contains = |names: &[&str]| words.iter().any(|word| names.contains(word));
    let phrase = |parts: &[&str]| words.windows(parts.len()).any(|window| window == parts);
    let commentary = contains(&[
        "commentary",
        "comentario",
        "comentarios",
        "commentaire",
        "commentaires",
        "kommentar",
        "commento",
        "comentário",
        "comentários",
    ]);
    let description = contains(&[
        "audiodescription",
        "audiodescripción",
        "audiodeskription",
        "audiodescrizione",
        "ad",
    ]) || phrase(&["audio", "description"])
        || phrase(&["audio", "described"])
        || phrase(&["descriptive", "audio"])
        || phrase(&["visually", "impaired"])
        || phrase(&["audio", "descripción"])
        || phrase(&["descripción", "de", "audio"]);
    let forced = contains(&[
        "forced",
        "forzado",
        "forzada",
        "forzados",
        "forzadas",
        "forcé",
        "forcée",
        "forcés",
        "forcées",
        "erzwungen",
    ]);
    let captions = contains(&["sdh", "cc", "captions", "sordos", "sordas", "sourds"])
        || phrase(&["hearing", "impaired"])
        || phrase(&["hard", "of", "hearing"]);
    // A negation or mutually exclusive subtitle labels cannot safely describe
    // the intended role. Let the episode keep its own selection.
    if (forced && contains(&["full", "complete", "completo", "completa", "completos", "completas"]))
        || ((commentary || description || forced || captions)
            && contains(&["no", "not", "non", "without", "sin", "sans", "ohne"]))
    {
        return None;
    }
    match (kind, commentary, description, forced, captions) {
        (_, false, false, false, false) => Some(Role::Main),
        (_, true, false, false, false) => Some(Role::Commentary),
        (TrackKind::Audio, false, true, false, false) => Some(Role::Description),
        (TrackKind::Subtitle, false, false, true, false) => Some(Role::Forced),
        (TrackKind::Subtitle, false, false, false, true) => Some(Role::Captions),
        (TrackKind::Subtitle, false, false, true, true) => Some(Role::ForcedCaptions),
        _ => None,
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
struct Language {
    tag: String,
    role: Role,
}

impl Language {
    fn of(kind: TrackKind, track: &Track) -> Option<Self> {
        Some(Self {
            tag: language_tag(track.language.as_deref()?)?,
            role: role(kind, track.description.as_deref())?,
        })
    }

    fn find(&self, kind: TrackKind, tracks: &[Track]) -> Option<i32> {
        let mut best = 0;
        let mut result = None;
        for track in tracks.iter().filter(|t| t.id >= 0) {
            let Some(candidate) = Self::of(kind, track) else {
                continue;
            };
            if self.role != candidate.role {
                continue;
            }
            // A generic tag may match a regional one. Two different explicit
            // regional variants don't substitute for one another.
            let rank = if self.tag == candidate.tag {
                2
            } else if self.tag.split('-').next() == Some(candidate.tag.as_str())
                || candidate.tag.split('-').next() == Some(self.tag.as_str())
            {
                1
            } else {
                continue;
            };
            if rank > best {
                best = rank;
                result = Some(track.id);
            } else if rank == best {
                result = None;
            }
        }
        result
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Subtitle {
    Off,
    Language(Language),
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
struct Preferences {
    #[serde(skip_serializing_if = "Option::is_none")]
    audio: Option<Language>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtitles: Option<Subtitle>,
}

impl Preferences {
    fn audio_track(tracks: &Tracks, id: i32) -> Option<Language> {
        tracks
            .audio
            .iter()
            .find(|track| track.id == id && id >= 0)
            .and_then(|track| Language::of(TrackKind::Audio, track))
    }

    fn subtitle_track(tracks: &Tracks, id: i32) -> Option<Subtitle> {
        if id == -1 {
            return Some(Subtitle::Off);
        }
        tracks
            .subtitles
            .iter()
            .find(|track| track.id == id && id >= 0)
            .and_then(|track| Language::of(TrackKind::Subtitle, track))
            .map(Subtitle::Language)
    }

    fn current(tracks: &Tracks) -> Self {
        Self {
            audio: Self::audio_track(tracks, tracks.audio_id),
            subtitles: tracks
                .subtitles
                .iter()
                .any(|track| track.id >= 0)
                .then(|| Self::subtitle_track(tracks, tracks.subtitle_id))
                .flatten(),
        }
    }
}

/// The native decoder serializes all changes, including handing one episode
/// over to the next. Nothing is created for transfers without an opt-in.
pub(super) struct Languages {
    path: PathBuf,
    saved: Option<Preferences>,
    pending: Preferences,
}

impl Languages {
    pub(super) fn open(dir: &Path, hash: &str) -> Result<Self> {
        ensure!(
            hash.len() == 40 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid transfer identifier"
        );
        let path = dir.join("track-languages").join(format!("{hash}.json"));
        let saved: Option<Preferences> = match fs::File::open(&path) {
            Ok(file) => match serde_json::from_reader(file) {
                Ok(value) => Some(value),
                Err(error) if error.is_io() => return Err(error.into()),
                Err(_) => None,
            },
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            path,
            pending: saved.clone().unwrap_or_default(),
            saved,
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.saved.is_some()
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.audio.is_some() || self.pending.subtitles.is_some()
    }

    pub(super) fn set_enabled(&mut self, enabled: bool, tracks: &Tracks) -> Result<()> {
        if enabled == self.enabled() {
            return Ok(());
        }
        if enabled {
            let settings = Preferences::current(tracks);
            fs::create_dir_all(self.path.parent().context("Missing profile directory")?)?;
            crate::folders::write_json(&self.path, &settings)?;
            self.saved = Some(settings);
        } else {
            match fs::remove_file(&self.path) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                _ => (),
            }
            self.saved = None;
        }
        self.pending = Preferences::default();
        Ok(())
    }

    fn update(&mut self, edit: impl FnOnce(&mut Preferences)) -> Result<()> {
        if let Some(saved) = &self.saved {
            let mut next = saved.clone();
            edit(&mut next);
            if &next != saved {
                crate::folders::write_json(&self.path, &next)?;
                self.saved = Some(next);
            }
        }
        Ok(())
    }

    pub(super) fn cancel_audio(&mut self) {
        self.pending.audio = None;
    }
    pub(super) fn cancel_subtitle(&mut self) {
        self.pending.subtitles = None;
    }

    pub(super) fn remember_audio(&mut self, tracks: &Tracks, id: i32) -> Result<()> {
        let language = Preferences::audio_track(tracks, id);
        self.update(|next| next.audio = language)
    }

    pub(super) fn remember_subtitle(&mut self, tracks: &Tracks, id: i32) -> Result<()> {
        // An external file, including a verified torrent sidecar, is scoped to
        // the current episode. It must never replace the next episode's choice.
        // A tagged embedded track is an explicit replacement even when its
        // role is ambiguous. In that case discard the stale preference.
        let tagged = tracks.subtitles.iter().any(|track| {
            track.id >= 0 && track.id == id && track.language.is_some()
        });
        if id == -1 || tagged {
            let subtitle = Preferences::subtitle_track(tracks, id);
            self.update(|next| next.subtitles = subtitle)?;
        }
        Ok(())
    }

    pub(super) fn audio(&self, tracks: &Tracks) -> Option<i32> {
        self.pending
            .audio
            .as_ref()?
            .find(TrackKind::Audio, &tracks.audio)
    }

    pub(super) fn subtitle(&self, tracks: &Tracks) -> Option<i32> {
        match self.pending.subtitles.as_ref()? {
            Subtitle::Off => tracks.subtitles.iter().any(|t| t.id >= 0).then_some(-1),
            Subtitle::Language(language) => language.find(TrackKind::Subtitle, &tracks.subtitles),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERIES: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "ffeeddccbbaa99887766554433221100ffeeddcc";

    fn track(id: i32, language: Option<&str>, title: &str) -> Track {
        Track {
            id,
            name: format!("Pista {id}"),
            language: language.map(str::to_owned),
            description: Some(title.to_owned()),
            format: None,
        }
    }

    #[test]
    fn matches_embedded_tags_and_roles_instead_of_ids_or_order() {
        let audio = TrackKind::Audio;
        let subtitle = TrackKind::Subtitle;
        let preferred = Language::of(audio, &track(12, Some("spa"), "Main")).unwrap();
        let mut next = vec![
            track(12, Some("eng"), "Main"),
            track(33, Some("es"), "Director's commentary"),
            track(17, Some("ES-mx"), "Main"),
        ];
        assert_eq!(preferred.find(audio, &next), Some(17));
        next.push(track(4, Some("es"), "Main"));
        assert_eq!(preferred.find(audio, &next), Some(4));
        next.push(track(9, Some("spa"), "Main"));
        assert_eq!(preferred.find(audio, &next), None);

        let regional = Language::of(subtitle, &track(1, Some("pt_BR"), "Forced")).unwrap();
        let match_subtitle = |id, tag, title| regional.find(subtitle, &[track(id, Some(tag), title)]);
        assert_eq!(match_subtitle(2, "pt-PT", "Forced"), None);
        assert_eq!(match_subtitle(5, "por", "Completo"), None);
        assert_eq!(match_subtitle(5, "por", "Forced"), Some(5));
        assert!(Language::of(audio, &track(6, None, "English")).is_none());
        assert!(Language::of(audio, &track(6, Some("und"), "es")).is_none());
        assert!(Language::of(audio, &track(6, Some("es/../en"), "Main")).is_none());
    }

    #[test]
    fn remembers_audio_description_and_forced_captions_across_reordered_episodes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let first = Tracks {
            audio: vec![
                track(1, Some("spa"), "Main"),
                track(2, Some("spa"), "Audio-Description"),
            ],
            subtitles: vec![
                track(3, Some("spa"), "Forced"),
                track(4, Some("spa"), "Forced · SDH"),
            ],
            audio_id: 2,
            subtitle_id: 4,
            ..Default::default()
        };
        Languages::open(tmp.path(), SERIES)?.set_enabled(true, &first)?;
        let next = Tracks {
            audio: vec![
                track(2, Some("es"), "Director’s commentary"),
                track(7, Some("es"), "Visually_impaired"),
                track(9, Some("es"), "Main"),
            ],
            subtitles: vec![
                track(4, Some("es"), "Full"),
                track(1, Some("es"), "CC"),
                track(5, Some("es"), "Forzados / SDH"),
                track(3, Some("es"), "Forced"),
            ],
            ..Default::default()
        };
        let prefs = Languages::open(tmp.path(), SERIES)?;
        assert_eq!(prefs.audio(&next), Some(7));
        assert_eq!(prefs.subtitle(&next), Some(5));
        let mut incomplete = next.clone();
        incomplete.audio.remove(1);
        incomplete.subtitles.remove(2);
        assert_eq!(prefs.audio(&incomplete), None);
        assert_eq!(prefs.subtitle(&incomplete), None);
        Ok(())
    }

    #[test]
    fn legacy_roles_match_whole_words_and_skip_conflicting_labels() -> Result<()> {
        let prefs: Preferences = serde_json::from_str(
            r#"{
                "audio":{"tag":"en","role":"main"},
                "subtitles":{"language":{"tag":"en","role":"captions"}}
            }"#,
        )?;
        let tracks = [
            track(1, Some("eng"), "hearing-impaired"),
            track(2, Some("en"), "Commentary / audio description"),
            track(3, Some("en"), "Non-SDH"),
            track(4, Some("en"), "Forced SDH"),
            track(5, Some("en"), "Broadcast"),
        ];
        assert_eq!(prefs.audio.unwrap().find(TrackKind::Audio, &tracks), Some(5));
        let Some(Subtitle::Language(sub)) = prefs.subtitles else {
            panic!("expected caption preference");
        };
        assert_eq!(sub.find(TrackKind::Subtitle, &tracks), Some(1));
        assert!(role(TrackKind::Subtitle, Some("Full / Forced")).is_none());
        assert!(role(TrackKind::Subtitle, Some("No forzados")).is_none());
        Ok(())
    }

    #[test]
    fn opt_in_is_local_to_one_transfer_and_off_removes_it() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut prefs = Languages::open(tmp.path(), SERIES)?;
        let mut tracks = Tracks {
            audio: vec![
                track(9, Some("eng"), "Main"),
                track(4, Some("spa"), "Local Mix"),
            ],
            subtitles: vec![track(6, Some("fra"), "SDH")],
            audio_id: 4,
            subtitle_id: -1,
            ..Default::default()
        };
        prefs.remember_audio(&tracks, 4)?;
        assert!(!prefs.path.exists());
        prefs.set_enabled(true, &tracks)?;
        let serialized = fs::read_to_string(&prefs.path)?;
        assert!(serialized.contains("\"es\""));
        assert!(!serialized.contains("Local Mix") && !serialized.contains("Pista"));
        assert!(!prefs.pending());
        let mut reopened = Languages::open(tmp.path(), SERIES)?;
        assert_eq!(reopened.audio(&tracks), Some(4));
        assert_eq!(reopened.subtitle(&tracks), Some(-1));
        reopened.remember_subtitle(&tracks, 6)?;
        tracks.subtitles.push(track(70, None, "sidecar.srt"));
        reopened.remember_subtitle(&tracks, 70)?;
        assert_eq!(
            Languages::open(tmp.path(), SERIES)?.subtitle(&tracks),
            Some(6)
        );
        tracks.subtitles.push(track(71, Some("fra"), "Full / Forced"));
        reopened.remember_subtitle(&tracks, 71)?;
        assert_eq!(Languages::open(tmp.path(), SERIES)?.subtitle(&tracks), None);
        assert!(!Languages::open(tmp.path(), OTHER)?.enabled());
        reopened.cancel_audio();
        assert_eq!(reopened.audio(&tracks), None);
        reopened.set_enabled(false, &tracks)?;
        assert!(!prefs.path.exists());
        assert!(!Languages::open(tmp.path(), SERIES)?.enabled());
        Ok(())
    }

    #[test]
    fn unfinished_catalogue_does_not_record_disabled_subtitles() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let early = Tracks {
            subtitle_id: -1,
            ..Default::default()
        };
        let mut prefs = Languages::open(tmp.path(), SERIES)?;
        prefs.set_enabled(true, &early)?;
        let ready = Tracks {
            subtitles: vec![track(4, Some("en"), "")],
            ..early
        };
        assert_eq!(Languages::open(tmp.path(), SERIES)?.subtitle(&ready), None);
        // Clicking the disabled-subtitle entry is an explicit preference even
        // if this particular file hasn't published its embedded tracks yet.
        prefs.remember_subtitle(&ready, -1)?;
        assert_eq!(
            Languages::open(tmp.path(), SERIES)?.subtitle(&ready),
            Some(-1)
        );
        Ok(())
    }
}
