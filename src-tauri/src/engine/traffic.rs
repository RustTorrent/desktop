//! Session traffic never follows a row's lifetime or the current library filter.
//! Retain only sample times and payload rates, in memory, for the last 15 minutes.
use super::Engine;
use librqbit::Session;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const WINDOW: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, Default)]
pub(crate) struct TrafficSnapshot {
    /// Requested blocks received, including retransmissions before verification.
    pub(crate) received: u64,
    /// Block payload successfully written to peers, excluding protocol headers.
    pub(crate) sent: u64,
    pub(crate) uptime_secs: u64,
    /// Oldest first. An idle interval has zero rates, a missed interval has no entry.
    pub(crate) samples: Vec<TrafficSample>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TrafficSample {
    pub(crate) age_secs: f32,
    pub(crate) download_bps: u64,
    pub(crate) upload_bps: u64,
}

impl TrafficSample {
    /// A longer interval is a break in the graph, even if both endpoints exist.
    pub(crate) const MAX_GAP_SECS: f32 = 2.5;
}

#[derive(Clone, Copy)]
struct Reading {
    at: Instant,
    received: u64,
    sent: u64,
}

impl Reading {
    fn read(session: &Session) -> Self {
        let counters = session.stats_snapshot().counters;
        Self {
            at: Instant::now(),
            received: counters.fetched_bytes,
            sent: counters.uploaded_bytes,
        }
    }
}

struct History {
    previous: Reading,
    rates: VecDeque<(Instant, u64, u64)>,
}

impl History {
    fn new(previous: Reading) -> Self {
        Self { previous, rates: VecDeque::new() }
    }

    fn record(&mut self, current: Reading) {
        let before = self.previous;
        let elapsed = current.at.saturating_duration_since(before.at);
        if elapsed.is_zero() {
            return;
        }
        self.previous = current;
        if current.received < before.received || current.sent < before.sent {
            // A new counter epoch must never look like a burst or an idle interval.
            self.rates.clear();
            return;
        }
        while self.rates.front().is_some_and(|(at, _, _)| current.at.duration_since(*at) > WINDOW) {
            self.rates.pop_front();
        }
        if elapsed.as_secs_f32() > TrafficSample::MAX_GAP_SECS {
            // Rebase both counters after sleep. Do not interpolate the unobserved span.
            return;
        }
        if self.rates.len() > WINDOW.as_secs() as usize {
            self.rates.pop_front();
        }
        let rate = |bytes: u64| (bytes as f64 / elapsed.as_secs_f64()).round() as u64;
        self.rates.push_back((
            current.at,
            rate(current.received - before.received),
            rate(current.sent - before.sent),
        ));
    }

    fn samples(&self, now: Instant) -> Vec<TrafficSample> {
        let mut samples = Vec::with_capacity(self.rates.len());
        samples.extend(self.rates.iter().filter_map(|&(at, download_bps, upload_bps)| {
            let age = now.saturating_duration_since(at);
            (age <= WINDOW).then_some(TrafficSample {
                age_secs: age.as_secs_f32(),
                download_bps,
                upload_bps,
            })
        }));
        samples
    }
}

pub(super) struct TrafficHistory(Arc<Mutex<History>>);

impl TrafficHistory {
    pub(super) fn start(session: &Arc<Session>, cancel: CancellationToken) -> Self {
        let history = Arc::new(Mutex::new(History::new(Reading::read(session))));
        let weak = Arc::downgrade(&history);
        let session = Arc::downgrade(session);
        tokio::spawn(async move {
            loop {
                // Sleep between samples so resuming a suspended PC never queues
                // catch-up ticks. Elapsed time, not the timer period, sets the rate.
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                let (Some(history), Some(session)) = (weak.upgrade(), session.upgrade()) else {
                    break;
                };
                let current = Reading::read(&session);
                history.lock().unwrap().record(current);
            }
        });
        Self(history)
    }
}

impl Engine {
    pub(crate) fn traffic(&self) -> TrafficSnapshot {
        // Read live totals even during the first second. No UI polling is needed
        // to collect history while the player is open or the app is in the tray.
        let samples = self.traffic.0.lock().unwrap().samples(Instant::now());
        let stats = self.session.stats_snapshot();
        TrafficSnapshot {
            received: stats.counters.fetched_bytes,
            sent: stats.counters.uploaded_bytes,
            uptime_secs: stats.uptime_seconds,
            samples,
        }
    }
}

#[cfg(test)]
mod tests;
