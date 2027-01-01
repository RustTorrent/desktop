use crate::engine::{Engine, ImportAttempt, import_space::ImportApproval, tests::offline_options};
use anyhow::{Result, bail};
use librqbit::ManagedTorrent;
use std::{fs, path::Path, sync::Arc};

async fn open(root: &Path) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("session"),
        offline_options(),
        &Default::default(),
    ).await
}

fn source(name: &str) -> Vec<u8> {
    let mut bytes = format!(
        "d4:infod6:lengthi9e4:name{}:{name}12:piece lengthi16384e6:pieces20:",
        name.len(),
    ).into_bytes();
    bytes.extend([0; 20]);
    bytes.extend_from_slice(b"7:privatei1eee");
    bytes
}

async fn add(engine: &Engine, name: &str, held: bool) -> Result<Arc<ManagedTorrent>> {
    let bytes = source(name);
    let preview = crate::imports::preview(&bytes).unwrap();
    let approval = ImportApproval {
        demand: Arc::new(preview.layout.demand(&[0].into())),
        layout: Arc::new(preview.layout),
        allow_reuse: false,
        paused_for_space: held,
    };
    let ImportAttempt::Added(result) = engine.import_reviewed(
        bytes, None, vec![], held, None, Default::default(), Some(approval),
    ).await? else {
        bail!("unexpected destination review");
    };
    let handle = engine.handle(result.id)?;
    handle.wait_until_initialized().await?;
    Ok(handle)
}

fn free_bytes(free: u64) -> Arc<crate::space_wait::Probe> {
    Arc::new(move |path| crate::engine::available_at_root(path).map(|(directory, _)| (directory, free)))
}

fn target(handle: &ManagedTorrent) -> (usize, String) {
    (handle.id(), handle.info_hash().as_string())
}

fn selection_estimate(
    engine: &Engine, handle: &ManagedTorrent, skip: &[usize], free: u64,
) -> Result<super::ResumeSpace> {
    let (id, hash) = target(handle);
    engine.preview_selection_space_at(id, &hash, handle.output_folder(), &[], skip, &|| false, |path|
        crate::engine::available_at_root(path).map(|(directory, _)| (directory, free)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn draft_budget_follows_active_siblings_and_renewed_waits_without_polling_the_drive() -> Result<()> {
    for limit in [0, 2] {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        engine.set_queue_limit(limit).await?;
        let first = add(&engine, "first.bin", false).await?;
        let held = add(&engine, "held.bin", true).await?;
        let (id, hash) = target(&held);
        let wait = engine.space_waits.register_resume(id, &hash)?.unwrap();
        let budget = || {
            // No queue policy is needed to refresh an unrestricted library.
            let _ = engine.list();
            engine.selection_budget(id, &hash).unwrap()
        };
        let active = budget();
        assert_eq!(budget(), active);
        assert_eq!(selection_estimate(&engine, &held, &[], 12)?,
            super::ResumeSpace::Shared { free: 12, active: 9, missing: 6 });
        engine.pause_confirmed(first.id(), &target(&first).1).await?;
        let alone = budget();
        assert_ne!(active, alone);
        assert_eq!(selection_estimate(&engine, &held, &[], 12)?, super::ResumeSpace::Fits { free: 12 });
        engine.resume_confirmed(first.id(), &target(&first).1).await?;
        let resumed = budget();
        assert_ne!(resumed, alone);
        assert_eq!(selection_estimate(&engine, &held, &[], 12)?,
            super::ResumeSpace::Shared { free: 12, active: 9, missing: 6 });

        if limit == 2 {
            let last = add(&engine, "last.bin", false).await?;
            assert!(last.live().is_some());
            assert_eq!(budget(), resumed, "the last slot would be displaced");
            engine.move_queue_selection(&[super::TransferTarget::from_handle(&last)], super::QueueMove::First).await?;
            assert_ne!(budget(), resumed, "the other download now owns the retained slot");
        }
        let before_cancel = budget();
        engine.space_waits.finish_resume(id, &wait);
        assert_eq!(engine.selection_budget(id, &hash), None);
        let next = engine.space_waits.register_resume(id, &hash)?.unwrap();
        assert_ne!(budget(), before_cancel);
        engine.space_waits.finish_resume(id, &next);
        engine.stop().await;
    }
    Ok(())
}

#[test]
fn queue_wait_identity_is_local_to_this_session() -> Result<()> {
    let guard = super::SpaceGuard::from((7, 9));
    let saved = serde_json::to_string(&guard)?;
    assert_eq!(saved, "[7,9]");
    let restored: super::SpaceGuard = serde_json::from_str(&saved)?;
    assert_eq!(restored.directory, guard.directory);
    assert_ne!(restored.approval, guard.approval);
    Ok(())
}

#[test]
fn a_slow_first_map_defers_only_later_automatic_starts_on_its_drive() {
    let mut restoring = super::SlotReview::default();
    assert!(restoring.awaiting_cost(11, true));
    assert!(!restoring.awaiting_cost(12, false));
    assert!(restoring.awaiting_cost(11, false));
    let mut next = super::SlotReview::default();
    assert!(!next.awaiting_cost(11, false));
    assert!(!next.awaiting_cost(11, false));
}

#[test]
fn guarded_first_starts_share_capacity_only_on_the_same_volume() {
    let mut pass = super::SlotReview::default();
    assert!(pass.admit(11, 12, 9));
    assert!(!pass.admit(11, 12, 9));
    assert!(pass.admit(12, 12, 9));
    assert!(pass.admit(11, 12, 3));
    assert!(pass.admit(11, 0, 0));
}

#[test]
fn uncertain_manual_reuse_excludes_other_writes_only_on_its_volume() -> Result<()> {
    let uncertain = || -> Result<super::ManualSpace> {
        Ok(super::ManualSpace { pin: tempfile::tempfile()?, volume: 11, free: 0, required: None })
    };
    let mut pass = super::SlotReview::default();
    assert!(pass.admit(11, 0, 0));
    pass.admit_manual(uncertain()?)?;
    assert!(pass.admit_manual(uncertain()?).is_err());
    assert!(!pass.admit(11, 1024, 1));
    assert!(pass.admit(11, 0, 0));
    assert!(pass.admit(12, 9, 9));
    let mut next = super::SlotReview::default();
    assert!(next.admit(11, 12, 9));
    assert!(next.admit_manual(uncertain()?).is_err());
    assert!(next.admit(11, 12, 3));
    assert!(!next.admit(11, 11, 1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn rejected_directory_and_cancelled_probe_never_reserve_space_or_release_the_hold() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    let held = add(&engine, "private.bin", true).await?;
    let other = add(&engine, "other.bin", true).await?;
    let token = tokio_util::sync::CancellationToken::new();
    let stop = token.clone();
    let cancelled = super::manual_space(&engine.session, &held, token, Arc::new(move |path| {
        stop.cancel();
        crate::engine::available_at_root(path)
    })).await;
    assert!(cancelled.is_err());
    let wrong = held.output_folder().to_owned();
    let probe = Arc::new(move |path: &Path| {
        let (mut directory, _) = crate::engine::available_at_root(path)?;
        if path == wrong { directory.1 ^= 1; }
        Some((directory, 9))
    });
    let error = engine.set_group_paused_probed(&[target(&held), target(&other)], false, probe)
        .await.unwrap_err().to_string();
    assert!(error.starts_with(&format!("#{}: ", held.id())), "{error}");
    assert!(!error.contains("private.bin"));
    assert!(held.is_paused() && held.needs_space_review());
    assert!(!other.is_paused() && !other.needs_space_review());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn manual_batch_shares_the_volume_in_selection_order_and_keeps_rejected_imports_held() -> Result<()> {
    // A fresh unlimited session has no policy. Switching a configured queue
    // back to unlimited retains its order on disk and takes a different path.
    for limit in [None, Some(0), Some(1), Some(2)] {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        if let Some(limit) = limit {
            engine.set_queue_limit(2).await?;
            engine.set_queue_limit(limit).await?;
        }
        let later = add(&engine, "later.bin", true).await?;
        let first = add(&engine, "first.bin", true).await?;
        let first_target = target(&first);
        let later_target = target(&later);
        let result = engine.set_group_paused_probed(
            &[first_target.clone(), first_target.clone(), later_target.clone()], false, free_bytes(12),
        ).await;
        assert!(!first.is_paused() && !first.needs_space_review());
        assert!(later.is_paused() && later.needs_space_review());
        if limit == Some(1) {
            result?;
            // A transfer waiting for a slot does not consume this pass's bytes.
            assert!(engine.is_queued(&later_target.1));
            engine.pause_confirmed(first_target.0, &first_target.1).await?;
            assert!(!later.is_paused() && !later.needs_space_review());
            engine.stop().await;
            continue;
        }
        let error = result.unwrap_err().to_string();
        assert!(error.starts_with(&format!("#{}: ", later_target.0)), "{error}");
        assert!(!error.contains(".bin") && !error.contains(&later_target.1));
        assert!(!engine.is_queued(&later_target.1));
        engine.stop().await;
        drop((engine, first, later));
        let engine = open(root.path()).await?;
        let later = engine.checked_handle(later_target.0, &later_target.1)?;
        later.wait_until_initialized().await?;
        assert!(later.is_paused() && later.needs_space_review());
        // The next explicit operation obtains a fresh measurement.
        engine.set_group_paused_probed(&[later_target], false, free_bytes(9)).await?;
        assert!(!later.is_paused() && !later.needs_space_review());
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn manual_and_guarded_imports_use_one_budget_in_scheduler_order() -> Result<()> {
    for guarded_first in [false, true] {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        engine.set_queue_limit(2).await?;
        let first = add(&engine, "first.bin", true).await?;
        let second = add(&engine, "second.bin", true).await?;
        let _mutation = engine.mutations.lock().await;
        let mut policy = engine.queue.policy().unwrap();
        let next = Arc::make_mut(&mut policy);
        next.order = vec![target(&first).1, target(&second).1];
        let guarded = if guarded_first { &first } else { &second };
        let directory = crate::engine::available_at_root(guarded.output_folder()).unwrap().0;
        next.space_guards.insert(target(guarded).1, directory.into());
        let rejected = engine.queue.apply_policy(&engine.session, policy, true, free_bytes(12)).await?;
        assert!(!first.is_paused() && !first.needs_space_review());
        assert!(second.is_paused() && second.needs_space_review());
        assert_eq!(rejected.contains_key(&second.id()), guarded_first);
        assert_eq!(engine.is_queued(&target(&second).1), !guarded_first);
        let saved = engine.queue.policy().unwrap();
        assert_eq!(saved.order.contains(&target(&second).1), !guarded_first);
        assert_eq!(saved.space_guards.contains_key(&target(&second).1), !guarded_first);
        drop(_mutation);
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn sparse_reuse_stays_a_manual_choice_and_never_grants_automatic_approval() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    if !crate::engine::import_space::sparse_files(&root.path().join("downloads")) {
        engine.stop().await;
        return Ok(());
    }
    let name = "existing.bin";
    let hash = crate::imports::preview(&source(name)).unwrap().hash;
    let folder = root.path().join("downloads").join(&hash);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(name), b"untrusted")?;
    let held = add(&engine, name, true).await?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let sample = super::manual_space(&engine.session, &held, cancel.clone(), free_bytes(1)).await?;
    assert_eq!(sample.required, None);
    drop(sample);
    let directory = crate::engine::available_at_root(&folder).unwrap().0;
    let guarded = crate::engine::resume_space::guarded_space(
        &engine.session, &held, directory, &engine.state_dir,
        &engine.queue.admission_reads.begin(directory.0, &cancel).unwrap(), free_bytes(1), true,
    ).await?;
    assert!(matches!(guarded, crate::engine::resume_space::GuardedSpace::Wait(
        crate::engine::resume_space::ResumeSpace::MayReuse { free: 1 }
    )));
    assert!(held.is_paused() && held.needs_space_review());
    engine.set_group_paused_probed(&[target(&held)], false, free_bytes(1)).await?;
    assert!(!held.is_paused() && !held.needs_space_review());
    assert_eq!(fs::read(folder.join(name))?, b"untrusted");
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn guarded_starts_share_capacity_with_live_downloads_across_queue_passes() -> Result<()> {
    for limit in [0, 2] {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        engine.set_queue_limit(2).await?;
        let first = add(&engine, "first.bin", true).await?;
        let second = add(&engine, "second.bin", true).await?;
        let first_hash = first.info_hash().as_string();
        let second_hash = second.info_hash().as_string();
        let mutation = engine.mutations.lock().await;
        let mut policy = engine.queue.policy().unwrap();
        let next = Arc::make_mut(&mut policy);
        next.limit = limit;
        next.order = vec![first_hash.clone(), second_hash.clone()];
        for (hash, handle) in [(first_hash.clone(), &first), (second_hash.clone(), &second)] {
            let (directory, _) = crate::engine::available_at_root(handle.output_folder()).unwrap();
            next.space_guards.insert(hash, directory.into());
        }
        let probe: Arc<crate::space_wait::Probe> = Arc::new(|path|
            crate::engine::available_at_root(path).map(|(directory, _)| (directory, 12)));
        engine.queue.apply_policy(&engine.session, policy, true, probe.clone()).await?;
        assert!(!first.is_paused() && !first.needs_space_review());
        assert!(second.is_paused() && second.needs_space_review());
        assert!(engine.is_queued(&second_hash));
        let transfer = super::TransferTarget::from_handle(&second);
        let key = engine.space_wait_key(second.id(), &second_hash).unwrap();
        let saved = engine.queue.policy().unwrap();
        assert!(saved.space_guards.contains_key(&second_hash));
        assert_eq!(saved.order, [first_hash, second_hash.clone()]);

        // No peer has delivered a piece. A new pass must still count the nine
        // bytes needed by the first download, even with no concurrency limit.
        for _ in 0..2 {
            engine.queue.apply_policy(&engine.session, saved.clone(), true, probe.clone()).await?;
            assert!(first.live().is_some());
            assert!(second.is_paused() && second.needs_space_review());
            assert_eq!(engine.queued_space_status(&second_hash),
                Some(super::ResumeSpace::Shared { free: 12, active: 9, missing: 6 }));
            assert_eq!(selection_estimate(&engine, &second, &[], 12)?,
                super::ResumeSpace::Shared { free: 12, active: 9, missing: 6 });
            let row = engine.list().into_iter().find(|row| row.id == second.id()).unwrap();
            assert!(row.needs_space_review && row.state == "queued");
            assert_eq!(engine.playback_queue_context(second.id(), &second_hash), None);
            assert_eq!(engine.playback_storage_context(second.id(), &second_hash, &Arc::downgrade(&second)),
                Some(crate::engine::PlaybackStorageContext::PausedForSpace { waiting: true }));
        }
        // A periodic tick can retain the negative result until its deadline,
        // but must never promote it into approval or move the deadline.
        let previous = engine.queue.view();
        let deadline = previous.next_space_check.unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        engine.queue.schedule(&engine.session, saved.clone(), true, Arc::new(move |path| {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::engine::available_at_root(path)
        }), Some(previous)).await?;
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(engine.queue.view().next_space_check, Some(deadline));
        assert!(second.is_paused());
        engine.queue.apply_policy(&engine.session, saved.clone(), true, free_bytes(17)).await?;
        assert_eq!(engine.queued_space_status(&second_hash),
            Some(super::ResumeSpace::Shared { free: 17, active: 9, missing: 1 }));
        assert_eq!(engine.space_wait_key(second.id(), &second_hash), Some(key));
        engine.queue.apply_policy(&engine.session, saved, true, free_bytes(18)).await?;
        assert!(!second.is_paused() && !second.needs_space_review());
        assert_eq!(engine.queued_space_status(&second_hash), None);
        drop(mutation);
        assert!(engine.cancel_space_wait(&transfer, key).await.is_err());
        assert!(second.live().is_some(), "a late Cancel wait must leave the active download alone");
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn space_wait_survives_a_shortfall_at_handoff_and_ignores_the_displaced_slot() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    engine.set_queue_limit(1).await?;
    let first = add(&engine, "first.bin", false).await?;
    let held = add(&engine, "held.bin", true).await?;
    let hash = target(&held).1;
    let directory = crate::engine::available_at_root(held.output_folder()).unwrap().0;
    let mutation = engine.mutations.lock().await;
    engine.queue.set_guarded_intent(&hash, true, Some(directory))?;
    let policy = || engine.queue.policy().unwrap();
    engine.queue.apply_policy(&engine.session, policy(), true, free_bytes(9)).await?;
    assert!(engine.is_queued(&hash));
    assert_eq!(engine.queued_space_status(&hash), None, "an ordinary slot wait");
    assert_eq!(engine.space_wait_key(held.id(), &hash), None);
    // Promote the held item. Space shrinks before the slot can actually start.
    let mut promoted = policy();
    let next = Arc::make_mut(&mut promoted);
    next.order.swap(0, 1);
    next.active.insert(0, hash.clone());
    let outgoing = crate::engine::TransferTarget::from_handle(&first);
    engine.queue.schedule_checked(
        &engine.session, promoted.clone(), true, free_bytes(8), None, Some((&hash, &outgoing)),
    ).await?;
    assert_eq!(engine.queued_space_status(&hash), Some(super::ResumeSpace::Short { free: 8, missing: 1 }));
    assert_eq!(policy().space_guards[&hash].directory, directory);
    let first_wait = engine.space_wait_key(held.id(), &hash).unwrap();
    let budget = || engine.selection_budget(held.id(), &hash).unwrap();
    let first_budget = budget();
    assert!(first.live().is_some() && held.is_paused());
    // The next tick uses the saved slot owner, not the promotion request.
    // A full queue must not erase the failed transfer's recovery controls.
    let previous = engine.queue.view();
    let deadline = previous.next_space_check.unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    engine.queue.schedule(&engine.session, policy(), true, Arc::new(move |path| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::engine::available_at_root(path)
    }), Some(previous)).await?;
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(engine.queue.view().next_space_check, Some(deadline));
    assert_eq!(engine.queued_space_status(&hash), Some(super::ResumeSpace::Short { free: 8, missing: 1 }));
    engine.queue.apply_policy(&engine.session, policy(), true, free_bytes(7)).await?;
    assert_eq!(engine.queued_space_status(&hash), Some(super::ResumeSpace::Short { free: 7, missing: 2 }));
    assert_eq!(engine.space_wait_key(held.id(), &hash), Some(first_wait));
    assert_eq!(budget(), first_budget, "new free bytes alone must not restart a picker read");
    assert_eq!(selection_estimate(&engine, &held, &[], 9)?, super::ResumeSpace::Fits { free: 9 });
    assert!(engine.list().iter().any(|row| row.id == held.id() && row.needs_space_review));
    assert_eq!(engine.playback_queue_context(held.id(), &hash), None);
    assert_eq!(engine.playback_storage_context(held.id(), &hash, &Arc::downgrade(&held)),
        Some(crate::engine::PlaybackStorageContext::PausedForSpace { waiting: true }));

    // An improved reading cannot preempt the active transfer. It does clear
    // the disk warning and restore the regular queue action in the player.
    engine.queue.apply_policy(&engine.session, policy(), true, free_bytes(9)).await?;
    assert!(first.live().is_some() && held.is_paused() && engine.is_queued(&hash));
    assert_eq!(engine.queued_space_status(&hash), None);
    assert_eq!(engine.space_wait_key(held.id(), &hash), None);
    assert!(engine.playback_queue_context(held.id(), &hash).is_some());
    assert_eq!(engine.playback_storage_context(held.id(), &hash, &Arc::downgrade(&held)), None);
    engine.queue.apply_policy(&engine.session, promoted.clone(), true, free_bytes(8)).await?;
    assert_ne!(engine.space_wait_key(held.id(), &hash).unwrap(), first_wait);
    assert_ne!(budget(), first_budget, "the same approval now belongs to a new hold");
    // The previous live download is leaving this slot. Do not charge it again.
    engine.queue.apply_policy(&engine.session, promoted, true, free_bytes(9)).await?;
    assert!(first.is_paused() && held.live().is_some());
    assert_eq!(engine.queued_space_status(&hash), None);
    drop(mutation);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn full_queue_refreshes_only_known_holds_and_observes_a_smaller_selection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    engine.set_queue_limit(2).await?;
    let first = add(&engine, "first.bin", false).await?;
    let second = add(&engine, "second.bin", false).await?;
    let small = add(&engine, "small.bin", true).await?;
    let later = add(&engine, "later.bin", true).await?;
    let mut bytes = b"d4:infod5:filesld6:lengthi16384e4:pathl5:a.bineed6:lengthi9e4:pathl5:b.bineee\
        4:name5:Atlas12:piece lengthi16384e6:pieces40:".to_vec();
    bytes.extend([0; 40]);
    bytes.extend_from_slice(b"7:privatei1eee");
    let preview = crate::imports::preview(&bytes).unwrap();
    let approval = ImportApproval {
        demand: Arc::new(preview.layout.demand(&[0, 1].into())), layout: Arc::new(preview.layout),
        allow_reuse: false, paused_for_space: true,
    };
    let ImportAttempt::Added(result) = engine.import_reviewed(bytes, None, vec![], true, None,
        Default::default(), Some(approval)).await? else { bail!("unexpected import review") };
    let album = engine.handle(result.id)?;
    album.wait_until_initialized().await?;
    let lock = engine.mutations.lock().await;
    let policy = || engine.queue.policy().unwrap();
    let mut proposed = policy();
    let next = Arc::make_mut(&mut proposed);
    next.active.clear();
    next.order = vec![target(&small).1, target(&album).1, target(&first).1, target(&second).1, target(&later).1];
    for handle in [&small, &album, &later] {
        let directory = crate::engine::available_at_root(handle.output_folder()).unwrap().0;
        next.space_guards.insert(target(handle).1, directory.into());
    }
    engine.queue.apply_policy(&engine.session, proposed, true, free_bytes(17)).await?;
    assert_eq!(policy().active, [target(&first).1, target(&second).1]);
    assert_eq!(engine.queued_space_status(&target(&album).1),
        Some(super::ResumeSpace::Short { free: 17, missing: 16384 + 9 - 17 }));
    // A smaller draft would replace the last slot. Only the first nine-byte
    // download would run beside it. Previewing must leave the selection alone.
    let shared = super::ResumeSpace::Shared { free: 17, active: 9, missing: 1 };
    assert_eq!(selection_estimate(&engine, &album, &[0], 17)?, shared);
    assert_eq!(selection_estimate(&engine, &album, &[0], 18)?, super::ResumeSpace::Fits { free: 18 });
    assert_eq!(engine.queued_space_status(&target(&album).1),
        Some(super::ResumeSpace::Short { free: 17, missing: 16384 + 9 - 17 }));

    // Exercise the same persisted edit and fresh scheduling pass as Choose files,
    // while keeping the volume reading deterministic.
    engine.session.update_only_files(&album, &[1].into()).await?;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    engine.queue.apply_policy(&engine.session, policy(), true, Arc::new(move |path| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::engine::available_at_root(path).map(|(directory, _)| (directory, 17))
    })).await?;
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
    for handle in [&small, &album] {
        assert_eq!(engine.queued_space_status(&target(handle).1), Some(shared));
        assert_eq!(selection_estimate(&engine, handle, &[], 17)?, shared);
    }
    assert_eq!(engine.queued_space_status(&target(&later).1), None);

    // Both would now fit in the last slot, each independently of the other.
    engine.queue.apply_policy(&engine.session, policy(), true, free_bytes(18)).await?;
    assert!(engine.queue.view().space_holds.is_empty());
    assert_eq!(policy().active, [target(&first).1, target(&second).1]);
    assert!(first.live().is_some() && second.live().is_some());
    assert!(small.is_paused() && album.is_paused() && later.is_paused());
    // The guard remains valid during an ordinary slot wait. A free-space
    // change in the editor can reveal contention before the next handoff.
    assert_eq!(selection_estimate(&engine, &album, &[], 17)?, shared);
    let (id, hash) = target(&album);
    let stale = engine.preview_selection_space_at(id, &hash, album.output_folder(), &[], &[], &|| false, |path| {
        engine.queue.set_intent(&hash, false).unwrap();
        crate::engine::available_at_root(path).map(|(directory, _)| (directory, 17))
    })?;
    assert_eq!(stale, super::ResumeSpace::Checking);
    assert!(first.live().is_some() && second.live().is_some() && album.is_paused());
    drop(lock);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_new_import_rechecks_the_shared_budget_when_its_first_slot_opens() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    engine.set_queue_limit(1).await?;
    let first = add(&engine, "first.bin", false).await?;
    let second = add(&engine, "second.bin", false).await?;
    let hash = target(&second).1;
    let directory = crate::engine::available_at_root(second.output_folder()).unwrap().0;
    assert!(engine.is_queued(&hash) && second.needs_space_review() && second.is_paused());
    assert!(engine.queued_space_status(&hash).is_none(), "ordinary slot wait");
    let lock = engine.mutations.lock().await;
    let mut policy = engine.queue.policy().unwrap();
    assert_eq!(policy.space_guards[&hash].directory, directory);
    Arc::make_mut(&mut policy).limit = 2;
    engine.queue.apply_policy(&engine.session, policy.clone(), true, free_bytes(12)).await?;
    assert_eq!(engine.queued_space_status(&hash), Some(super::ResumeSpace::Shared {
        free: 12, active: 9, missing: 6,
    }));
    assert!(first.live().is_some() && second.is_paused());
    engine.queue.apply_policy(&engine.session, policy, true, free_bytes(18)).await?;
    assert!(first.live().is_some() && second.live().is_some());
    assert!(!second.needs_space_review() && engine.queued_space_status(&hash).is_none());
    drop(lock);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelling_during_a_queue_save_observes_who_owns_the_wait() -> Result<()> {
    for saved in [false, true] {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        engine.set_queue_limit(1).await?;
        let held = add(&engine, "held.bin", true).await?;
        let (id, hash) = target(&held);
        let transfer = super::TransferTarget::from_handle(&held);
        let mutation = engine.mutations.lock().await;
        let wait = engine.space_waits.register_resume(id, &hash)?.unwrap();
        let key = engine.space_wait_key(id, &hash).unwrap();
        let saving = wait.handoff.lock().await;
        let cancel = engine.cancel_space_wait(&transfer, key);
        tokio::pin!(cancel);
        tokio::select! {
            biased;
            _ = &mut cancel => panic!("a cancellation cannot assume that the save failed"),
            _ = std::future::ready(()) => {}
        }
        if saved {
            engine.queue.set_guarded_intent(&hash, true, held.shared().storage_folder_id())?;
            engine.space_waits.finish_resume(id, &wait);
        }
        drop(saving);
        drop(mutation);
        assert_eq!(cancel.await.is_err(), saved);
        assert_eq!(wait.cancel.is_cancelled(), !saved);
        assert_eq!(engine.queue.policy().unwrap().order.contains(&hash), saved);
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancel_space_wait_interrupts_only_the_current_import_probe() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    let held = add(&engine, "held.bin", true).await?;
    let (id, hash) = target(&held);
    let transfer = super::TransferTarget::from_handle(&held);
    assert_eq!(engine.space_wait_key(id, &hash), None);
    // The admission probe can own this lock while waiting on a slow drive.
    let mutation = engine.mutations.lock().await;
    let first = engine.space_waits.register_resume(id, &hash)?.unwrap();
    let old = engine.space_wait_key(id, &hash).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), engine.cancel_space_wait(&transfer, old)).await??;
    assert!(first.cancel.is_cancelled());
    let second = engine.space_waits.register_resume(id, &hash)?.unwrap();
    engine.space_waits.finish_resume(id, &first);
    let current = engine.space_wait_key(id, &hash).unwrap();
    assert_ne!(current, old);
    assert!(engine.cancel_space_wait(&transfer, old).await.is_err());
    assert!(!second.cancel.is_cancelled());
    engine.cancel_space_wait(&transfer, current).await?;
    assert!(second.cancel.is_cancelled());
    assert_eq!(engine.space_wait_key(id, &hash), None);
    assert!(held.is_paused() && held.needs_space_review());
    drop(mutation);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelling_a_queued_space_wait_retires_only_the_approved_hash() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    engine.set_queue_limit(2).await?;
    let first = add(&engine, "first.bin", false).await?;
    let held = add(&engine, "held.bin", true).await?;
    let hash = target(&held).1;
    let directory = crate::engine::available_at_root(held.output_folder()).unwrap().0;
    engine.set_queue_limit(0).await?;
    let mutation = engine.mutations.lock().await;
    let transfer = super::TransferTarget::from_handle(&held);
    let monitor = engine.space_waits.register_resume(held.id(), &hash)?.unwrap();
    let before_handoff = engine.space_wait_key(held.id(), &hash).unwrap();
    engine.queue.set_guarded_intent(&hash, true, Some(directory))?;
    engine.queue.apply_policy(&engine.session, engine.queue.policy().unwrap(), true, free_bytes(12)).await?;
    assert!(engine.queued_space_status(&hash).is_some());
    let old = engine.space_wait_key(held.id(), &hash).unwrap();
    assert_ne!(old, before_handoff);
    assert!(engine.cancel_space_wait(&transfer, before_handoff).await.is_err());
    engine.space_waits.finish_resume(held.id(), &monitor);
    let cancellation = engine.cancel_space_wait(&transfer, old);
    tokio::pin!(cancellation);
    tokio::select! {
        biased;
        _ = &mut cancellation => panic!("queue cancellation must wait for the scheduler"),
        _ = std::future::ready(()) => {}
    }
    // Re-arm the same path without an intervening scheduler pass. The old
    // view can still be visible while the new approval waits for a reading.
    engine.queue.set_intent(&hash, false)?;
    engine.queue.set_guarded_intent(&hash, true, Some(directory))?;
    assert_eq!(engine.space_wait_key(held.id(), &hash), None);
    engine.queue.apply_policy(&engine.session, engine.queue.policy().unwrap(), true, free_bytes(12)).await?;
    let key = engine.space_wait_key(held.id(), &hash).unwrap();
    assert_ne!(key, old);
    // Prevent the background tick from substituting the real drive's free
    // space for the test reading before the simulated click.
    engine.queue.cancel.cancel();
    drop(mutation);
    assert!(cancellation.await.is_err());
    assert!(engine.cancel_space_wait(&transfer, old).await.is_err());
    let stale = super::TransferTarget { source: Arc::downgrade(&first), ..transfer.clone() };
    assert!(engine.cancel_space_wait(&stale, key).await.is_err());
    assert_eq!(engine.space_wait_key(held.id(), &hash), Some(key));
    engine.cancel_space_wait(&transfer, key).await?;
    assert!(engine.cancel_space_wait(&transfer, key).await.is_err());
    let policy = engine.queue.policy().unwrap();
    assert_eq!(policy.order, [target(&first).1]);
    assert!(policy.space_guards.is_empty());
    assert!(held.is_paused() && held.needs_space_review() && first.live().is_some());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_offline_queued_import_releases_its_slot_and_remains_paused_after_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = open(root.path()).await?;
    engine.set_queue_limit(1).await?;
    let first = add(&engine, "first.bin", false).await?;
    let marked = add(&engine, "held.bin", true).await?;
    let id = marked.id();
    let hash = marked.info_hash().as_string();
    engine.resume_confirmed(id, &hash).await?;
    assert!(engine.is_queued(&hash) && marked.needs_space_review());
    let next = add(&engine, "next.bin", false).await?;
    assert!(engine.is_queued(&next.info_hash().as_string()));

    let promotion = engine.queue_promotion(id, &hash).unwrap();
    let reconnect = crate::engine::queue_tests::make_folder_unavailable(marked.output_folder())?;
    assert!(engine.promote_queued(&promotion).await.is_err());
    assert!(first.live().is_some());
    engine.pause_confirmed(first.id(), &first.info_hash().as_string()).await?;
    assert!(next.live().is_some());
    assert!(marked.is_paused() && marked.needs_space_review());
    assert!(!engine.queue.policy().unwrap().order.contains(&hash));
    reconnect()?;
    assert_eq!(fs::metadata(marked.output_folder().join("held.bin"))?.len(), 0);

    engine.stop().await;
    drop((engine, marked, first, next));
    let engine = open(root.path()).await?;
    let marked = engine.checked_handle(id, &hash)?;
    marked.wait_until_initialized().await?;
    assert!(marked.is_paused() && marked.needs_space_review());
    assert!(!engine.queue.policy().unwrap().order.contains(&hash));
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn failed_session_commit_preserves_the_first_resume_review_and_pause() -> Result<()> {
    for queued in [false, true] {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        if queued {
            engine.set_queue_limit(1).await?;
        }
        let marked = add(&engine, "held.bin", true).await?;
        let id = marked.id();
        let hash = marked.info_hash().as_string();
        let session = root.path().join("session/session.json");
        let saved = fs::read(&session)?;
        let obstacle = root.path().join("session/session.json.tmp");
        fs::create_dir(&obstacle)?;
        assert!(engine.resume_confirmed(id, &hash).await.is_err());
        assert!(marked.is_paused() && marked.needs_space_review());
        assert_eq!(fs::read(&session)?, saved);
        if queued {
            assert!(!engine.queue.policy().unwrap().order.contains(&hash));
        }
        fs::remove_dir(obstacle)?;
        engine.stop().await;
        drop((engine, marked));

        let engine = open(root.path()).await?;
        let marked = engine.checked_handle(id, &hash)?;
        marked.wait_until_initialized().await?;
        assert!(marked.is_paused() && marked.needs_space_review());
        engine.resume_confirmed(id, &hash).await?;
        assert!(marked.live().is_some() && !marked.needs_space_review());
        engine.stop().await;
    }
    Ok(())
}
