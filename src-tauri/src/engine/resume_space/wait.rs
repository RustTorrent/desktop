use super::{Engine, ManagedTorrent, ResumeSpace, Session, available_at_root, status_with_space};
use crate::{
    Desktop,
    engine::recheck_storage::pin_root_identity,
    space_wait::{DRIVE_UNAVAILABLE, DirectoryId, IDENTIFY_TIMEOUT, POLL_INTERVAL, Probe, ResumeWait},
};
use anyhow::{Context, Result};
use librqbit::TorrentStatsState;
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const CHANGED: &str = "La transferencia ya no está esperando espacio en disco.";
const RECHECK_ALLOCATION: Duration = Duration::from_secs(60);

impl Engine {
    fn held_import(&self, id: usize, hash: &str) -> Option<Arc<ManagedTorrent>> {
        let handle = self.checked_handle(id, hash).ok()?;
        if !handle.needs_space_review()
            || !matches!(handle.scheduling_state().0,
                TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true })
            || self.queue.policy().is_some_and(|p| p.transfer_state(hash, false) != "paused")
            || self.folders.status(hash, handle.output_folder()).pending_path.is_some()
        {
            return None;
        }
        Some(handle)
    }
}

struct HeldImport {
    id: usize,
    hash: String,
    handle: Weak<ManagedTorrent>,
    directory: DirectoryId,
}

impl HeldImport {
    fn current(&self, engine: &Engine) -> Option<Arc<ManagedTorrent>> {
        let handle = engine.held_import(self.id, &self.hash)?;
        Weak::ptr_eq(&Arc::downgrade(&handle), &self.handle).then_some(handle)
    }
}

impl Desktop {
    pub(crate) async fn wait_for_resume_space(self: &Arc<Self>, id: usize, hash: &str) -> Result<()> {
        self.wait_for_resume_space_probed(id, hash, Arc::new(available_at_root), POLL_INTERVAL).await
    }

    async fn wait_for_resume_space_probed(
        self: &Arc<Self>, id: usize, hash: &str, probe: Arc<Probe>, interval: Duration,
    ) -> Result<()> {
        let (handle, wait) = {
            let _lock = self.engine.mutations.lock().await;
            let handle = self.engine.held_import(id, hash).context(CHANGED)?;
            let Some(wait) = self.engine.space_waits.register_resume(id, hash)? else { return Ok(()) };
            (handle, wait)
        };
        let path = handle.output_folder().to_owned();
        let original_directory = handle.shared().storage_folder_id();
        let owner = Arc::downgrade(self);
        let hash = hash.to_owned();
        let original = Arc::downgrade(&handle);
        let (armed, result) = tokio::sync::oneshot::channel();
        // The task owns registration and cleanup even if its caller closes the dialog.
        self.runtime.spawn(async move {
            let initial = probe.clone();
            let sample = tokio::task::spawn_blocking(move || initial(&path));
            let identified = tokio::select! {
                biased;
                _ = wait.cancel.cancelled() => Err(anyhow::anyhow!(CHANGED)),
                observed = tokio::time::timeout(IDENTIFY_TIMEOUT, sample) =>
                    observed.ok().and_then(Result::ok).flatten()
                        .filter(|(id, _)| original_directory.is_none_or(|original| original == *id))
                        .context(DRIVE_UNAVAILABLE),
            };
            match identified {
                Ok((directory, _)) => {
                    let _ = armed.send(Ok(()));
                    let held = HeldImport { id, hash, handle: original, directory };
                    monitor(&owner, &held, &wait, interval, &probe).await;
                }
                Err(e) => {
                    if let Some(app) = owner.upgrade() {
                        app.engine.space_waits.finish_resume(id, &wait);
                    }
                    let _ = armed.send(Err(e));
                    return;
                }
            }
            if let Some(app) = owner.upgrade() {
                app.engine.space_waits.finish_resume(id, &wait);
            }
        });
        result.await.context(CHANGED)?
    }
}

// During a long shortfall, keep checking the actual volume on each poll and avoid
// reopening every selected file. Periodically resample extents for external edits.
struct Shortfall {
    target: u64,
    measured: Instant,
}

impl Shortfall {
    fn estimate(&self, free: u64) -> Option<ResumeSpace> {
        (free < self.target && self.measured.elapsed() < RECHECK_ALLOCATION)
            .then(|| ResumeSpace::Short { free, missing: self.target - free })
    }
}

async fn monitor(owner: &Weak<Desktop>, held: &HeldImport, wait: &Arc<ResumeWait>, interval: Duration, probe: &Arc<Probe>) {
    let mut shortfall: Option<Shortfall> = None;
    loop {
        let Some(app) = owner.upgrade() else { return };
        let Some(handle) = held.current(&app.engine) else { return };
        let path = handle.output_folder().to_owned();
        let read = probe.clone();
        // Never start a second poll while a timed-out read is still in the OS.
        let busy = app.engine.queue.admission_reads.busy(held.directory.0);
        let observation = if busy {
            None
        } else {
            tokio::select! {
                biased;
                _ = wait.cancel.cancelled() => return,
                result = tokio::task::spawn_blocking(move || read(&path)) => result.ok().flatten(),
            }
        };
        let sample = match observation {
            None if busy => ResumeSpace::Checking,
            None => ResumeSpace::Unavailable,
            Some((directory, _)) if directory != held.directory => return,
            Some(_) if matches!(handle.scheduling_state().0, TorrentStatsState::Initializing { .. }) =>
                ResumeSpace::Checking,
            Some((_, free)) => match shortfall.as_ref().and_then(|s| s.estimate(free)) {
                Some(estimate) => estimate,
                None => {
                    let session = app.engine.session.clone();
                    let cancel = wait.cancel.clone();
                    let review = tokio::task::spawn_blocking(move ||
                        status_with_space(&session, &handle, &|| cancel.is_cancelled(), false, |_| Some(free)));
                    let result = tokio::select! {
                        biased;
                        _ = wait.cancel.cancelled() => return,
                        result = review => result,
                    };
                    let sample = result.ok().and_then(Result::ok).map(|(sample, _)| sample).unwrap_or(ResumeSpace::Unavailable);
                    if let ResumeSpace::Short { free, missing } = sample {
                        shortfall = Some(Shortfall { target: free.saturating_add(missing), measured: Instant::now() });
                    }
                    sample
                }
            },
        };
        if !matches!(sample, ResumeSpace::Short { .. }) { shortfall = None; }
        // A standalone fit still needs the sibling check under the mutation lock.
        // Keep a published conflict stable until both measurements are available.
        // Another transfer owns the drive check. A skipped poll says nothing
        // about this download, so leave its most recent reading on screen.
        if !busy && (!matches!(sample, ResumeSpace::Fits { .. }) || !matches!(
            app.engine.space_waits.resume_wait_status(held.id, &held.hash), Some(ResumeSpace::Shared { .. })
        )) {
            wait.publish(sample);
        }
        // Reusing unverified extents can need additional copy-on-write space. The
        // user can accept that uncertainty with Resume; the monitor waits for Fits.
        if matches!(sample, ResumeSpace::Fits { .. }) {
            match resume_if_ready(&app.engine, held, wait, probe, interval).await {
                Ok(None) => return,
                Ok(Some(sample)) => wait.publish(sample),
                Err(_) => { crate::diagnostics::operation_failed(); return; }
            }
        }
        drop(app);
        tokio::select! {
            _ = wait.cancel.cancelled() => return,
            _ = wait.refresh.notified() => shortfall = None,
            _ = tokio::time::sleep(interval) => {}
        }
    }
}

// None means this one-shot decision is retired or has entered the normal queue.
async fn resume_if_ready(
    engine: &Engine, held: &HeldImport, wait: &Arc<ResumeWait>, probe: &Arc<Probe>, interval: Duration,
) -> Result<Option<ResumeSpace>> {
    let _lock = tokio::select! {
        biased;
        _ = wait.cancel.cancelled() => return Ok(None),
        lock = engine.mutations.lock() => lock,
    };
    let Some(handle) = held.current(engine) else { return Ok(None) };
    if wait.cancel.is_cancelled() { return Ok(None); }
    let queued = engine.queue.policy().is_some();
    let volume = held.directory.0;
    let Some(reads) = engine.queue.admission_reads.begin(volume, &wait.cancel) else {
        return Ok(Some(ResumeSpace::Checking));
    };
    // The queue makes this decision at slot assignment. Without a queue,
    // sample the running siblings immediately before the final free-space read.
    let active = if queued { Some(0) } else {
        super::ActiveDownloads::running(&engine.session).measure(&engine.session, volume, &reads).await
    };
    let observed = guarded_space(&engine.session, &handle, held.directory, &engine.state_dir,
        &reads, probe.clone(), !queued).await?;
    // Reconciliation does its own admission check, possibly on this same drive.
    drop(reads);
    if wait.cancel.is_cancelled() { return Ok(None); }
    let (_pin, free) = match observed {
        GuardedSpace::Replaced => return Ok(None),
        GuardedSpace::Wait(sample) => return Ok(Some(sample)),
        GuardedSpace::Fits { pin, free, required } => {
            if let Some(sample) = ResumeSpace::shared(free, required, active) {
                return Ok(Some(sample));
            }
            (pin, free)
        }
    };
    // A non-fitting candidate must not consume the cooldown of a smaller one.
    let Some(_attempt) = engine.space_waits.claim_volume(volume, Instant::now(), interval) else {
        return Ok(Some(ResumeSpace::Fits { free }));
    };
    let handoff = wait.handoff.lock().await;
    if wait.cancel.is_cancelled() { return Ok(None); }
    if queued {
        if engine.queue.set_guarded_intent(&held.hash, true, Some(held.directory)).is_err() {
            // The scheduler can only retry its last saved policy, which still
            // excludes this import. Keep the original approval. The next poll
            // checks the directory, selection and free bytes all over again.
            crate::diagnostics::queue_update_failed();
            return Ok(Some(ResumeSpace::Fits { free }));
        }
        engine.space_waits.finish_resume(held.id, wait);
        drop(handoff);
        engine.queue.reconcile(&engine.session).await?;
        return Ok(None);
    }
    engine.session.unpause(&handle).await?;
    // A volume can fill between admission and a scheduler's own slot check.
    Ok(held.current(engine).map(|_| ResumeSpace::Checking))
}

pub(in crate::engine) enum GuardedSpace {
    Replaced,
    Wait(ResumeSpace),
    Fits { pin: std::fs::File, free: u64, required: u64 },
}

pub(in crate::engine) async fn guarded_space(
    session: &Arc<Session>, handle: &Arc<ManagedTorrent>, directory: DirectoryId,
    state: &Path, reads: &super::admission::ReadWindow, probe: Arc<Probe>, measure_cost: bool,
) -> Result<GuardedSpace> {
    let path = handle.output_folder().to_owned();
    let Some(root) = reads.read(move |_| pin_root_identity(&path)).await else {
        return Ok(GuardedSpace::Wait(ResumeSpace::Checking));
    };
    let Some((id, pin)) = root else {
        return Ok(GuardedSpace::Wait(ResumeSpace::Unavailable));
    };
    if id != directory || handle.shared().storage_folder_id().is_some_and(|original| original != id) {
        return Ok(GuardedSpace::Replaced);
    }
    // Journal recovery can change files. It must finish before the lock can be
    // handed to another command, even if the user cancels the wait meanwhile.
    let state = state.to_owned();
    let hash = handle.info_hash().as_string();
    tokio::task::spawn_blocking(move || crate::removal::finish_pending(&state, &hash, false))
        .await?.context("No se pudieron restaurar los archivos de una retirada interrumpida.")?;
    let target = handle.clone();
    let session = session.clone();
    reads.read(move |cancel| {
        let (sample, required) = status_with_space(&session, &target, &|| cancel.is_cancelled(), measure_cost, |path|
            probe(path).filter(|(id, _)| *id == directory).map(|(_, free)| free))?;
        // Keep the Windows directory pinned through queue admission. On Linux a
        // directory fd does not prevent renames, so also compare its current name.
        #[cfg(not(windows))]
        if available_at_root(target.output_folder()).map(|(id, _)| id) != Some(directory) {
            return Ok(GuardedSpace::Wait(ResumeSpace::Unavailable));
        }
        Ok(match sample {
            ResumeSpace::Fits { free } => GuardedSpace::Fits { pin, free, required },
            other => GuardedSpace::Wait(other),
        })
    }).await.unwrap_or(Ok(GuardedSpace::Wait(ResumeSpace::Checking)))
}
