use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Recovery {
    ReturnAndRetry,
    Locate,
    CloseBeforeRecovery,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disconnected_peer_writer_recovers_at_its_original_path() -> Result<()> {
    recover_lost_device(Recovery::ReturnAndRetry).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disconnected_peer_writer_recovers_at_a_different_location() -> Result<()> {
    recover_lost_device(Recovery::Locate).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_before_recovery_keeps_the_failed_writer_off_a_substitute_volume() -> Result<()> {
    recover_lost_device(Recovery::CloseBeforeRecovery).await
}

async fn recover_lost_device(recovery: Recovery) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("seeder");
    fs::create_dir(&source)?;
    for (name, byte, pieces) in [("verified.bin", 19, 2), ("pending.bin", 23, 1), ("skipped.bin", 37, 1)] {
        fs::write(source.join(name), vec![byte; PIECE * pieces])?;
    }
    let peer = serve_folder(&source).await?;
    let hash = peer.seeder.info_hash().as_string();
    let index = |name: &str| -> Result<usize> {
        peer.seeder.with_metadata(|m| {
            m.file_infos.iter().position(|file| file.relative_filename.ends_with(name))
        })?.context("missing fixture file")
    };
    let verified = index("verified.bin")?;
    let pending = index("pending.bin")?;
    let downloads = temp.path().join("original");
    let replacement = temp.path().join("reconnected");
    let state = temp.path().join("profile");
    let progress = crate::startup::MoveProgress::default();
    let open = || Engine::with_options(downloads.clone(), state.clone(), SessionOptions {
        disable_trackers: false, fastresume: true, ..offline_options()
    }, &progress);
    let mut engine = open().await?;
    engine.set_queue_limit(1).await?;
    let fault = Arc::new(AtomicI32::new(0));
    let folder = downloads.join(&hash);
    let mut handle = engine.session.add_torrent(
        AddTorrent::from_bytes(peer.torrent.clone()),
        Some(AddTorrentOptions {
            output_folder: Some(folder.to_str().unwrap().to_owned()),
            storage_factory: Some(FaultingWrites(fault.clone()).boxed()),
            overwrite: true,
            paused: true,
            only_files: Some(vec![verified]),
            trackers: Some(vec![peer.tracker_url.clone()]),
            ..Default::default()
        }),
    ).await?.into_handle().context("missing transfer")?;
    let id = handle.id();
    handle.wait_until_initialized().await?;
    engine.resume(id).await?;
    wait_until(|| handle.stats().finished).await.context("the selected pieces did not arrive")?;
    assert_eq!(fs::read(folder.join("verified.bin"))?, vec![19; 2 * PIECE]);
    assert!(!engine.list()[0].can_locate_folder);

    // ERROR_DEVICE_NOT_CONNECTED is returned by the real peer's next write,
    // after two previous pieces were received, checked and written successfully.
    fault.store(1167, Ordering::Release);
    engine.set_file_priorities(id, &hash, vec![pending], FilePriority::High).await?;
    engine.set_files_wanted(id, &hash, vec![pending], true).await?;
    wait_until(|| matches!(handle.stats_without_file_progress().state, TorrentStatsState::Error))
        .await.context("the next peer write did not reach the disconnected volume")?;
    let stats = handle.stats();
    assert_eq!(stats.failed_file_index, Some(pending));
    assert_eq!(stats.progress_bytes, (2 * PIECE) as u64);
    assert!(engine.disk_full_incident(id, &hash).is_none());
    let source = Arc::downgrade(&handle);
    assert_eq!(engine.playback_storage_context(id, &hash, &source), Some(PlaybackStorageContext::DriveUnavailable));
    assert!(engine.recover_playback_transfer(id, &hash, &source, crate::stream::TransferState::Failed).await.is_err());

    // Release the disposable path only after the failed transfer dropped its
    // file handles. The library, tracker and seeder remain on the same volume.
    fs::rename(&downloads, &replacement)?;
    let row = engine.list().pop().context("transfer disappeared after losing its drive")?;
    assert!(row.can_locate_folder);
    assert_eq!(row.issue_kind(), Some(crate::diagnostics::IssueKind::DriveUnavailable));
    if recovery != Recovery::CloseBeforeRecovery {
        assert!(engine.retry(id, &hash).await.is_err());
        assert!(engine.list()[0].can_locate_folder);
        assert_eq!(handle.stats().failed_file_index, Some(pending));
    }
    assert!(!downloads.exists());
    // The drive letter now points somewhere else. Matching directory and file
    // names, even a piece that hashes correctly, do not identify the old volume.
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("verified.bin"), vec![19; 2 * PIECE])?;
    let sentinel = vec![41; PIECE + 1];
    fs::write(folder.join("pending.bin"), &sentinel)?;
    assert!(engine.recovery_volume_space(id, &hash, &folder).is_none());
    if recovery == Recovery::CloseBeforeRecovery {
        // No retry, picker or move request before this ordinary shutdown.
        engine.stop().await;
        drop(handle);
        drop(engine);
        engine = open().await?;
        handle = engine.handle(id)?;
        wait_until(|| matches!(handle.stats_without_file_progress().state, TorrentStatsState::Error))
            .await.context("restart allowed the transfer to use a substitute")?;
        let row = engine.list().pop().context("lost transfer after restart")?;
        assert!(row.can_locate_folder);
        assert_eq!(row.issue_kind(), Some(crate::diagnostics::IssueKind::DriveUnavailable));
        assert!(engine.recovery_volume_space(id, &hash, &folder).is_none());
    } else {
        assert!(engine.retry(id, &hash).await.is_err());
        assert_eq!(handle.stats().failed_file_index, Some(pending));
        assert_eq!(handle.stats().progress_bytes, (2 * PIECE) as u64);
    }
    assert_eq!(fs::read(folder.join("pending.bin"))?, sentinel);
    assert!(!folder.join("skipped.bin").exists());
    let recovered = if recovery == Recovery::Locate {
        let changed = engine.schedule_folder_relink(id, &hash, replacement.clone(), CancellationToken::new()).await?;
        assert_eq!(changed, Some(dunce::canonicalize(replacement.join(&hash))?));
        assert!(engine.retry(id, &hash).await.is_err());
        engine.stop().await;
        drop(handle);
        drop(engine);
        engine = open().await?;
        handle = engine.handle(id)?;
        replacement.join(&hash)
    } else {
        if recovery == Recovery::ReturnAndRetry {
            engine.pause(id).await?;
        }
        fs::rename(&downloads, temp.path().join("substitute"))?;
        fs::rename(&replacement, &downloads)?;
        assert!(engine.recovery_volume_space(id, &hash, &folder).is_some());
        if recovery == Recovery::ReturnAndRetry {
            let mut damaged = vec![19; 2 * PIECE];
            damaged[0] ^= 0xff;
            fs::write(folder.join("verified.bin"), damaged)?;
            fs::write(state.join(format!("{hash}.bitv")), [0xf0])?;
        }
        fault.store(0, Ordering::Release);
        engine.retry(id, &hash).await?;
        if recovery == Recovery::ReturnAndRetry {
            handle.wait_until_initialized().await?;
            assert!(handle.is_paused());
            assert_eq!(handle.stats().progress_bytes, PIECE as u64);
            engine.resume(id).await?;
        }
        folder
    };
    wait_until(|| handle.stats().finished && handle.stats().live.is_some())
        .await.context("the transfer did not resume after recovery")?;
    assert_eq!(dunce::canonicalize(handle.output_folder())?, dunce::canonicalize(&recovered)?);
    assert!(engine.folder_status(id)?.pending_relink.is_none());
    let mut included = vec![pending, verified];
    included.sort_unstable();
    assert_eq!(handle.only_files(), Some(included));
    assert_eq!(handle.file_priority(pending), FilePriority::High);
    assert_eq!(engine.tracker_list(id)?.urls, [peer.tracker_url.clone()]);
    assert_eq!(handle.stats().failed_file_index, None);
    assert!(!engine.list()[0].can_locate_folder);
    let expected_network_bytes = if recovery == Recovery::ReturnAndRetry { 2 * PIECE } else { PIECE };
    assert_eq!(handle.stats().live.unwrap().snapshot.downloaded_and_checked_bytes, expected_network_bytes as u64);
    assert_eq!(fs::read(recovered.join("pending.bin"))?, vec![23; PIECE]);
    assert_eq!(fs::read(recovered.join("verified.bin"))?, vec![19; 2 * PIECE]);
    let skipped = recovered.join("skipped.bin");
    assert!(!skipped.exists() || fs::metadata(skipped)?.len() == 0);
    if recovery == Recovery::Locate {
        let substitute = downloads.join(&hash);
        assert_eq!(fs::read(substitute.join("pending.bin"))?, sentinel);
        assert!(!substitute.join("skipped.bin").exists());
    }
    engine.stop().await;
    peer.stop().await;
    Ok(())
}
