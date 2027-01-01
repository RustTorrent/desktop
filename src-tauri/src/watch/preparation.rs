use std::time::{Duration, Instant};

use librqbit::NextFilePreparation;

use super::Watch;
use crate::{
    WatchFile,
    player::{PlayState, PlaybackStatus},
    stream::{ReadActivity, TransferState},
};

const LEAD_MS: i64 = 30_000;
// VLC may advance its clock in steps of roughly 1.5 seconds.
const STILL: Duration = Duration::from_secs(2);

// MP4-family containers can store their sample tables at the end, even
// for audio-only tracks. This is a bounded hint, not a claim that the index
// fits here. The active decoder can still request any missing bytes.
fn next_tail_bytes(name: &str, audio_only: bool) -> u64 {
    let extension = std::path::Path::new(name).extension().and_then(|s| s.to_str());
    if extension.is_some_and(|ext| {
        ["m4a", "m4b", "mp4", "m4v", "mov"].iter().any(|kind| ext.eq_ignore_ascii_case(kind))
    }) {
        256 * 1024
    } else {
        u64::from(!audio_only)
    }
}

#[derive(Default)]
pub(super) struct AutoplayPreparation {
    motion: Motion,
    active: Option<(usize, NextFilePreparation)>,
}

#[derive(Default)]
struct Motion {
    sample: Option<(i64, Instant)>,
    moving: bool,
}

impl Motion {
    fn observe(&mut self, at: i64, now: Instant) -> bool {
        match self.sample {
            Some((last, changed)) if at >= last && now.saturating_duration_since(changed) < STILL => {
                if at > last {
                    self.moving = true;
                    self.sample = Some((at, now));
                }
            }
            _ => {
                self.moving = false;
                self.sample = Some((at, now));
            }
        }
        self.moving
    }
}

impl AutoplayPreparation {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn update(&mut self, candidate: Option<(&WatchFile, i64)>, now: Instant, reads: &ReadActivity) {
        let Some((file, at)) = candidate else {
            self.clear();
            return;
        };
        if !self.motion.observe(at, now) {
            self.active = None;
            return;
        }
        if self.active.as_ref().is_some_and(|(index, guard)| {
            *index == file.index && guard.progress().is_some()
        }) {
            return;
        }
        self.active = reads.prepare_next_file(file.index, next_tail_bytes(&file.name, file.audio_only))
            .map(|guard| (file.index, guard));
    }
}

fn closing_position(status: PlaybackStatus, presented: i64, speed: f32) -> Option<i64> {
    // A 30-second preparation window covers a minute of video at 2x.
    // Only a decoder-confirmed speed changes the window.
    let rate = if (0.5..=2.0).contains(&speed) { speed } else { 1.0 };
    let lead = (LEAD_MS as f64 * f64::from(rate)).round() as i64;
    (status.state == PlayState::Playing && status.seekable
        && (0..status.length_ms).contains(&presented)
        && status.length_ms - presented <= lead)
        .then_some(presented)
}

impl Watch {
    // Run at the read-activity cadence. Use the last local presentation so a
    // projected seek, a paused preview or an advancing UI clock cannot arm it.
    pub(super) fn update_next_file_preparation(&mut self, now: Instant, state: Option<TransferState>, reads: &ReadActivity) {
        let next = self.queue.next().map(|pos| self.queue.items[pos].as_ref());
        let position = self.status.zip(self.local_timeline.last_presented)
            .and_then(|(s, at)| closing_position(s, at, self.speed));
        let eligible = self.options.autoplay && state == Some(TransferState::Downloading)
            && self.pending_seek.is_none() && self.pause_request != Some(true)
            && self.resume_at.is_none() && self.failure.is_none()
            && self.reading.notice.is_none() && !self.reading.waiting_preview
            && !self.reading.buffer.is_some_and(|reserve| reserve.holding);
        let candidate = next.zip(position).filter(|_| eligible && reads.permits_eof());
        self.preparation.update(candidate, now, reads);
    }

    pub(super) fn next_file_preparation(&self) -> Option<(&str, u32, u32)> {
        let (index, guard) = self.preparation.active.as_ref()?;
        let file = &self.queue.items[self.queue.next()?];
        if file.index != *index { return None; }
        let (verified, total) = guard.progress()?;
        Some((&file.name, verified, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_track_reserves_an_index_by_container_not_by_audio_alone() {
        for name in ["Album/01.M4A", "book.M4b", "film.mp4", "clip.MOV", "clip.m4v"] {
            for audio_only in [true, false] {
                assert_eq!(next_tail_bytes(name, audio_only), 256 * 1024);
            }
        }
        for name in ["take.mp4.wav", "a.m4a/song.flac", "track", "01.MP3"] {
            assert_eq!(next_tail_bytes(name, true), 0);
        }
        assert_eq!(next_tail_bytes("clip.avi", false), 1);
        assert_eq!(next_tail_bytes("movie.mkv", false), 1);
    }

    #[test]
    fn preparation_uses_real_playback_time_at_every_player_speed() {
        let status = PlaybackStatus {
            state: PlayState::Playing,
            time_ms: 88_000,
            length_ms: 90_000,
            seekable: true,
        };
        for (speed, start) in [
            (0.5, 75_000), (0.75, 67_500), (1.0, 60_000), (1.25, 52_500),
            (1.5, 45_000), (1.75, 37_500), (2.0, 30_000),
        ] {
            assert_eq!(closing_position(status, start - 1, speed), None);
            assert_eq!(closing_position(status, start, speed), Some(start));
            assert_eq!(closing_position(status, 90_000, speed), None);
        }
        for speed in [0.0, -1.0, 3.0, f32::NAN, f32::INFINITY] {
            assert_eq!(closing_position(status, 59_999, speed), None);
            assert_eq!(closing_position(status, 60_000, speed), Some(60_000));
        }
        let paused = PlaybackStatus { state: PlayState::Paused, ..status };
        let live = PlaybackStatus { seekable: false, ..status };
        assert_eq!(closing_position(paused, 50_000, 2.0), None);
        assert_eq!(closing_position(live, 50_000, 2.0), None);
    }

    #[test]
    fn only_the_presented_position_enters_the_last_thirty_seconds() {
        let s = PlaybackStatus { state: PlayState::Playing, time_ms: 85_000, length_ms: 90_000, seekable: true };
        assert_eq!(closing_position(s, 59_999, 1.0), None);
        assert_eq!(closing_position(s, 60_000, 1.0), Some(60_000));
        assert_eq!(closing_position(s, 90_000, 1.0), None);
        assert_eq!(closing_position(s, -1, 1.0), None);
        for state in [PlayState::Opening, PlayState::Paused, PlayState::Buffering, PlayState::Ended] {
            assert_eq!(closing_position(PlaybackStatus { state, ..s }, 70_000, 1.0), None);
        }
        assert_eq!(closing_position(PlaybackStatus { length_ms: 0, ..s }, 0, 1.0), None);
        assert_eq!(closing_position(PlaybackStatus { length_ms: 12_000, ..s }, 500, 1.0), Some(500));
    }

    #[test]
    fn preparation_requires_motion_again_after_a_stall_seek_or_cancel() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut warmup = AutoplayPreparation::default();
        assert!(!warmup.motion.observe(15_000, at(0)));
        assert!(!warmup.motion.observe(15_000, at(100)));
        assert!(warmup.motion.observe(15_400, at(400)));
        assert!(warmup.motion.observe(15_400, at(1_950)));
        assert!(!warmup.motion.observe(15_400, at(2_400)));
        assert!(warmup.motion.observe(15_700, at(2_600)));
        assert!(!warmup.motion.observe(6_000, at(2_800)));
        assert!(warmup.motion.observe(6_250, at(3_000)));
        warmup.clear();
        assert!(!warmup.motion.observe(11_000, at(3_200)));
    }

    #[tokio::test]
    async fn the_active_file_tracks_live_queue_edits_and_a_fast_pause_and_resume() -> anyhow::Result<()> {
        use sha1w::{ISha1, Sha1};

        let dir = tempfile::tempdir()?;
        let downloads = dir.path().join("data");
        let engine = crate::engine::Engine::new(downloads.clone(), dir.path().join("state"), false).await?;
        let mut media = concat!("d4:infod5:filesld6:lengthi16384e4:pathl5:a.waveed6:lengthi1e4:pathl5:b.wavee",
            "d6:lengthi1e4:pathl5:c.waveee4:name5:Atlas12:piece lengthi16384e6:pieces40:").as_bytes().to_vec();
        let first_piece = vec![1; 16384];
        let mut digest = Sha1::new();
        digest.update(&first_piece);
        media.extend(digest.finish());
        media.extend_from_slice(b"abcdefghijklmnopqrstee");
        let hash = librqbit::torrent_from_bytes(&media)?.info_hash.as_string();
        std::fs::create_dir_all(downloads.join(&hash))?;
        std::fs::write(downloads.join(&hash).join("a.wav"), first_piece)?;
        let id = engine.import_prepared(media.clone(), None, vec![], false, None).await?.id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let files = engine.set_files_wanted(id, &hash, vec![0], false).await?;
        let queue = super::super::Queue::from_files(id, &hash, &files, &[0, 1, 2], Some(0)).unwrap();
        assert!(queue.current_excluded);
        let second = &queue.items[queue.next().unwrap()];
        assert_eq!(second.index, 1);
        let third = &queue.items[2];
        let (_, reads) = engine.observed_media_url(id, 0, &second.hash).await?;
        assert!(reads.complete_at_open());
        let mut preparation = AutoplayPreparation::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        preparation.update(Some((second, 14_500)), at(0), &reads);
        assert!(preparation.active.is_none());
        preparation.update(Some((second, 15_000)), at(500), &reads);
        assert_eq!(preparation.active.as_ref().unwrap().1.progress(), Some((0, 1)));
        engine.pause(id).await?;
        engine.resume(id).await?;
        assert_eq!(preparation.active.as_ref().unwrap().1.progress(), None);
        preparation.update(Some((second, 15_500)), at(1_000), &reads);
        assert_eq!(preparation.active.as_ref().unwrap().1.progress(), Some((0, 1)));
        let (_, partial_read) = engine.observed_media_url(id, second.index, &hash).await?;
        engine.set_files_wanted(id, &hash, vec![second.index], false).await?;
        assert!(partial_read.revoked() && !reads.revoked());
        assert!(partial_read.prepare_next_file(third.index, 0).is_none());
        preparation.update(Some((third, 16_000)), at(1_500), &reads);
        assert_eq!(preparation.active.as_ref().unwrap().0, third.index);
        preparation.update(None, at(1_700), &reads);
        assert!(preparation.active.is_none());
        engine.remove(id).await?;
        let readded = engine.import_prepared(media, None, vec![], false, None).await?.id;
        engine.handle(readded)?.wait_until_initialized().await?;
        assert!(reads.revoked());
        assert!(reads.prepare_next_file(third.index, 0).is_none());
        engine.stop().await;
        Ok(())
    }
}
