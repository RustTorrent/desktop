use super::*;
use crate::engine::{ImportAttempt, import_space::ImportApproval, tests::offline_options};
use anyhow::bail;
use std::{fs, sync::atomic::{AtomicU64, Ordering}};

const TICK: Duration = Duration::from_millis(25);

// Block only the last observation, after registration and the first fit.
// Releasing that worker must never commit the old fit, even on the same drive.
async fn stalled_admission(cancel_wait: bool) -> Result<()> {
    use std::sync::{Mutex, mpsc};
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    let other = add(&app, "other.bin", false).await?;
    let held = add(&app, "held.bin", true).await?;
    other.wait_until_initialized().await?;
    held.wait_until_initialized().await?;
    let (id, hash) = (held.id(), held.info_hash().as_string());
    let volume = held.shared().storage_folder_id().context("missing directory")?.0;
    let calls = Arc::new(AtomicU64::new(0));
    let count = calls.clone();
    let (release, resume) = mpsc::channel();
    let resume = Mutex::new(resume);
    let probe = Arc::new(move |path: &Path| {
        let (directory, _) = available_at_root(path)?;
        let free = match count.fetch_add(1, Ordering::SeqCst) {
            0 | 1 => 18,
            2 => {
                resume.lock().ok()?.recv_timeout(Duration::from_secs(15)).ok()?;
                18
            }
            _ => 8,
        };
        Some((directory, free))
    });
    app.wait_for_resume_space_probed(id, &hash, probe, TICK).await?;
    until("final read entered", || calls.load(Ordering::SeqCst) == 3).await?;
    assert!(app.engine.mutations.try_lock().is_err());
    if cancel_wait { app.engine.space_waits.cancel(id, &hash); }
    let deadline = if cancel_wait { Duration::from_secs(2) } else { IDENTIFY_TIMEOUT + Duration::from_secs(2) };
    tokio::time::timeout(deadline, app.engine.pause_confirmed(other.id(), &other.info_hash().as_string()))
        .await.context("the blocked volume held up an unrelated pause")??;
    let status = || app.engine.space_waits.resume_wait_status(id, &hash);
    if !cancel_wait {
        until("wait remains visible while the read drains", || status() == Some(ResumeSpace::Checking)).await?;
    }
    tokio::time::sleep(TICK * 3).await;
    assert!(other.is_paused() && held.is_paused() && held.needs_space_review());
    assert_eq!(calls.load(Ordering::SeqCst), 3, "overlapping reads on the blocked drive");
    assert!(app.engine.queue.admission_reads.busy(volume));
    release.send(())?;
    until("old probe released the drive", || !app.engine.queue.admission_reads.busy(volume)).await?;
    if cancel_wait {
        assert!(status().is_none());
    } else {
        until("fresh drive reading", || status() == Some(ResumeSpace::Short { free: 8, missing: 1 })).await?;
        app.engine.space_waits.cancel(id, &hash);
    }
    assert!(held.is_paused() && held.needs_space_review());
    app.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelling_a_stalled_final_read_releases_other_commands_immediately() -> Result<()> {
    stalled_admission(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_timed_out_final_read_yields_the_engine_and_cannot_admit_a_late_fit() -> Result<()> {
    stalled_admission(false).await
}

async fn desktop(dir: &Path) -> Result<Arc<Desktop>> {
    let downloads = dir.join("downloads");
    let state_dir = dir.join("session");
    let engine = Engine::with_options(downloads.clone(), state_dir.clone(), offline_options(), &Default::default()).await?;
    Ok(Arc::new(Desktop {
        engine, downloads, state_dir, network: crate::NetworkSettings::load(dir)?,
        runtime: tokio::runtime::Handle::current(), resources: dir.into(), restart: false.into(),
    }))
}

fn source(name: &str) -> Vec<u8> {
    let mut bytes = format!("d4:infod6:lengthi9e4:name{}:{name}12:piece lengthi16384e6:pieces20:", name.len()).into_bytes();
    bytes.extend([0; 20]);
    bytes.extend_from_slice(b"7:privatei1eee");
    bytes
}

async fn add(app: &Desktop, name: &str, held: bool) -> Result<Arc<ManagedTorrent>> {
    let bytes = source(name);
    let preview = crate::imports::preview(&bytes).map_err(anyhow::Error::msg)?;
    let approval = ImportApproval { demand: Arc::new(preview.layout.demand(&[0].into())), layout: Arc::new(preview.layout),
        allow_reuse: false, paused_for_space: held };
    let ImportAttempt::Added(result) = app.engine.import_reviewed(bytes, None, vec![], held, None,
        Default::default(), Some(approval)).await? else { bail!("unexpected import review") };
    app.engine.handle(result.id)
}

async fn until(label: &str, condition: impl Fn() -> bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(12), async {
        while !condition() { tokio::time::sleep(Duration::from_millis(10)).await; }
    }).await.with_context(|| label.to_owned())
}

// Only the available byte count is simulated. Directory IDs, filesystem extents,
// verification, the session, queue and its actual transitions use normal storage.
fn observed(free: &Arc<AtomicU64>) -> Arc<Probe> {
    let free = free.clone();
    Arc::new(move |path| available_at_root(path).and_then(|(directory, _)| {
        let current = free.load(Ordering::Acquire);
        (current != u64::MAX).then_some((directory, current))
    }))
}

async fn blocked_queue_handoff(limit: u16, cancel: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    let engine = &app.engine;
    // Returning to unlimited downloads retains the persisted policy.
    engine.set_queue_limit(1).await?;
    engine.set_queue_limit(limit).await?;
    let held = add(&app, "held.bin", true).await?;
    held.wait_until_initialized().await?;
    let target = crate::engine::TransferTarget::from_handle(&held);
    let (id, hash) = (held.id(), held.info_hash().as_string());
    let free = Arc::new(AtomicU64::new(8));
    let sample = || engine.space_waits.resume_wait_status(id, &hash);
    let short = Some(ResumeSpace::Short { free: 8, missing: 1 });
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    until("armed one byte short", || sample() == short).await?;
    let key = engine.space_wait_key(id, &hash).context("missing wait")?;

    // Deny only replacement of the queue, through the entire first attempt.
    // The real monitor, directory, piece map and session stay available.
    let path = app.state_dir.join("download-queue.json");
    let saved = fs::read(&path)?;
    #[cfg(windows)]
    let reader = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::File::options().read(true).share_mode(3).open(&path)?
    };
    #[cfg(not(windows))]
    {
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
    }
    free.store(9, Ordering::Release);
    until("queue rejected the automatic start", || engine.queue_retrying()).await?;
    free.store(8, Ordering::Release);
    until("monitor revisited the drive", || sample() == short || sample().is_none()).await?;
    assert_eq!(sample(), short, "the failed handoff retired the user's wait");
    assert_eq!(engine.space_wait_key(id, &hash), Some(key));
    assert!(held.is_paused() && held.needs_space_review());
    assert_eq!(engine.queue.policy().unwrap().transfer_state(&hash, false), "paused");
    if cancel {
        engine.cancel_space_wait(&target, key).await?;
        free.store(9, Ordering::Release);
    }

    // Repair the last accepted policy before the next admission. The original
    // nine-byte reading is stale, and a cancelled wait cannot start at all.
    let lock = engine.mutations.lock().await;
    #[cfg(windows)]
    {
        assert_eq!(fs::read(&path)?, saved);
        drop(reader);
    }
    #[cfg(not(windows))]
    fs::remove_dir(&path)?;
    engine.queue.reconcile(&engine.session).await?;
    assert_eq!(fs::read(&path)?, saved);
    assert!(!engine.queue_retrying() && held.is_paused() && held.needs_space_review());
    drop(lock);
    if cancel {
        assert!(sample().is_none() && engine.space_wait_key(id, &hash).is_none());
    } else {
        assert_eq!(engine.space_wait_key(id, &hash), Some(key));
        free.store(9, Ordering::Release);
        until("a fresh fit started the download", || sample().is_none() && held.live().is_some()).await?;
        let live = held.live().unwrap();
        let _lock = engine.mutations.lock().await;
        engine.queue.reconcile(&engine.session).await?;
        assert!(Arc::ptr_eq(&live, &held.live().unwrap()));
        assert!(!held.needs_space_review());
        let policy: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(policy["order"], serde_json::json!([hash]));
    }
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_blocked_queue_save_keeps_the_wait_and_rechecks_space_before_starting_once() -> Result<()> {
    blocked_queue_handoff(1, false).await?;
    blocked_queue_handoff(0, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelling_the_wait_after_a_blocked_save_prevents_a_late_start() -> Result<()> {
    blocked_queue_handoff(1, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_busy_drive_preserves_the_last_measurement_until_a_fresh_read() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    let held = add(&app, "held.bin", true).await?;
    held.wait_until_initialized().await?;
    let (id, hash) = (held.id(), held.info_hash().as_string());
    let volume = held.shared().storage_folder_id().context("missing directory")?.0;
    let free = Arc::new(AtomicU64::new(2));
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    let status = || app.engine.space_waits.resume_wait_status(id, &hash);
    let previous = Some(ResumeSpace::Short { free: 2, missing: 7 });
    until("initial shortfall", || status() == previous).await?;
    let token = tokio_util::sync::CancellationToken::new();
    let other = app.engine.queue.admission_reads.begin(volume, &token).unwrap();
    tokio::time::sleep(TICK * 3).await;
    free.store(8, Ordering::Release);
    tokio::time::sleep(TICK * 3).await;
    assert_eq!(status(), previous);
    assert!(held.is_paused());
    drop(other);
    until("new shortfall", || status() == Some(ResumeSpace::Short { free: 8, missing: 1 })).await?;
    app.engine.space_waits.cancel(id, &hash);
    app.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn unchanged_selection_starts_at_the_exact_threshold_after_reconnect_or_rearm() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    let handle = add(&app, "held.bin", true).await?;
    let (id, hash) = (handle.id(), handle.info_hash().as_string());
    handle.wait_until_initialized().await?;
    let original = handle.shared().storage_folder_id().context("missing original folder")?;
    let replacement = (original.0, original.1.wrapping_add(1));
    assert!(app.wait_for_resume_space_probed(id, &hash,
        Arc::new(move |_| Some((replacement, u64::MAX))), TICK).await.is_err());
    assert!(app.engine.space_waits.resume_wait_status(id, &hash).is_none());
    let free = Arc::new(AtomicU64::new(1));
    let source = Arc::downgrade(&handle);
    assert_eq!(app.engine.playback_storage_context(id, &hash, &source),
        Some(crate::engine::PlaybackStorageContext::PausedForSpace { waiting: false }));
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    let sample = || app.engine.space_waits.resume_wait_status(id, &hash);
    until("one byte free, eight missing", || sample() == Some(ResumeSpace::Short { free: 1, missing: 8 })).await?;
    assert!(app.engine.list().iter().all(|row| row.state == "paused"));
    assert!(!app.engine.idle_for_update(), "the user's space monitor would be lost on restart");
    assert_eq!(app.engine.playback_storage_context(id, &hash, &source),
        Some(crate::engine::PlaybackStorageContext::PausedForSpace { waiting: true }));
    assert!(app.engine.recover_playback_transfer(id, &hash, &source, crate::stream::TransferState::Paused).await.is_err());
    assert_eq!(sample(), Some(ResumeSpace::Short { free: 1, missing: 8 }));
    free.store(u64::MAX, Ordering::Release);
    until("disconnected directory keeps its wait", || sample() == Some(ResumeSpace::Unavailable)).await?;
    free.store(8, Ordering::Release);
    until("one byte short after reconnect", || sample() == Some(ResumeSpace::Short { free: 8, missing: 1 })).await?;
    assert!(handle.is_paused() && handle.needs_space_review());
    app.engine.set_group_paused(&[(id, hash.clone())], true).await?;
    free.store(9, Ordering::Release);
    tokio::time::sleep(TICK * 3).await;
    assert!(sample().is_none() && handle.is_paused() && handle.needs_space_review());
    assert!(app.engine.idle_for_update(), "cancelling the wait leaves the paused transfer idle");

    free.store(8, Ordering::Release);
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    until("rearmed at eight free", || sample() == Some(ResumeSpace::Short { free: 8, missing: 1 })).await?;
    // Hold admission after a Fit was observed. Losing that byte before the actual
    // transition must not clear the durable hold or start network traffic.
    let busy = app.engine.mutations.lock().await;
    free.store(9, Ordering::Release);
    until("fit is visible while another mutation owns admission", || sample() == Some(ResumeSpace::Fits { free: 9 })).await?;
    free.store(8, Ordering::Release);
    drop(busy);
    until("commit rechecks the byte that was lost", || sample() == Some(ResumeSpace::Short { free: 8, missing: 1 })).await?;
    assert!(handle.is_paused() && handle.needs_space_review());
    free.store(9, Ordering::Release);
    until("ninth byte starts the unchanged transfer", || sample().is_none() && handle.live().is_some()).await?;
    assert!(!handle.needs_space_review() && handle.only_files().is_none());
    app.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn group_pause_rechecks_the_monitor_before_pausing_any_sibling() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    let active = add(&app, "first.bin", false).await?;
    let held = add(&app, "second.bin", true).await?;
    active.wait_until_initialized().await?;
    held.wait_until_initialized().await?;
    let (id, hash) = (held.id(), held.info_hash().as_string());
    let targets = [&active, &held].map(crate::engine::TransferTarget::from_handle);
    let free = Arc::new(AtomicU64::new(8));
    let key = || app.engine.space_wait_key(id, &hash).expect("armed import");
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    let original = key();
    app.engine.space_waits.cancel(id, &hash);
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    let current = key();
    assert_ne!(current, original);

    // A press captured before rearming must leave both the live sibling and
    // the new monitor alone, even when the live row comes first in the batch.
    let stale = [(id, original)].into();
    assert!(app.engine.set_group_paused_checked(&targets, true, &stale).await.is_err());
    assert_eq!(key(), current);
    assert!(active.live().is_some() && held.is_paused());

    let fresh = [(id, current)].into();
    app.engine.set_group_paused_checked(&targets, true, &fresh).await?;
    free.store(18, Ordering::Release);
    tokio::time::sleep(TICK * 4).await;
    assert!(app.engine.space_wait_key(id, &hash).is_none());
    assert!(active.is_paused() && held.is_paused() && held.needs_space_review());
    app.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn unqueued_wait_counts_active_bytes_after_the_cooldown_and_releases_them_on_pause() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    assert!(app.engine.queue.policy().is_none());
    let first = add(&app, "first.bin", false).await?;
    let held = add(&app, "second.bin", true).await?;
    first.wait_until_initialized().await?;
    held.wait_until_initialized().await?;
    let (id, hash) = (held.id(), held.info_hash().as_string());
    let free = Arc::new(AtomicU64::new(12));
    app.wait_for_resume_space_probed(id, &hash, observed(&free), TICK).await?;
    let status = || app.engine.space_waits.resume_wait_status(id, &hash);
    let shared = Some(ResumeSpace::Shared { active: 9, free: 12, missing: 6 });
    until("space already needed on this drive", || status() == shared).await?;
    tokio::time::sleep(TICK * 4).await;
    assert_eq!(status(), shared);
    assert!(held.is_paused() && first.live().is_some());
    let folder = held.output_folder();
    let preview = app.engine.preview_selection_space_at(id, &hash, folder, &[], &[], &|| false, |path|
        available_at_root(path).map(|(directory, _)| (directory, 12)))?;
    assert_eq!(Some(preview), shared);
    free.store(17, Ordering::Release);
    until("one more byte required across both transfers", || status() ==
        Some(ResumeSpace::Shared { active: 9, free: 17, missing: 1 })).await?;
    app.engine.pause_confirmed(first.id(), &first.info_hash().as_string()).await?;
    until("the paused sibling no longer needs capacity", || status().is_none() && held.live().is_some()).await?;
    assert!(first.is_paused() && !held.needs_space_review());
    app.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn possible_sparse_reuse_does_not_start_an_automatic_download() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    if !crate::engine::import_space::sparse_files(&app.downloads) { app.engine.stop().await; return Ok(()); }
    let hash = crate::imports::preview(&source("held.bin")).map_err(anyhow::Error::msg)?.hash;
    let folder = app.downloads.join(&hash);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("held.bin"), b"untrusted")?;
    let handle = add(&app, "held.bin", true).await?;
    let free = Arc::new(AtomicU64::new(1));
    app.wait_for_resume_space_probed(handle.id(), &hash, observed(&free), TICK).await?;
    let sample = || app.engine.space_waits.resume_wait_status(handle.id(), &hash);
    until("uncertain reuse stays a manual decision", || sample() == Some(ResumeSpace::MayReuse { free: 1 })).await?;
    tokio::time::sleep(TICK * 3).await;
    assert!(handle.is_paused() && handle.needs_space_review());
    assert_eq!(fs::read(folder.join("held.bin"))?, b"untrusted");
    free.store(9, Ordering::Release);
    until("unreserved bytes now fit without relying on reuse", || sample().is_none() && handle.live().is_some()).await?;
    app.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn queued_approval_cannot_start_in_a_replacement_directory_after_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let app = desktop(root.path()).await?;
    app.engine.set_queue_limit(1).await?;
    let first = add(&app, "first.bin", false).await?;
    first.wait_until_initialized().await?;
    let second = add(&app, "held.bin", true).await?;
    let (first_id, first_hash) = (first.id(), first.info_hash().as_string());
    let (id, hash) = (second.id(), second.info_hash().as_string());
    let folder = second.output_folder().to_owned();
    app.wait_for_resume_space_probed(id, &hash, observed(&Arc::new(AtomicU64::new(9))), TICK).await?;
    until("accepted and queued behind the running transfer", || app.engine.is_queued(&hash) && app.engine.space_waits.resume_snapshot().is_empty()).await?;
    assert!(second.is_paused() && second.needs_space_review());
    assert_eq!(app.engine.playback_storage_context(id, &hash, &Arc::downgrade(&second)), None);
    app.engine.stop().await;
    drop((app, first, second));
    fs::rename(&folder, root.path().join("original"))?;
    fs::create_dir(&folder)?;
    fs::write(folder.join("held.bin"), b"untouched")?;
    let app = desktop(root.path()).await?;
    let second = app.engine.checked_handle(id, &hash)?;
    second.wait_until_initialized().await?;
    app.engine.pause_confirmed(first_id, &first_hash).await?;
    assert!(second.is_paused() && second.needs_space_review() && !app.engine.is_queued(&hash));
    assert_eq!(fs::read(folder.join("held.bin"))?, b"untouched");
    app.engine.stop().await;
    Ok(())
}
