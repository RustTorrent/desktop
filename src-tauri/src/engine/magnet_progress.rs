use crate::trackers::safe_endpoint;
use librqbit::{MagnetTrackerObserver, TrackerFailure, TrackerObservation};
use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::{CancellationToken, DropGuard};
use url::Url;

type Endpoint = (String, Option<usize>);

/// One instance per metadata lookup. Only tracker origins are retained.
#[derive(Clone, Default)]
pub(crate) struct MagnetProgress {
    reports: Arc<Mutex<BTreeMap<Endpoint, (u32, TrackerObservation)>>>,
    finished: CancellationToken,
}

#[derive(Debug)]
pub(crate) struct MagnetTrackerReport {
    pub(crate) origin: String,
    pub(crate) occurrence: Option<usize>,
    pub(crate) attempts: u32,
    pub(crate) failure: Option<TrackerFailure>,
    pub(crate) retry_in: Option<Duration>,
}

impl MagnetProgress {
    pub(super) fn completion_guard(&self) -> DropGuard {
        self.finished.clone().drop_guard()
    }

    pub(super) fn observer(&self, trackers: &[String]) -> MagnetTrackerObserver {
        // Full URLs are used only inside this lookup. The UI can keep its
        // redacted rows after the callback (including private passkeys) drops.
        let mut endpoints = HashMap::new();
        let mut counts = HashMap::<String, usize>::new();
        for tracker in trackers {
            let Ok(url) = Url::parse(tracker) else {
                continue;
            };
            if !super::supported_tracker(&url) {
                continue;
            }
            if let Entry::Vacant(entry) = endpoints.entry(url) {
                let origin = safe_endpoint(entry.key().as_str());
                let count = counts.entry(origin.clone()).or_default();
                *count += 1;
                entry.insert((origin, Some(*count)));
            }
        }
        for (origin, occurrence) in endpoints.values_mut() {
            if counts[origin] == 1 {
                *occurrence = None;
            }
        }
        let progress = self.clone();
        Arc::new(move |url, observation| {
            let Some(endpoint) = endpoints.get(url) else {
                return;
            };
            let mut reports = progress.reports.lock().unwrap();
            let (attempts, latest) = reports.entry(endpoint.clone()).or_insert((0, observation));
            *attempts = attempts.saturating_add(1);
            if observation.received >= latest.received {
                *latest = observation;
            }
        })
    }

    pub(crate) fn snapshot(&self) -> Vec<MagnetTrackerReport> {
        self.reports
            .lock()
            .unwrap()
            .iter()
            .map(|((origin, occurrence), (attempts, last))| {
                let retry_in = last
                    .failure
                    .filter(|_| !self.finished.is_cancelled())
                    .map(|_| last.interval.saturating_sub(last.received.elapsed()));
                MagnetTrackerReport {
                    origin: origin.clone(),
                    occurrence: *occurrence,
                    attempts: *attempts,
                    failure: last.failure,
                    retry_in,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
