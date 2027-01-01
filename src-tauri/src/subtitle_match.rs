use crate::engine::{MAX_SUBTITLE_BYTES, subtitle_path};
use std::borrow::{Borrow, Cow};
use std::collections::{HashMap, HashSet};
use std::path::Path;

mod companions;
pub(crate) use companions::{companions_for_all_videos, companions_for_video, playback_owners};

pub(crate) fn eligible_subtitle(path: &str, bytes: u64) -> bool {
    (1..=MAX_SUBTITLE_BYTES).contains(&bytes) && subtitle_path(Path::new(path))
}

pub(crate) struct MediaName {
    folder: String,
    stem: String,
}

impl MediaName {
    pub(crate) fn new(path: &str) -> Self {
        Self::from_normalized(&path.replace('\\', "/").to_lowercase())
    }

    pub(crate) fn from_normalized(path: &str) -> Self {
        let (folder, name) = split(path);
        Self { folder: folder.to_owned(), stem: stem(name) }
    }
}

#[derive(Default)]
pub(crate) struct Series {
    ambiguous: HashSet<(String, u32, u32)>,
}

impl Series {
    pub(crate) fn from_videos(videos: impl IntoIterator<Item = impl Borrow<MediaName>>) -> Self {
        let mut series = Self::default();
        let mut prefixes = HashMap::new();
        for item in videos {
            let video = item.borrow();
            let Some(tag) = episode(&video.stem) else { continue };
            let Some(season) = tag.season else { continue };
            let key = (episode_root(&video.folder).to_owned(), season, tag.number);
            let prefix = prefixes.entry(key.clone()).or_insert_with(|| tag.prefix.to_string());
            if prefix.as_str() != tag.prefix {
                series.ambiguous.insert(key);
            }
        }
        series
    }
}

pub(crate) struct RankedMedia<'a> {
    name: &'a MediaName,
    episode: Option<Episode<'a>>,
    ambiguous: bool,
}

// Each kind leaves room for a same-folder, nested or sibling match.
#[repr(u8)]
#[derive(Clone, Copy)]
enum MatchKind {
    Exact = 0,
    LanguageSuffix = 3,
    NamedFolder = 6,
    Episode = 9,
    EpisodeFolder = 12,
}

impl<'a> RankedMedia<'a> {
    pub(crate) fn new(name: &'a MediaName, series: &Series) -> Self {
        let tag = episode(&name.stem);
        let ambiguous = tag.as_ref().and_then(|t| t.season.map(|s| (s, t.number)))
            .is_some_and(|(s, n)| series.ambiguous.contains(&(episode_root(&name.folder).to_owned(), s, n)));
        Self {name, episode: tag, ambiguous}
    }

    pub(crate) fn score(&self, subtitle: &MediaName) -> Option<u8> {
        let folder = &self.name.folder;
        let media_stem = self.name.stem.as_str();
        if media_stem.is_empty() || subtitle.stem.is_empty() {
            return None;
        }
        let distance = proximity(folder, &subtitle.folder)?;
        let kind = if subtitle.stem == media_stem {
            MatchKind::Exact
        } else if subtitle.stem.strip_prefix(media_stem)
            .and_then(|suffix| suffix.strip_prefix(' ')).is_some_and(language_suffix) {
            MatchKind::LanguageSuffix
        } else if let Some(tier) = language_folder_tier(
            subtitle, folder, media_stem, self.episode.as_ref(), self.ambiguous,
        ) {
            tier
        } else if self.episode.as_ref().zip(episode(&subtitle.stem))
            .is_some_and(|(media, candidate)| {
                media.number == candidate.number
                    && (media.season.is_none() || candidate.season.is_none() || media.season == candidate.season)
                    && (media.prefix == candidate.prefix || candidate.prefix.is_empty() || media.prefix.is_empty())
            }) {
            MatchKind::Episode
        } else {
            return None;
        };
        Some(kind as u8 + distance)
    }
}

pub(crate) fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn under_subtitles<'a>(dir: &'a str, base: &str) -> Option<&'a str> {
    let relative = if base.is_empty() {
        dir
    } else {
        dir.strip_prefix(base)?.strip_prefix('/')?
    };
    let (first, rest) = relative.split_once('/').unwrap_or((relative, ""));
    matches!(first, "subs" | "subtitles").then_some(rest)
}

fn episode_root(folder: &str) -> &str {
    let (parent, name) = split(folder);
    if matches!(name, "video" | "videos" | "movies") { parent } else { folder }
}

// A bare language filename only identifies the episode when its containing folder
// belongs to this video or to the corresponding Subs/Subtitles tree.
fn subtitle_episode_folder<'a>(media: &str, subtitles: &'a str) -> Option<&'a str> {
    if media == subtitles { return Some(split(subtitles).1); }
    let episode = under_subtitles(subtitles, media).or_else(|| {
        let (parent, name) = split(media);
        let relative = under_subtitles(subtitles, parent)?;
        if matches!(name, "video" | "videos" | "movies") { Some(relative) }
        else { relative.strip_prefix(name)?.strip_prefix('/') }
    })?;
    (!episode.is_empty() && !episode.contains('/')).then_some(episode)
}

fn language_folder_tier(
    entry: &MediaName, media_folder: &str, media_stem: &str, tag: Option<&Episode<'_>>, ambiguous: bool,
) -> Option<MatchKind> {
    if !language_suffix(&entry.stem) {
        return None;
    }
    let name = words(subtitle_episode_folder(media_folder, &entry.folder)?);
    if name == media_stem && (!ambiguous || tag.is_some_and(|e| !e.prefix.is_empty())) {
        return Some(MatchKind::NamedFolder);
    }
    let current = tag?;
    let season = current.season?;
    let candidate = episode(&name)?;
    let same_series = if candidate.prefix.is_empty() { !ambiguous } else { candidate.prefix == current.prefix };
    (candidate.season == Some(season) && candidate.number == current.number && same_series)
        .then_some(MatchKind::EpisodeFolder)
}

fn proximity(media: &str, subtitles: &str) -> Option<u8> {
    if media == subtitles {
        return Some(0);
    }
    if under_subtitles(subtitles, media).is_some() {
        return Some(1);
    }
    let (parent, folder) = split(media);
    let sibling = under_subtitles(subtitles, parent)?;
    (!media.is_empty()
        && (sibling.is_empty()
            || matches!(folder, "video" | "videos" | "movies")
            || sibling.split('/').next() == Some(folder)))
    .then_some(2)
}

fn stem(name: &str) -> String {
    words(name.rsplit_once('.').map_or(name, |(stem, _)| stem))
}

fn words(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn language_suffix(suffix: &str) -> bool {
    !suffix.is_empty()
        && suffix.split_whitespace().all(|part| {
            ((part.len() == 2 || part.len() == 3) && part.bytes().all(|c| c.is_ascii_alphabetic()))
                || matches!(
                    part,
                    "419"
                        | "hans"
                        | "hant"
                        | "forced"
                        | "default"
                        | "hearing"
                        | "impaired"
                        | "english"
                        | "spanish"
                        | "español"
                        | "french"
                        | "français"
                        | "german"
                        | "italian"
                        | "portuguese"
                        | "latino"
                        | "castellano"
                        | "commentary"
                )
        })
}

struct Episode<'a> {
    prefix: Cow<'a, str>,
    season: Option<u32>,
    number: u32,
}

// In the shorthand 1x123 only the episode has three digits. Two large
// dimensions (including 720x576 or 1920x1080) describe the picture instead.
fn resolution(word: &str) -> bool {
    word.split_once('x').is_some_and(|(width, height)| {
        [width, height].iter().all(|part| {
            part.trim_start_matches('0').len() >= 3 && part.bytes().all(|c| c.is_ascii_digit())
        })
    })
}

fn episode(stem: &str) -> Option<Episode<'_>> {
    let mut words = stem.split_whitespace();
    let mut offset = 0;
    let mut has_resolution = false;
    while let Some(word) = words.next() {
        if resolution(word) {
            has_resolution = true;
            offset += word.len() + 1;
            continue;
        }
        let (season, number) = if let Some((s, e)) = word
            .strip_prefix('s')
            .and_then(|s| s.split_once('e'))
            .filter(|(s, _)| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        {
            (Some(s.parse::<u32>().ok()?), e.parse().ok())
        } else if let Some((s, e)) = word
            .split_once('x')
            .filter(|(s, _)| s.bytes().all(|c| c.is_ascii_digit()) && !s.is_empty())
        {
            (Some(s.parse().ok()?), e.parse().ok())
        } else if let Some(season) = word.strip_prefix('s').and_then(|s| s.parse().ok()) {
            (Some(season), words.clone().next().and_then(|s| s.strip_prefix('e')?.parse().ok()))
        } else if matches!(word, "episode" | "episodio" | "ep" | "e") {
            (None, words.clone().next().and_then(|s| s.parse().ok()))
        } else {
            (
                None,
                word.strip_prefix("ep")
                    .or_else(|| word.strip_prefix('e'))
                    .and_then(|s| s.parse().ok()),
            )
        };
        if let Some(number) = number {
            // Keep the full stem for exact edition matches. Only the episode
            // fallback needs to compare a title with a differently tagged copy.
            let title = stem[..offset].trim_end();
            let prefix = if has_resolution {
                Cow::Owned(title.split_whitespace().filter(|part| !resolution(part)).collect::<Vec<_>>().join(" "))
            } else {
                Cow::Borrowed(title)
            };
            return Some(Episode { prefix, season, number });
        }
        offset += word.len() + 1;
    }
    None
}
