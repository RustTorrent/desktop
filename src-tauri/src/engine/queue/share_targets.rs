//! A completed transfer may request one pause. Always use the library's
//! ordinary paused state, so Resume works even after restarting the client.
use super::*;

/// The tray and library can observe the same transition. Keep one receipt
/// per import in memory, so a slow sample sees the reason exactly once.
#[derive(Default, Clone, Copy)]
pub(crate) struct SharePause {
    pub(crate) target: u16,
    pub(crate) last: Option<(u64, u16)>,
}

impl SharePause {
    pub(crate) fn due(self, payload: Option<(u64, u64)>) -> bool {
        payload.is_some_and(|counts| reached(self.target, counts))
    }
}

#[derive(Default)]
pub(super) struct Receipts {
    serial: u64,
    stopped: HashMap<usize, (Weak<ManagedTorrent>, u64, u16)>,
}

impl DownloadQueue {
    pub(in crate::engine) fn share_pause(&self, handle: &Arc<ManagedTorrent>) -> SharePause {
        let receipts = self.receipts.read().unwrap_or_else(|e| e.into_inner());
        let last = receipts.stopped.get(&handle.id()).and_then(|(source, token, target)| {
            source.ptr_eq(&Arc::downgrade(handle)).then_some((*token, *target))
        });
        SharePause { target: handle.share_target(), last }
    }
}

fn reached(goal: u16, (received, sent): (u64, u64)) -> bool {
    match goal {
        0 => false,
        u16::MAX => true,
        n => received > 0 && u128::from(sent) * 100 >= u128::from(received) * u128::from(n),
    }
}

fn eligible(handle: &ManagedTorrent) -> bool {
    let goal = handle.share_target();
    goal != 0 && reached(goal, handle.payload_totals())
        && matches!(handle.scheduling_state(), (TorrentStatsState::Live, true))
}

#[derive(Default)]
pub(super) struct Scheduler {
    // If saving failed, retry only on this same paused instance and target.
    pending: HashMap<usize, (Weak<ManagedTorrent>, u16)>,
}

impl Scheduler {
    pub(super) fn due(&self, session: &Session) -> bool {
        if !self.pending.is_empty() {
            return true;
        }
        // Read only atomics under the session lock. An ordinary library with
        // no armed rules incurs neither allocations nor per-transfer locks.
        let candidates: Vec<_> = session.with_torrents(|iter| {
            iter.filter(|(_, h)| {
                let goal = h.share_target();
                goal != 0 && reached(goal, h.payload_totals())
            }).map(|(_, h)| Arc::clone(h)).collect()
        });
        candidates.iter().any(|h| eligible(h))
    }

    /// Called under Engine::mutations. Resolve the whole set again after
    /// waiting for the lock. A reimport must never inherit a pending pause.
    pub(super) async fn apply(&mut self, queue: &DownloadQueue, session: &Arc<Session>) -> Result<()> {
        let mut handles: Vec<_> = session.with_torrents(|iter| iter.map(|(_, h)| Arc::clone(h)).collect());
        handles.retain(|h| {
            eligible(h) || self.pending.get(&h.id()).is_some_and(|(old, goal)| {
                old.ptr_eq(&Arc::downgrade(h)) && h.share_target() == *goal
                    && matches!(h.scheduling_state(), (TorrentStatsState::Paused, true))
            })
        });
        self.pending.clear();
        if handles.is_empty() {
            return Ok(());
        }

        // The user already approved this stop. If the file is temporarily
        // unwritable, keep the stop in the live policy too. save() marks the
        // policy dirty so even an unrelated reconciliation must persist it
        // before assigning slots again.
        let saved = queue.policy().map(|mut policy| {
            let done: HashSet<_> = handles.iter().map(|h| h.info_hash().as_string()).collect();
            let next = Arc::make_mut(&mut policy);
            next.order.retain(|hash| !done.contains(hash));
            next.active.retain(|hash| !done.contains(hash));
            next.space_guards.retain(|hash, _| !done.contains(hash));
            queue.save(policy.clone()).inspect_err(|_| {
                *queue.policy.write().unwrap_or_else(|e| e.into_inner()) = Some(policy);
            })
        });
        for handle in &handles {
            self.pending.insert(handle.id(), (Arc::downgrade(handle), handle.share_target()));
        }
        for handle in &handles {
            if !handle.is_paused() {
                session.set_paused_in_batch(handle, true)?;
            }
        }
        if let Some(result) = saved {
            result?;
        } else {
            session.persist_pause_batch(&handles).await?;
        }
        // A failed write leaves the rule armed and the data paused. Removing
        // the target also checkpoints the exact counters in that transaction.
        session.replace_transfer_limits_batch(&handles, None, None, Some(0)).await?;
        let mut receipts = queue.receipts.write().unwrap_or_else(|e| e.into_inner());
        receipts.stopped.retain(|_, (source, _, _)| source.strong_count() != 0);
        for (id, (source, target)) in self.pending.drain() {
            receipts.serial = receipts.serial.wrapping_add(1);
            let serial = receipts.serial;
            receipts.stopped.insert(id, (source, serial, target));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_compare_exact_counts_without_rounding_or_overflow() {
        assert!(!reached(0, (0, 0)));
        assert!(reached(u16::MAX, (0, 0)));
        assert!(!reached(50, (0, 1000)));
        assert!(!reached(100, (10000, 9999)));
        assert!(reached(100, (u64::MAX, u64::MAX)));
        assert!(!reached(101, (u64::MAX, u64::MAX)));
        assert!(reached(150, (2, 3)));
        assert!(!reached(150, (3, 4)));
    }
}
