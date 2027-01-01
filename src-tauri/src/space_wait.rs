use crate::{Desktop, engine::{DiskFullIncident, resume_space::ResumeSpace}};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, Weak, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(12);
pub(crate) const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(4);
const HEADROOM: u64 = 64 * 1024 * 1024;
const CHANGED: &str = "La transferencia ya no está esperando espacio en disco.";
pub(crate) const DRIVE_UNAVAILABLE: &str =
    "No se pudo comprobar la carpeta de descarga. Comprueba que la unidad esté conectada.";

pub(crate) type DirectoryId = (u64, u64);
pub(crate) type Probe = dyn Fn(&Path) -> Option<(DirectoryId, u64)> + Send + Sync;

/// One uninterrupted wait. Rearming even the same failed write is a new decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct WaitKey(u64);

impl WaitKey {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DiskRetry {
    Waiting,
    Retired,
    Restarted,
}

struct Wait {
    key: WaitKey,
    incident: DiskFullIncident,
    threshold: AtomicU64,
    cancel: CancellationToken,
    refresh: tokio::sync::Notify,
}

pub(crate) struct ResumeWait {
    key: WaitKey,
    hash: String,
    sample: Mutex<ResumeSpace>,
    // Cancellation can interrupt a drive read, but once a queue write starts
    // it must observe whether that write actually accepted this wait.
    pub(crate) handoff: tokio::sync::Mutex<()>,
    pub(crate) cancel: CancellationToken,
    pub(crate) refresh: tokio::sync::Notify,
}

impl ResumeWait {
    pub(crate) fn publish(&self, sample: ResumeSpace) {
        *self.sample.lock().unwrap_or_else(|p| p.into_inner()) = sample;
    }
}

#[derive(Default)]
struct State {
    waits: BTreeMap<usize, Arc<Wait>>,
    imports: BTreeMap<usize, Arc<ResumeWait>>,
    // None while a retry is running, then the earliest time another can start.
    attempts: BTreeMap<u64, Option<Instant>>,
    closed: bool,
}

#[derive(Default)]
pub(crate) struct SpaceWaits(Mutex<State>);

pub(crate) struct VolumeAttempt<'a> {
    waits: &'a SpaceWaits,
    volume: u64,
    spacing: Duration,
}

impl Drop for VolumeAttempt<'_> {
    fn drop(&mut self) {
        self.waits.state().attempts.insert(self.volume, Some(Instant::now() + self.spacing));
    }
}

pub(crate) fn threshold(piece: u64, remaining: Option<u64>) -> u64 {
    HEADROOM
        .max(piece)
        .min(remaining.unwrap_or(u64::MAX))
        .max(1)
}

impl SpaceWaits {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn has_active_wait(&self) -> bool {
        let state = self.state();
        !state.waits.is_empty() || !state.imports.is_empty()
    }

    fn register(&self, incident: DiskFullIncident) -> Result<Option<Arc<Wait>>> {
        let mut state = self.state();
        ensure!(!state.closed, CHANGED);
        if state
            .waits
            .get(&incident.id)
            .is_some_and(|old| old.incident.same_failure(&incident))
        {
            return Ok(None);
        }
        let wait = Arc::new(Wait {
            key: WaitKey::new(),
            threshold: AtomicU64::new(threshold(incident.piece_bytes, incident.remaining)),
            incident,
            cancel: CancellationToken::new(),
            refresh: tokio::sync::Notify::new(),
        });
        if let Some(old) = state.waits.insert(wait.incident.id, wait.clone()) {
            old.cancel.cancel();
        }
        Ok(Some(wait))
    }

    pub(crate) fn snapshot(&self) -> BTreeMap<usize, (String, u64)> {
        self.state()
            .waits
            .iter()
            .map(|(&id, wait)| (id, (wait.incident.hash.clone(), wait.threshold.load(Ordering::Acquire))))
            .collect()
    }

    pub(crate) fn watching_write(&self, id: usize, hash: &str, generation: u64) -> bool {
        self.write_key(id, hash, generation).is_some()
    }

    pub(crate) fn write_key(&self, id: usize, hash: &str, generation: u64) -> Option<WaitKey> {
        self.state().waits.get(&id)
            .filter(|w| w.incident.hash == hash && w.incident.generation == generation)
            .map(|w| w.key)
    }

    pub(crate) fn resume_key(&self, id: usize, hash: &str) -> Option<WaitKey> {
        self.state().imports.get(&id).filter(|w| w.hash == hash).map(|w| w.key)
    }

    pub(crate) fn register_resume(&self, id: usize, hash: &str) -> Result<Option<Arc<ResumeWait>>> {
        let mut state = self.state();
        ensure!(!state.closed, CHANGED);
        if state.imports.get(&id).is_some_and(|w| w.hash == hash) {
            return Ok(None);
        }
        let wait = Arc::new(ResumeWait {
            key: WaitKey::new(),
            hash: hash.into(),
            sample: Mutex::new(ResumeSpace::Checking),
            handoff: tokio::sync::Mutex::new(()),
            cancel: CancellationToken::new(),
            refresh: tokio::sync::Notify::new(),
        });
        if let Some(old) = state.imports.insert(id, wait.clone()) {
            old.cancel.cancel();
        }
        Ok(Some(wait))
    }

    pub(crate) fn resume_snapshot(&self) -> BTreeMap<usize, String> {
        self.state().imports.iter().map(|(&id, w)| (id, w.hash.clone())).collect()
    }

    pub(crate) fn resume_wait_status(&self, id: usize, hash: &str) -> Option<ResumeSpace> {
        let state = self.state();
        let wait = state.imports.get(&id).filter(|w| w.hash == hash)?;
        Some(*wait.sample.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub(crate) fn selection_changed(&self, id: usize, hash: &str, write_failure: Option<(u64, Option<u64>)>) {
        let state = self.state();
        if let Some((generation, remaining)) = write_failure
            && let Some(wait) = state.waits.get(&id)
            && wait.incident.hash == hash && wait.incident.generation == generation
        {
            wait.threshold.store(threshold(wait.incident.piece_bytes, remaining), Ordering::Release);
            wait.refresh.notify_one();
        }
        if let Some(wait) = state.imports.get(&id).filter(|w| w.hash == hash) {
            wait.publish(ResumeSpace::Checking);
            wait.refresh.notify_one();
        }
    }

    pub(crate) fn finish_resume(&self, id: usize, wait: &Arc<ResumeWait>) {
        let mut state = self.state();
        if state.imports.get(&id).is_some_and(|w| Arc::ptr_eq(w, wait)) {
            state.imports.remove(&id);
        }
    }

    pub(crate) fn cancel(&self, id: usize, hash: &str) {
        self.cancel_matching(id, hash, None);
    }

    /// Compare and remove under one lock. A new worker can take this slot
    /// between the UI's last status check and the actual cancellation.
    pub(crate) fn cancel_matching(&self, id: usize, hash: &str, key: Option<WaitKey>) -> bool {
        let mut state = self.state();
        let mut cancelled = false;
        if let Some(wait) = state.imports.get(&id).cloned()
            && wait.hash == hash && key.is_none_or(|k| k == wait.key)
            && let Ok(_handoff) = wait.handoff.try_lock()
        {
            state.imports.remove(&id);
            wait.cancel.cancel();
            cancelled = true;
        }
        if state
            .waits
            .get(&id)
            .is_some_and(|w| w.incident.hash == hash && key.is_none_or(|k| k == w.key))
            && let Some(wait) = state.waits.remove(&id)
        {
            wait.cancel.cancel();
            cancelled = true;
        }
        cancelled
    }

    fn finish(&self, wait: &Arc<Wait>) {
        let mut state = self.state();
        if state
            .waits
            .get(&wait.incident.id)
            .is_some_and(|current| Arc::ptr_eq(current, wait))
        {
            state.waits.remove(&wait.incident.id);
        }
    }

    pub(crate) fn claim_volume(&self, volume: u64, now: Instant, spacing: Duration) -> Option<VolumeAttempt<'_>> {
        let mut state = self.state();
        state.attempts.retain(|_, next| next.is_none_or(|next| now < next));
        if state.closed { return None; }
        let std::collections::btree_map::Entry::Vacant(slot) = state.attempts.entry(volume) else { return None };
        slot.insert(None);
        Some(VolumeAttempt { waits: self, volume, spacing })
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.state();
        state.closed = true;
        for (_, wait) in std::mem::take(&mut state.imports) {
            wait.cancel.cancel();
        }
        for (_, wait) in std::mem::take(&mut state.waits) {
            wait.cancel.cancel();
        }
    }
}

impl Desktop {
    pub(crate) async fn wait_for_space(self: &Arc<Self>, id: usize, hash: &str) -> Result<()> {
        self.wait_for_space_probed(
            id,
            hash,
            Arc::new(crate::engine::available_at_root),
            POLL_INTERVAL,
        )
        .await
    }

    pub(crate) async fn wait_for_space_probed(
        self: &Arc<Self>,
        id: usize,
        hash: &str,
        probe: Arc<Probe>,
        interval: Duration,
    ) -> Result<()> {
        let incident = self.engine.disk_full_incident(id, hash).context(CHANGED)?;
        let read = probe.clone();
        let path = incident.folder.clone();
        let sample = tokio::task::spawn_blocking(move || read(&path));
        let (directory, _) = tokio::time::timeout(IDENTIFY_TIMEOUT, sample)
            .await
            .context(DRIVE_UNAVAILABLE)?
            .context(DRIVE_UNAVAILABLE)?
            .context(DRIVE_UNAVAILABLE)?;
        ensure!(incident.original_directory.is_none_or(|original| original == directory), DRIVE_UNAVAILABLE);
        // Pair the current selection with registration before any later edit publishes an update.
        let wait = {
            let _mutation = self.engine.hold_library_mutation().await;
            let current = self.engine.disk_full_incident(id, hash).context(CHANGED)?;
            ensure!(current.same_failure(&incident), CHANGED);
            self.engine.space_waits.register(current)?
        };
        if let Some(wait) = wait {
            let desktop = Arc::downgrade(self);
            self.runtime.spawn(async move {
                poll(&desktop, &wait, directory, probe, interval).await;
                if let Some(app) = desktop.upgrade() {
                    app.engine.space_waits.finish(&wait);
                }
            });
        }
        Ok(())
    }
}

enum Observation {
    Wait,
    Ready(u64),
    Replaced,
}

fn observe(
    original: DirectoryId,
    measurement: Option<(DirectoryId, u64)>,
    minimum: u64,
) -> Observation {
    let Some((directory, free)) = measurement else {
        return Observation::Wait;
    };
    if original != directory {
        return Observation::Replaced;
    }
    if free >= minimum {
        Observation::Ready(directory.0)
    } else {
        Observation::Wait
    }
}

async fn poll(
    desktop: &Weak<Desktop>,
    wait: &Arc<Wait>,
    directory: DirectoryId,
    probe: Arc<Probe>,
    interval: Duration,
) {
    let incident = &wait.incident;
    loop {
        let Some(app) = desktop.upgrade() else { return };
        if wait.cancel.is_cancelled()
            || app
                .engine
                .disk_full_incident(incident.id, &incident.hash)
                .is_none_or(|current| !current.same_failure(incident))
        {
            return;
        }
        drop(app);
        let path = incident.folder.clone();
        let read = probe.clone();
        let measurement = tokio::select! {
            biased;
            _ = wait.cancel.cancelled() => return,
            sample = tokio::task::spawn_blocking(move || read(&path)) => match sample {
                Ok(value) => value,
                Err(_) => return,
            },
        };
        match observe(directory, measurement, wait.threshold.load(Ordering::Acquire)) {
            Observation::Replaced => return,
            Observation::Ready(volume) => {
                let Some(app) = desktop.upgrade() else { return };
                // Leave a fresh measurement between attempts on the same volume.
                if let Some(_attempt) = app
                    .engine
                    .space_waits
                    .claim_volume(volume, Instant::now(), interval)
                {
                    match app.engine.retry_disk_full(incident, &wait.cancel, directory, probe.clone()).await {
                        Ok(DiskRetry::Waiting) => {}
                        Ok(DiskRetry::Retired | DiskRetry::Restarted) => return,
                        Err(_) => { crate::diagnostics::operation_failed(); return; }
                    }
                }
            }
            Observation::Wait => {}
        }
        tokio::select! {
            _ = wait.cancel.cancelled() => return,
            _ = wait.refresh.notified() => {},
            _ = tokio::time::sleep(interval) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_probe_identifies_the_download_directory_even_on_the_same_drive() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("download");
        assert!(crate::engine::available_at_root(&folder).is_none());
        std::fs::create_dir(&folder)?;
        let (first, _) = crate::engine::available_at_root(&folder).context("first directory")?;
        std::fs::rename(&folder, temp.path().join("moved"))?;
        assert!(crate::engine::available_at_root(&folder).is_none());
        std::fs::create_dir(&folder)?;
        let (second, _) =
            crate::engine::available_at_root(&folder).context("replacement directory")?;
        assert_eq!(first.0, second.0);
        assert_ne!(first, second);
        Ok(())
    }

    #[test]
    fn cancelling_and_rearming_keeps_the_new_wait_owned_by_its_worker() -> Result<()> {
        let waits = SpaceWaits::default();
        let incident = DiskFullIncident {
            id: 9,
            hash: "first".into(),
            folder: "library".into(),
            original_directory: None,
            piece_bytes: 16384,
            generation: 1,
            remaining: Some(1200),
        };
        let first = waits.register(incident.clone())?.unwrap();
        assert!(waits.register(incident.clone())?.is_none());
        let key = waits.write_key(9, "first", 1).unwrap();
        assert_eq!(waits.write_key(9, "first", 2), None);
        assert_eq!(waits.write_key(9, "other", 1), None);
        waits.cancel(9, "unrelated");
        assert!(!first.cancel.is_cancelled());
        assert!(waits.cancel_matching(9, "first", Some(key)));
        assert!(first.cancel.is_cancelled());
        let rearmed = waits.register(incident.clone())?.unwrap();
        assert_ne!(waits.write_key(9, "first", 1), Some(key));
        assert!(!waits.cancel_matching(9, "first", Some(key)));
        assert!(!rearmed.cancel.is_cancelled());
        waits.cancel(9, "first");
        assert!(rearmed.cancel.is_cancelled());
        waits.selection_changed(9, "first", Some((1, Some(200))));
        assert!(waits.snapshot().is_empty());
        let next_incident = DiskFullIncident { generation: 2, ..incident.clone() };
        let second = waits.register(next_incident)?.unwrap();
        waits.finish(&first);
        waits.selection_changed(9, "first", Some((1, Some(200))));
        waits.selection_changed(9, "unrelated", Some((2, Some(200))));
        assert_eq!(waits.snapshot().get(&9), Some(&("first".into(), 1200)));
        waits.selection_changed(9, "first", Some((2, Some(450))));
        assert_eq!(waits.snapshot().get(&9), Some(&("first".into(), 450)));
        waits.shutdown();
        assert!(second.cancel.is_cancelled() && waits.snapshot().is_empty());
        assert!(waits.register(incident).is_err());
        Ok(())
    }

    #[test]
    fn freeing_a_volume_observes_the_original_directory_and_coordinates_its_transfers() {
        let dir = (7, 1);
        assert_eq!(threshold(16_384, Some(1024)), 1024);
        assert_eq!(threshold(16_384, None), HEADROOM);
        assert_eq!(threshold(2 * HEADROOM, None), 2 * HEADROOM);
        assert!(matches!(observe(dir, None, 1024), Observation::Wait));
        assert!(matches!(
            observe(dir, Some(((7, 1), 1023)), 1024),
            Observation::Wait
        ));
        assert!(matches!(
            observe(dir, Some(((7, 1), 1024)), 1024),
            Observation::Ready(7)
        ));
        assert!(matches!(
            observe(dir, Some(((8, 1), 4000)), 1024),
            Observation::Replaced
        ));
        assert!(matches!(
            observe(dir, Some(((7, 2), 4000)), 1024),
            Observation::Replaced
        ));
        let waits = SpaceWaits::default();
        let now = Instant::now();
        let first = waits.claim_volume(7, now, POLL_INTERVAL).unwrap();
        assert!(waits.claim_volume(7, now, POLL_INTERVAL).is_none());
        assert!(waits.claim_volume(8, now, POLL_INTERVAL).is_some());
        // Even an attempt stuck behind a slow engine mutation owns its volume.
        assert!(waits.claim_volume(7, now + POLL_INTERVAL * 5, POLL_INTERVAL).is_none());
        drop(first);
        let finished = Instant::now();
        assert!(waits.claim_volume(7, finished, POLL_INTERVAL).is_none());
        assert!(waits.claim_volume(7, finished + POLL_INTERVAL, POLL_INTERVAL).is_some());
    }
}
