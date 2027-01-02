use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use librqbit::{ManagedTorrent, Session, TorrentStatsState};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::{Engine, TransferTarget, resume_space::{ActiveDownloads, GuardedSpace, ManualSpace, ResumeSpace, manual_space}};
use crate::space_wait::{DirectoryId, Probe, WaitKey};

#[cfg(test)]
mod resume_tests;
mod share_targets;
pub(crate) use share_targets::SharePause;

const GROUP_TORRENT_ERROR: &str = "La transferencia está en estado de error. Usa Reintentar.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum QueueMove {
    First,
    Up,
    Down,
    Last,
}

// Order is also the durable run intent. A manually paused transfer is absent.
// The assigned slots survive restarts independently of changes in queue order.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Policy {
    limit: u16,
    order: Vec<String>,
    active: Vec<String>,
    /// Automatic first resumes must still fit the originally approved directory at slot assignment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    space_guards: BTreeMap<String, SpaceGuard>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    share_stops: BTreeMap<String, share_targets::PendingStop>,
}

// Keep the existing directory pair on disk. A fresh approval of that same
// directory must invalidate a previous hold, even if reconciliation failed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct SpaceGuard {
    directory: DirectoryId,
    #[serde(skip, default = "WaitKey::new")]
    approval: WaitKey,
}

impl From<DirectoryId> for SpaceGuard {
    fn from(directory: DirectoryId) -> Self {
        Self { directory, approval: WaitKey::new() }
    }
}

impl Policy {
    pub(super) fn transfer_state(&self, hash: &str, complete: bool) -> &'static str {
        if !self.order.iter().any(|item| item == hash) {
            "paused"
        } else if complete {
            "complete"
        } else if self.limit != 0 && !self.active.iter().any(|item| item == hash) {
            "queued"
        } else {
            "downloading"
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Slot {
    pub(super) position: usize,
    pub(super) waiting: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PlaybackQueueContext {
    pub position: usize,
    pub total: usize,
    pub displaced_name: Option<String>,
}

/// Both ends of the slot exchange shown in the library. A weak reference
/// survives row reordering without keeping a removed download open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QueuePromotion {
    pub(crate) incoming: TransferTarget,
    pub(crate) displaced: TransferTarget,
}

#[derive(Default)]
pub(super) struct QueueView {
    pub(super) slots: HashMap<String, Slot>,
    pub(super) space_holds: HashMap<String, SpaceHold>,
    next_space_check: Option<Instant>,
    // Same order as the persisted active slots. Promoting a waiting torrent takes the last one.
    active: Vec<Weak<ManagedTorrent>>,
    competing: usize,
    claims_revision: u64,
}

/// Identity of the work that would run beside an unsaved file selection.
/// A fresh wait retires a reading even if the same folder was approved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectionBudget {
    approval: WaitKey,
    hold: Option<WaitKey>,
    limited: bool,
    revision: u64,
}

#[derive(Default)]
struct Unrestricted {
    running: Vec<Weak<ManagedTorrent>>,
    revision: u64,
}

fn same_downloads(a: &[Weak<ManagedTorrent>], b: &[Weak<ManagedTorrent>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.ptr_eq(b))
}

pub(super) struct SpaceHold {
    sample: ResumeSpace,
    approval: WaitKey,
    key: WaitKey,
}

#[derive(Default)]
pub(super) struct SelectionClaims {
    pub(super) approval: Option<WaitKey>,
    pub(super) running: ActiveDownloads,
}

impl QueueView {
    fn reorder(&self, order: &mut [String], selected: &HashSet<&str>, direction: QueueMove) -> bool {
        // Completed transfers and entries awaiting metadata can keep a durable position
        // without appearing in the download queue. Leave those policy entries in place.
        let positions: Vec<_> = order.iter().enumerate()
            .filter_map(|(index, hash)| self.slots.contains_key(hash).then_some(index))
            .collect();
        let mut ranked = positions.clone();
        let picked = |i: usize| selected.contains(order[i].as_str());
        match direction {
            QueueMove::First => ranked.sort_by_key(|&i| !picked(i)),
            QueueMove::Last => ranked.sort_by_key(|&i| picked(i)),
            QueueMove::Up => {
                for i in 1..ranked.len() {
                    if picked(ranked[i]) && !picked(ranked[i - 1]) {
                        ranked.swap(i, i - 1);
                    }
                }
            }
            QueueMove::Down => {
                for i in (1..ranked.len()).rev() {
                    if picked(ranked[i - 1]) && !picked(ranked[i]) {
                        ranked.swap(i - 1, i);
                    }
                }
            }
        }
        if positions == ranked {
            return false;
        }
        let moved: Vec<_> = ranked.into_iter().map(|i| std::mem::take(&mut order[i])).collect();
        for (i, hash) in positions.into_iter().zip(moved) {
            order[i] = hash;
        }
        true
    }

    fn displaced_handle(&self) -> Option<Arc<ManagedTorrent>> {
        let mut last = None;
        for active in &self.active {
            let handle = active.upgrade()?;
            // A peer may have finished a transfer since the last scheduler tick.
            // Let the next reconciliation assign that vacancy before naming anyone.
            if !matches!(handle.scheduling_state(),
                (TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false }, false))
            {
                return None;
            }
            last = Some(handle);
        }
        last
    }

    fn check_promotion(&self, hash: &str, expected: &TransferTarget) -> Result<()> {
        ensure!(self.slots.get(hash).is_some_and(|slot| slot.waiting)
            && !self.space_holds.contains_key(hash)
            && self.displaced_handle().is_some_and(|handle| expected.source.ptr_eq(&Arc::downgrade(&handle))),
            "Esta transferencia ha cambiado.");
        Ok(())
    }
}

pub(super) struct DownloadQueue {
    path: PathBuf,
    pub(super) admission_reads: super::resume_space::AdmissionReads,
    policy: RwLock<Option<Arc<Policy>>>,
    // A failed replacement invalidates the write shortcut, not the last accepted policy.
    write_failed: AtomicBool,
    view: RwLock<Arc<QueueView>>,
    unrestricted: RwLock<Unrestricted>,
    pending: AtomicBool,
    retrying: AtomicBool,
    share_retrying: AtomicBool,
    receipts: RwLock<share_targets::Receipts>,
    pub(super) cancel: CancellationToken,
}

#[derive(Default)]
struct SlotReview {
    blocked: HashSet<String>,
    pending: bool,
    pins: Vec<fs::File>,
    // Each batch or slot assignment owns a fresh budget. None is an exclusive
    // manual attempt relying on existing, unverified sparse extents.
    volume_bytes: HashMap<u64, Option<u64>>,
    running: ActiveDownloads,
    space_holds: HashMap<String, ResumeSpace>,
    deferred: Option<Arc<QueueView>>,
    verifying: HashSet<u64>,
    rejected: HashMap<usize, anyhow::Error>,
}

impl SlotReview {
    // The session can finish restoring the second bitfield before the first.
    // Until the earlier cost is known, keep their order on that drive only.
    fn awaiting_cost(&mut self, volume: u64, initializing: bool) -> bool {
        if initializing {
            self.verifying.insert(volume);
        }
        self.verifying.contains(&volume)
    }

    fn keep_waiting(&mut self, hash: String, sample: ResumeSpace) -> bool {
        self.space_holds.insert(hash, sample);
        self.pending = true;
        false
    }

    fn admit(&mut self, volume: u64, free: u64, required: u64) -> bool {
        if required == 0 {
            return true;
        }
        if let Some(committed) = self.volume_bytes.entry(volume).or_insert(Some(0))
            && required <= free.saturating_sub(*committed)
        {
            *committed += required;
            return true;
        }
        false
    }

    fn admit_manual(&mut self, space: ManualSpace) -> Result<()> {
        let fits = match space.required {
            Some(required) => self.admit(space.volume, space.free, required),
            None => {
                let committed = self.volume_bytes.entry(space.volume).or_insert(Some(0));
                if *committed != Some(0) { false } else {
                    *committed = None;
                    true
                }
            }
        };
        ensure!(fits, "{}", crate::i18n::tr("Otra descarga necesita el espacio disponible en esta unidad."));
        self.pins.push(space.pin);
        Ok(())
    }
}

impl DownloadQueue {
    pub(super) fn load(state: &Path) -> Result<Self> {
        let path = state.join("download-queue.json");
        let policy = match fs::File::open(&path) {
            Ok(file) => {
                let mut policy: Policy = serde_json::from_reader(file)
                    .context("No se pudo leer la cola de descargas.")?;
                let known: HashSet<_> = policy.order.iter().collect();
                ensure!(
                    known.len() == policy.order.len()
                        && known.iter().all(|h| h
                            .parse::<librqbit::dht::Id20>()
                            .is_ok_and(|id| id.as_string() == h.as_str()))
                        && policy.active.iter().all(|h| known.contains(h))
                        && policy.space_guards.keys().all(|h| known.contains(h)),
                    "El orden guardado de las descargas no es válido."
                );
                // Import records intent before registering the paused session row.
                // Removal unregisters the row before forgetting its intent. Use the
                // actual persisted library to recover either interrupted operation:
                // a row temporarily unable to open its storage still belongs to it.
                let mut changed = policy.recover_share_stops(state)?;
                if !policy.order.is_empty() {
                    #[derive(Deserialize)]
                    struct Row {
                        info_hash: String,
                    }
                    #[derive(Deserialize)]
                    struct Library {
                        torrents: HashMap<usize, Row>,
                    }
                    let present: HashSet<_> = match fs::File::open(state.join("session.json")) {
                        Ok(file) => {
                            serde_json::from_reader::<_, Library>(std::io::BufReader::new(file))?
                                .torrents
                                .into_values()
                                .map(|row| row.info_hash)
                                .collect()
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => HashSet::new(),
                        Err(error) => return Err(error.into()),
                    };
                    let count = policy.order.len();
                    policy.order.retain(|hash| present.contains(hash));
                    if policy.order.len() != count {
                        policy.active.retain(|hash| present.contains(hash));
                        policy.space_guards.retain(|hash, _| present.contains(hash));
                        changed = true;
                    }
                }
                if changed {
                    crate::folders::write_background_json(&path, &policy)
                        .context("No se pudo guardar la cola de descargas.")?;
                }
                Some(Arc::new(policy))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            path,
            admission_reads: Default::default(),
            policy: RwLock::new(policy),
            view: Default::default(),
            unrestricted: Default::default(),
            write_failed: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            retrying: AtomicBool::new(false),
            share_retrying: AtomicBool::new(false),
            receipts: Default::default(),
            cancel: CancellationToken::new(),
        })
    }

    pub(super) fn policy(&self) -> Option<Arc<Policy>> {
        self.policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn view(&self) -> Arc<QueueView> {
        self.view.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    // With no slot limit the scheduler may be asleep or absent. Reuse the
    // library's background refresh instead of walking the session each frame.
    pub(super) fn observe_unrestricted(&self, mut running: Vec<Weak<ManagedTorrent>>) {
        running.sort_unstable_by_key(Weak::as_ptr);
        let mut last = self.unrestricted.write().unwrap_or_else(|e| e.into_inner());
        if !same_downloads(&last.running, &running) {
            last.running = running;
            last.revision = last.revision.wrapping_add(1);
        }
    }

    pub(super) fn save(&self, policy: Arc<Policy>) -> Result<()> {
        let previous = self.policy();
        if self.write_failed.load(Ordering::Acquire)
            || previous.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &policy) && old != &policy)
        {
            if let Err(error) = crate::folders::write_background_json(&self.path, &*policy)
                .context("No se pudo guardar la cola de descargas.")
            {
                // The next selection can need exactly the old slots. Require a
                // real save before resuming, even if the limit is now zero.
                if previous.is_some() {
                    self.write_failed.store(true, Ordering::Release);
                    self.pending.store(true, Ordering::Release);
                    self.retrying.store(true, Ordering::Release);
                }
                return Err(error);
            }
            *self.policy.write().unwrap_or_else(|e| e.into_inner()) = Some(policy);
            self.write_failed.store(false, Ordering::Release);
        }
        self.pending.store(true, Ordering::Release);
        Ok(())
    }

    pub(super) fn set_intent(&self, hash: &str, run: bool) -> Result<()> {
        self.set_guarded_intent(hash, run, None)
    }

    pub(super) fn set_guarded_intent(&self, hash: &str, run: bool, directory: Option<(u64, u64)>) -> Result<()> {
        self.update_intent(hash, run, directory, false)
    }

    pub(super) fn register_import(&self, hash: &str, run: bool, directory: Option<(u64, u64)>) -> Result<()> {
        self.update_intent(hash, run, directory, true)
    }

    fn update_intent(&self, hash: &str, run: bool, directory: Option<(u64, u64)>, new_import: bool) -> Result<()> {
        if let Some(policy) = self.policy() {
            let mut next = (*policy).clone();
            if new_import {
                next.share_stops.remove(hash);
            }
            next.order.retain(|h| h != hash);
            next.active.retain(|h| h != hash);
            next.space_guards.remove(hash);
            if run {
                next.order.push(hash.to_owned());
                if let Some(id) = directory {
                    next.space_guards.insert(hash.into(), id.into());
                }
            }
            self.save(Arc::new(next))?;
        }
        Ok(())
    }

    pub(super) fn start(self: &Arc<Self>, session: &Arc<Session>, mutations: Arc<Mutex<()>>) {
        let weak_queue = Arc::downgrade(self);
        let session = Arc::downgrade(session);
        let cancel = self.cancel.clone();
        tokio::spawn(async move {
            let mut checkpoint = Instant::now();
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => (),
                }
                let (Some(queue), Some(session)) = (weak_queue.upgrade(), session.upgrade()) else {
                    break;
                };
                if checkpoint.elapsed() >= Duration::from_secs(30) {
                    if session.checkpoint_payload_totals().await.is_err() {
                        crate::diagnostics::operation_failed();
                    }
                    checkpoint = Instant::now();
                }
                let check_goals = queue.share_pause_due(&session);
                if !check_goals && !queue.pending.load(Ordering::Acquire)
                    && !queue.retrying.load(Ordering::Acquire)
                    && queue.policy().is_none_or(|p| p.limit == 0)
                {
                    continue;
                }
                let _lock = mutations.lock().await;
                if cancel.is_cancelled() {
                    break;
                }
                if check_goals {
                    let failed = queue.apply_share_pauses(&session, false).await.is_err();
                    if !queue.share_retrying.swap(failed, Ordering::AcqRel) && failed {
                        crate::diagnostics::queue_update_failed();
                    }
                    if failed && queue.write_failed.load(Ordering::Acquire) {
                        // Retry on the next tick instead of repeating the same failed write.
                        continue;
                    }
                }
                queue.reconcile_with_retry(&session, true).await;
            }
        });
    }

    pub(super) async fn reconcile(&self, session: &Arc<Session>) -> Result<()> {
        if let Some(policy) = self.policy() {
            self.apply(session, policy).await?;
        }
        Ok(())
    }

    pub(super) async fn reconcile_or_retry(&self, session: &Arc<Session>) {
        self.reconcile_with_retry(session, false).await;
    }

    async fn reconcile_with_retry(&self, session: &Arc<Session>, periodic: bool) {
        let Some(policy) = self.policy() else { return; };
        // Keep the one-second slot timer responsive without reopening every
        // file of a held torrent on every tick. Only a *negative* decision is
        // reusable. Explicit changes and all admissions get a fresh sample.
        let deferred = periodic.then(|| self.view())
            .filter(|view| view.next_space_check.is_some_and(|next| Instant::now() < next));
        if self.schedule(session, policy, true, Arc::new(super::available_at_root), deferred).await.is_err() {
            self.pending.store(true, Ordering::Release);
            self.retrying.store(true, Ordering::Release);
            crate::diagnostics::queue_update_failed();
        }
    }

    pub(super) async fn after_removal(
        &self,
        session: &Arc<Session>,
        removed: &[(usize, String)],
    ) -> Result<()> {
        if let Some(mut policy) = self.policy() {
            let removed: HashSet<_> = removed.iter().map(|(_, hash)| hash.as_str()).collect();
            let next = Arc::make_mut(&mut policy);
            next.order.retain(|hash| !removed.contains(hash.as_str()));
            next.space_guards.retain(|hash, _| !removed.contains(hash.as_str()));
            next.share_stops.retain(|hash, _| !removed.contains(hash.as_str()));
            // apply computes the surviving active slots and writes the final
            // order once, before starting any replacement downloads.
            self.apply(session, policy).await?;
        }
        Ok(())
    }

    async fn apply(&self, session: &Arc<Session>, policy: Arc<Policy>) -> Result<()> {
        self.apply_policy(session, policy, true, Arc::new(super::available_at_root)).await.map(drop)
    }

    // A marked torrent can wait in the queue while free space or the selection
    // changes. Check at slot assignment and leave a blocked transfer paused.
    async fn slot_available(
        &self,
        session: &Arc<Session>,
        handle: &Arc<ManagedTorrent>,
        policy: &Policy,
        review: &mut SlotReview,
        probe: &Arc<Probe>,
    ) -> bool {
        if !handle.needs_space_review() {
            return true;
        }
        let initializing = matches!(handle.scheduling_state().0, TorrentStatsState::Initializing { .. });
        let hash = handle.info_hash().as_string();
        let fits = if let Some(guard) = policy.space_guards.get(&hash) {
            let directory = guard.directory;
            if review.awaiting_cost(directory.0, initializing) {
                return review.keep_waiting(hash, ResumeSpace::Checking);
            }
            if let Some(sample) = review.deferred.as_ref().and_then(|view| view.space_holds.get(&hash))
                .filter(|hold| hold.approval == guard.approval).map(|hold| hold.sample)
                && sample != ResumeSpace::Checking
            {
                return review.keep_waiting(hash, sample);
            }
            // Measure future writes before reading free space. A verified piece
            // that arrives between the observations can only delay a start.
            let volume = directory.0;
            let Some(reads) = self.admission_reads.begin(volume, &self.cancel) else {
                review.verifying.insert(volume);
                return review.keep_waiting(hash, ResumeSpace::Checking);
            };
            let running = review.running.measure(session, volume, &reads).await;
            let observed = super::resume_space::guarded_space(session, handle, directory,
                self.path.parent().expect("queue file has a parent"), &reads, probe.clone(), true).await;
            // Shutdown interrupts slow disk probes. Keep the user's queued approval
            // for restart just as we do while the verified piece map is unavailable.
            if self.cancel.is_cancelled() { review.pending = true; return false; }
            match observed {
                Ok(GuardedSpace::Fits { pin, free, required }) => {
                    let earlier = review.volume_bytes.get(&volume).copied().unwrap_or(Some(0));
                    let total = running.zip(earlier).map(|(a, b)| a.saturating_add(b));
                    if let Some(status) = ResumeSpace::shared(free, required, total) {
                        return review.keep_waiting(hash, status);
                    }
                    if !review.admit(volume, free, required) {
                        return review.keep_waiting(hash, ResumeSpace::Checking);
                    }
                    review.pins.push(pin);
                    true
                }
                // A transient shortage after queue admission is still the user's
                // original wait. A replacement directory never inherits it.
                Ok(GuardedSpace::Wait(sample)) => {
                    if sample == ResumeSpace::Checking { review.verifying.insert(volume); }
                    return review.keep_waiting(hash, sample);
                }
                Ok(GuardedSpace::Replaced) | Err(_) => false,
            }
        } else {
            if initializing {
                review.pending = true;
                return false;
            }
            let observed = manual_space(session, handle, self.cancel.clone(), probe.clone()).await;
            if self.cancel.is_cancelled() { review.pending = true; return false; }
            // A manual member that cannot fit stays held, not enrolled in an
            // automatic retry. Report the reason to its initiating group.
            match observed.and_then(|space| review.admit_manual(space)) {
                Ok(()) => true,
                Err(error) => {
                    review.rejected.insert(handle.id(), error);
                    false
                }
            }
        };
        if !fits {
            review.blocked.insert(hash);
            return false;
        }
        true
    }

    async fn apply_policy(
        &self,
        session: &Arc<Session>,
        policy: Arc<Policy>,
        persist_session_flags: bool,
        probe: Arc<Probe>,
    ) -> Result<HashMap<usize, anyhow::Error>> {
        self.schedule(session, policy, persist_session_flags, probe, None).await
    }

    async fn schedule(
        &self,
        session: &Arc<Session>,
        policy: Arc<Policy>,
        persist_session_flags: bool,
        probe: Arc<Probe>,
        deferred: Option<Arc<QueueView>>,
    ) -> Result<HashMap<usize, anyhow::Error>> {
        self.schedule_checked(session, policy, persist_session_flags, probe, deferred, None).await
    }

    async fn schedule_checked(
        &self,
        session: &Arc<Session>,
        mut policy: Arc<Policy>,
        persist_session_flags: bool,
        probe: Arc<Probe>,
        deferred: Option<Arc<QueueView>>,
        promotion: Option<(&str, &TransferTarget)>,
    ) -> Result<HashMap<usize, anyhow::Error>> {
        let mut handles: HashMap<_, _> = session.with_torrents(|iter| {
            iter.map(|(_, h)| (h.info_hash().as_string(), h.clone()))
                .collect()
        });
        let mut candidates = Vec::new();
        let mut start = Vec::new();
        let mut stop = Vec::new();
        let mut review = SlotReview { deferred, ..Default::default() };
        // Clear guards for retired entries or transfers whose first resume already
        // committed. Keep a missing metainfo entry's guard until its row is repaired.
        if policy.space_guards.keys().any(|hash| handles.get(hash).is_some_and(|h| !h.needs_space_review())) {
            Arc::make_mut(&mut policy).space_guards.retain(|hash, _| handles.get(hash).is_none_or(|h| h.needs_space_review()));
        }
        for hash in &policy.order {
            let Some(handle) = handles.remove(hash) else {
                continue;
            };
            let (state, complete) = handle.scheduling_state();
            if matches!(state, TorrentStatsState::Error) {
                continue;
            }
            let paused = matches!(
                state,
                TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }
            );
            if complete {
                if paused && self.slot_available(session, &handle, &policy, &mut review, &probe).await {
                    start.push(handle);
                }
            } else {
                candidates.push((hash, handle, paused));
            }
        }
        for handle in handles.into_values() {
            if matches!(
                handle.scheduling_state().0,
                TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false }
            ) {
                stop.push(handle);
            }
        }

        let mut view = QueueView::default();
        let mut active = Vec::new();
        let previous: HashSet<_> = policy.active.iter().collect();
        if !policy.space_guards.is_empty() {
            // Retain the scheduler's order even on restart, when every transfer
            // is initially paused. Downloads outside the policy are being stopped.
            let mut ordinary: Vec<_> = candidates.iter()
                .filter(|(_, handle, _)| !handle.needs_space_review()).collect();
            if policy.limit != 0 {
                ordinary.sort_by_key(|(hash, _, _)| !previous.contains(*hash));
            }
            review.running = ActiveDownloads::in_order(
                ordinary.into_iter().map(|(_, h, _)| h.clone()).collect(), policy.limit,
            );
        }
        if policy.limit == 0 {
            for (hash, handle, paused) in candidates {
                if paused {
                    if self.slot_available(session, &handle, &policy, &mut review, &probe).await {
                        start.push(handle);
                    } else if policy.space_guards.contains_key(hash) && !review.blocked.contains(hash) {
                        let position = view.slots.len() + 1;
                        view.slots.insert(hash.clone(), Slot { position, waiting: true });
                    }
                }
            }
        } else {
            let limit = usize::from(policy.limit);
            let previous_slots = candidates.iter().filter(|(hash, _, _)| previous.contains(*hash));
            let waiting = candidates.iter().filter(|(hash, _, _)| !previous.contains(*hash));
            let mut assigned = HashSet::new();
            let prior = self.view();
            let mut holds = Vec::new();
            for (hash, handle, paused) in previous_slots.chain(waiting) {
                if assigned.len() == limit {
                    if holds.len() == prior.space_holds.len() { break; }
                    if *paused && prior.space_holds.contains_key(*hash) && policy.space_guards.contains_key(*hash) {
                        holds.push(handle);
                    }
                    continue;
                }
                if !*paused || self.slot_available(session, handle, &policy, &mut review, &probe).await {
                    if handle.needs_space_review() {
                        review.running.started();
                    }
                    assigned.insert(*hash);
                }
            }
            // A failed promotion leaves the previous download in its slot. On
            // the next tick it wins that slot first, before the blocked row
            // gets a turn. Keep checking known holds while the queue is full.
            if !holds.is_empty() {
                // The last active row would give up its slot. Count only the
                // downloads that would run alongside this one.
                let active = candidates.iter().filter(|(hash, _, _)| assigned.contains(*hash))
                    .map(|(_, handle, _)| handle.clone()).collect();
                let mut refresh = SlotReview {
                    running: ActiveDownloads::in_order(active, policy.limit),
                    deferred: review.deferred.clone(),
                    ..Default::default()
                };
                for handle in holds {
                    if self.slot_available(session, handle, &policy, &mut refresh, &probe).await {
                        // Each probe asks about a single hypothetical slot. A
                        // fit returns to normal queuing without reserving bytes.
                        refresh.pins.clear();
                        refresh.volume_bytes.clear();
                    }
                }
                review.space_holds.extend(refresh.space_holds);
                review.blocked.extend(refresh.blocked);
            }
            for (hash, handle, paused) in candidates {
                if review.blocked.contains(hash) {
                    continue;
                }
                let waiting = !assigned.contains(hash);
                let position = view.slots.len() + 1;
                view.slots.insert(
                    hash.clone(),
                    Slot {
                        position,
                        waiting,
                    },
                );
                if !waiting {
                    view.active.push(Arc::downgrade(&handle));
                    active.push(hash.clone());
                    if paused {
                        start.push(handle);
                    }
                } else if !paused {
                    stop.push(handle);
                }
            }
        }
        if !review.blocked.is_empty() {
            let next = Arc::make_mut(&mut policy);
            next.order.retain(|hash| !review.blocked.contains(hash));
            next.space_guards.retain(|hash, _| !review.blocked.contains(hash));
        }
        if policy.active != active {
            Arc::make_mut(&mut policy).active = active;
        }
        let poll_unlimited_queue = review.pending && policy.limit == 0;
        if !review.space_holds.is_empty() {
            // Preserve a command across polls, including changes to the space
            // estimate. Returning to an ordinary slot wait retires the key.
            let prior = self.view();
            for (hash, sample) in review.space_holds {
                let approval = policy.space_guards[&hash].approval;
                let key = prior.space_holds.get(&hash)
                    .filter(|hold| hold.approval == approval)
                    .map_or_else(WaitKey::new, |hold| hold.key);
                view.space_holds.insert(hash, SpaceHold { sample, approval, key });
            }
            view.next_space_check = review.deferred.and_then(|previous| previous.next_space_check)
                .or_else(|| Some(Instant::now() + crate::space_wait::POLL_INTERVAL));
        }
        if let Some((hash, expected)) = promotion {
            // A peer can finish during an asynchronous disk check. Check the actual
            // plan before committing it, including any unexpected extra stops.
            self.view().check_promotion(hash, expected)?;
            // A new space hold can leave the previous download running. Only
            // release its slot when the requested video will actually start.
            ensure!(match stop.as_slice() {
                [] => view.space_holds.contains_key(hash) || review.blocked.contains(hash),
                [outgoing] => expected.source.ptr_eq(&Arc::downgrade(outgoing))
                    && start.iter().any(|h| h.info_hash().as_string() == hash),
                _ => false,
            }, "Esta transferencia ha cambiado.");
        }
        // An editor needs a new measurement only when its competing prefix
        // changes. A new byte count or replacement of the displaced slot
        // leaves the existing measurement on its normal refresh interval.
        let prior = self.view();
        view.competing = view.active.len().min(usize::from(policy.limit.saturating_sub(1)));
        let changed = !same_downloads(&prior.active[..prior.competing], &view.active[..view.competing]);
        view.claims_revision = prior.claims_revision.wrapping_add(u64::from(changed));
        self.save(policy)?;
        // Release all displaced slots before starting their replacements.
        for handle in stop {
            let result = if persist_session_flags {
                session.pause(&handle).await
            } else {
                session.set_paused_in_batch(&handle, true)
            };
            if let Err(e) = result
                && !matches!(handle.scheduling_state().0, TorrentStatsState::Error)
            {
                return Err(e);
            }
        }
        for handle in start {
            if !matches!(handle.scheduling_state().0, TorrentStatsState::Error) {
                // A failed manual removal may be awaiting rollback. A queue
                // handoff must recover the same files as an explicit resume.
                crate::removal::finish_pending(
                    self.path.parent().expect("queue file has a parent"),
                    &handle.info_hash().as_string(),
                    false,
                )
                .context("No se pudieron restaurar los archivos de una retirada interrumpida.")?;
                if handle.needs_space_review() {
                    if let Err(error) = session.unpause(&handle).await {
                        // The physical transition or session write failed. The
                        // saved run intent must not retry it after a restart.
                        self.set_intent(&handle.info_hash().as_string(), false)?;
                        return Err(error);
                    }
                } else if persist_session_flags {
                    session.unpause(&handle).await?;
                } else {
                    session.set_paused_in_batch(&handle, false)?;
                }
            }
        }
        *self.view.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(view);
        self.pending.store(poll_unlimited_queue, Ordering::Release);
        self.retrying.store(false, Ordering::Release);
        Ok(review.rejected)
    }
}

impl Engine {
    /// A group click can wait behind a disk probe. Recheck every transfer and
    /// wait before cancelling any monitor or committing the group's intent.
    pub(crate) async fn set_group_paused_checked(
        &self, targets: &[TransferTarget], paused: bool, waits: &BTreeMap<usize, WaitKey>,
    ) -> Result<()> {
        let _lock = self.mutations.lock().await;
        for target in targets {
            let handle = target.resolve(self)?;
            ensure!(self.current_space_wait(&handle, &target.hash) == waits.get(&target.id).copied(),
                "Esta transferencia ha cambiado.");
        }
        self.apply_group_paused(targets, paused, Arc::new(super::available_at_root)).await
    }

    #[cfg(test)]
    pub(crate) async fn set_group_paused(
        &self,
        targets: &[(usize, String)],
        paused: bool,
    ) -> Result<()> {
        self.set_group_paused_probed(targets, paused, Arc::new(super::available_at_root)).await
    }

    #[cfg(test)]
    async fn set_group_paused_probed(
        &self,
        targets: &[(usize, String)],
        paused: bool,
        probe: Arc<Probe>,
    ) -> Result<()> {
        let _lock = self.mutations.lock().await;
        let targets: Vec<_> = targets.iter().map(|(id, hash)| self.transfer_target(*id, hash)).collect();
        self.apply_group_paused(&targets, paused, probe).await
    }

    async fn apply_group_paused(
        &self, targets: &[TransferTarget], paused: bool, probe: Arc<Probe>,
    ) -> Result<()> {
        if !paused {
            self.queue.settle_share_stops(&self.session, targets.iter().map(|t| (t.id, t.hash.as_str()))).await?;
        }
        let policy = self.queue.policy();
        let mut review = SlotReview::default();
        let running: Option<HashSet<_>> = policy
            .as_ref()
            .map(|policy| policy.order.iter().map(String::as_str).collect());
        let mut seen = HashSet::new();
        let mut errors = Vec::new();
        let mut changes = Vec::new();
        let mut valid_target = false;
        for target in targets {
            let (id, hash) = (target.id, &target.hash);
            if !seen.insert((id, hash.as_str())) {
                continue;
            }
            let checked = target.resolve(self).and_then(|handle| {
                if paused {
                    self.space_waits.cancel(id, hash);
                }
                ensure!(
                    !matches!(handle.scheduling_state().0, TorrentStatsState::Error),
                    GROUP_TORRENT_ERROR
                );
                let already_paused = running.as_ref().map_or_else(
                    || handle.is_paused(),
                    |intents| !intents.contains(hash.as_str()),
                );
                if already_paused == paused {
                    return Ok(None);
                }
                if !paused {
                    self.ensure_no_pending_relink(&handle)?;
                    crate::removal::finish_pending(&self.state_dir, hash, false)
                        .context(
                            "No se pudieron restaurar los archivos de una retirada interrumpida.",
                        )?;
                }
                Ok(Some(handle))
            });
            match checked {
                Ok(handle) => {
                    valid_target = true;
                    if let Some(handle) = handle {
                        if !paused && handle.needs_space_review() {
                            // A queued transfer waits for its own slot. Only actual
                            // starts share bytes in apply_policy, in scheduler order.
                            let check = if policy.is_some() {
                                self.check_resume_space(&handle).await
                            } else {
                                manual_space(&self.session, &handle, self.queue.cancel.clone(), probe.clone())
                                    .await.and_then(|space| review.admit_manual(space))
                            };
                            if let Err(error) = check {
                                errors.push(format!("#{id}: {error:#}"));
                                continue;
                            }
                        }
                        changes.push((hash, handle));
                    }
                }
                Err(error) => errors.push(format!("#{id}: {error:#}")),
            }
        }

        if let Some(mut policy) = policy {
            if !changes.is_empty() {
                let next = Arc::make_mut(&mut policy);
                if paused {
                    let removed: HashSet<_> =
                        changes.iter().map(|(hash, _)| hash.as_str()).collect();
                    next.order.retain(|hash| !removed.contains(hash.as_str()));
                    next.space_guards.retain(|hash, _| !removed.contains(hash.as_str()));
                } else {
                    next.order.extend(changes.iter().map(|(hash, _)| (*hash).clone()));
                }
            }
            // All persisted policies restore physical transfers paused, then
            // assign slots from this one durable decision. Per-row session
            // writes would duplicate the intent and expose intermediate states.
            if valid_target && (!changes.is_empty() || self.queue.pending.load(Ordering::Acquire)) {
                let rejected = self.queue.apply_policy(&self.session, policy, false, probe).await
                    .unwrap_or_else(|error| {
                        errors.push(format!("{error:#}"));
                        HashMap::new()
                    });
                for (_, handle) in changes {
                    if let Some(error) = rejected.get(&handle.id()) {
                        errors.push(format!("#{}: {error:#}", handle.id()));
                    } else if matches!(handle.scheduling_state().0, TorrentStatsState::Error) {
                        errors.push(format!("#{}: {GROUP_TORRENT_ERROR}", handle.id()));
                    }
                }
            }
        } else if !changes.is_empty() {
            self.set_unqueued_group_paused(
                changes.into_iter().map(|(_, handle)| handle),
                paused,
                &mut errors,
            )
            .await;
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }

    async fn set_unqueued_group_paused(
        &self,
        handles: impl Iterator<Item = Arc<ManagedTorrent>>,
        paused: bool,
        errors: &mut Vec<String>,
    ) {
        let mut changed = Vec::new();
        for handle in handles {
            match self.session.set_paused_in_batch(&handle, paused) {
                Ok(()) => changed.push(handle),
                Err(error) => errors.push(format!("#{}: {error:#}", handle.id())),
            }
        }
        if changed.is_empty() {
            return;
        }
        if let Err(error) = self.session.persist_pause_batch(&changed).await {
            errors.push(format!(
                "No se pudo guardar el estado de pausa de las transferencias.\n{error:#}"
            ));
            // The atomic store kept its old flags. Match them in memory and
            // report any independent error that prevents a rollback.
            for handle in changed {
                if let Err(error) = self.session.set_paused_in_batch(&handle, !paused) {
                    errors.push(format!("#{}: {error:#}", handle.id()));
                }
            }
        } else {
            for handle in changed {
                if matches!(handle.scheduling_state().0, TorrentStatsState::Error) {
                    errors.push(format!("#{}: {GROUP_TORRENT_ERROR}", handle.id()));
                }
            }
        }
    }

    pub(crate) fn queue_retrying(&self) -> bool {
        self.queue.retrying.load(Ordering::Acquire) || self.queue.share_retrying.load(Ordering::Acquire)
    }

    pub(crate) fn queue_limit(&self) -> u16 {
        self.queue.policy().map_or(0, |p| p.limit)
    }

    pub(crate) fn is_queued(&self, hash: &str) -> bool {
        self.queue.view().slots.get(hash).is_some_and(|s| s.waiting)
    }

    pub(crate) fn queued_space_status(&self, hash: &str) -> Option<ResumeSpace> {
        self.queue.view().space_holds.get(hash).map(|hold| hold.sample)
    }

    pub(super) fn observe_selection_claims(&self, policy: Option<&Policy>) -> bool {
        policy.is_none_or(|p| p.limit == 0)
            && (policy.is_some_and(|p| !p.space_guards.is_empty()) || self.space_waits.has_active_wait())
    }

    pub(crate) fn selection_budget(&self, id: usize, hash: &str) -> Option<SelectionBudget> {
        let policy = self.queue.policy();
        let guard = policy.as_ref().and_then(|p| p.space_guards.get(hash));
        let approval = guard.map(|g| g.approval).or_else(|| self.space_waits.resume_key(id, hash))?;
        let view = self.queue.view();
        let hold = view.space_holds.get(hash).filter(|h| h.approval == approval).map(|h| h.key);
        let limited = policy.is_some_and(|p| p.limit != 0);
        let revision = if limited {
            view.claims_revision
        } else {
            self.queue.unrestricted.read().unwrap_or_else(|e| e.into_inner()).revision
        };
        Some(SelectionBudget { approval, hold, limited, revision })
    }

    /// Use the same hypothetical slot as a full-queue space check. An import
    /// keeps its approval even after its disk hold becomes a normal slot wait.
    pub(super) fn selection_claims(&self, id: usize, hash: &str) -> Option<SelectionClaims> {
        let policy = self.queue.policy();
        let guard = policy.as_ref().and_then(|p| p.space_guards.get(hash));
        let approval = guard.map(|g| g.approval).or_else(|| self.space_waits.resume_key(id, hash));
        if approval.is_none() { return Some(SelectionClaims::default()); }
        let Some(policy) = policy.as_ref().filter(|p| p.limit != 0) else {
            return Some(SelectionClaims { approval, running: ActiveDownloads::running(&self.session) });
        };
        let view = self.queue.view();
        if self.queue.pending.load(Ordering::Acquire)
            || view.active.len() != policy.active.len()
            || guard.is_some() && !view.slots.get(hash).is_some_and(|slot| slot.waiting)
            || view.space_holds.get(hash).is_some_and(|hold| Some(hold.approval) != approval)
        {
            return None;
        }
        let mut active = Vec::with_capacity(view.active.len());
        for (source, expected) in view.active.iter().zip(&policy.active) {
            let handle = source.upgrade()?;
            if handle.info_hash().as_string() != *expected || !matches!(handle.scheduling_state(),
                (TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false }, false))
            {
                return None;
            }
            active.push(handle);
        }
        Some(SelectionClaims { approval, running: ActiveDownloads::in_order(active, policy.limit) })
    }

    pub(crate) fn space_wait_key(&self, id: usize, hash: &str) -> Option<WaitKey> {
        let handle = self.checked_handle(id, hash).ok()?;
        self.current_space_wait(&handle, hash)
    }

    fn current_space_wait(&self, handle: &ManagedTorrent, hash: &str) -> Option<WaitKey> {
        if let Some((generation, _)) = handle.disk_full_write_incident() {
            return self.space_waits.write_key(handle.id(), hash, generation);
        }
        if !handle.needs_space_review() || !handle.is_paused() { return None; }
        let view = self.queue.view();
        if let Some(guard) = self.queue.policy().as_ref().and_then(|p| p.space_guards.get(hash)) {
            let hold = view.space_holds.get(hash)?;
            return (guard.approval == hold.approval).then_some(hold.key);
        }
        if view.slots.get(hash).is_some_and(|slot| slot.waiting) { return None; }
        self.space_waits.resume_key(handle.id(), hash)
    }

    /// A stale Cancel wait must never pause a download, retry a failed write
    /// or withdraw the user's next approval of this same transfer.
    pub(crate) async fn cancel_space_wait(&self, target: &TransferTarget, key: WaitKey) -> Result<()> {
        let hash = target.hash.as_str();
        let current = || target.resolve(self).map(|handle| self.current_space_wait(&handle, hash));
        ensure!(current()? == Some(key), "Esta transferencia ha cambiado.");
        // Wake a monitor even while it holds the mutation lock for a disk read.
        if self.space_waits.cancel_matching(target.id, hash, Some(key)) {
            return Ok(());
        }
        let _lock = self.mutations.lock().await;
        ensure!(current()? == Some(key), "Esta transferencia ha cambiado.");
        // A concurrent first save may have failed. In that case the same
        // monitor still owns the wait, and no queue removal is needed.
        if self.space_waits.cancel_matching(target.id, hash, Some(key)) {
            return Ok(());
        }
        ensure!(self.queue.view().space_holds.get(hash).is_some_and(|hold| hold.key == key),
            "Esta transferencia ha cambiado.");
        self.queue.set_intent(hash, false)?;
        self.queue.reconcile(&self.session).await
    }

    #[cfg(test)]
    pub(crate) fn playback_queue_context(&self, id: usize, hash: &str) -> Option<PlaybackQueueContext> {
        self.playback_queue_preview(id, hash).map(|(context, _)| context)
    }

    /// Capture the name and instance from the same view. The display name can
    /// be identical for two downloads, or missing while metadata is arriving.
    pub(crate) fn playback_queue_preview(
        &self, id: usize, hash: &str,
    ) -> Option<(PlaybackQueueContext, Option<TransferTarget>)> {
        let view = self.queue.view();
        if view.space_holds.contains_key(hash) { return None; }
        let slot = view.slots.get(hash).filter(|slot| slot.waiting)?;
        let handle = self.checked_handle(id, hash).ok()?;
        if !matches!(handle.scheduling_state(),
            (TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }, false))
        {
            return None;
        }
        let displaced = view.displaced_handle();
        let displaced_name = displaced.as_ref().and_then(|handle| handle.name()).filter(|name| !name.trim().is_empty());
        if self.queue.pending.load(Ordering::Acquire) || !Arc::ptr_eq(&view, &self.queue.view()) {
            return None;
        }
        let context = PlaybackQueueContext { position: slot.position, total: view.slots.len(), displaced_name };
        Some((context, displaced.as_ref().map(TransferTarget::from_handle)))
    }

    pub(crate) async fn set_queue_limit(&self, limit: u16) -> Result<()> {
        let _lock = self.mutations.lock().await;
        if self.queue_limit() == limit {
            return Ok(());
        }
        // Do not derive the very first durable run list from a physical
        // stop whose session write has not succeeded yet.
        if self.queue.policy().is_none() {
            self.queue.retry_share_stops(&self.session).await?;
        }
        let mut policy = self
            .queue
            .policy()
            .map(|p| (*p).clone())
            .unwrap_or_else(|| {
                let mut handles: Vec<_> = self.session.with_torrents(|iter| {
                    iter.filter(|(_, h)| !h.is_paused())
                        .map(|(id, h)| (id, h.info_hash().as_string()))
                        .collect()
                });
                handles.extend(self.session.unavailable_active_torrents().into_iter()
                    .map(|(id, hash)| (id, hash.as_string())));
                handles.sort_unstable_by_key(|(id, _)| *id);
                Policy {
                    order: handles.into_iter().map(|(_, hash)| hash).collect(),
                    ..Default::default()
                }
            });
        let previous = Arc::new(policy.clone());
        policy.limit = limit;
        if let Err(error) = self.queue.apply(&self.session, Arc::new(policy)).await {
            // A write failure before applying the settings leaves the previous
            // policy untouched. If a live transition failed, restore the former
            // limit and actual slot assignments as well as the durable intent.
            if self.queue_limit() == limit {
                self.queue.apply(&self.session, previous).await?;
            }
            return Err(error);
        }
        Ok(())
    }

    pub(crate) async fn move_queue_selection(
        &self,
        targets: &[TransferTarget],
        direction: QueueMove,
    ) -> Result<()> {
        if targets.is_empty() {
            return Ok(());
        }
        let _lock = self.mutations.lock().await;
        let mut selected = HashSet::with_capacity(targets.len());
        for target in targets {
            target.resolve(self)?;
            selected.insert(target.hash.as_str());
        }
        self.queue.reconcile(&self.session).await?;
        let view = self.queue.view();
        ensure!(selected.iter().all(|&hash| view.slots.contains_key(hash)), "Esta descarga ya no está en la cola.");
        let mut policy = self
            .queue
            .policy()
            .context("La cola de descargas está desactivada.")?;
        if view.reorder(&mut Arc::make_mut(&mut policy).order, &selected, direction) {
            self.queue.apply(&self.session, policy).await?;
        }
        Ok(())
    }

    // This runs on every frame with a queued selection. Read only the two
    // relevant handles here. The scheduler checks all slots before committing.
    pub(crate) fn queue_promotion(&self, id: usize, hash: &str) -> Option<QueuePromotion> {
        let view = self.queue.view();
        if self.queue.pending.load(Ordering::Acquire) || view.space_holds.contains_key(hash)
            || !view.slots.get(hash)?.waiting
        {
            return None;
        }
        let incoming = self.checked_handle(id, hash).ok()?;
        let displaced = view.active.last()?.upgrade()?;
        if !matches!(incoming.scheduling_state(),
            (TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }, false))
            || !matches!(displaced.scheduling_state(),
                (TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false }, false))
            || !Arc::ptr_eq(&view, &self.queue.view())
        {
            return None;
        }
        Some(QueuePromotion {
            incoming: TransferTarget::from_handle(&incoming),
            displaced: TransferTarget::from_handle(&displaced),
        })
    }

    pub(crate) async fn promote_queued(&self, command: &QueuePromotion) -> Result<()> {
        let _lock = self.mutations.lock().await;
        let incoming = command.incoming.resolve(self)?;
        command.displaced.resolve(self)?;
        ensure!(matches!(incoming.scheduling_state(),
            (TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }, false)),
            "Esta transferencia ha cambiado.");
        self.prioritize_handle(&incoming, &command.incoming.hash, &command.displaced).await
    }

    pub(super) async fn prioritize_handle(
        &self, handle: &Arc<ManagedTorrent>, hash: &str, expected: &TransferTarget,
    ) -> Result<()> {
        self.queue.view().check_promotion(hash, expected)?;
        if handle.needs_space_review() && handle.is_paused() {
            self.check_resume_space(handle).await?;
        }
        self.queue.reconcile(&self.session).await?;
        self.queue.view().check_promotion(hash, expected)?;
        let mut policy = self
            .queue
            .policy()
            .context("La cola de descargas está desactivada.")?;
        let next = Arc::make_mut(&mut policy);
        next.order.retain(|h| h != hash);
        next.order.insert(0, hash.to_owned());
        next.active.insert(0, hash.to_owned());
        self.queue.schedule_checked(
            &self.session, policy, true, Arc::new(super::available_at_root), None,
            Some((hash, expected)),
        ).await.map(drop)
    }

    pub(super) async fn resume_in_queue(&self, handle: &Arc<ManagedTorrent>) -> Result<()> {
        if self.queue.share_retrying.load(Ordering::Acquire) {
            let hash = handle.info_hash().as_string();
            self.queue.settle_share_stops(&self.session, std::iter::once((handle.id(), hash.as_str()))).await?;
        }
        if let Some(policy) = self.queue.policy() {
            let hash = handle.info_hash().as_string();
            if !policy.order.contains(&hash) {
                self.queue.set_intent(&hash, true)?;
            }
            self.queue.reconcile(&self.session).await
        } else if handle.is_paused() {
            // A single Resume has the same persistence and rollback contract
            // as a multi-selection. A failed write must leave sharing paused.
            let mut errors = Vec::new();
            self.set_unqueued_group_paused(std::iter::once(handle.clone()), false, &mut errors).await;
            ensure!(errors.is_empty(), "{}", errors.join("\n"));
            Ok(())
        } else {
            Ok(())
        }
    }
}
