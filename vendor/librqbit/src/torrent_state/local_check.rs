use std::{
    future::Future,
    sync::{Arc, atomic::{AtomicU64, Ordering}},
};

use anyhow::{Context, Result, bail};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use crate::spawn_utils::BlockingSpawner;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalCheckState {
    #[default]
    Running,
    PauseRequested,
    Paused,
}

/// Each manual disk operation has its own control, including while it waits
/// for admission. Clones refer to the same operation.
#[derive(Clone)]
pub struct LocalCheckControl {
    state: watch::Sender<LocalCheckState>,
    checked_bytes: Arc<AtomicU64>,
    cancelled: CancellationToken,
    observer: Option<Arc<dyn Fn(u64) + Send + Sync>>,
}

impl Default for LocalCheckControl {
    fn default() -> Self {
        Self {
            state: watch::Sender::new(LocalCheckState::Running),
            checked_bytes: Arc::new(AtomicU64::new(0)),
            cancelled: CancellationToken::new(),
            observer: None,
        }
    }
}

impl LocalCheckControl {
    pub fn set_paused(&self, paused: bool) {
        self.state.send_if_modified(|state| match (*state, paused) {
            (LocalCheckState::Running, true) => {
                *state = LocalCheckState::PauseRequested;
                true
            }
            (LocalCheckState::PauseRequested | LocalCheckState::Paused, false) => {
                *state = LocalCheckState::Running;
                true
            }
            _ => false,
        });
    }

    pub fn state(&self) -> LocalCheckState {
        *self.state.borrow()
    }

    /// Completed piece progress in the same units as the torrent snapshot,
    /// including both passes of a recovery.
    pub fn checked_bytes(&self) -> u64 {
        self.checked_bytes.load(Ordering::Acquire)
    }

    pub fn with_progress_observer(
        mut self,
        observer: impl Fn(u64) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    pub(super) fn progress(&self, bytes: u64) {
        self.checked_bytes.store(bytes, Ordering::Release);
        if let Some(observer) = &self.observer {
            observer(bytes);
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.cancel();
    }

    /// Called between bounded reads/writes. The containing future keeps its
    /// piece hash, scratch data and cursor when it yields to the disk runner.
    pub async fn checkpoint(&self) -> Result<()> {
        self.checkpoint_with(|| Ok(())).await.map(drop)
    }

    /// When a write is interrupted, its caller can capture the descriptor's
    /// identity before yielding and compare the current path on return.
    pub async fn checkpoint_with<T>(
        &self,
        before_wait: impl FnOnce() -> Result<T>,
    ) -> Result<Option<T>> {
        let mut saved = None;
        if self.state() != LocalCheckState::Running {
            saved = Some(before_wait()?);
            let mut state = self.state.subscribe();
            tokio::select! {
                biased;
                _ = self.cancelled.cancelled() => bail!("local check cancelled"),
                result = state.wait_for(|s| *s == LocalCheckState::Running) => { result?; }
            }
        }
        anyhow::ensure!(!self.cancelled.is_cancelled(), "local check cancelled");
        Ok(saved)
    }

    /// Poll disk work in a blocking context only while both permits are held.
    /// A checkpoint yields its stack back here so a suspended transfer uses
    /// neither a worker thread nor a shared permit.
    pub(super) async fn run<T>(
        &self,
        init_slots: &Semaphore,
        spawner: &BlockingSpawner,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut work = std::pin::pin!(work);
        let mut state = self.state.subscribe();
        loop {
            let current = *state.borrow_and_update();
            if current == LocalCheckState::PauseRequested {
                self.state.send_if_modified(|state| {
                    if *state != LocalCheckState::PauseRequested {
                        return false;
                    }
                    *state = LocalCheckState::Paused;
                    true
                });
                continue;
            }
            tokio::select! {
                biased;
                _ = self.cancelled.cancelled() => bail!("local check cancelled"),
                change = state.changed() => { change.context("local check closed")?; }
                result = async {
                    let _slot = init_slots.acquire().await?;
                    spawner.poll_with_semaphore(work.as_mut()).await
                }, if current == LocalCheckState::Running => return result,
            }
        }
    }
}
