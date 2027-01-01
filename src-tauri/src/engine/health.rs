use super::{TorrentRow, supported_tracker};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use url::Url;

const IDLE_INTERVAL: Duration = Duration::from_secs(30);
// The library normally samples once per second. A sleeping PC or a closed view
// cannot tell us whether the download was idle while nobody was observing it.
const MAX_SAMPLE_GAP: Duration = Duration::from_secs(10);

pub(super) fn discovery_hint(
    private: bool,
    trackers: &[Url],
    has_dht: bool,
) -> Option<&'static str> {
    if private {
        // The session only announces to the first URL of a private transfer.
        return (!trackers.first().is_some_and(supported_tracker)).then_some(
            "Este torrent privado necesita un tracker de su editor o la dirección de un par.",
        );
    }
    (!has_dht && !trackers.iter().any(supported_tracker)).then_some(
        "Añade un tracker en la pestaña Trackers para encontrar pares. También puedes activar DHT en Ajustes.",
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransferHealth {
    NoDiscovery,
    WaitingForPeers { idle_for: Duration },
    WaitingForData { idle_for: Duration },
}

#[derive(PartialEq)]
struct Sample {
    id: usize,
    total: u64,
    verified: u64,
    received: u64,
    connected: bool,
    lacks_discovery: bool,
}

impl Sample {
    fn for_download(row: &TorrentRow) -> Option<Self> {
        (row.state == "downloading" && row.error.is_none() && row.progress_bytes < row.total_bytes)
            .then_some(Self {
                id: row.id,
                total: row.total_bytes,
                verified: row.progress_bytes,
                // A large piece can take minutes to verify on a slow connection.
                // Raw received bytes distinguish that transfer from an idle one.
                received: row.fetched_bytes,
                connected: row.peers != 0,
                lacks_discovery: row.discovery_hint.is_some(),
            })
    }
}

struct Observation {
    sample: Sample,
    since: Instant,
    present: bool,
}

#[derive(Default)]
pub(crate) struct HealthHistory {
    downloads: HashMap<String, Observation>,
    observed_at: Option<Instant>,
}

impl HealthHistory {
    pub(crate) fn observe(&mut self, rows: &[TorrentRow], now: Instant) {
        if self.observed_at.is_some_and(|last| {
            now.checked_duration_since(last)
                .is_none_or(|delta| delta > MAX_SAMPLE_GAP)
        }) {
            self.downloads.clear();
        }
        self.observed_at = Some(now);
        for observation in self.downloads.values_mut() {
            observation.present = false;
        }
        for row in rows {
            let Some(sample) = Sample::for_download(row) else {
                continue;
            };
            if let Some(observation) = self.downloads.get_mut(&row.info_hash) {
                if observation.sample != sample {
                    observation.sample = sample;
                    observation.since = now;
                }
                observation.present = true;
            } else {
                self.downloads.insert(
                    row.info_hash.clone(),
                    Observation {
                        sample,
                        since: now,
                        present: true,
                    },
                );
            }
        }
        self.downloads.retain(|_, observation| observation.present);
    }

    pub(crate) fn status(&self, row: &TorrentRow) -> Option<TransferHealth> {
        let observation = self.downloads.get(&row.info_hash)?;
        let sample = Sample::for_download(row)?;
        if observation.sample != sample {
            return None;
        }
        if sample.lacks_discovery && !sample.connected {
            return Some(TransferHealth::NoDiscovery);
        }
        let idle_for = self.observed_at?.checked_duration_since(observation.since)?;
        if idle_for < IDLE_INTERVAL {
            return None;
        }
        Some(if sample.connected {
            TransferHealth::WaitingForData { idle_for }
        } else {
            TransferHealth::WaitingForPeers { idle_for }
        })
    }
}

#[cfg(test)]
mod tests;
