use std::{borrow::Cow, ffi::CStr, ptr, slice, sync::Arc};

use anyhow::{Result, ensure};

use super::{NativePlayer, ffi::ChapterDescription};

#[derive(Clone, Debug)]
pub(crate) struct Chapter {
    pub index: i32,
    pub start_ms: i64,
    pub name: String,
}

impl Chapter {
    pub(crate) fn label(&self) -> Cow<'_, str> {
        if self.name.is_empty() {
            crate::i18n::tf("Capítulo {0}", &[&(i64::from(self.index) + 1)]).into()
        } else {
            self.name.as_str().into()
        }
    }
}

#[derive(Clone)]
pub(crate) struct Chapters {
    pub title: i32,
    pub current: i32,
    pub entries: Arc<[Chapter]>,
    // Positions in entries, sorted by time. The native chapter index remains untouched.
    pub(crate) timed: Arc<[usize]>,
    reported_count: i32,
}

impl Default for Chapters {
    fn default() -> Self {
        Self {
            title: -1,
            current: -1,
            entries: Arc::default(),
            timed: Arc::default(),
            reported_count: -1,
        }
    }
}

impl Chapters {
    pub(crate) fn set_entries(&mut self, entries: Vec<Chapter>) {
        let mut timed: Vec<_> = (0..entries.len()).filter(|&i| entries[i].start_ms >= 0).collect();
        timed.sort_by_key(|&i| entries[i].start_ms);
        timed.dedup_by_key(|i| entries[*i].start_ms);
        self.entries = entries.into();
        self.timed = timed.into();
    }

    pub(crate) fn at_time(&self, ms: i64) -> Option<&Chapter> {
        let end = self.timed.partition_point(|&i| self.entries[i].start_ms <= ms);
        end.checked_sub(1).map(|last| &self.entries[self.timed[last]])
    }

    pub(crate) fn adjacent_boundary(&self, at: i64, forward: bool, duration: i64) -> Option<&Chapter> {
        let next = if forward {
            self.timed.partition_point(|&i| self.entries[i].start_ms <= at)
        } else {
            self.timed.partition_point(|&i| self.entries[i].start_ms < at).checked_sub(1)?
        };
        let chapter = &self.entries[*self.timed.get(next)?];
        (chapter.start_ms < duration).then_some(chapter)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DelayTrack {
    Audio,
    Subtitles,
}

#[derive(Clone, Copy)]
pub(crate) enum DelayChange {
    Earlier,
    Later,
    Reset,
    Set(i64),
}

impl DelayChange {
    fn microseconds(self, current: i64) -> i64 {
        match self {
            Self::Earlier => current.saturating_sub(50_000),
            Self::Later => current.saturating_add(50_000),
            Self::Reset => 0,
            Self::Set(milliseconds) => milliseconds.saturating_mul(1_000),
        }
    }
}

impl NativePlayer {
    pub(crate) fn adjust_delay(&self, track: DelayTrack, change: DelayChange) -> Result<()> {
        let api = &self.api;
        let (get_track, get_delay, set_delay) = match track {
            DelayTrack::Audio => (
                api.audio_get_track,
                api.audio_get_delay,
                api.audio_set_delay,
            ),
            DelayTrack::Subtitles => (
                api.video_get_spu,
                api.video_get_spu_delay,
                api.video_set_spu_delay,
            ),
        };
        unsafe {
            ensure!(get_track(self.player) >= 0, "La pista ya no está activa.");
            let delay = change.microseconds(get_delay(self.player));
            ensure!(
                set_delay(self.player, delay) == 0,
                "No se pudo ajustar el desfase."
            );
        }
        if matches!(track, DelayTrack::Subtitles) {
            self.subtitle_redraw.set(true);
        }
        Ok(())
    }

    pub(crate) fn refresh_chapters(&self, cache: &mut Chapters) -> bool {
        let api = &self.api;
        let (title, count, current) = unsafe {
            (
                (api.media_player_get_title)(self.player),
                (api.media_player_get_chapter_count)(self.player),
                (api.media_player_get_chapter)(self.player),
            )
        };
        let mut changed = cache.current != current;
        cache.current = current;
        if (title, count) != (cache.title, cache.reported_count) {
            if count > 0 {
                if let Some(entries) = self.chapter_descriptions(title) {
                    cache.set_entries(entries);
                    cache.reported_count = count;
                    changed = true;
                } else {
                    // Chapter choices can appear before their descriptions are available.
                    cache.reported_count = -1;
                    changed |= !cache.entries.is_empty();
                    cache.set_entries(Vec::new());
                }
            } else {
                changed |= !cache.entries.is_empty();
                cache.set_entries(Vec::new());
                cache.reported_count = count;
            }
            cache.title = title;
        }
        changed
    }

    fn chapter_descriptions(&self, title: i32) -> Option<Vec<Chapter>> {
        let mut list: *mut *mut ChapterDescription = ptr::null_mut();
        unsafe {
            let count = (self.api.media_player_get_full_chapter_descriptions)(
                self.player,
                title,
                &mut list,
            );
            if count <= 0 || list.is_null() {
                return None;
            }
            let entries = slice::from_raw_parts(list, count as usize)
                .iter()
                .enumerate()
                .filter_map(|(index, item)| {
                    let chapter = item.as_ref()?;
                    let name = if chapter.name.is_null() {
                        String::new()
                    } else {
                        CStr::from_ptr(chapter.name)
                            .to_string_lossy()
                            .trim()
                            .to_owned()
                    };
                    Some(Chapter {
                        index: index as i32,
                        start_ms: chapter.offset_ms,
                        name,
                    })
                })
                .collect();
            (self.api.chapter_descriptions_release)(list, count as u32);
            Some(entries)
        }
    }

    pub(crate) fn select_chapter(&self, title: i32, index: i32) -> Result<()> {
        unsafe {
            ensure!(
                (self.api.media_player_is_seekable)(self.player) != 0,
                "Todavía no se puede avanzar en este archivo."
            );
            ensure!(
                (self.api.media_player_get_title)(self.player) == title
                    && (0..(self.api.media_player_get_chapter_count)(self.player)).contains(&index),
                "El capítulo ya no está disponible."
            );
            (self.api.media_player_set_chapter)(self.player, index);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_keys_follow_distinct_seekable_boundaries_in_time_order() {
        let mut chapters = Chapters::default();
        chapters.set_entries([12_000, -1, 0, 7_201, 7_201, 9_300, 11_000].into_iter().enumerate()
            .map(|(i, start_ms)| Chapter { index: i as i32, start_ms, name: String::new() }).collect());
        let index = |at, forward| chapters.adjacent_boundary(at, forward, 11_000).map(|c| c.index);
        assert_eq!(index(0, false), None);
        assert_eq!(index(7_201, false), Some(2));
        assert_eq!(index(7_202, false), Some(3));
        assert_eq!(index(7_201, true), Some(5));
        assert_eq!(index(9_300, true), None);
        assert_eq!(index(11_000, false), Some(5));
    }

    #[test]
    fn repeated_delay_steps_accumulate_and_reset_in_vlc_units() {
        let delayed = DelayChange::Later.microseconds(DelayChange::Later.microseconds(0));
        assert_eq!(delayed, 100_000);
        assert_eq!(DelayChange::Earlier.microseconds(delayed), 50_000);
        assert_eq!(DelayChange::Earlier.microseconds(0), -50_000);
        assert_eq!(DelayChange::Reset.microseconds(-50_000), 0);
    }
}
