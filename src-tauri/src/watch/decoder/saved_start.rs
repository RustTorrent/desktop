use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use crate::player::{PlayState, PlaybackStatus};
use crate::watch::LibraryStart;

/// Only the accepted cold opening of this decoder may publish a destination.
/// A command can supersede it even before the worker obtains the decoder slot.
pub(super) struct OpeningTarget(AtomicI64);

impl Default for OpeningTarget {
    fn default() -> Self {
        Self(AtomicI64::new(Self::UNSET))
    }
}

impl OpeningTarget {
    // A named scene may start on the very first frame. Keep both sentinel
    // states outside the timeline, including when a late worker wakes up.
    const UNSET: i64 = -1;
    const CLEARED: i64 = -2;

    pub(super) fn choose(&self, at: i64) {
        if at >= 0 {
            let _ = self.0.compare_exchange(Self::UNSET, at, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    pub(super) fn clear(&self) {
        self.0.store(Self::CLEARED, Ordering::Release);
    }

    pub(super) fn pending(&self) -> Option<i64> {
        let at = self.0.load(Ordering::Acquire);
        (at >= 0).then_some(at)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum StartAction {
    Wait,
    Ready,
    Seek,
    Beginning,
}

/// Some demuxers take time to publish the clock after honoring :start-time.
/// Others start from zero. Only the latter need another seek.
pub(super) struct SavedStart {
    point: LibraryStart,
    earlier: Option<(Instant, i64)>,
    sought: bool,
}

impl SavedStart {
    pub(super) fn new(point: LibraryStart) -> Self {
        Self { point, earlier: None, sought: false }
    }

    pub(super) fn time_ms(&self) -> i64 {
        match self.point {
            LibraryStart::Resume(at) | LibraryStart::Scene(at) => at,
        }
    }

    pub(super) fn discard_preroll(&self, paused: bool, partial_recovery: bool) -> bool {
        !paused || self.sought || partial_recovery
    }

    pub(super) fn observe(&mut self, status: PlaybackStatus, now: Instant, blocked: bool) -> StartAction {
        if status.state == PlayState::Ended && !blocked {
            // An out-of-range start time can report EOF before the duration.
            return StartAction::Beginning;
        }
        if !matches!(status.state, PlayState::Playing | PlayState::Paused) || status.time_ms < 0 {
            self.earlier = None;
            return StartAction::Wait;
        }
        if status.length_ms > 0 {
            let valid = match self.point {
                LibraryStart::Resume(at) => (10_000..status.length_ms - 8_000).contains(&at),
                LibraryStart::Scene(at) => (0..status.length_ms).contains(&at),
            };
            if !valid { return StartAction::Beginning; }
        }
        // Accept a keyframe shortly before the bookmark, as for an ordinary seek.
        if status.time_ms >= self.time_ms().saturating_sub(1_000) {
            return StartAction::Ready;
        }
        if blocked {
            self.earlier = None;
            return StartAction::Wait;
        }
        let (since, first) = *self.earlier.get_or_insert((now, status.time_ms));
        let elapsed = now.duration_since(since);
        let advancing = status.time_ms.saturating_sub(first) >= 200;
        if !self.sought && status.seekable && status.length_ms > 0
            && (advancing || elapsed >= Duration::from_secs(2))
        {
            self.sought = true;
            self.earlier = None;
            return StartAction::Seek;
        }
        // A playing input that neither honored the option nor the seek (or
        // never supports seeking) should remain usable on its original timeline.
        if elapsed >= Duration::from_secs(3) && status.state == PlayState::Playing {
            return StartAction::Beginning;
        }
        StartAction::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(time_ms: i64) -> PlaybackStatus {
        PlaybackStatus { state: PlayState::Playing, time_ms, length_ms: 180_000, seekable: true }
    }

    #[test]
    fn a_replaced_or_confirmed_opening_cannot_be_republished_by_a_late_worker() {
        let target = OpeningTarget::default();
        for time in [-2, -1] { target.choose(time); }
        assert_eq!(target.pending(), None);
        target.clear();
        target.choose(55_000);
        assert_eq!(target.pending(), None);

        let beginning = OpeningTarget::default();
        beginning.choose(0);
        beginning.choose(25_000);
        assert_eq!(beginning.pending(), Some(0));
        beginning.clear();
        beginning.choose(0);
        assert_eq!(beginning.pending(), None);

        let next = OpeningTarget::default();
        next.choose(17_000);
        next.choose(22_000);
        assert_eq!(next.pending(), Some(17_000));
        next.clear();
        assert_eq!(next.pending(), None);
    }

    #[test]
    fn a_named_scene_can_start_in_the_first_or_last_seconds_of_a_short_clip() {
        for time in [0, 1_234, 6_749] {
            let sample = PlaybackStatus { length_ms: 6_750, ..status(time) };
            let now = Instant::now();
            let mut scene = SavedStart::new(LibraryStart::Scene(time));
            let mut resume = SavedStart::new(LibraryStart::Resume(time));
            assert_eq!(scene.observe(sample, now, false), StartAction::Ready);
            assert_eq!(resume.observe(sample, now, false), StartAction::Beginning);
        }
        let sample = PlaybackStatus { length_ms: 6_750, ..status(0) };
        let mut stale = SavedStart::new(LibraryStart::Scene(6_750));
        assert_eq!(stale.observe(sample, Instant::now(), false), StartAction::Beginning);
    }

    #[test]
    fn delayed_native_start_clock_never_requests_a_second_seek() {
        let start = Instant::now();
        let mut opening = SavedStart::new(LibraryStart::Resume(37_000));
        assert_eq!(opening.observe(status(0), start, false), StartAction::Wait);
        assert_eq!(opening.observe(status(0), start + Duration::from_millis(500), true), StartAction::Wait);
        assert_eq!(opening.observe(status(36_900), start + Duration::from_secs(20), true), StartAction::Ready);
    }

    #[test]
    fn ignored_start_option_seeks_once_and_holds_the_opening_scene() {
        let start = Instant::now();
        let mut opening = SavedStart::new(LibraryStart::Resume(37_000));
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(opening.observe(status(0), at(0), false), StartAction::Wait);
        assert_eq!(opening.observe(status(360), at(400), false), StartAction::Seek);
        assert_eq!(opening.observe(status(600), at(600), false), StartAction::Wait);
        assert_eq!(opening.observe(status(3600), at(3650), false), StartAction::Beginning);
    }

    #[test]
    fn a_clock_that_advanced_before_a_block_cannot_expire_a_pending_seek() {
        let mut opening = SavedStart::new(LibraryStart::Resume(37_000));
        let start = Instant::now();
        for (time_ms, elapsed, blocked, expected) in [
            (0, 0, false, StartAction::Wait),
            (360, 400, false, StartAction::Seek),
            (500, 600, false, StartAction::Wait),
            (800, 900, true, StartAction::Wait),
            (800, 5000, true, StartAction::Wait),
            (800, 5200, false, StartAction::Wait),
            (37_000, 5300, false, StartAction::Ready),
        ] {
            assert_eq!(opening.observe(status(time_ms), start + Duration::from_millis(elapsed), blocked), expected);
        }
    }

    #[test]
    fn stalled_read_keeps_its_bookmark_and_a_stale_duration_restarts() {
        let start = Instant::now();
        let mut opening = SavedStart::new(LibraryStart::Resume(37_000));
        for elapsed in [0, 5, 10] {
            assert_eq!(opening.observe(status(0), start + Duration::from_secs(elapsed), true), StartAction::Wait);
        }
        let stale = PlaybackStatus { length_ms: 43_000, ..status(0) };
        assert_eq!(opening.observe(stale, start, false), StartAction::Beginning);
        let eof = PlaybackStatus { state: PlayState::Ended, length_ms: 0, ..status(0) };
        assert_eq!(opening.observe(eof, start, true), StartAction::Wait);
        assert_eq!(opening.observe(eof, start, false), StartAction::Beginning);
    }

    #[test]
    fn pausing_during_startup_cannot_replace_the_bookmark_with_zero() {
        let now = Instant::now();
        let mut opening = SavedStart::new(LibraryStart::Resume(37_000));
        let held = PlaybackStatus { state: PlayState::Paused, ..status(0) };
        assert_eq!(opening.observe(held, now, false), StartAction::Wait);
        assert_eq!(opening.observe(held, now + Duration::from_secs(2), false), StartAction::Seek);
        for elapsed in [3, 8, 20] {
            assert_eq!(opening.observe(held, now + Duration::from_secs(elapsed), false), StartAction::Wait);
        }
        let arrived = PlaybackStatus { time_ms: 37_000, ..held };
        assert_eq!(opening.observe(arrived, now + Duration::from_secs(25), false), StartAction::Ready);
    }
}
