use std::time::{Duration, Instant};

use super::VideoFrame;

const COLUMNS: usize = 24;
const ROWS: usize = 16;
const CHANNELS: usize = COLUMNS * ROWS * 3;
const NEIGHBOURS: usize = 32;

/// Sparse RGB averages at normalized positions in the visible image. Both VLC
/// conversions can round colors or scaled dimensions a little differently.
#[derive(Clone)]
pub(crate) struct Signature([u8; CHANNELS]);

impl Signature {
    pub(super) fn sample(width: usize, height: usize, rgba: &[u8]) -> Option<Self> {
        if width == 0 || height == 0 || width.checked_mul(height)?.checked_mul(4)? != rgba.len() {
            return None;
        }
        let mut rgb = [0; CHANNELS];
        for y in 0..ROWS {
            for x in 0..COLUMNS {
                let mut sums = [0u16; 3];
                for (dx, dy) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
                    let col = (4 * x + dx) * width / (4 * COLUMNS);
                    let row = (4 * y + dy) * height / (4 * ROWS);
                    let at = 4 * (row * width + col);
                    for (s, &v) in sums.iter_mut().zip(&rgba[at..at + 3]) {
                        *s += u16::from(v);
                    }
                }
                for (out, s) in rgb[(y * COLUMNS + x) * 3..].iter_mut().zip(sums) {
                    *out = ((s + 2) / 4) as u8;
                }
            }
        }
        Some(Self(rgb))
    }

    pub(crate) fn from_frame(frame: &VideoFrame) -> Option<Self> {
        Self::sample(frame.width, frame.height, &frame.rgba)
    }

    fn distance(&self, other: &Self) -> u32 {
        self.0
            .iter()
            .zip(&other.0)
            .map(|(&a, &b)| u32::from(a.abs_diff(b)))
            .sum()
    }
}

#[derive(Default)]
pub(crate) struct Neighbours {
    before: std::collections::VecDeque<Signature>,
    after: Vec<Signature>,
}

impl Neighbours {
    pub(super) fn before(&mut self, signature: Signature) {
        if self.before.len() == NEIGHBOURS {
            self.before.pop_front();
        }
        self.before.push_back(signature);
    }
    pub(super) fn after(&mut self, signature: Signature) {
        if self.after.len() < NEIGHBOURS {
            self.after.push(signature);
        }
    }
    pub(super) fn after_full(&self) -> bool {
        self.after.len() == NEIGHBOURS
    }

    pub(crate) fn handoff(
        mut self,
        exact: &VideoFrame,
        native: Option<Signature>,
    ) -> Option<Handoff> {
        // Including the held image and the main decoder's preroll image makes
        // identical before/after shots ambiguous rather than evidence of progress.
        if let Some(older) = native {
            self.before(older);
        }
        Some(Handoff {
            neighbours: self,
            held: Signature::from_frame(exact)?,
            passed: 0,
            finished: false,
            first: None,
            uncertain: None,
            previous_unknown: None,
        })
    }
}

pub(crate) struct Handoff {
    neighbours: Neighbours,
    held: Signature,
    // Indices refer to decoded presentation order inside the middle copy.
    // Its callbacks can skip pictures, but never reorder the captured ones.
    passed: usize,
    finished: bool,
    first: Option<Instant>,
    uncertain: Option<VideoFrame>,
    previous_unknown: Option<Signature>,
}

impl Handoff {
    // The deadline only returns display to VLC when images cannot be identified.
    // A positive match can return immediately, including at high playback speeds.
    const MAX_HOLD: Duration = Duration::from_millis(900);
    const UNKNOWN_HOLD: Duration = Duration::from_millis(250);

    pub(crate) fn observe(&mut self, frame: VideoFrame, now: Instant) -> Option<VideoFrame> {
        let first = *self.first.get_or_insert(now);
        let Some(image) = Signature::from_frame(&frame) else {
            self.finished = true;
            return Some(frame);
        };
        let distance = |r: &Signature| image.distance(r);
        let (published, ahead) = self.neighbours.after.split_at(self.passed);
        let mut past = self
            .neighbours
            .before
            .iter()
            .chain(published)
            .map(distance)
            .min()
            .unwrap_or(u32::MAX);
        let (index, future) = ahead
            .iter()
            .map(distance)
            .enumerate()
            .min_by_key(|&(_, difference)| difference)
            .unwrap_or((0, u32::MAX));
        let unit = CHANNELS as u32;
        let held = image.distance(&self.held);
        if self.passed > 0 {
            // After a successor has been published the original still and all
            // passed images are on the old side of the presentation boundary.
            past = past.min(held);
        }
        // Compare a putative later image against all captured earlier images of
        // the same GOP. An ambiguous near match cannot release an older shot.
        if future <= 5 * unit && future.saturating_add(unit) < past.min(held) {
            self.passed += index + 1;
            self.restart();
            return Some(frame);
        }
        let competing = if self.passed == 0 { future.min(held) } else { future };
        if past <= 5 * unit && past.saturating_add(unit) < competing {
            // Waiting longer does not turn a recognizable earlier image into
            // a later one. In particular, a stalled reader or EOF may leave
            // this as the last callback from VLC forever.
            self.discard_pending();
            return None;
        }
        if now.duration_since(first) >= Self::MAX_HOLD {
            self.finished = true;
            return Some(frame);
        }
        if past.min(held) <= 5 * unit {
            self.discard_pending();
            return None;
        }
        // The main output can run beyond the sampled GOP, for example on a cut.
        // Two distinct unrecognized frames are enough to give that moving shot back.
        if self
            .previous_unknown
            .as_ref()
            .is_some_and(|previous| image.distance(previous) > 3 * unit)
        {
            self.finished = true;
            return Some(frame);
        }
        self.previous_unknown = Some(image);
        self.uncertain = Some(frame);
        self.expire(now)
    }

    pub(crate) fn expire(&mut self, now: Instant) -> Option<VideoFrame> {
        if now.duration_since(self.first?) >= Self::UNKNOWN_HOLD {
            let frame = self.uncertain.take()?;
            self.finished = true;
            Some(frame)
        } else {
            None
        }
    }

    fn discard_pending(&mut self) {
        self.previous_unknown = None;
        self.uncertain = None;
    }

    pub(crate) fn restart(&mut self) {
        self.discard_pending();
        self.first = None;
    }
    pub(crate) fn finished(&self) -> bool {
        self.finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(value: u8) -> VideoFrame {
        VideoFrame {
            rgba: vec![value; 16],
            width: 2,
            height: 2,
            sequence: value as u64,
            media_pts_us: None,
        }
    }
    fn gate() -> Handoff {
        let mut neighbours = Neighbours::default();
        neighbours.before(Signature::from_frame(&image(8)).unwrap());
        neighbours.after(Signature::from_frame(&image(38)).unwrap());
        neighbours.after(Signature::from_frame(&image(8)).unwrap()); // repeated older picture
        neighbours
            .handoff(&image(20), Some(Signature::from_frame(&image(12)).unwrap()))
            .unwrap()
    }

    #[test]
    fn preroll_and_ambiguous_repeats_do_not_undo_the_paused_seek() {
        let start = Instant::now();
        let mut resume = gate();
        for (i, level) in [8, 12, 8, 20].into_iter().enumerate() {
            assert!(
                resume
                    .observe(image(level), start + Duration::from_millis(i as u64 * 25))
                    .is_none()
            );
        }
        assert_eq!(
            resume
                .observe(image(39), start + Duration::from_millis(100))
                .unwrap()
                .sequence,
            39
        );
    }

    #[test]
    fn an_unidentified_cut_or_static_frame_returns_control_without_a_clock_jump() {
        let now = Instant::now();
        let mut cut = gate();
        assert!(cut.observe(image(80), now).is_none());
        assert!(
            cut.observe(image(110), now + Duration::from_millis(40))
                .is_some()
        );
        let mut static_shot = gate();
        assert!(static_shot.observe(image(80), now).is_none());
        assert!(
            static_shot
                .expire(now + Duration::from_millis(300))
                .is_some()
        );
        let mut repeated = gate();
        assert!(repeated.observe(image(8), now).is_none());
        assert!(
            repeated
                .observe(image(8), now + Duration::from_secs(1))
                .is_some()
        );
        let mut older_only = gate();
        assert!(older_only.observe(image(12),now).is_none());
        assert!(older_only.observe(image(12),now+Duration::from_secs(3)).is_none());
        assert!(older_only.expire(now+Duration::from_secs(5)).is_none());
    }

    #[test]
    fn a_late_native_callback_cannot_rewind_after_the_first_successor() {
        let mut neighbours = Neighbours::default();
        for level in [40, 60, 80] {
            neighbours.after(Signature::from_frame(&image(level)).unwrap());
        }
        let mut gate = neighbours.handoff(&image(20), None).unwrap();
        let start = Instant::now();
        let mut visible = vec![20];
        for (i, level) in [40, 20, 60, 40, 20, 80].into_iter().enumerate() {
            if let Some(shown) =
                gate.observe(image(level), start + Duration::from_millis(i as u64 * 700))
            {
                visible.push(shown.sequence);
            }
        }
        assert_eq!(visible, [20, 40, 60, 80]);
        assert!(!gate.finished());
    }

    #[test]
    fn changing_playback_state_drops_pending_frames_and_preserves_the_displayed_position() {
        let mut gate = gate();
        let now = Instant::now();
        assert!(gate.observe(image(38), now).is_some());
        assert!(gate.observe(image(90), now).is_none());
        gate.restart();
        assert!(gate.expire(now + Duration::from_secs(2)).is_none());
        assert!(gate.observe(image(20), now + Duration::from_secs(3)).is_none());
        assert!(gate.observe(image(20), now + Duration::from_secs(5)).is_none());
    }
}
