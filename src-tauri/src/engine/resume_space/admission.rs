//! The scheduler holds the mutation lock while admitting a held import.
//! Bound its read-only disk work. A Windows filesystem call can outlive its
//! timeout, so the worker itself keeps the drive busy until the call returns.
use crate::space_wait::IDENTIFY_TIMEOUT;
use std::{collections::HashSet, sync::{Arc, Mutex}};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Default, Clone)]
pub(in crate::engine) struct AdmissionReads(Arc<Mutex<HashSet<u64>>>);

struct Drive {
    volume: u64,
    reads: AdmissionReads,
}

impl Drop for Drive {
    fn drop(&mut self) {
        self.reads.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.volume);
    }
}

impl AdmissionReads {
    pub(super) fn busy(&self, volume: u64) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).contains(&volume)
    }

    pub(in crate::engine) fn begin(&self, volume: u64, cancel: &CancellationToken) -> Option<ReadWindow> {
        if cancel.is_cancelled() || !self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(volume) {
            return None;
        }
        Some(ReadWindow {
            drive: Arc::new(Drive { volume, reads: self.clone() }),
            deadline: Instant::now() + IDENTIFY_TIMEOUT,
            cancel: cancel.child_token(),
        })
    }
}

pub(in crate::engine) struct ReadWindow {
    drive: Arc<Drive>,
    deadline: Instant,
    cancel: CancellationToken,
}

impl ReadWindow {
    /// Only pass observational operations. Restoring a removal journal or
    /// changing a queue must finish under the lock, never on an abandoned job.
    pub(super) async fn read<T: Send + 'static>(
        &self, work: impl FnOnce(&CancellationToken) -> T + Send + 'static,
    ) -> Option<T> {
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline { return None; }
        let drive = self.drive.clone();
        let cancel = self.cancel.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let _drive = drive;
            (!cancel.is_cancelled()).then(|| work(&cancel))
        });
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => None,
            _ = tokio::time::sleep_until(self.deadline) => {
                self.cancel.cancel();
                None
            }
            result = worker => result.ok().flatten(),
        }
    }
}

impl Drop for ReadWindow {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
