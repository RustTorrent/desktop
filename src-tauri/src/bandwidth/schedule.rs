use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use chrono::{DateTime, Datelike, Local, NaiveDateTime, Timelike, Utc};
use librqbit::{Session, limits::{Limits, LimitsConfig}};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::Bandwidth;

mod forecast;
pub(crate) use forecast::ScheduledChange;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Schedule {
    pub enabled: bool,
    /// Bit zero is Monday. Overnight windows belong to the day on which they start.
    pub days: u8,
    pub start_minute: u16,
    pub end_minute: u16,
}

impl Default for Schedule {
    fn default() -> Self {
        Self { enabled: false, days: 0b001_1111, start_minute: 9 * 60, end_minute: 18 * 60 }
    }
}

impl Schedule {
    pub(crate) fn validate(self) -> Result<()> {
        ensure!(self.start_minute < 1440 && self.end_minute < 1440, "Introduce horas entre 00:00 y 23:59.");
        ensure!(self.days < 128, "La selección de días de la semana no es válida.");
        if self.enabled {
            ensure!(self.days != 0, "Elige al menos un día de la semana.");
            ensure!(self.start_minute != self.end_minute, "Las horas de inicio y fin deben ser distintas.");
        }
        Ok(())
    }

    pub(crate) fn includes(self, now: NaiveDateTime) -> bool {
        let today = now.weekday().num_days_from_monday();
        let at = (now.hour() * 60 + now.minute()) as u16;
        let day = if self.start_minute < self.end_minute {
            if !(self.start_minute..self.end_minute).contains(&at) { return false; }
            today
        } else if at >= self.start_minute {
            today
        } else if at < self.end_minute {
            (today + 6) % 7
        } else {
            return false;
        };
        self.days & (1 << day) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileDuration {
    QuarterHour,
    OneHour,
    TwoHours,
}

impl ProfileDuration {
    pub(crate) const ALL: [Self; 3] = [Self::QuarterHour, Self::OneHour, Self::TwoHours];

    fn length(self) -> chrono::TimeDelta {
        chrono::TimeDelta::minutes(match self {
            Self::QuarterHour => 15,
            Self::OneHour => 60,
            Self::TwoHours => 120,
        })
    }
}

// Session only. In particular, never turn off the saved schedule to hold a
// profile for a meeting. An absolute deadline survives sleep and zone changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TemporaryProfile {
    pub alternative: bool,
    pub until: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileChoice {
    Saved(Option<bool>),
    For { alternative: bool, duration: ProfileDuration },
    Finish(TemporaryProfile),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BandwidthStatus {
    pub settings: Bandwidth,
    pub alternative: bool,
    pub next: Option<ScheduledChange>,
    pub temporary: Option<TemporaryProfile>,
}

impl BandwidthStatus {
    fn at(settings: Bandwidth, now: DateTime<Local>) -> Self {
        let alternative = if settings.schedule.enabled { settings.schedule.includes(now.naive_local()) } else { settings.alternative };
        Self { settings, alternative, next: settings.schedule.next_change(now), temporary: None }
    }

    fn resolve(settings: Bandwidth, now: DateTime<Local>, temporary: Option<TemporaryProfile>) -> Self {
        if let Some(active) = temporary.filter(|p| p.until > now) {
            // Hide transitions from the underlying schedule until it runs again.
            Self { settings, alternative: active.alternative, next: None, temporary: Some(active) }
        } else {
            Self::at(settings, now)
        }
    }

    pub(crate) fn rates(self) -> LimitsConfig {
        self.settings.profile(self.alternative)
    }

    fn apply(&mut self, settings: Bandwidth, now: DateTime<Local>, limiter: &Limits) -> bool {
        self.publish(Self::resolve(settings, now, self.temporary), limiter)
    }

    fn publish(&mut self, next: Self, limiter: &Limits) -> bool {
        if *self == next {
            return false;
        }
        // Changing one direction must preserve the token budget in the other.
        let rates = next.rates();
        if limiter.get_download_bps() != rates.download_bps { limiter.set_download_bps(rates.download_bps); }
        if limiter.get_upload_bps() != rates.upload_bps { limiter.set_upload_bps(rates.upload_bps); }
        *self = next;
        true
    }
}

pub(crate) struct BandwidthControl(Arc<watch::Sender<BandwidthStatus>>);

impl BandwidthControl {
    pub(crate) fn new(settings: Bandwidth) -> Result<Self> {
        settings.validate()?;
        let initial = BandwidthStatus::at(settings, Local::now());
        Ok(Self(Arc::new(watch::Sender::new(initial))))
    }

    pub(crate) fn rates(&self) -> LimitsConfig { self.0.borrow().rates() }
    pub(crate) fn settings(&self) -> Bandwidth { self.0.borrow().settings }
    pub(crate) fn status(&self) -> BandwidthStatus { *self.0.borrow() }

    pub(crate) fn replace(&self, validated: Bandwidth, session: &Session, end_temporary: bool) {
        self.0.send_if_modified(|state| {
            if end_temporary {
                state.publish(BandwidthStatus::at(validated, Local::now()), &session.ratelimits)
            } else {
                state.apply(validated, Local::now(), &session.ratelimits)
            }
        });
    }

    pub(crate) fn use_for(&self, alternative: bool, duration: ProfileDuration, session: &Session) {
        self.0.send_if_modified(|state| {
            let now = Local::now();
            let temporary = TemporaryProfile { alternative, until: now.to_utc() + duration.length() };
            let next = BandwidthStatus::resolve(state.settings, now, Some(temporary));
            state.publish(next, &session.ratelimits)
        });
    }

    pub(crate) fn finish(&self, expected: TemporaryProfile, session: &Session) {
        self.0.send_if_modified(|state| {
            // An old popup must not end a more recent choice in another window.
            state.temporary == Some(expected)
                && state.publish(BandwidthStatus::at(state.settings, Local::now()), &session.ratelimits)
        });
    }

    pub(crate) fn start(&self, session: &Arc<Session>, cancel: CancellationToken) {
        let mut changes = self.0.subscribe();
        let sender = Arc::downgrade(&self.0);
        let session = Arc::downgrade(session);
        tokio::spawn(async move {
            loop {
                let current = *changes.borrow_and_update();
                let scheduled = current.settings.schedule.enabled || current.temporary.is_some();
                let mut delay = Duration::ZERO;
                if scheduled {
                    let (Some(sender), Some(session)) = (sender.upgrade(), session.upgrade()) else { break };
                    let now = Local::now();
                    sender.send_if_modified(|state| state.apply(state.settings, now, &session.ratelimits));
                    // Wake at the next local minute. A bounded wait also notices clock or zone
                    // changes after sleep without depending on a visible application window.
                    let elapsed_ms = now.second() * 1000 + now.nanosecond() / 1_000_000;
                    delay = Duration::from_millis(u64::from(60_000 - elapsed_ms.min(59_999))).min(Duration::from_secs(15));
                    if let Some(temporary) = current.temporary {
                        let remaining = temporary.until.signed_duration_since(now.to_utc());
                        delay = delay.min(remaining.to_std().unwrap_or_default());
                    }
                }
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    changed = changes.changed() => if changed.is_err() { break; },
                    _ = tokio::time::sleep(delay), if scheduled => (),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::num::NonZeroU32;

    fn local(day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(hour, minute, 0).unwrap()
    }

    #[test]
    fn temporary_profile_returns_to_the_current_schedule_after_midnight_or_sleep() {
        let at = |day, hour, minute| local(day, hour, minute).and_local_timezone(Local).earliest().unwrap();
        let start = at(7, 23, 45); // Monday
        let settings = Bandwidth {
            download_kib: 72, upload_kib: 31,
            alternative_download_kib: 18, alternative_upload_kib: 7,
            schedule: Schedule { enabled: true, days: 1, start_minute: 23 * 60 + 50, end_minute: 30 },
            ..Default::default()
        };
        for (duration, minutes, returns_to_alternative) in [
            (ProfileDuration::QuarterHour, 15, true),
            (ProfileDuration::OneHour, 60, false),
            (ProfileDuration::TwoHours, 120, false),
        ] {
            let until = start.to_utc() + duration.length();
            assert_eq!((until - start.to_utc()).num_minutes(), minutes);
            let timer = TemporaryProfile { alternative: true, until };
            let mut state = BandwidthStatus::at(settings, start);
            assert!(!state.alternative);
            let limits = Limits::new(state.rates());
            assert!(state.publish(BandwidthStatus::resolve(settings, start, Some(timer)), &limits));
            assert_eq!(limits.get_download_bps().unwrap().get(), 18 * 1024);
            assert_eq!(limits.get_upload_bps().unwrap().get(), 7 * 1024);
            assert!(state.next.is_none());
            let deadline = until.with_timezone(&Local);
            let edited = Bandwidth { download_kib: 85, alternative_upload_kib: 11, ..settings };
            assert!(state.apply(edited, deadline - chrono::TimeDelta::milliseconds(1), &limits));
            assert_eq!(state.temporary, Some(timer));
            assert_eq!(limits.get_upload_bps().unwrap().get(), 11 * 1024);
            let mut asleep = state;
            assert!(state.apply(edited, deadline, &limits));
            assert_eq!(state, BandwidthStatus::at(edited, deadline));
            assert_eq!(state.alternative, returns_to_alternative);
            assert_eq!(limits.get_download_bps().unwrap().get(), if returns_to_alternative { 18 } else { 85 } * 1024);
            assert!(asleep.apply(edited, at(8, 6, 30), &limits));
            assert_eq!(asleep, BandwidthStatus::at(edited, at(8, 6, 30)));
            assert_eq!(limits.get_upload_bps().unwrap().get(), 31 * 1024);
        }
    }

    #[tokio::test]
    async fn timer_is_session_only_and_a_stale_popup_cannot_end_a_newer_choice() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("session");
        let downloads = root.path().join("downloads");
        let engine = crate::Engine::new(downloads.clone(), dir.clone(), false).await?;
        let saved = Bandwidth { download_kib: 96, alternative_download_kib: 8, ..Default::default() };
        engine.set_bandwidth(saved).await?;
        let path = dir.join("bandwidth.json");
        let original = std::fs::read(&path)?;
        let temporary = |duration| ProfileChoice::For { alternative: true, duration };
        let (revision, result) = engine.choose_profile(temporary(ProfileDuration::QuarterHour)).await;
        result?;
        let first = engine.bandwidth_status().temporary.unwrap();
        engine.choose_profile(temporary(ProfileDuration::OneHour)).await.1?;
        let second = engine.bandwidth_status().temporary.unwrap();
        assert_ne!(first, second);
        let (after, result) = engine.choose_profile(ProfileChoice::Finish(first)).await;
        result?;
        assert_eq!(revision, after);
        assert_eq!(engine.bandwidth_status().temporary, Some(second));
        assert_eq!(std::fs::read(&path)?, original);
        let edited = engine.edit_bandwidth(saved, Bandwidth { alternative_download_kib: 14, ..saved }).await?;
        assert_eq!(engine.bandwidth_status().temporary, Some(second));
        assert_eq!(engine.bandwidth_status().rates().download_bps.unwrap().get(), 14 * 1024);
        assert_eq!(Bandwidth::load(&dir)?, edited);
        let backup = dir.join("previous.json");
        std::fs::rename(&path, &backup)?;
        std::fs::create_dir(&path)?;
        assert!(engine.set_bandwidth_mode(Some(true)).await.is_err());
        assert_eq!(engine.bandwidth_status().temporary, Some(second));
        std::fs::remove_dir(&path)?;
        std::fs::rename(&backup, &path)?;
        engine.set_bandwidth_mode(Some(false)).await?;
        assert!(engine.bandwidth_status().temporary.is_none());
        assert!(!engine.bandwidth_status().alternative);
        engine.choose_profile(temporary(ProfileDuration::TwoHours)).await.1?;
        engine.stop().await;
        drop(engine);
        let engine = crate::Engine::new(downloads, dir, false).await?;
        assert_eq!(engine.bandwidth(), edited);
        assert!(engine.bandwidth_status().temporary.is_none());
        assert!(!engine.bandwidth_status().alternative);
        engine.stop().await;
        Ok(())
    }

    #[test]
    fn weekly_windows_include_the_start_and_end_on_the_correct_local_day() {
        let day = Schedule { enabled: true, ..Schedule::default() };
        assert!(!day.includes(local(4, 8, 59))); // Friday
        assert!(day.includes(local(4, 9, 0)));
        assert!(day.includes(local(4, 17, 59)));
        assert!(!day.includes(local(4, 18, 0)));
        assert!(!day.includes(local(5, 12, 0))); // Saturday
        let night = Schedule { days: 1 << 6, start_minute: 22 * 60, end_minute: 6 * 60, ..day };
        assert!(!night.includes(local(6, 5, 59))); // Early Sunday belongs to Saturday night.
        assert!(night.includes(local(6, 22, 0)));
        assert!(night.includes(local(7, 5, 59))); // Across the week boundary.
        assert!(!night.includes(local(7, 6, 0)));
        assert!(!night.includes(local(7, 22, 0)));
        let until_midnight = Schedule { end_minute: 0, ..night };
        assert!(until_midnight.includes(local(6, 23, 59)));
        assert!(!until_midnight.includes(local(7, 0, 0)));
    }

    #[tokio::test]
    async fn a_clock_boundary_releases_pending_blocks_on_the_new_shared_budget() -> Result<()> {
        let settings = Bandwidth {
            download_kib: 1,
            alternative_download_kib: 2,
            alternative_upload_kib: 0,
            schedule: Schedule { enabled: true, ..Default::default() },
            ..Default::default()
        };
        let at = |hour, minute| local(4, hour, minute).and_local_timezone(Local).earliest().unwrap();
        let mut state = BandwidthStatus::at(settings, at(8, 59));
        let limits = Limits::new(state.rates());
        let block = NonZeroU32::new(16 * 1024).unwrap();
        limits.prepare_for_download(block).await?;
        let mut first = std::pin::pin!(limits.prepare_for_download(block));
        let mut second = std::pin::pin!(limits.prepare_for_download(block));
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        assert!(!state.apply(settings, at(8, 59), &limits));
        assert!(futures_util::poll!(first.as_mut()).is_pending());

        assert!(state.apply(settings, at(9, 0), &limits));
        assert_eq!(limits.get_download_bps().unwrap().get(), 2048);
        tokio::time::timeout(Duration::from_secs(1), first.as_mut()).await??;
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        assert!(!state.apply(settings, at(17, 59), &limits));
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        assert!(state.apply(settings, at(18, 0), &limits));
        assert_eq!(limits.get_download_bps().unwrap().get(), 1024);
        tokio::time::timeout(Duration::from_secs(1), second.as_mut()).await??;
        // An upload-only edit leaves the exhausted download budget untouched.
        let mut third = std::pin::pin!(limits.prepare_for_download(block));
        assert!(futures_util::poll!(third.as_mut()).is_pending());
        let upload_edit = Bandwidth { upload_kib: 72, ..settings };
        assert!(state.apply(upload_edit, at(18, 1), &limits));
        assert!(futures_util::poll!(third.as_mut()).is_pending());
        let unlimited = Bandwidth { download_kib: 0, ..upload_edit };
        assert!(state.apply(unlimited, at(18, 1), &limits));
        tokio::time::timeout(Duration::from_secs(1), third.as_mut()).await??;
        Ok(())
    }

    #[tokio::test]
    async fn restored_schedule_manual_override_and_detached_edits_preserve_each_other() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("session");
        let downloads = root.path().join("downloads");
        let engine = crate::Engine::new(downloads.clone(), dir.clone(), false).await?;
        let previous = engine.bandwidth();
        // Cover the current local minute and the next eleven hours, including an overnight wrap.
        let now = Local::now();
        let minute = (now.hour() * 60 + now.minute()) as u16;
        let scheduled = Bandwidth {
            schedule: Schedule {
                days: 127, enabled: true, start_minute: (minute + 720) % 1440,
                end_minute: (minute + 719) % 1440,
            },
            ..previous
        };
        engine.set_bandwidth(scheduled).await?;
        assert!(engine.alternative_bandwidth_active());
        let status = engine.bandwidth_status();
        assert_eq!(status.settings, scheduled);
        assert!(status.next.is_some_and(|change| !change.alternative && change.at > now));
        engine.stop().await;
        drop(engine);
        let engine = crate::Engine::new(downloads, dir.clone(), false).await?;
        assert_eq!(engine.bandwidth(), scheduled);
        assert!(engine.alternative_bandwidth_active());
        engine.set_bandwidth_mode(Some(false)).await?;
        assert_eq!(engine.bandwidth_status().next, None);
        let edited = engine.edit_bandwidth(scheduled, Bandwidth { upload_kib: 12, ..scheduled }).await?;
        assert!(!edited.schedule.enabled);
        assert!(!engine.alternative_bandwidth_active());
        assert_eq!(edited.schedule.start_minute, scheduled.schedule.start_minute);
        engine.set_bandwidth_mode(None).await?;
        assert!(engine.alternative_bandwidth_active());
        let path = dir.join("bandwidth.json");
        let saved = std::fs::read(&path)?;
        let current = engine.bandwidth();
        for invalid in [
            Schedule { days: 0, ..current.schedule },
            Schedule { days: 128, ..current.schedule },
            Schedule { end_minute: 1440, ..current.schedule },
            Schedule { end_minute: current.schedule.start_minute, ..current.schedule },
        ] {
            assert!(engine.edit_bandwidth(current, Bandwidth { schedule: invalid, ..current }).await.is_err());
        }
        assert_eq!(engine.bandwidth(), current);
        assert_eq!(std::fs::read(&path)?, saved);
        // A failed persistence operation cannot change the running limiter or its displayed mode.
        let backup = dir.join("previous.json");
        std::fs::rename(&path, &backup)?;
        std::fs::create_dir(&path)?;
        assert!(engine.set_bandwidth_mode(Some(false)).await.is_err());
        assert!(engine.alternative_bandwidth_active());
        assert_eq!(engine.bandwidth(), current);
        engine.stop().await;
        Ok(())
    }
}
