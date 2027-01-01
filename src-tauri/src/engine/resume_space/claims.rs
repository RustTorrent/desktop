use super::{ManagedTorrent, Session, active::pending_bytes, admission::ReadWindow};
use librqbit::TorrentStatsState;
use std::{collections::HashMap, sync::Arc};

/// A single scheduling decision. No free-space observation or claim is kept
/// across passes. Recompute from verified progress so a completed piece is
/// never charged both as an existing allocation and as a future write.
#[derive(Default)]
pub(in crate::engine) struct ActiveDownloads {
    ordinary: Arc<Vec<Arc<ManagedTorrent>>>,
    alongside: usize,
    measured: HashMap<u64, Vec<(usize, Option<u64>)>>,
}

impl ActiveDownloads {
    pub(in crate::engine) fn running(session: &Arc<Session>) -> Self {
        let active = session.with_torrents(|iter| iter.filter_map(|(_, h)| {
            matches!(h.scheduling_state(), (
                TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false }, false
            )).then(|| h.clone())
        }).collect());
        Self::in_order(active, 0)
    }

    /// For a limited queue, consider the regular downloads that could run
    /// alongside the proposed start. A displaced download has no claim.
    pub(in crate::engine) fn in_order(ordinary: Vec<Arc<ManagedTorrent>>, limit: u16) -> Self {
        let others = if limit == 0 { usize::MAX } else { usize::from(limit) - 1 };
        Self { alongside: others, ordinary: Arc::new(ordinary), ..Self::default() }
    }

    /// The candidate just took a slot. Its cost is now in the batch total.
    pub(in crate::engine) fn started(&mut self) {
        self.alongside = self.alongside.saturating_sub(1);
    }

    /// Reconciliation republishes the queue every second, even when the same
    /// transfers still own all the slots. Compare their identities in order.
    pub(in crate::engine) fn same_slots(&self, other: &Self) -> bool {
        let slots = self.ordinary.len().min(self.alongside);
        slots == other.ordinary.len().min(other.alongside)
            && self.ordinary.iter().zip(other.ordinary.iter()).take(slots).all(|(a, b)| Arc::ptr_eq(a, b))
    }

    fn sample(&self, session: &Arc<Session>, volume: u64, cancelled: &dyn Fn() -> bool) -> Vec<(usize, Option<u64>)> {
        let mut values = Vec::new();
        let mut total = 0u64;
        for (i, handle) in self.ordinary.iter().take(self.alongside).enumerate() {
            let Some(bytes) = pending_bytes(session, handle, volume, cancelled) else {
                values.push((i, None));
                break;
            };
            if bytes > 0 {
                total = total.saturating_add(bytes);
                values.push((i, Some(total)));
            }
        }
        values
    }

    pub(in crate::engine) fn measure_now(&self, session: &Arc<Session>, volume: u64, cancelled: &dyn Fn() -> bool) -> Option<u64> {
        self.sample(session, volume, cancelled).last().map_or(Some(0), |(_, total)| *total)
    }

    /// Sample each drive once, on a blocking worker. Later candidates use a
    /// shorter prefix when another held transfer has occupied a slot.
    pub(in crate::engine) async fn measure(
        &mut self, session: &Arc<Session>, volume: u64, reads: &ReadWindow,
    ) -> Option<u64> {
        if self.alongside == 0 || self.ordinary.is_empty() { return Some(0); }
        if let std::collections::hash_map::Entry::Vacant(slot) = self.measured.entry(volume) {
            let worker = Self { ordinary: self.ordinary.clone(), alongside: self.alongside, ..Self::default() };
            let session = session.clone();
            let values = reads.read(move |token|
                worker.sample(&session, volume, &|| token.is_cancelled())
            ).await?;
            slot.insert(values);
        }
        let values = &self.measured[&volume];
        let end = values.partition_point(|(i, _)| *i < self.alongside);
        values[..end].last().map_or(Some(0), |(_, total)| *total)
    }
}
