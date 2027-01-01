use super::{Change, Context, Desktop, egui, mpsc};
use crate::{i18n::Preference, updates::{Check, catalogue::History}};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
    Duration::from_secs(60 * 60),
];

#[derive(Clone, Copy)]
struct Request {
    automatic: bool,
    manual: u64,
    language: Preference,
    package_retry: Option<PackageRetry>,
}

#[derive(Clone, Copy, PartialEq)]
struct PackageRetry {
    due: Instant,
    delay_index: usize,
}

#[derive(Clone, Copy)]
struct Clock {
    monotonic: Instant,
    wall: SystemTime,
}

impl Clock {
    fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
        }
    }
}

#[derive(Default)]
struct Schedule {
    last: Option<Clock>,
    failures: usize,
    last_wall_wake: Option<Instant>,
}

impl Schedule {
    fn due(&mut self, now: Clock) -> bool {
        let Some(last) = self.last else { return true };
        let elapsed = now.monotonic.saturating_duration_since(last.monotonic);
        if self.failures > 0 {
            // Clock corrections cannot shorten the backoff after an outage.
            return elapsed >= RETRY_DELAYS[self.failures - 1];
        }
        if elapsed >= CHECK_INTERVAL {
            return true;
        }
        // A suspended machine can miss a daily check. Allow one immediate
        // catch-up, even when its monotonic clock stopped during sleep.
        let wall_due = now.wall.duration_since(last.wall).is_ok_and(|t| t >= CHECK_INTERVAL);
        if wall_due && self.last_wall_wake.is_none_or(|wake|
            now.monotonic.saturating_duration_since(wake) >= RETRY_DELAYS[2]
        ) {
            self.last_wall_wake = Some(now.monotonic);
            return true;
        }
        false
    }

    fn completed(&mut self, now: Clock, report: &Check) {
        self.last = Some(now);
        let failed = report.catalogue.as_ref().is_some_and(Result::is_err)
            || report.signed.as_ref().is_some_and(Result::is_err);
        self.failures = if failed { (self.failures + 1).min(RETRY_DELAYS.len()) } else { 0 };
    }
}

async fn poll_updates<F: Future<Output = Option<Check>>, P: Future<Output = bool>>(
    mut requests: watch::Receiver<Request>,
    now: impl Fn() -> Clock,
    mut check: impl FnMut(Preference) -> F,
    mut publish: impl FnMut(Check) -> P,
) {
    let mut schedule = Schedule::default();
    let mut manual = 0;
    let mut consumed = None;
    loop {
        let request = *requests.borrow_and_update();
        let clock = now();
        // An exhausted body download is independent of a healthy manifest.
        // Consume the deadline once, even when the new check also fails.
        let pending = request.package_retry != consumed
            && request.package_retry.is_some_and(|retry| clock.monotonic >= retry.due);
        if request.manual != manual || (request.automatic && (pending || schedule.due(clock))) {
            consumed = request.package_retry;
            let language = if request.manual != manual { request.language } else { crate::i18n::active() };
            let Some(report) = check(language).await else { break };
            schedule.completed(now(), &report);
            let latest = *requests.borrow();
            // A request may share this result only if the user asked for this language.
            manual = if latest.manual != request.manual && latest.language != language {
                request.manual
            } else { latest.manual };
            if !publish(report).await { break; }
        }
        tokio::select! {
            changed = requests.changed() => if changed.is_err() { break; },
            _ = tokio::time::sleep(Duration::from_secs(60)), if request.automatic => {}
        }
    }
}

pub(super) struct Monitor(watch::Sender<Request>);

impl Monitor {
    pub(super) fn start(
        automatic: bool,
        desktop: &Desktop,
        ctx: Context,
        notices: Arc<Mutex<crate::notices::Notices>>,
        events: mpsc::Sender<(u64, Result<Change, String>)>,
    ) -> Self {
        let (tx, rx) = watch::channel(Request { automatic, manual: 0, language: crate::i18n::active(), package_retry: None });
        desktop.runtime.spawn(run(rx, desktop.state_dir.clone(), ctx, notices, events,
            crate::updates::catalogue::available(), crate::updates::check));
        Self(tx)
    }

    pub(super) fn check_now(&self) {
        self.check_language(crate::i18n::active());
    }

    fn check_language(&self, language: Preference) {
        self.0.send_modify(|request| {
            request.manual = request.manual.wrapping_add(1);
            request.language = language;
        });
    }

    pub(super) fn set_automatic(&self, enabled: bool) {
        self.0.send_modify(|request| {
            request.automatic = enabled;
            if !enabled { request.package_retry = None; }
        });
    }

    #[cfg(windows)]
    pub(super) fn retry_package(&self, now: Instant) {
        self.0.send_if_modified(|request| {
            if !request.automatic { return false; }
            let delay_index = request.package_retry
                .map_or(0, |previous| (previous.delay_index + 1).min(RETRY_DELAYS.len() - 1));
            request.package_retry = Some(PackageRetry { due: now + RETRY_DELAYS[delay_index], delay_index });
            true
        });
    }

    #[cfg(windows)]
    pub(super) fn clear_package_retry(&self) {
        self.0.send_if_modified(|request| request.package_retry.take().is_some());
    }
}

async fn run<F: Future<Output = Check>>(
    requests: watch::Receiver<Request>,
    state: PathBuf,
    ctx: Context,
    notices: Arc<Mutex<crate::notices::Notices>>,
    events: mpsc::Sender<(u64, Result<Change, String>)>,
    has_catalogue: bool,
    mut check: impl FnMut(Preference) -> F,
) {
    let mut history = History::default();
    if has_catalogue {
        let directory = state.clone();
        history = tokio::task::spawn_blocking(move || History::load(&directory)).await.unwrap_or_default();
        if events.send((0, Ok(Change::CatalogueHistory(history.clone())))).is_err() { return; }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    poll_updates(requests, Clock::now, |language| {
        let started = events.send((0, Ok(Change::CheckingUpdates(language)))).is_ok();
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        let check = check(language);
        async move { if started { Some(check.await) } else { None } }
    }, |report| {
        let record = history.observe(&report, chrono::Utc::now());
        if record.is_some() {
            let _ = events.send((0, Ok(Change::CatalogueHistory(history.clone()))));
        }
        if report.language == crate::i18n::active() {
            notices.lock().unwrap_or_else(|e| e.into_inner())
                .record_release(&state, &report, env!("CARGO_PKG_VERSION"));
        }
        let connected = events.send((0, Ok(Change::Updated(report)))).is_ok();
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        // Publish even on a read-only disk. Serial writes keep an older check
        // from replacing the newer notes after a slow flush.
        let write = record.map(|record| (record, state.clone()));
        async move {
            if let Some((record, directory)) = write {
                let _ = tokio::task::spawn_blocking(move || record.save(&directory)).await;
            }
            connected
        }
    }).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_new_language_requested_during_a_check_gets_its_own_result() {
        use std::{cell::RefCell, future::ready};

        let (tx, rx) = watch::channel(Request { automatic: false, manual: 1, language: Preference::English, package_retry: None });
        let monitor = Monitor(tx);
        let visits = RefCell::new(Vec::new());
        let send = poll_updates(rx, Clock::now, |language| {
            visits.borrow_mut().push(language);
            if visits.borrow().len() < 3 {
                // First during the English check, then again during the French check.
                monitor.check_language(Preference::French);
            }
            ready(Some(Check { language, ..Default::default() }))
        }, |_| ready(true));
        tokio::pin!(send);
        assert!(futures_util::poll!(send.as_mut()).is_pending());
        assert_eq!(*visits.borrow(), [Preference::English, Preference::French]);
        monitor.check_language(Preference::Spanish);
        assert!(futures_util::poll!(send.as_mut()).is_pending());
        assert_eq!(*visits.borrow(), [Preference::English, Preference::French, Preference::Spanish]);
    }

    async fn check_once(profile: &std::path::Path, payload: &[u8]) -> Vec<Change> {
        let (tx, rx) = watch::channel(Request { automatic: false, manual: 1, language: Preference::Spanish, package_retry: None });
        drop(tx);
        let (events, results) = mpsc::channel();
        run(rx, profile.into(), Context::default(), Default::default(), events, true, |language| {
            std::future::ready(Check {
                language, catalogue: Some(crate::updates::catalogue::Edition::parse(payload)),
                signed: Some(Err(())),
            })
        }).await;
        results.into_iter().map(|(_, change)| change.unwrap()).collect()
    }

    #[tokio::test]
    async fn parsed_public_response_reaches_settings_and_disk_even_if_the_signed_channel_fails() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let before = chrono::Utc::now().timestamp();
        let payload = br#"{"platform":"Windows x64","version":"0.0.1","channel":"preview","notes":["Uno"],"url":"https://untrusted.test/file.msi"}"#;
        let updates = check_once(profile.path(), payload).await;
        let [Change::CatalogueHistory(empty), Change::CheckingUpdates(Preference::Spanish),
            Change::CatalogueHistory(saved), Change::Updated(report)] = updates.as_slice() else {
            panic!("Incomplete first-check notifications")
        };
        assert!(empty.get(Preference::Spanish).is_none());
        let entry = saved.get(Preference::Spanish).unwrap();
        assert_eq!(entry.notes, ["Uno"]);
        assert!((before..=chrono::Utc::now().timestamp()).contains(&entry.checked_at.timestamp()));
        assert!(report.installable().is_none());
        let updates = check_once(profile.path(), b"{").await;
        let [Change::CatalogueHistory(remembered), Change::CheckingUpdates(Preference::Spanish),
            Change::Updated(report)] = updates.as_slice() else { panic!("Missing offline history or spurious success") };
        assert_eq!(remembered.get(Preference::Spanish).unwrap().checked_at, entry.checked_at);
        assert!(matches!(report.catalogue, Some(Err(crate::updates::catalogue::Failure::Invalid))));
        assert!(report.installable().is_none());
        assert_eq!(History::load(profile.path()).get(Preference::Spanish).unwrap().notes, ["Uno"]);

        let unavailable = profile.path().join("profile-on-disconnected-drive");
        std::fs::write(&unavailable, [])?;
        let updates = check_once(&unavailable, payload).await;
        assert!(matches!(&updates[2], Change::CatalogueHistory(h) if h.get(Preference::Spanish).unwrap().notes == ["Uno"]));
        Ok(())
    }

    #[test]
    fn daily_check_catches_up_after_sleep_without_following_repeated_clock_jumps() {
        let start = Clock::now();
        let later = |mono, wall| Clock {
            monotonic: start.monotonic + mono,
            wall: start.wall + wall,
        };
        let mut schedule = Schedule::default();
        assert!(schedule.due(start));
        schedule.completed(start, &Check::default());
        let half = CHECK_INTERVAL / 2;
        let manual = later(half, half);
        assert!(!schedule.due(manual));
        schedule.completed(manual, &Check::default());
        assert!(!schedule.due(later(CHECK_INTERVAL, CHECK_INTERVAL)));
        let resumed = later(half + Duration::from_secs(1), half + CHECK_INTERVAL * 3);
        assert!(schedule.due(resumed));
        schedule.completed(resumed, &Check::default());
        assert!(!schedule.due(resumed));
        assert!(!schedule.due(later(half + Duration::from_secs(60), CHECK_INTERVAL * 8)));
        assert!(schedule.due(later(half + Duration::from_secs(1) + CHECK_INTERVAL, Duration::ZERO)));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_lost_package_rechecks_the_channel_once_per_deadline_with_cancellable_backoff() {
        use std::{cell::Cell, future::ready};
        let instant = Cell::new(Clock::now());
        let checked = Cell::new(0);
        let (tx, rx) = watch::channel(Request {
            automatic: true, manual: 0, language: Preference::English, package_retry: None,
        });
        let monitor = Monitor(tx);
        let run = poll_updates(rx, || instant.get(), |_| {
            checked.set(checked.get() + 1);
            ready(Some(Check { signed: Some(Ok(Some("1.2.3".into()))), ..Default::default() }))
        }, |_| ready(true));
        tokio::pin!(run);
        let mut poll = |delta: Duration| {
            let old = instant.get();
            instant.set(Clock { monotonic: old.monotonic + delta, wall: old.wall + delta });
            monitor.set_automatic(true);
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(run.as_mut().poll(&mut context).is_pending());
            checked.get()
        };
        assert_eq!(poll(Duration::ZERO), 1);
        for (i, delay) in [300, 900, 3600, 3600].into_iter().enumerate() {
            monitor.retry_package(instant.get().monotonic);
            assert_eq!(poll(Duration::from_secs(delay - 1)), i + 1);
            assert_eq!(poll(Duration::from_secs(1)), i + 2);
            assert_eq!(poll(Duration::ZERO), i + 2);
        }
        monitor.clear_package_retry();
        monitor.retry_package(instant.get().monotonic);
        monitor.set_automatic(false);
        assert_eq!(poll(Duration::from_secs(300)), 5);
        monitor.retry_package(instant.get().monotonic);
        assert_eq!(poll(Duration::from_secs(300)), 6);
        monitor.clear_package_retry();
        monitor.retry_package(instant.get().monotonic);
        monitor.check_now();
        assert_eq!(poll(Duration::ZERO), 7);
        assert_eq!(poll(Duration::from_secs(300)), 7);
        monitor.retry_package(instant.get().monotonic);
        monitor.clear_package_retry();
        assert_eq!(poll(Duration::from_secs(3600)), 7);
    }

    #[tokio::test]
    async fn monitor_retries_failed_channels_and_respects_manual_and_disabled_checks() {
        use std::cell::Cell;
        use crate::updates::catalogue::Failure;

        let start = Clock::now();
        let clock = Cell::new(start);
        let attempts = Cell::new(0);
        let published = Cell::new(0);
        let (tx, rx) = watch::channel(Request { automatic: true, manual: 0, language: crate::i18n::active(), package_retry: None });
        let monitor = Monitor(tx);
        let run = poll_updates(rx, || clock.get(), |_| async {
            let attempt = attempts.get() + 1;
            attempts.set(attempt);
            let mut report = Check::default();
            match attempt {
                1 | 3 | 4 => report.signed = Some(Err(())),
                2 => {
                    report.signed = Some(Ok(None));
                    report.catalogue = Some(Err(Failure::Network));
                    monitor.check_now(); // The in-flight check serves this request too.
                }
                _ => report.signed = Some(Ok(None)),
            }
            Some(report)
        }, |_| { published.set(published.get() + 1); std::future::ready(true) });
        tokio::pin!(run);
        let mut step = async |minutes: u64, wall_days: u32, automatic, manual, expected| {
            clock.set(Clock {
                monotonic: start.monotonic + Duration::from_secs(minutes * 60),
                wall: start.wall + CHECK_INTERVAL * wall_days,
            });
            monitor.set_automatic(automatic);
            if manual { monitor.check_now(); }
            assert!(futures_util::poll!(run.as_mut()).is_pending());
            assert_eq!(attempts.get(), expected, "checks at minute {minutes}");
            assert_eq!(published.get(), expected);
        };
        step(0, 0, true, false, 1).await;
        step(4, 9, true, false, 1).await;
        step(5, 0, true, false, 2).await;
        step(19, 0, true, false, 2).await;
        step(20, 0, true, false, 3).await;
        step(79, 0, true, false, 3).await;
        step(80, 0, true, false, 4).await;
        step(139, 0, true, false, 4).await;
        step(140, 0, false, false, 4).await;
        step(141, 0, false, true, 5).await;
        step(201, 0, true, false, 5).await;
        step(141 + 1440, 0, true, false, 6).await;
    }
}
