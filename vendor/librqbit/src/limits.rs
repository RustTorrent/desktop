use arc_swap::ArcSwapOption;
use parking_lot::Mutex;
use serde::Deserialize;
use serde::Serialize;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Notify;

mod budget;
use budget::Budget;

/// One-shot pause rule validated before a new transfer is registered.
/// Zero disables it, u16::MAX pauses on completion, other values are
/// hundredths of the upload/download ratio.
#[derive(Default)]
pub struct InitialShareTarget(pub(crate) u16);

impl InitialShareTarget {
    pub fn new(value: u16) -> Option<Self> {
        crate::session_persistence::valid_share_target(value).then_some(Self(value))
    }
}

#[derive(Default, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitsConfig {
    pub upload_bps: Option<NonZeroU32>,
    pub download_bps: Option<NonZeroU32>,
}

impl LimitsConfig {
    pub(crate) fn is_unlimited(&self) -> bool {
        self.download_bps.is_none() && self.upload_bps.is_none()
    }
}

struct Limit {
    limiter: ArcSwapOption<Bucket>,
    changed: Notify,
}

struct Bucket {
    bps: NonZeroU32,
    capacity: u32,
    budget: Mutex<Budget>,
}

impl Limit {
    fn new_inner(bps: Option<NonZeroU32>) -> Option<Arc<Bucket>> {
        let bps = bps?;
        // BitTorrent requests a whole block even when the per-second limit is lower.
        let capacity = bps.get().max(librqbit_core::constants::CHUNK_SIZE);
        Some(Arc::new(Bucket {
            bps,
            capacity,
            budget: Mutex::new(Budget::full(capacity, Instant::now())),
        }))
    }

    fn new(bps: Option<NonZeroU32>) -> Self {
        Self {
            limiter: ArcSwapOption::new(Self::new_inner(bps)),
            changed: Notify::new(),
        }
    }

    async fn acquire(&self, size: NonZeroU32) -> crate::Result<()> {
        loop {
            // Subscribe before loading the bucket so a profile switch cannot strand this
            // request on the old quota. All woken requests compete for the same new bucket.
            let changed = self.changed.notified();
            let Some(bucket) = self.limiter.load_full() else { return Ok(()) };
            if size.get() > bucket.capacity {
                return Err(governor::InsufficientCapacity(bucket.capacity).into());
            }
            // Sample time under the lock. No task holds the budget while waiting.
            let decision = {
                let mut budget = bucket.budget.lock();
                budget.take(bucket.bps, bucket.capacity, size, Instant::now())
            };
            let Err(wait) = decision else { return Ok(()) };
            tokio::select! {
                biased;
                _ = changed => continue,
                _ = tokio::time::sleep(wait) => continue,
            }
        }
    }

    fn set(&self, limit: Option<NonZeroU32>) {
        if self.get() == limit { return; }
        self.limiter.rcu(|old| {
            if old.as_ref().map(|b| b.bps) == limit { old.clone() } else { Self::new_inner(limit) }
        });
        self.changed.notify_waiters();
    }

    fn get(&self) -> Option<NonZeroU32> {
        self.limiter.load().as_ref().map(|b| b.bps)
    }
}

pub struct Limits {
    down: Limit,
    up: Limit,
}

impl Limits {
    pub fn new(config: LimitsConfig) -> Self {
        Self {
            down: Limit::new(config.download_bps),
            up: Limit::new(config.upload_bps),
        }
    }

    pub async fn prepare_for_upload(&self, len: NonZeroU32) -> crate::Result<()> {
        self.up.acquire(len).await
    }

    pub async fn prepare_for_download(&self, len: NonZeroU32) -> crate::Result<()> {
        self.down.acquire(len).await
    }

    pub fn set_upload_bps(&self, bps: Option<NonZeroU32>) {
        self.up.set(bps);
    }

    pub fn set_download_bps(&self, bps: Option<NonZeroU32>) {
        self.down.set(bps);
    }

    pub fn get_upload_bps(&self) -> Option<NonZeroU32> {
        self.up.get()
    }

    pub fn get_download_bps(&self) -> Option<NonZeroU32> {
        self.down.get()
    }

    pub fn get_config(&self) -> LimitsConfig {
        LimitsConfig {
            upload_bps: self.get_upload_bps(),
            download_bps: self.get_download_bps(),
        }
    }
}
