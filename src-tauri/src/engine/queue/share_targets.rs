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
    pending: HashMap<usize, (Weak<ManagedTorrent>, u16)>,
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

/// Committed with the removal from queue order. The session can still
/// contain the old rule if Windows closes before the next atomic replace.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PendingStop {
    id: usize,
    target: u16,
    received: u64,
    sent: u64,
}

impl PendingStop {
    fn snapshot(handle: &ManagedTorrent) -> Self {
        let (received, sent) = handle.payload_totals();
        Self { id: handle.id(), target: handle.share_target(), received, sent }
    }
}

impl Policy {
    /// Run under the profile lock, before librqbit opens the session index.
    /// Missing metainfo must not resurrect a rule later during a repair.
    /// Return whether the caller needs to acknowledge the journal on disk.
    pub(super) fn recover_share_stops(&mut self, state: &Path) -> Result<bool> {
        if self.share_stops.is_empty() {
            return Ok(false);
        }
        let path = state.join("session.json");
        let mut index: serde_json::Value = match fs::File::open(&path) {
            Ok(file) => serde_json::from_reader(std::io::BufReader::new(file))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.share_stops.clear();
                return Ok(true);
            }
            Err(error) => return Err(error.into()),
        };
        let rows = index["torrents"].as_object_mut().context("Formato de biblioteca desconocido.")?;
        let mut changed = false;
        let running: HashSet<_> = self.order.iter().collect();
        for (hash, stop) in &self.share_stops {
            // A newer run intent, replacement or explicit edit takes priority.
            if running.contains(hash) || !matches!(stop.target, 1..=10_000 | u16::MAX)
                || !hash.parse::<librqbit::dht::Id20>().is_ok_and(|id| id.as_string() == *hash)
                || !reached(stop.target, (stop.received, stop.sent))
            {
                continue;
            }
            let Some(row) = rows.get_mut(&stop.id.to_string()).and_then(|v| v.as_object_mut()) else {
                continue;
            };
            if row.get("info_hash").and_then(|v| v.as_str()) != Some(hash.as_str())
                || row.get("share_target").and_then(|v| v.as_u64()) != Some(u64::from(stop.target))
            {
                continue;
            }
            row.insert("is_paused".into(), true.into());
            row.remove("share_target");
            for (key, bytes) in [("payload_received", stop.received), ("payload_sent", stop.sent)] {
                if bytes > row.get(key).and_then(|v| v.as_u64()).unwrap_or(0) {
                    row.insert(key.into(), bytes.into());
                }
            }
            changed = true;
        }
        if changed {
            crate::folders::write_background_json(&path, &index)?;
            #[cfg(unix)]
            fs::File::open(state)?.sync_all()?;
        }
        // If the acknowledgement fails, replay is safe. The matching rows no
        // longer carry the old rule and the other rows were never touched.
        self.share_stops.clear();
        Ok(true)
    }
}

impl DownloadQueue {
    pub(super) fn share_pause_due(&self, session: &Session) -> bool {
        if self.share_retrying.load(Ordering::Acquire) {
            return true;
        }
        // Read only atomics under the session lock. Ordinary transfers
        // without armed rules need neither allocations nor per-row locks.
        let candidates: Vec<_> = session.with_torrents(|iter| {
            iter.filter(|(_, h)| {
                let goal = h.share_target();
                goal != 0 && reached(goal, h.payload_totals())
            }).map(|(_, h)| Arc::clone(h)).collect()
        });
        candidates.iter().any(|h| eligible(h))
    }

    /// An immediate Resume or a new rule can beat the next retry tick.
    /// Finish the interrupted operation before moving the transfer again.
    pub(in crate::engine) async fn settle_share_stops<'a>(
        &self, session: &Arc<Session>, mut targets: impl Iterator<Item = (usize, &'a str)>,
    ) -> Result<()> {
        if !self.share_retrying.load(Ordering::Acquire) {
            return Ok(());
        }
        let policy = self.policy();
        let affected = {
            let receipts = self.receipts.read().unwrap_or_else(|e| e.into_inner());
            targets.any(|(id, hash)| {
                receipts.pending.get(&id).is_some_and(|(source, _)| {
                    source.upgrade().is_some_and(|h| h.info_hash().as_string() == hash)
                }) || policy.as_ref().and_then(|p| p.share_stops.get(hash)).is_some_and(|s| s.id == id)
            })
        };
        if affected {
            self.retry_share_stops(session).await?;
        }
        Ok(())
    }

    /// Called under the mutation lock before changing queue mode or closing.
    /// Only repeat decisions that have already stopped their transfers.
    pub(in crate::engine) async fn retry_share_stops(&self, session: &Arc<Session>) -> Result<()> {
        if self.share_retrying.load(Ordering::Acquire) {
            self.apply_share_pauses(session, true).await?;
            self.share_retrying.store(false, Ordering::Release);
        }
        Ok(())
    }

    /// Called under Engine::mutations. Resolve the whole batch again after
    /// waiting for the lock. A reimport never inherits an interrupted stop.
    pub(super) async fn apply_share_pauses(&self, session: &Arc<Session>, retry_only: bool) -> Result<()> {
        let mut handles: Vec<_> = session.with_torrents(|iter| iter.map(|(_, h)| Arc::clone(h)).collect());
        {
            // Completion was already verified before the first stop. A retry
            // is bound to that instance and rule, even if a later check changed
            // the set of verified pieces. Keep per-torrent locks outside the
            // receipt lock used by the library and notification tray.
            let pending = self.receipts.read().unwrap_or_else(|e| e.into_inner()).pending.clone();
            handles.retain(|h| {
                (!retry_only && eligible(h)) || pending.get(&h.id()).is_some_and(|(old, goal)| {
                    old.ptr_eq(&Arc::downgrade(h)) && h.share_target() == *goal
                })
            });
            let mut receipts = self.receipts.write().unwrap_or_else(|e| e.into_inner());
            receipts.pending.clear();
            for handle in &handles {
                receipts.pending.insert(handle.id(), (Arc::downgrade(handle), handle.share_target()));
            }
        }
        if handles.is_empty() {
            return self.acknowledge_share_stops();
        }

        // A failed queue write must leave the stop in the live policy too.
        // save() marks it dirty so a reconciliation cannot reassign its slot.
        let saved = self.policy().map(|mut policy| {
            let next = Arc::make_mut(&mut policy);
            for handle in &handles {
                next.share_stops.insert(handle.info_hash().as_string(), PendingStop::snapshot(handle));
            }
            let done = &next.share_stops;
            next.order.retain(|hash| !done.contains_key(hash));
            next.active.retain(|hash| !done.contains_key(hash));
            next.space_guards.retain(|hash, _| !done.contains_key(hash));
            self.save(policy.clone()).inspect_err(|_| {
                *self.policy.write().unwrap_or_else(|e| e.into_inner()) = Some(policy);
            })
        });
        for handle in &handles {
            if !handle.is_paused() {
                session.set_paused_in_batch(handle, true)?;
            }
        }
        if let Some(result) = saved {
            result?;
        }

        // The session commits the stop, counters and consumed rule in one
        // replacement. An unrestricted profile needs no queue write at all.
        session.consume_share_targets(&handles).await?;
        {
            let mut receipts = self.receipts.write().unwrap_or_else(|e| e.into_inner());
            receipts.stopped.retain(|_, (source, _, _)| source.strong_count() != 0);
            for handle in &handles {
                if let Some((source, target)) = receipts.pending.remove(&handle.id()) {
                    receipts.serial = receipts.serial.wrapping_add(1);
                    let serial = receipts.serial;
                    receipts.stopped.insert(handle.id(), (source, serial, target));
                }
            }
        }
        self.acknowledge_share_stops()
    }

    fn acknowledge_share_stops(&self) -> Result<()> {
        if let Some(mut policy) = self.policy().filter(|p| !p.share_stops.is_empty()) {
            Arc::make_mut(&mut policy).share_stops.clear();
            self.save(policy)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_preserves_newer_counts_and_ignores_replaced_rearmed_and_running_rows() -> Result<()> {
        use serde_json::json;
        let temp = tempfile::tempdir()?;
        let state = temp.path();
        let path = state.join("session.json");
        let queue = state.join("download-queue.json");
        let hash = |id: usize| format!("{id:040x}");
        let mut policy = Policy::default();
        let mut index = json!({"torrents": {}, "other": [1, 2]});
        for id in 1..=6 {
            index["torrents"][id.to_string()] = json!({
                "info_hash": hash(id), "is_paused": false, "share_target": 150,
                "payload_received": 90, "payload_sent": 174,
                "ratelimits": {"download_bps": 123, "upload_bps": 456},
                "unknown": [id]
            });
            policy.share_stops.insert(hash(id), PendingStop {
                id, target: 150, received: 100, sent: 150,
            });
        }
        index["torrents"]["2"]["info_hash"] = hash(42).into();
        index["torrents"]["3"]["share_target"] = 200.into();
        policy.order.push(hash(4));
        policy.share_stops.get_mut(&hash(5)).unwrap().sent = 149;
        policy.share_stops.get_mut(&hash(6)).unwrap().id = 12;
        fs::write(&path, serde_json::to_vec(&index)?)?;
        let pending = serde_json::to_vec(&policy)?;
        fs::write(&queue, &pending)?;
        let saved = DownloadQueue::load(state)?;
        assert!(saved.policy().unwrap().share_stops.is_empty());
        let row = &mut index["torrents"]["1"];
        row["is_paused"] = true.into();
        row["payload_received"] = 100.into();
        row.as_object_mut().unwrap().remove("share_target");
        let bytes = fs::read(&path)?;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes)?, index);
        // Simulate another interruption after the index replacement but
        // before the acknowledgement. Never rewrite the matching index.
        fs::write(&queue, pending)?;
        DownloadQueue::load(state)?;
        assert_eq!(fs::read(&path)?, bytes);
        let restored: serde_json::Value = serde_json::from_slice(&fs::read(&queue)?)?;
        assert!(restored.get("share_stops").is_none());
        assert_eq!(restored["order"], json!([hash(4)]));
        Ok(())
    }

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
