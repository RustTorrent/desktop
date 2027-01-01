use super::{tests::offline_options, *};
use tokio::time::{sleep, timeout};

async fn start(root: &Path) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("session"),
        offline_options(),
        &Default::default(),
    )
    .await
}

async fn metainfo(root: &Path, name: &str) -> Result<Vec<u8>> {
    let path = root.join(name);
    fs::write(&path, name.repeat(32 * 1024))?;
    let result = librqbit::create_torrent(
        &path,
        Default::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    Ok(result.as_bytes()?.to_vec())
}

pub(super) fn make_folder_unavailable(path: &Path) -> Result<impl FnOnce() -> Result<()>> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY};
        // Windows keeps file handles open in the torrent directory. Deny directory
        // reads for the duration of the test without trying to rename its open files.
        let guard = fs::OpenOptions::new().access_mode(FILE_LIST_DIRECTORY.0).share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(path)?;
        Ok(move || { drop(guard); Ok(()) })
    }
    #[cfg(not(windows))]
    {
        let original = path.to_owned();
        let unavailable = path.with_extension("offline");
        fs::rename(&original, &unavailable)?;
        Ok(move || Ok(fs::rename(unavailable, original)?))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn space_pause_survives_restart_and_a_blocked_member_does_not_stop_the_group() -> Result<()> {
    for limit in [0, 1] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let engine = start(root).await?;
        engine.set_queue_limit(limit).await?;
        let bytes = metainfo(root, "review.bin").await?;
        let preview = crate::imports::preview(&bytes).unwrap();
        let review = import_space::ImportApproval {
            demand: Arc::new(preview.layout.demand(&[0].into())),
            layout: Arc::new(preview.layout),
            allow_reuse: false,
            paused_for_space: true,
        };
        let ImportAttempt::Added(added) = engine.import_reviewed(
            bytes, None, vec![], true, None, BTreeMap::new(), Some(review),
        ).await? else {
            bail!("paused import did not enter the library");
        };
        let marked = (added.id, preview.hash);
        let manual = add_group_member(&engine, root, "manual.bin", true).await?;
        engine.handle(marked.0)?.wait_until_initialized().await?;
        engine.stop().await;
        drop(engine);

        let engine = start(root).await?;
        let handle = engine.checked_handle(marked.0, &marked.1)?;
        handle.wait_until_initialized().await?;
        engine.handle(manual.0)?.wait_until_initialized().await?;
        let marked_row = || engine.list().into_iter().find(|row| row.info_hash == marked.1).unwrap();
        assert!(marked_row().needs_space_review);
        assert!(!engine.handle(manual.0)?.needs_space_review());

        let folder = handle.output_folder().to_owned();
        let reconnect = make_folder_unavailable(&folder)?;
        assert!(engine.resume_confirmed(marked.0, &marked.1).await.is_err());
        assert!(engine.set_group_paused(&[marked.clone(), manual.clone()], false).await.is_err());
        wait_for(&engine, manual.0, "downloading").await?;
        assert_eq!(marked_row().state, "paused");
        assert!(marked_row().needs_space_review);
        reconnect()?;
        assert_eq!(fs::metadata(folder.join("review.bin"))?.len(), 0);
        engine.pause_confirmed(manual.0, &manual.1).await?;
        engine.resume_confirmed(marked.0, &marked.1).await?;
        wait_for(&engine, marked.0, "downloading").await?;
        assert!(!handle.needs_space_review());
        engine.pause_confirmed(marked.0, &marked.1).await?;
        engine.stop().await;
        drop(handle);
        drop(engine);

        let engine = start(root).await?;
        let handle = engine.checked_handle(marked.0, &marked.1)?;
        handle.wait_until_initialized().await?;
        assert!(handle.is_paused() && !handle.needs_space_review());
        engine.stop().await;
    }
    Ok(())
}

async fn wait_for(engine: &Engine, id: usize, state: &str) -> Result<()> {
    timeout(Duration::from_secs(8), async {
        while !engine.list().iter().any(|r| r.id == id && r.state == state) {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .with_context(|| format!("torrent {id} did not reach {state}"))
}

async fn add_group_member(
    engine: &Engine,
    root: &Path,
    name: &str,
    paused: bool,
) -> Result<(usize, String)> {
    let bytes = metainfo(root, name).await?;
    let id = engine
        .add_prepared(bytes, None, vec![], paused, None)
        .await?;
    Ok((id, engine.handle(id)?.info_hash().as_string()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn queued_player_names_the_slot_that_promotion_will_actually_take() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(2).await?;
    let first = add_group_member(&engine, root, "first.bin", false).await?;
    let second = add_group_member(&engine, root, "second.bin", false).await?;
    let movie = add_group_member(&engine, root, "movie.avi", false).await?;
    let paused = add_group_member(&engine, root, "paused.bin", true).await?;
    engine.handle(movie.0)?.wait_until_initialized().await?;
    wait_for(&engine, movie.0, "queued").await?;
    assert_eq!(engine.playback_queue_context(movie.0, &movie.1), Some(PlaybackQueueContext {
        position: 3, total: 3, displaced_name: Some("second.bin".into()),
    }));
    assert!(engine.playback_queue_context(first.0, &movie.1).is_none());
    assert!(engine.playback_queue_context(paused.0, &paused.1).is_none());
    assert!(engine.playback_queue_context(second.0, &second.1).is_none());
    let initial = engine.queue.policy().unwrap();
    let (_, old) = engine.playback_queue_preview(movie.0, &movie.1).unwrap();
    let old = old.unwrap();
    let original_button = engine.queue_promotion(movie.0, &movie.1).unwrap();
    assert_eq!(original_button.displaced, old);
    assert!(old.same_instance(&engine.transfer_target(second.0, &second.1)));

    // The active transfers keep their slots when a waiting row moves ahead of them.
    engine.move_queue_selection(&[engine.transfer_target(first.0, &first.1)], QueueMove::Last).await?;
    engine.move_queue_selection(&[engine.transfer_target(movie.0, &movie.1)], QueueMove::First).await?;
    assert_eq!(engine.playback_queue_context(movie.0, &movie.1), Some(PlaybackQueueContext {
        position: 1, total: 3, displaced_name: Some("first.bin".into()),
    }));
    let (_, current) = engine.playback_queue_preview(movie.0, &movie.1).unwrap();
    let current = current.unwrap();
    assert!(current.same_instance(&engine.transfer_target(first.0, &first.1)));
    let source = Arc::downgrade(&engine.handle(movie.0)?);
    let path = root.join("session/download-queue.json");
    let saved = fs::read(&path)?;
    assert!(engine.promote_queued(&original_button).await.is_err());
    assert!(engine.promote_playback_transfer(movie.0, &movie.1, &source, &old).await.is_err());
    assert!(engine.recover_playback_transfer(movie.0, &movie.1, &source, crate::stream::TransferState::Queued).await.is_err());
    assert_eq!(fs::read(&path)?, saved);
    {
        let _lock = engine.mutations.lock().await;
        // The previous policy can have reached disk before its slot view is
        // refreshed. The preview matches until the promotion reconciles it.
        let reordered = engine.queue.policy().unwrap();
        engine.queue.save(initial.clone())?;
        let film = engine.handle(movie.0)?;
        assert!(engine.prioritize_handle(&film, &movie.1, &current).await.is_err());
        assert!(engine.queue.policy().as_ref() == Some(&initial));
        let (_, after) = engine.playback_queue_preview(movie.0, &movie.1).unwrap();
        assert!(after.unwrap().same_instance(&old));
        assert!(film.is_paused() && !engine.handle(first.0)?.is_paused() && !engine.handle(second.0)?.is_paused());
        engine.queue.save(reordered)?;
        engine.queue.reconcile(&engine.session).await?;
        assert_eq!(fs::read(&path)?, saved);
        let active = engine.handle(second.0)?;
        engine.session.set_paused_in_batch(&active, true)?;
        // Even a change in a different active slot can affect who is displaced.
        assert_eq!(engine.playback_queue_context(movie.0, &movie.1).unwrap().displaced_name, None);
        engine.session.set_paused_in_batch(&active, false)?;
    }
    assert_eq!(engine.playback_storage_context(movie.0, &movie.1, &source), None);
    assert!(engine.recover_playback_transfer(movie.0, &movie.1, &source, crate::stream::TransferState::Paused).await.is_err());
    engine.promote_playback_transfer(movie.0, &movie.1, &source, &current).await?;
    wait_for(&engine, movie.0, "downloading").await?;
    wait_for(&engine, first.0, "queued").await?;
    assert!(engine.playback_queue_context(movie.0, &movie.1).is_none());
    assert_eq!(engine.playback_queue_context(first.0, &first.1), Some(PlaybackQueueContext {
        position: 3, total: 3, displaced_name: Some("second.bin".into()),
    }));
    engine.set_queue_limit(0).await?;
    assert!(engine.playback_queue_context(first.0, &first.1).is_none());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn promotion_and_group_pause_reject_a_reimport_with_the_same_slot_and_hash() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    // The persisted session assigns max(id) + 1. Insert the movie paused
    // first so replacing the slot owner reuses its ID and preserves the movie handle.
    let (movie, film_hash) = add_group_member(&engine, root, "movie.avi", true).await?;
    engine.handle(movie)?.wait_until_initialized().await?;
    let bytes = metainfo(root, "study.bin").await?;
    let slot = engine.add_bytes(bytes.clone()).await?;
    let hash = engine.handle(slot)?.info_hash().as_string();
    wait_for(&engine, slot, "downloading").await?;
    engine.resume_confirmed(movie, &film_hash).await?;
    wait_for(&engine, movie, "queued").await?;
    let source = Arc::downgrade(&engine.handle(movie)?);
    let (preview, displaced) = engine.playback_queue_preview(movie, &film_hash).unwrap();
    let displaced = displaced.unwrap();
    let original = engine.queue_promotion(movie, &film_hash).unwrap();

    engine.remove_confirmed(slot, false, Some(hash.clone())).await?;
    wait_for(&engine, movie, "downloading").await?;
    assert_eq!(engine.add_bytes(bytes).await?, slot);
    engine.handle(slot)?.wait_until_initialized().await?;
    wait_for(&engine, slot, "queued").await?;
    engine.promote_queued(&engine.queue_promotion(slot, &hash).unwrap()).await?;
    wait_for(&engine, movie, "queued").await?;
    let (same_description, replacement) = engine.playback_queue_preview(movie, &film_hash).unwrap();
    let replacement = replacement.unwrap();
    assert_eq!(same_description, preview);
    assert_eq!((replacement.id, &replacement.hash), (displaced.id, &displaced.hash));
    assert!(!replacement.same_instance(&displaced));
    let path = root.join("session/download-queue.json");
    let saved = fs::read(&path)?;
    let batch = [engine.transfer_target(movie, &film_hash), displaced.clone()];
    assert!(engine.promote_queued(&original).await.is_err());
    assert!(engine.set_group_paused_checked(&batch, true, &Default::default()).await.is_err());
    assert_eq!(fs::read(&path)?, saved);
    assert!(engine.is_queued(&film_hash) && !engine.handle(slot)?.is_paused());
    assert!(engine.promote_playback_transfer(movie, &film_hash, &source, &displaced).await.is_err());
    assert_eq!(fs::read(&path)?, saved);
    assert!(engine.handle(movie)?.is_paused() && !engine.handle(slot)?.is_paused());
    engine.promote_playback_transfer(movie, &film_hash, &source, &replacement).await?;
    wait_for(&engine, movie, "downloading").await?;
    wait_for(&engine, slot, "queued").await?;
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn group_removal_keeps_files_and_reconciles_the_surviving_queue_after_a_stale_id() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let first = add_group_member(&engine, root, "first.bin", false).await?;
    let second = add_group_member(&engine, root, "second.bin", false).await?;
    let next = add_group_member(&engine, root, "next.bin", false).await?;
    let old = add_group_member(&engine, root, "old.bin", true).await?;
    let old_target = engine.transfer_target(old.0, &old.1);
    engine.remove_confirmed(old.0, false, Some(old.1.clone())).await?;
    let replacement = add_group_member(&engine, root, "replacement.bin", true).await?;
    assert_eq!(old.0, replacement.0);
    assert!(engine.removal_preview_confirmed(&old_target).await.is_err());
    wait_for(&engine, first.0, "downloading").await?;
    wait_for(&engine, second.0, "queued").await?;
    let path = engine.handle(first.0)?.output_folder().join("first.bin");
    fs::write(&path, b"keep partially downloaded data")?;
    let first_target = engine.transfer_target(first.0, &first.1);
    let targets = [old_target, first_target.clone(), engine.transfer_target(second.0, &second.1), first_target];
    let outcome = engine.remove_group_confirmed(&targets, None).await;
    assert_eq!(outcome.removed, vec![first, second]);
    assert_eq!(outcome.errors.len(), 1);
    assert!(outcome.errors[0].contains("La descarga seleccionada ha cambiado"));
    assert_eq!(fs::read(path)?, b"keep partially downloaded data");
    wait_for(&engine, next.0, "downloading").await?;
    wait_for(&engine, replacement.0, "paused").await?;
    engine.stop().await;
    drop(engine);
    let engine = start(root).await?;
    assert_eq!(engine.list().len(), 2);
    wait_for(&engine, next.0, "downloading").await?;
    wait_for(&engine, replacement.0, "paused").await?;
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_confirmation_cannot_remove_a_reimport_with_the_same_slot_hash_folder_and_sizes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let engine = start(temp.path()).await?;
    let bytes = metainfo(temp.path(), "episode.mkv").await?;
    let id = engine.add_prepared(bytes.clone(), None, vec![], true, None).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    let hash = engine.handle(id)?.info_hash().as_string();
    let path = engine.handle(id)?.output_folder().join("episode.mkv");
    fs::write(&path, b"first")?;
    let original = engine.transfer_target(id, &hash);
    let preview = engine.removal_preview_confirmed(&original).await?;
    assert_eq!(preview.file_count, Some(1));
    assert_eq!(preview.file_bytes, Some(5));
    let removed = engine.remove_group_confirmed(std::slice::from_ref(&original), None).await;
    assert_eq!(removed.removed, [(id, hash.clone())]);
    assert!(removed.errors.is_empty());

    let next = engine.add_prepared(bytes, None, vec![], true, None).await?;
    assert_eq!(id, next);
    engine.handle(next)?.wait_until_initialized().await?;
    assert_eq!(engine.handle(next)?.output_folder(), path.parent().unwrap());
    fs::write(&path, b"later")?;
    let current = engine.transfer_target(next, &hash);
    assert!(!original.same_instance(&current));
    assert!(engine.removal_preview_confirmed(&original).await.is_err());
    for inventory in [None, Some(std::slice::from_ref(&preview))] {
        let outcome = engine.remove_group_confirmed(std::slice::from_ref(&original), inventory).await;
        assert!(outcome.removed.is_empty());
        assert_eq!(outcome.errors.len(), 1);
        assert!(outcome.errors[0].contains("La descarga seleccionada ha cambiado"));
        assert!(current.resolve(&engine)?.is_paused());
        assert_eq!(fs::read(&path)?, b"later");
    }
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_move_review_and_cancel_are_bound_to_the_original_instance_and_request() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let engine = start(temp.path()).await?;
    let bytes = metainfo(temp.path(), "episode.mkv").await?;
    let id = engine.add_prepared(bytes.clone(), None, vec![], true, None).await?;
    let original = TransferTarget::from_handle(&engine.handle(id)?);
    original.resolve(&engine)?.wait_until_initialized().await?;
    let source = original.resolve(&engine)?.output_folder().join("episode.mkv");
    fs::write(&source, b"movie")?;
    let destination = temp.path().join("Archive");
    fs::create_dir(&destination)?;
    let old_review = engine.preview_move(&original, destination.clone()).await?;
    let removed = engine.remove_group_confirmed(std::slice::from_ref(&original), None).await;
    assert_eq!(removed.removed, [(id, original.hash.clone())]);
    let reused = engine.add_prepared(bytes, None, vec![], true, None).await?;
    assert_eq!(id, reused);
    let current = TransferTarget::from_handle(&engine.handle(reused)?);
    current.resolve(&engine)?.wait_until_initialized().await?;
    fs::write(&source, b"movie")?;
    assert!(!current.same_instance(&original));
    assert!(engine.preview_move(&original, destination.clone()).await.is_err());
    assert!(engine.confirm_move(&original, old_review, false).await.is_err());
    assert!(engine.folder_status(id)?.pending_path.is_none());

    let review = engine.preview_move(&current, destination.clone()).await?;
    engine.confirm_move(&current, review.clone(), false).await?;
    let first = engine.folder_status(id)?.pending_token.unwrap();
    assert!(engine.cancel_move(&original, first).await.is_err());
    assert_eq!(engine.folder_status(id)?.pending_token, Some(first));
    engine.cancel_move(&current, first).await?;
    // An identical destination and unchanged inventory can belong to a new request.
    engine.confirm_move(&current, review, false).await?;
    let second = engine.folder_status(id)?.pending_token.unwrap();
    assert_ne!(first, second);
    assert!(engine.cancel_move(&current, first).await.is_err());
    let status = engine.folder_status(id)?;
    assert_eq!(status.pending_token, Some(second));
    assert_eq!(status.pending_path, Some(dunce::canonicalize(destination)?.join(&current.hash)));
    engine.cancel_move(&current, second).await?;
    assert!(engine.folder_status(id)?.pending_path.is_none());
    assert_eq!(fs::read(source)?, b"movie");
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn group_removal_deletes_only_confirmed_inventories_and_reports_partial_results() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    let changed = add_group_member(&engine, root, "changed.bin", false).await?;
    let valid = add_group_member(&engine, root, "valid.bin", false).await?;
    for target in [&changed, &valid] {
        wait_for(&engine, target.0, "downloading").await?;
    }
    engine.set_group_paused(&[changed.clone(), valid.clone()], true).await?;
    let changed_folder = engine.handle(changed.0)?.output_folder().to_owned();
    let valid_folder = engine.handle(valid.0)?.output_folder().to_owned();
    fs::write(changed_folder.join("changed.bin"), b"first")?;
    fs::write(valid_folder.join("valid.bin"), b"second")?;
    fs::write(valid_folder.join("personal.txt"), b"untouched")?;
    let changed_target = engine.transfer_target(changed.0, &changed.1);
    let valid_target = engine.transfer_target(valid.0, &valid.1);
    let changed_preview = engine.removal_preview_confirmed(&changed_target).await?;
    let valid_preview = engine.removal_preview_confirmed(&valid_target).await?;
    assert!(changed_preview.unavailable.is_none() && valid_preview.unavailable.is_none());
    fs::write(changed_folder.join("changed.bin"), b"length changed after preview")?;
    let outcome = engine.remove_group_confirmed(
        &[changed_target.clone(), valid_target.clone(), valid_target],
        Some(&[valid_preview, changed_preview]),
    ).await;
    assert_eq!(outcome.removed, vec![valid]);
    assert_eq!(outcome.errors.len(), 1);
    assert!(outcome.errors[0].contains(PREVIEW_CHANGED));
    assert!(engine.checked_handle(changed.0, &changed.1)?.is_paused());
    assert_eq!(fs::read(changed_folder.join("changed.bin"))?, b"length changed after preview");
    assert!(!valid_folder.join("valid.bin").exists());
    assert_eq!(fs::read(valid_folder.join("personal.txt"))?, b"untouched");
    let outcome = engine.remove_group_confirmed(std::slice::from_ref(&changed_target), Some(&[])).await;
    assert!(outcome.removed.is_empty() && outcome.errors[0].contains(PREVIEW_CHANGED));
    let mut preview = engine.removal_preview_confirmed(&changed_target).await?;
    preview.folder = valid_folder;
    let outcome = engine.remove_group_confirmed(&[changed_target], Some(&[preview])).await;
    assert!(outcome.removed.is_empty() && outcome.errors[0].contains(PREVIEW_CHANGED));
    assert_eq!(fs::read(changed_folder.join("changed.bin"))?, b"length changed after preview");
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn committed_removal_keeps_its_journal_if_the_drive_disappears_during_cleanup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    let target = add_group_member(&engine, root, "pending.bin", false).await?;
    wait_for(&engine, target.0, "downloading").await?;
    let handle = engine.checked_handle(target.0, &target.1)?;
    let folder = handle.output_folder().to_owned();
    fs::write(folder.join("personal.txt"), b"keep")?;
    let preview = engine.removal_preview_confirmed(&engine.transfer_target(target.0, &target.1)).await?;
    let plan = {
        let _lock = engine.mutations.lock().await;
        engine.detach_transfer(&handle, true, Some(&preview)).await?
    };
    drop(handle);
    assert!(engine.checked_handle(target.0, &target.1).is_err());
    let downloads = root.join("downloads");
    let offline = root.join("temporarily-unavailable");
    fs::rename(&downloads, &offline)?;
    assert!(engine.finish_removed_files(&target.1, plan).await.is_err());
    let journal = root.join("session/removals").join(format!("{}.json", target.1));
    assert!(journal.is_file());
    fs::rename(offline, downloads)?;
    engine.stop().await;
    drop(engine);
    let engine = start(root).await?;
    assert!(engine.checked_handle(target.0, &target.1).is_err());
    assert!(!journal.exists());
    assert!(!folder.join("pending.bin").exists());
    assert_eq!(fs::read(folder.join("personal.txt"))?, b"keep");
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn group_pause_assigns_slots_once_and_restores_the_final_queue_order() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let first = add_group_member(&engine, root, "first.bin", false).await?;
    let second = add_group_member(&engine, root, "second.bin", false).await?;
    let third = add_group_member(&engine, root, "third.bin", false).await?;
    let manual = add_group_member(&engine, root, "manual.bin", true).await?;
    wait_for(&engine, first.0, "downloading").await?;
    wait_for(&engine, second.0, "queued").await?;

    // A per-item rebalance would try to start second while pausing first,
    // and fail on this journal. Both are absent from the single final plan.
    let journals = root.join("session/removals");
    fs::create_dir_all(&journals)?;
    let obstacle = journals.join(format!("{}.json", second.1));
    fs::write(&obstacle, b"unreadable journal")?;
    engine
        .set_group_paused(
            &[first.clone(), second.clone(), manual.clone(), first.clone()],
            true,
        )
        .await?;
    wait_for(&engine, third.0, "downloading").await?;
    for member in [&first, &second, &manual] {
        wait_for(&engine, member.0, "paused").await?;
    }
    fs::remove_file(obstacle)?;

    // Already-running members keep their slots and duplicate resumes keep
    // the first occurrence's position relative to the other new intents.
    let resume = [second.clone(), third.clone(), first.clone(), second.clone()];
    engine.set_group_paused(&resume, false).await?;
    let policy = root.join("session/download-queue.json");
    let before = fs::read(&policy)?;
    engine
        .set_group_paused(&[first.clone(), second.clone()], false)
        .await?;
    assert_eq!(fs::read(&policy)?, before);
    let saved: serde_json::Value = serde_json::from_slice(&before)?;
    assert_eq!(
        saved["order"],
        serde_json::json!([third.1, second.1, first.1])
    );
    assert_eq!(saved["active"], serde_json::json!([third.1]));
    engine.stop().await;
    drop(engine);
    let engine = start(root).await?;
    wait_for(&engine, third.0, "downloading").await?;
    wait_for(&engine, second.0, "queued").await?;
    wait_for(&engine, first.0, "queued").await?;
    wait_for(&engine, manual.0, "paused").await?;
    engine
        .set_group_paused(std::slice::from_ref(&third), true)
        .await?;
    wait_for(&engine, second.0, "downloading").await?;
    wait_for(&engine, first.0, "queued").await?;
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn group_pause_rolls_back_a_failed_write_and_rejects_a_recycled_id() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    let first = add_group_member(&engine, root, "first.bin", false).await?;
    let second = add_group_member(&engine, root, "second.bin", false).await?;
    let old = add_group_member(&engine, root, "old.bin", true).await?;
    engine
        .remove_confirmed(old.0, false, Some(old.1.clone()))
        .await?;
    let replacement = add_group_member(&engine, root, "replacement.bin", false).await?;
    assert_eq!(old.0, replacement.0);
    for member in [&first, &second, &replacement] {
        wait_for(&engine, member.0, "downloading").await?;
    }
    let session = root.join("session/session.json");
    let saved = fs::read(&session)?;
    let obstacle = root.join("session/session.json.tmp");
    fs::create_dir(&obstacle)?;
    let error = engine
        .set_group_paused(&[first.clone(), second.clone()], true)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("No se pudo guardar el estado de pausa"));
    assert_eq!(fs::read(&session)?, saved);
    for member in [&first, &second, &replacement] {
        wait_for(&engine, member.0, "downloading").await?;
    }
    fs::remove_dir(&obstacle)?;
    let error = engine
        .set_group_paused(&[old.clone(), first.clone(), second.clone()], true)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("La descarga seleccionada ha cambiado"));
    wait_for(&engine, replacement.0, "downloading").await?;
    wait_for(&engine, first.0, "paused").await?;
    wait_for(&engine, second.0, "paused").await?;
    // A stale pair must not consume a later valid pair with the same ID.
    assert!(
        engine
            .set_group_paused(&[old, replacement.clone()], true)
            .await
            .is_err()
    );
    engine
        .set_group_paused(&[first.clone(), second.clone(), first.clone()], false)
        .await?;
    engine.stop().await;
    drop(engine);
    let engine = start(root).await?;
    wait_for(&engine, replacement.0, "paused").await?;
    wait_for(&engine, first.0, "downloading").await?;
    wait_for(&engine, second.0, "downloading").await?;
    assert!(!root.join("session/download-queue.json").exists());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn queue_selection_moves_one_place_per_block_and_persists_without_displacing_the_active_download() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let mut targets = Vec::new();
    for name in ["a", "b", "c", "d", "e", "f"] {
        let (id, hash) = add_group_member(&engine, root, name, false).await?;
        engine.handle(id)?.wait_until_initialized().await?;
        targets.push(engine.transfer_target(id, &hash));
    }
    wait_for(&engine, targets[0].id, "downloading").await?;
    let selection = [4, 2, 1, 1].map(|i| targets[i].clone());
    let assert_order = |engine: &Engine, expected: [usize; 6]| {
        let rows = engine.list();
        for (index, member) in expected.into_iter().enumerate() {
            let row = rows.iter().find(|r| r.info_hash == targets[member].hash).unwrap();
            assert_eq!(row.queue_position, Some(index + 1), "{}", row.name);
            assert_eq!(row.transfer_state(), if member == 0 { "downloading" } else { "queued" });
        }
    };
    for (command, expected) in [
        (QueueMove::Up, [1, 2, 0, 4, 3, 5]),
        (QueueMove::Down, [0, 1, 2, 3, 4, 5]),
        (QueueMove::First, [1, 2, 4, 0, 3, 5]),
        (QueueMove::Up, [1, 2, 4, 0, 3, 5]),
        (QueueMove::Last, [0, 3, 5, 1, 2, 4]),
        (QueueMove::Down, [0, 3, 5, 1, 2, 4]),
        (QueueMove::First, [1, 2, 4, 0, 3, 5]),
    ] {
        engine.move_queue_selection(&selection, command).await?;
        assert_order(&engine, expected);
    }
    let path = root.join("session/download-queue.json");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["active"], serde_json::json!([targets[0].hash]));
    // Refuse one final policy write; neither the live order nor the next start may change.
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(engine.move_queue_selection(&selection, QueueMove::Last).await.is_err());
    assert_order(&engine, [1, 2, 4, 0, 3, 5]);
    fs::remove_dir(&path)?;
    {
        let _lock = engine.mutations.lock().await;
        engine.queue.reconcile(&engine.session).await?;
    }
    let restored: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(restored, saved);
    engine.stop().await;
    drop(engine);

    let engine = start(root).await?;
    wait_for(&engine, targets[0].id, "downloading").await?;
    wait_for(&engine, targets[1].id, "queued").await?;
    assert_order(&engine, [1, 2, 4, 0, 3, 5]);
    engine.pause_confirmed(targets[0].id, &targets[0].hash).await?;
    wait_for(&engine, targets[1].id, "downloading").await?;
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn download_now_never_promotes_a_reimported_waiting_transfer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let (active, _) = add_group_member(&engine, root, "active", false).await?;
    wait_for(&engine, active, "downloading").await?;
    let bytes = metainfo(root, "queued.avi").await?;
    let waiting = engine.add_bytes(bytes.clone()).await?;
    let hash = engine.handle(waiting)?.info_hash().as_string();
    wait_for(&engine, waiting, "queued").await?;
    let old = engine.queue_promotion(waiting, &hash).unwrap();

    engine.remove_confirmed(waiting, false, Some(hash.clone())).await?;
    assert_eq!(engine.add_bytes(bytes).await?, waiting);
    wait_for(&engine, waiting, "queued").await?;
    let current = engine.queue_promotion(waiting, &hash).unwrap();
    assert_ne!(old.incoming, current.incoming);
    assert_eq!(old.displaced, current.displaced);
    let queue = root.join("session/download-queue.json");
    let before = fs::read(&queue)?;
    assert!(engine.promote_queued(&old).await.is_err());
    assert_eq!(fs::read(&queue)?, before);
    wait_for(&engine, active, "downloading").await?;
    wait_for(&engine, waiting, "queued").await?;

    engine.promote_queued(&current).await?;
    wait_for(&engine, waiting, "downloading").await?;
    wait_for(&engine, active, "queued").await?;
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn queue_selection_rejects_a_paused_or_reimported_member_without_moving_the_others() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let (first, first_hash) = add_group_member(&engine, root, "first", false).await?;
    let (second, second_hash) = add_group_member(&engine, root, "second", false).await?;
    let metainfo = metainfo(root, "last").await?;
    let last = engine.add_bytes(metainfo.clone()).await?;
    let last_hash = engine.handle(last)?.info_hash().as_string();
    let second = engine.transfer_target(second, &second_hash);
    let original = engine.transfer_target(last, &last_hash);
    engine.pause_confirmed(last, &last_hash).await?;
    let path = root.join("session/download-queue.json");
    let before = fs::read(&path)?;
    let error = engine.move_queue_selection(&[second.clone(), original.clone()], QueueMove::First).await.unwrap_err();
    assert!(error.to_string().contains("ya no está en la cola"));
    assert_eq!(fs::read(&path)?, before);
    engine.remove_confirmed(last, false, Some(last_hash.clone())).await?;
    let replacement = engine.add_bytes(metainfo).await?;
    assert_eq!(replacement, last);
    let current = engine.transfer_target(last, &last_hash);
    assert!(!current.same_instance(&original));
    let before = fs::read(&path)?;
    let error = engine.move_queue_selection(&[second, current, original], QueueMove::First).await.unwrap_err();
    assert!(error.to_string().contains("La descarga seleccionada ha cambiado"));
    assert_eq!(fs::read(&path)?, before);
    assert_eq!(engine.list().iter().find(|r| r.info_hash == first_hash).unwrap().queue_position, Some(1));
    wait_for(&engine, first, "downloading").await?;
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn queue_reorder_preserves_slots_after_restart_and_only_explicit_priority_displaces_a_download()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let engine = start(root).await?;
    let a = engine.add_bytes(metainfo(root, "first.bin").await?).await?;
    let b = engine
        .add_bytes(metainfo(root, "second.bin").await?)
        .await?;
    let c = engine
        .add_prepared(
            metainfo(root, "manual.bin").await?,
            None,
            vec![],
            true,
            None,
        )
        .await?;
    let (a_hash, b_hash, c_hash) = (
        engine.handle(a)?.info_hash().as_string(),
        engine.handle(b)?.info_hash().as_string(),
        engine.handle(c)?.info_hash().as_string(),
    );
    assert!(engine.list().iter().all(|r| r.queue_position.is_none()));
    let queue_path = root.join("session/download-queue.json");
    fs::create_dir(&queue_path)?;
    assert!(engine.set_queue_limit(1).await.is_err());
    assert_eq!(engine.queue_limit(), 0);
    assert!(!engine.handle(a)?.is_paused() && !engine.handle(b)?.is_paused());
    fs::remove_dir(&queue_path)?;
    engine.set_queue_limit(1).await?;
    wait_for(&engine, a, "downloading").await?;
    wait_for(&engine, b, "queued").await?;
    let failed = metainfo(root, "cannot-create.bin").await?;
    let failed_hash = librqbit::torrent_from_bytes(&failed)?.info_hash.as_string();
    fs::write(
        engine.default_folder().join(&failed_hash),
        b"cannot create a directory here",
    )?;
    let before = fs::read(&queue_path)?;
    assert!(engine.add_bytes(failed).await.is_err());
    assert!(!engine.contains_hash(&failed_hash));
    assert_eq!(fs::read(&queue_path)?, before);
    engine.move_queue_selection(&[engine.transfer_target(b, &b_hash)], QueueMove::First).await?;
    assert_eq!(
        engine
            .list()
            .iter()
            .find(|r| r.id == b)
            .unwrap()
            .queue_position,
        Some(1)
    );
    assert!(!engine.handle(a)?.is_paused() && engine.handle(b)?.is_paused());
    assert!(engine.queue_promotion(c, &c_hash).is_none());
    assert!(engine.queue_promotion(b, &a_hash).is_none());
    engine.stop().await;
    drop(engine);
    // Simulate a crash after a priority decision was written but before
    // session registration/removal finished. The session's physical pause
    // flags may also be one transition behind the persisted user intent.
    let mut queue: serde_json::Value = serde_json::from_slice(&fs::read(&queue_path)?)?;
    let orphan = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";
    queue["order"].as_array_mut().unwrap().push(orphan.into());
    queue["active"].as_array_mut().unwrap().push(orphan.into());
    crate::folders::write_json(&queue_path, &queue)?;
    let session_path = root.join("session/session.json");
    let mut session: serde_json::Value = serde_json::from_slice(&fs::read(&session_path)?)?;
    for row in session["torrents"].as_object_mut().unwrap().values_mut() {
        row["is_paused"] = false.into();
    }
    crate::folders::write_json(&session_path, &session)?;
    let engine = start(root).await?;
    assert!(!fs::read_to_string(&queue_path)?.contains(orphan));
    wait_for(&engine, a, "downloading").await?;
    wait_for(&engine, b, "queued").await?;
    assert_eq!(
        engine
            .list()
            .iter()
            .find(|r| r.id == b)
            .unwrap()
            .queue_position,
        Some(1)
    );
    assert!(engine.handle(c)?.is_paused() && !engine.is_queued(&c_hash));
    engine.promote_queued(&engine.queue_promotion(b, &b_hash).unwrap()).await?;
    wait_for(&engine, b, "downloading").await?;
    wait_for(&engine, a, "queued").await?;
    engine.pause(a).await?;
    engine.pause(b).await?;
    assert!(
        engine
            .list()
            .iter()
            .all(|r| r.state == "paused" && r.queue_position.is_none())
    );
    engine.resume_confirmed(a, &a_hash).await?;
    engine.resume(b).await?;
    assert!(!engine.handle(a)?.is_paused() && engine.is_queued(&b_hash));
    engine
        .remove_confirmed(a, false, Some(a_hash.clone()))
        .await?;
    wait_for(&engine, b, "downloading").await?;
    // A queued retry of an old UI action cannot affect a newly imported row.
    assert!(
        engine
            .move_queue_selection(&[engine.transfer_target(a, &a_hash)], QueueMove::Down)
            .await
            .is_err()
    );
    let a = engine.add_bytes(metainfo(root, "first.bin").await?).await?;
    assert!(engine.is_queued(&a_hash));
    let order_before = fs::read(&queue_path)?;
    assert!(engine.pause_confirmed(a, &b_hash).await.is_err());
    assert!(engine.resume_confirmed(a, &b_hash).await.is_err());
    assert_eq!(fs::read(&queue_path)?, order_before);
    engine.set_queue_limit(0).await?;
    wait_for(&engine, a, "downloading").await?;
    assert!(!engine.is_queued(&a_hash) && engine.handle(c)?.is_paused());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_torrent_waits_for_a_slot_then_downloads_from_loopback_and_releases_the_next_slot()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let path = root.join("from-peer.bin");
    let bytes = metainfo(root, "from-peer.bin").await?;
    let seed = Session::new_with_opts(
        root.to_owned(),
        SessionOptions {
            listen: Some(ListenerOptions {
                listen_addr: ([127, 0, 0, 1], 0).into(),
                ..Default::default()
            }),
            ..offline_options()
        },
    )
    .await?;
    let (_, served) = seed
        .create_and_serve_torrent(&path, Default::default())
        .await?;
    served.wait_until_completed().await?;
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let first = engine
        .add_bytes(metainfo(root, "no-peer.bin").await?)
        .await?;
    let second = engine
        .add_prepared(bytes, None, vec![seed.listen_addr().unwrap()], false, None)
        .await?;
    let second_hash = engine.handle(second)?.info_hash().as_string();
    let next = engine.add_bytes(metainfo(root, "next.bin").await?).await?;
    engine.handle(second)?.wait_until_initialized().await?;
    sleep(Duration::from_millis(250)).await;
    assert!(engine.handle(second)?.is_paused() && engine.is_queued(&second_hash));
    assert_eq!(engine.handle(second)?.stats().progress_bytes, 0);
    assert_eq!(served.stats().uploaded_bytes, 0);
    // A prepared removal is still reversible while the session row exists.
    // Advancing the queue must clear it before reopening the transfer's files.
    let handle = engine.handle(second)?;
    let mut removal = Engine::removal_plan(&handle)?;
    removal.prepare(&engine.state_dir, None)?;
    let journal = engine
        .state_dir
        .join("removals")
        .join(format!("{second_hash}.json"));
    assert!(journal.is_file());
    let following = engine.handle(next)?;
    let mut following_plan = Engine::removal_plan(&following)?;
    following_plan.prepare(&engine.state_dir, None)?;
    let following_journal =
        journal.with_file_name(format!("{}.json", following.info_hash().as_string()));
    let valid_journal = fs::read(&following_journal)?;
    fs::write(&following_journal, b"incomplete removal journal")?;
    engine.pause(first).await?;
    wait_for(&engine, second, "complete").await?;
    assert!(!journal.exists());
    timeout(Duration::from_secs(8), async {
        while !engine.queue_retrying() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    // A second timer tick must not clear the notification or start the
    // download while restoring its files continues to fail.
    sleep(Duration::from_millis(1150)).await;
    assert!(engine.queue_retrying() && following.is_paused());
    fs::write(&following_journal, valid_journal)?;
    wait_for(&engine, next, "downloading").await?;
    timeout(Duration::from_secs(8), async {
        while engine.queue_retrying() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    assert!(!following_journal.exists());
    assert_eq!(
        fs::read(path)?,
        fs::read(engine.handle(second)?.output_folder().join("from-peer.bin"))?
    );
    assert!(engine.handle(first)?.is_paused());
    engine.stop().await;
    seed.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn unlimited_queue_repairs_the_accepted_limit_after_a_failed_change() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let engine = start(temp.path()).await?;
    engine.set_queue_limit(1).await?;
    engine.set_queue_limit(0).await?;
    let path = temp.path().join("session/download-queue.json");
    let saved = fs::read(&path)?;
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(engine.set_queue_limit(2).await.is_err());
    assert_eq!(engine.queue_limit(), 0);
    assert!(engine.queue_retrying());
    fs::remove_dir(&path)?;
    timeout(Duration::from_secs(8), async {
        while !path.is_file() || engine.queue_retrying() {
            sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    assert_eq!(fs::read(path)?, saved);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn completing_a_selection_releases_a_slot_and_expanding_a_seeder_respects_it() -> Result<()> {
    selection_after_queue_write_failure(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn failed_slot_release_cannot_resume_a_reexpanded_selection_from_cache() -> Result<()> {
    selection_after_queue_write_failure(true).await
}

async fn selection_after_queue_write_failure(block_release: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("album");
    fs::create_dir(&dir)?;
    let piece = 16 * 1024;
    fs::write(dir.join("have.bin"), vec![1; piece])?;
    fs::write(dir.join("missing.bin"), vec![2; piece])?;
    let torrent = librqbit::create_torrent(
        &dir,
        librqbit::CreateTorrentOptions {
            piece_length: Some(piece as u32),
            ..Default::default()
        },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    let hash = torrent.info_hash().as_string();
    let engine = start(root).await?;
    engine.set_queue_limit(1).await?;
    let output = engine.default_folder().join(&hash);
    fs::create_dir_all(&output)?;
    fs::copy(dir.join("have.bin"), output.join("have.bin"))?;
    let album = engine.add_bytes(torrent.as_bytes()?.to_vec()).await?;
    let other = engine
        .add_bytes(metainfo(root, "second.bin").await?)
        .await?;
    wait_for(&engine, album, "downloading").await?;
    let missing = engine
        .files(album)?
        .into_iter()
        .find(|f| f.path.ends_with("missing.bin"))
        .unwrap()
        .index;
    engine.set_files_wanted(album, &hash, vec![missing], false).await?;
    wait_for(&engine, album, "complete").await?;
    wait_for(&engine, other, "downloading").await?;
    let other_hash = engine.handle(other)?.info_hash().as_string();
    assert!(engine.playback_queue_context(other, &other_hash).is_none());
    engine.set_files_wanted(album, &hash, vec![missing], true).await?;
    wait_for(&engine, album, "queued").await?;
    assert_eq!(engine.playback_queue_context(album, &hash), Some(PlaybackQueueContext {
        position: 1, total: 2, displaced_name: Some("second.bin".into()),
    }));
    assert!(!engine.handle(other)?.is_paused());

    // Expanding the seeder now needs a new queue slot. Block only the queue
    // write: the selection and priority can still be saved to the session.
    engine.pause_confirmed(other, &other_hash).await?;
    let queue = root.join("session/download-queue.json");
    let block_queue = |active: serde_json::Value| -> Result<()> {
        let policy: serde_json::Value = serde_json::from_slice(&fs::read(&queue)?)?;
        assert_eq!(policy["active"], active);
        fs::remove_file(&queue)?;
        fs::create_dir(&queue)?;
        Ok(())
    };
    if block_release {
        block_queue(serde_json::json!([hash]))?;
    }
    engine.set_files_wanted(album, &hash, vec![missing], false).await?;
    wait_for(&engine, album, "complete").await?;
    if block_release {
        assert!(engine.queue_retrying());
    } else {
        assert!(!engine.queue_retrying());
        block_queue(serde_json::json!([]))?;
    }
    let edited = engine.edit_file_choices(
        album, &hash, vec![missing], vec![], BTreeMap::from([(missing, FilePriority::High)]),
    ).await;
    let disk: serde_json::Value = serde_json::from_slice(&fs::read(root.join("session/session.json"))?)?;
    let row = &disk["torrents"][album.to_string()];
    assert_eq!(row["only_files"], serde_json::json!([0, 1]));
    assert_eq!(row["file_priorities"][missing.to_string()], "high");
    assert!(edited?.iter().any(|f| f.index == missing && f.wanted && f.priority == FilePriority::High));
    let handle = engine.handle(album)?;
    assert!(handle.is_paused(), "resumed without saving the slot");
    assert!(engine.queue_retrying(), "lost the pending queue repair");
    fs::remove_dir(&queue)?;
    timeout(Duration::from_secs(8), async {
        while engine.queue_retrying() || handle.is_paused() {
            sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    let policy: serde_json::Value = serde_json::from_slice(&fs::read(queue)?)?;
    assert_eq!(policy["active"], serde_json::json!([hash]));
    assert!(engine.handle(other)?.is_paused());
    drop(handle);
    engine.stop().await;
    drop(engine);

    let engine = start(root).await?;
    wait_for(&engine, album, "downloading").await?;
    wait_for(&engine, other, "paused").await?;
    engine.stop().await;
    Ok(())
}
