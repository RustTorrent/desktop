use chrono::{DateTime, FixedOffset, Local, Timelike, Utc};

use super::Schedule;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScheduledChange {
    pub at: DateTime<Local>,
    pub alternative: bool,
}

impl PartialEq for ScheduledChange {
    fn eq(&self, other: &Self) -> bool {
        // DateTime compares instants. A zone change can also change the displayed wall time.
        self.at == other.at && self.at.offset() == other.at.offset() && self.alternative == other.alternative
    }
}

impl Eq for ScheduledChange {}

impl Schedule {
    pub(crate) fn next_change(self, now: DateTime<Local>) -> Option<ScheduledChange> {
        let (at, alternative) = self.next_change_in(now.to_utc(), |instant| *instant.with_timezone(&Local).offset())?;
        Some(ScheduledChange { at: at.with_timezone(&Local), alternative })
    }

    fn next_change_in(
        self, now: DateTime<Utc>, offset_at: impl Fn(DateTime<Utc>) -> FixedOffset,
    ) -> Option<(DateTime<Utc>, bool)> {
        if !self.enabled || self.days == 0 || self.days > 127 || self.start_minute == self.end_minute
            || self.start_minute >= 1440 || self.end_minute >= 1440 {
            return None;
        }
        let mut instant = now;
        let mut offset = offset_at(now);
        let mut wall = now.with_timezone(&offset).naive_local();
        let active = self.includes(wall);
        // A spring-forward can skip an entire weekly window. Look through the following week.
        let horizon = now.timestamp() + 15 * 86_400;
        loop {
            let to_minute = |minute: u16| {
                let target = u32::from(minute) * 60;
                let current = wall.num_seconds_from_midnight();
                if target > current { target - current } else { 86_400 - current + target }
            };
            // Between civil-time boundaries only a UTC-offset transition can change the profile.
            // Check the offset at least every six hours, even for a long overnight window.
            let step = to_minute(self.start_minute).min(to_minute(self.end_minute)).min(6 * 3600);
            let mut end = instant.timestamp() + i64::from(step);
            if end > horizon { return None; }
            let mut candidate = DateTime::from_timestamp(end, 0)?;
            let next_offset = offset_at(candidate);
            if next_offset != offset {
                // Find the first actual second after the jump, including a non-hour DST change.
                // Both occurrences of a repeated wall minute are visited in chronological order.
                let mut start = instant.timestamp();
                while end - start > 1 {
                    let middle = start + (end - start) / 2;
                    if offset_at(DateTime::from_timestamp(middle, 0)?) == offset {
                        start = middle;
                    } else {
                        end = middle;
                    }
                }
                candidate = DateTime::from_timestamp(end, 0)?;
            }
            instant = candidate;
            offset = next_offset;
            wall = instant.with_timezone(&offset).naive_local();
            let alternative = self.includes(wall);
            if alternative != active { return Some((instant, alternative)); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(value: &str) -> DateTime<Utc> { value.parse().unwrap() }

    fn offset(seconds: i32) -> FixedOffset { FixedOffset::east_opt(seconds).unwrap() }

    fn weekly(days: u8, start_minute: u16, end_minute: u16) -> Schedule {
        Schedule { enabled: true, days, start_minute, end_minute }
    }

    #[test]
    fn forecast_skips_unselected_days_and_is_strictly_after_the_current_instant() {
        let day = weekly(0b001_1111, 9 * 60, 18 * 60);
        let zone = |_| offset(5 * 3600 + 45 * 60);
        for (now, expected, alternative) in [
            ("2026-12-04T03:14:59.999Z", "2026-12-04T03:15:00Z", true),
            ("2026-12-04T03:15:00Z", "2026-12-04T12:15:00Z", false),
            ("2026-12-04T12:15:00Z", "2026-12-07T03:15:00Z", true),
        ] {
            assert_eq!(day.next_change_in(utc(now), zone), Some((utc(expected), alternative)));
        }
        let sunday_night = weekly(1 << 6, 22 * 60, 0);
        assert_eq!(sunday_night.next_change_in(utc("2026-12-06T18:00:00Z"), zone),
            Some((utc("2026-12-06T18:15:00Z"), false)));
        for inactive in [
            Schedule { enabled: false, ..day }, Schedule { days: 0, ..day },
            Schedule { start_minute: day.end_minute, ..day },
        ] {
            assert_eq!(inactive.next_change_in(utc("2026-12-04T03:15:00Z"), zone), None);
        }
    }

    #[test]
    fn skipped_wall_times_can_start_a_profile_at_the_jump_or_skip_a_week() {
        let spring = utc("2026-03-29T01:00:00Z");
        let zone = |now| if now < spring { offset(3600) } else { offset(7200) };
        // On Sunday the clock jumps from 01:59 to 03:00.
        let skipped_start = weekly(1 << 6, 2 * 60 + 15, 3 * 60 + 45);
        assert_eq!(skipped_start.next_change_in(utc("2026-03-29T00:59:50Z"), zone), Some((spring, true)));
        assert_eq!(skipped_start.next_change_in(spring, zone), Some((utc("2026-03-29T01:45:00Z"), false)));
        let skipped_end = weekly(1 << 6, 60, 2 * 60 + 30);
        assert_eq!(skipped_end.next_change_in(utc("2026-03-29T00:35:00Z"), zone), Some((spring, false)));
        let skipped_window = weekly(1 << 6, 2 * 60 + 15, 2 * 60 + 45);
        assert_eq!(skipped_window.next_change_in(utc("2026-03-22T02:00:00Z"), zone),
            Some((utc("2026-04-05T00:15:00Z"), true)));
    }

    #[test]
    fn forecast_tracks_both_occurrences_of_a_repeated_wall_time() {
        // Lord Howe ends daylight saving by moving back thirty minutes to 01:30 on Sunday.
        let fall = utc("2026-04-04T15:00:00Z");
        let zone = |now| if now < fall { offset(11 * 3600) } else { offset(10 * 3600 + 1800) };
        let window = weekly(1 << 6, 105, 135);
        for (now, expected, alternative) in [
            ("2026-04-04T14:44:00Z", "2026-04-04T14:45:00Z", true),
            ("2026-04-04T14:45:00Z", "2026-04-04T15:00:00Z", false),
            ("2026-04-04T15:00:00Z", "2026-04-04T15:15:00Z", true),
            ("2026-04-04T15:15:00Z", "2026-04-04T15:45:00Z", false),
        ] {
            assert_eq!(window.next_change_in(utc(now), zone), Some((utc(expected), alternative)));
        }
    }
}
