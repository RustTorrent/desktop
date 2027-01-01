use super::{MatchKind, MediaName, RankedMedia, Series, eligible_subtitle, episode, language_suffix, split, words};
use crate::engine::{FileRow, MediaKind, media_kind};
use crate::imports::PreviewFile;
use std::{collections::HashMap, path::Path};

// Keys narrow the ambiguity check to names and episodes a subtitle can actually
// identify. A full torrent may have thousands of unrelated video/subtitle pairs.
#[derive(Default)]
struct VideoNames<'a> {
    stems: HashMap<&'a str, Vec<usize>>,
    episodes: HashMap<u32, Vec<usize>>,
}

impl<'a> VideoNames<'a> {
    fn insert(&mut self, slot: usize, video: &RankedMedia<'a>) {
        self.stems.entry(&video.name.stem).or_default().push(slot);
        if let Some(tag) = &video.episode {
            self.episodes.entry(tag.number).or_default().push(slot);
        }
    }

    fn search(&self, query: &mut Search<'_, '_>) -> bool {
        let subtitle = query.subtitle;
        let numbered = |name: &str| episode(name).and_then(|tag| self.episodes.get(&tag.number));

        let mut prefix = subtitle.stem.as_str();
        if query.consider(self.stems.get(prefix)) { return true; }
        if query.best < MatchKind::LanguageSuffix as u8 { return false; }
        while let Some((rest, last)) = prefix.rsplit_once(' ') {
            if !language_suffix(last) { break; }
            if query.consider(self.stems.get(rest)) { return true; }
            prefix = rest;
        }
        if query.best >= MatchKind::Episode as u8 && query.consider(numbered(&subtitle.stem)) { return true; }
        if query.best >= MatchKind::NamedFolder as u8 && language_suffix(&subtitle.stem) {
            let folder = words(split(&subtitle.folder).1);
            return query.consider(self.stems.get(folder.as_str()))
                || (query.best >= MatchKind::EpisodeFolder as u8 && query.consider(numbered(&folder)));
        }
        false
    }
}

// A single-video lookup starts with its known score and stops at the first
// competitor. A batch lookup can still find a closer match after an early tie.
struct Search<'a, 'media> {
    ranked: &'a [RankedMedia<'media>],
    subtitle: &'a MediaName,
    best: u8,
    owner: Option<usize>,
    single: bool,
}

impl Search<'_, '_> {
    fn consider(&mut self, slots: Option<&Vec<usize>>) -> bool {
        let Some(slots) = slots else { return false };
        for &slot in slots {
            // Stem, episode and directory lookups can all reach the same video.
            if self.owner == Some(slot) { continue; }
            let Some(score) = self.ranked[slot].score(self.subtitle) else { continue };
            if score > self.best { continue; }
            if self.single || (score == self.best && score == MatchKind::Exact as u8) {
                return true;
            }
            self.owner = (score < self.best).then_some(slot);
            self.best = score;
        }
        false
    }
}

struct VideoIndex<'a> {
    ranked: Vec<RankedMedia<'a>>,
    nearby: HashMap<&'a str, VideoNames<'a>>,
}

impl<'a> VideoIndex<'a> {
    fn new(videos: &'a [MediaName], series: &Series) -> Self {
        let ranked: Vec<_> = videos.iter().map(|name| RankedMedia::new(name, series)).collect();
        let mut nearby = HashMap::<&str, VideoNames<'_>>::new();
        for (slot, video) in ranked.iter().enumerate() {
            let folder = video.name.folder.as_str();
            nearby.entry(folder).or_default().insert(slot, video);
            if !folder.is_empty() {
                // Sibling Subs directories may also serve a file in a child folder.
                nearby.entry(split(folder).0).or_default().insert(slot, video);
            }
        }
        Self { ranked, nearby }
    }

    fn unique_match(&self, subtitle: &MediaName, selected: Option<(usize, u8)>) -> Option<(usize, u8)> {
        let mut query = Search {
            ranked: &self.ranked,
            subtitle,
            best: selected.map_or(u8::MAX, |(_, score)| score),
            owner: selected.map(|(slot, _)| slot),
            single: selected.is_some(),
        };
        let mut rejected_in = |dir: &str| self.nearby.get(dir).is_some_and(|local| local.search(&mut query));
        let mut folder = subtitle.folder.as_str();
        if rejected_in(folder) { return None; }
        while !folder.is_empty() {
            let (parent, last) = split(folder);
            if matches!(last, "subs" | "subtitles") && rejected_in(parent) { return None; }
            folder = parent;
        }
        query.owner.map(|slot| (slot, query.best))
    }
}

/// For each normalized subtitle path in the player, return its unique video's
/// torrent index and match quality. Skipped videos still compete for ownership.
pub(crate) fn playback_owners<'a>(
    files: &[FileRow],
    subtitles: impl ExactSizeIterator<Item = &'a str>,
) -> Vec<Option<(usize, u8)>> {
    if subtitles.len() == 0 { return Vec::new(); }
    let (indices, videos): (Vec<_>, Vec<_>) = files.iter()
        .filter(|file| file.playable && file.bytes > 0 && !file.mime.starts_with("audio/"))
        .map(|file| (file.index, MediaName::new(&file.path)))
        .unzip();
    let series = Series::from_videos(&videos);
    let index = VideoIndex::new(&videos, &series);
    subtitles.map(|path| {
        let (slot, score) = index.unique_match(&MediaName::from_normalized(path), None)?;
        Some((indices[slot], score))
    }).collect()
}

fn video_file(file: &PreviewFile) -> bool {
    file.bytes > 0 && media_kind(Path::new(&file.path)) == Some(MediaKind::Video)
}

/// Returns positions in the original file slice. A subtitle must have one best
/// video among all files in the torrent, including videos currently unchecked.
pub(crate) fn companions_for_video(files: &[PreviewFile], video_position: usize) -> Vec<usize> {
    if !files.get(video_position).is_some_and(video_file) {
        return Vec::new();
    }
    companions(files, Some(video_position))
}

/// Positions of all subtitles with a unique owner, in preview order.
pub(crate) fn companions_for_all_videos(files: &[PreviewFile]) -> Vec<usize> {
    companions(files, None)
}

fn companions(files: &[PreviewFile], video_position: Option<usize>) -> Vec<usize> {
    let mut subtitles = files.iter().enumerate()
        .filter(|(_, f)| eligible_subtitle(&f.path, f.bytes)).peekable();
    if subtitles.peek().is_none() { return Vec::new(); }

    let mut videos = Vec::new();
    let mut selected_slot = None;
    for (pos, file) in files.iter().enumerate().filter(|(_, f)| video_file(f)) {
        if video_position == Some(pos) { selected_slot = Some(videos.len()); }
        videos.push(MediaName::new(&file.path));
    }
    if videos.is_empty() { return Vec::new(); }
    let series = Series::from_videos(&videos);
    let selected = selected_slot.map(|slot| (slot, RankedMedia::new(&videos[slot], &series)));

    // Build the index once, and skip it entirely if no subtitle matches the
    // requested video. Keep only the current subtitle's normalized name.
    let mut index = None;
    subtitles.filter_map(|(pos, f)| {
        let name = MediaName::new(&f.path);
        let seed = match &selected {
            Some((slot, video)) => Some((*slot, video.score(&name)?)),
            None => None,
        };
        let lookup = index.get_or_insert_with(|| VideoIndex::new(&videos, &series));
        lookup.unique_match(&name, seed).map(|_| pos)
    }).collect()
}

#[cfg(test)]
mod tests;
