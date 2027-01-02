//! Payload counters follow a library entry across changes of live peer state.
//! Checking, moving or reading local files never touches them.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(crate) struct PayloadTotals {
    received: AtomicU64,
    sent: AtomicU64,
    saved_received: AtomicU64,
    saved_sent: AtomicU64,
}

impl PayloadTotals {
    pub(crate) fn new((received, sent): (u64, u64)) -> Self {
        Self {
            received: received.into(),
            sent: sent.into(),
            saved_received: received.into(),
            saved_sent: sent.into(),
        }
    }

    fn add(counter: &AtomicU64, bytes: u64) {
        // A restored counter can already be close to the representable limit.
        let _ = counter.fetch_update(Relaxed, Relaxed, |n| Some(n.saturating_add(bytes)));
    }

    pub(super) fn received(&self, bytes: u64) {
        Self::add(&self.received, bytes);
    }

    pub(super) fn sent(&self, bytes: u64) {
        Self::add(&self.sent, bytes);
    }

    pub(super) fn snapshot(&self) -> (u64, u64) {
        (self.received.load(Relaxed), self.sent.load(Relaxed))
    }

    pub(crate) fn pending(&self) -> Option<(u64, u64)> {
        let current = self.snapshot();
        let saved = (self.saved_received.load(Relaxed), self.saved_sent.load(Relaxed));
        (current != saved).then_some(current)
    }

    /// Only advance to the values actually committed. Bytes transferred while
    /// the database was being written must remain pending for the next pass.
    pub(crate) fn committed(&self, (received, sent): (u64, u64)) {
        self.saved_received.store(received, Relaxed);
        self.saved_sent.store(sent, Relaxed);
    }
}
