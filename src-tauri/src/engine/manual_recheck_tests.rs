use super::{tests::offline_options, *};
use tokio::time::{sleep, timeout};

const PIECE: usize = 16 * 1024;

async fn metainfo(source: &Path) -> Result<(Vec<u8>, String)> {
    let torrent = librqbit::create_torrent(
        source,
        librqbit::CreateTorrentOptions {
            piece_length: Some(PIECE as u32),
            ..Default::default()
        },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    Ok((
        torrent.as_bytes()?.to_vec(),
        torrent.info_hash().as_string(),
    ))
}

async fn engine_at(root: &Path) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("session"),
        SessionOptions {
            fastresume: true,
            ..offline_options()
        },
        &Default::default(),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn paused_recheck_reads_current_paths_and_reports_piece_changes_even_with_the_same_total()
-> Result<()> {
    timeout(Duration::from_secs(35), async {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source");
        fs::create_dir(&source)?;
        let original = vec![33; 4 * PIECE];
        fs::write(source.join("selected.wav"), &original)?;
        fs::write(source.join("optional.bin"), vec![71; PIECE])?;
        let (torrent, hash) = metainfo(&source).await?;
        let engine = engine_at(temp.path()).await?;
        let folder = engine.default_folder().join(&hash);
        fs::create_dir_all(&folder)?;
        let selected = folder.join("selected.wav");
        let optional = folder.join("optional.bin");
        let mut previous = original.clone();
        previous[PIECE + 1] ^= 255;
        fs::write(&selected, &previous)?;
        fs::copy(source.join("optional.bin"), &optional)?;
        let id = engine
            .add_prepared(torrent, None, vec![], true, None)
            .await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let files = engine.files(id)?;
        let main = files
            .iter()
            .find(|f| f.path == "selected.wav")
            .unwrap()
            .index;
        let other = files
            .iter()
            .find(|f| f.path == "optional.bin")
            .unwrap()
            .index;
        engine
            .set_files_wanted(id, &hash, vec![other], false)
            .await?;
        engine
            .set_file_priorities(id, &hash, vec![main], FilePriority::High)
            .await?;
        let trackers = vec!["http://127.0.0.1:1/announce".to_owned()];
        engine
            .set_tracker_list(id, vec![], trackers.clone())
            .await?;
        let (_, initial_reader) = engine.observed_media_url(id, main, &hash).await?;
        assert!(engine.recheck(id, &"0".repeat(40)).await.is_err());
        assert!(!initial_reader.revoked());
        assert_eq!(
            engine
                .piece_map(id, &hash, Some(main))?
                .unwrap()
                .readable_prefix,
            PIECE as u64
        );

        // Replace the directory entry. Checking an old open handle would see the
        // very same number of good bytes, in a different set of pieces.
        let backup = folder.join("selected.old");
        fs::rename(&selected, &backup)?;
        let mut replacement = original.clone();
        replacement[2 * PIECE + 1] ^= 255;
        replacement.extend_from_slice(b"trailing bytes outside the manifest");
        fs::write(&selected, &replacement)?;
        let report = engine.recheck(id, &hash).await?;
        assert_eq!(
            (report.lost_bytes, report.recovered_bytes),
            (PIECE as u64, PIECE as u64)
        );
        assert_eq!(report.verified_bytes, (4 * PIECE) as u64);
        assert_eq!(report.changed_files, [RecheckFileChange {
            file_index: main,
            lost_bytes: PIECE as u64,
            recovered_bytes: PIECE as u64,
        }]);
        assert!(Arc::ptr_eq(&handle, &engine.handle(id)?));
        assert!(handle.is_paused());
        assert_eq!(handle.only_files(), Some(vec![main]));
        assert_eq!(handle.file_priority(main), FilePriority::High);
        assert_eq!(engine.tracker_list(id)?.urls, trackers);
        let map = engine.piece_map(id, &hash, Some(main))?.unwrap();
        assert_eq!((map.verified, map.readable_prefix), (3, (2 * PIECE) as u64));
        assert_eq!(fs::read(&selected)?, replacement);
        assert_eq!(fs::read(backup)?, previous);

        // A skipped file can disappear. Verification must not recreate it or
        // add it to the user's selection just to record its missing piece.
        fs::remove_file(&optional)?;
        let report = engine.recheck(id, &hash).await?;
        assert_eq!(
            (
                report.verified_bytes,
                report.lost_bytes,
                report.recovered_bytes
            ),
            ((3 * PIECE) as u64, PIECE as u64, 0)
        );
        assert!(!optional.exists());
        assert_eq!(report.changed_files, [RecheckFileChange {
            file_index: other, lost_bytes: PIECE as u64, recovered_bytes: 0,
        }]);
        assert!(handle.is_paused());
        let unchanged = engine.recheck(id, &hash).await?;
        assert_eq!((unchanged.lost_bytes, unchanged.recovered_bytes), (0, 0));
        assert!(unchanged.changed_files.is_empty());
        engine.stop().await;
        drop(initial_reader);
        drop(handle);
        drop(engine);
        let restored = engine_at(temp.path()).await?;
        let handle = restored.checked_handle(id, &hash)?;
        handle.wait_until_initialized().await?;
        assert!(handle.is_paused());
        assert_eq!(handle.only_files(), Some(vec![main]));
        assert_eq!(handle.file_priority(main), FilePriority::High);
        assert_eq!(restored.tracker_list(id)?.urls, trackers);
        let map = restored.piece_map(id, &hash, Some(main))?.unwrap();
        assert_eq!((map.verified, map.readable_prefix), (3, (2 * PIECE) as u64));
        restored.stop().await;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_short_file_loses_the_whole_final_piece_and_an_empty_file_has_no_delta() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    let contents = vec![73; PIECE + 31];
    fs::write(source.join("film.wav"), &contents)?;
    fs::write(source.join("empty.txt"), [])?;
    let (torrent, hash) = metainfo(&source).await?;
    let engine = engine_at(temp.path()).await?;
    let folder = engine.default_folder().join(&hash);
    fs::create_dir_all(&folder)?;
    let film = folder.join("film.wav");
    fs::write(&film, &contents)?;
    fs::write(folder.join("empty.txt"), [])?;
    let id = engine.add_prepared(torrent, None, vec![], true, None).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    let files = engine.files(id)?;
    assert!(files.iter().any(|f| f.path == "empty.txt" && f.bytes == 0));
    let index = files.iter().find(|f| f.path == "film.wav").unwrap().index;

    fs::OpenOptions::new().write(true).open(&film)?.set_len((PIECE + 30) as u64)?;
    let report = engine.recheck(id, &hash).await?;
    assert_eq!(report.verified_bytes, PIECE as u64);
    assert_eq!(report.changed_files, [
        RecheckFileChange { file_index: index, lost_bytes: 31, recovered_bytes: 0 },
    ]);
    fs::write(&film, &contents)?;
    let report = engine.recheck(id, &hash).await?;
    assert_eq!(report.changed_files, [
        RecheckFileChange { file_index: index, lost_bytes: 0, recovered_bytes: 31 },
    ]);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn rechecking_a_seeder_with_a_bad_final_piece_preserves_a_busy_download_slot() -> Result<()> {
    timeout(Duration::from_secs(35), async {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let engine = engine_at(root).await?;
        let active_source = root.join("active.bin");
        fs::write(&active_source, vec![53; 2 * PIECE])?;
        let (active_torrent, _) = metainfo(&active_source).await?;
        let active = engine.add_bytes(active_torrent).await?;
        engine.handle(active)?.wait_until_initialized().await?;
        engine.set_queue_limit(1).await?;

        let source = root.join("finished.wav");
        let contents = vec![41; 2 * PIECE + 23];
        fs::write(&source, &contents)?;
        let (torrent, hash) = metainfo(&source).await?;
        let dir = engine.default_folder().join(&hash);
        fs::create_dir_all(&dir)?;
        let path = dir.join("finished.wav");
        fs::copy(&source, &path)?;
        let id = engine.add_bytes(torrent).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        while !engine
            .list()
            .iter()
            .any(|row| row.id == id && row.state == "complete")
        {
            sleep(Duration::from_millis(25)).await;
        }
        let mut altered = contents.clone();
        *altered.last_mut().unwrap() ^= 255;
        fs::write(&path, &altered)?;
        let report = engine.recheck(id, &hash).await?;
        assert_eq!(
            (
                report.verified_bytes,
                report.lost_bytes,
                report.recovered_bytes
            ),
            ((2 * PIECE) as u64, 23, 0)
        );
        assert!(engine.is_queued(&hash));
        assert!(handle.is_paused());
        assert!(!engine.handle(active)?.is_paused());
        let row = engine.list().into_iter().find(|row| row.id == id).unwrap();
        assert_eq!(
            (row.state, row.progress_bytes),
            ("queued", (2 * PIECE) as u64)
        );
        assert_eq!(fs::read(&path)?, altered);
        // A queued item can be repaired from a local backup and become a seeder
        // again while the incomplete transfer retains its only network slot.
        fs::write(&path, &contents)?;
        let report = engine.recheck(id, &hash).await?;
        assert_eq!(
            (
                report.verified_bytes,
                report.lost_bytes,
                report.recovered_bytes
            ),
            (contents.len() as u64, 0, 23)
        );
        assert!(!engine.is_queued(&hash));
        assert!(!handle.is_paused() && !engine.handle(active)?.is_paused());
        assert!(
            engine
                .list()
                .iter()
                .any(|row| row.id == id && row.state == "complete")
        );
        engine.stop().await;
        Ok(())
    })
    .await?
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_locked_verified_file_is_an_io_error_and_a_disconnected_folder_is_not_recreated()
-> Result<()> {
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("recording.wav");
        fs::write(&source, vec![19; PIECE + 9])?;
        let (torrent, hash) = metainfo(&source).await?;
        let engine = engine_at(temp.path()).await?;
        let folder = engine.default_folder().join(&hash);
        fs::create_dir_all(&folder)?;
        let recording = folder.join("recording.wav");
        fs::copy(&source, &recording)?;
        let id = engine
            .add_prepared(torrent, None, vec![], true, None)
            .await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        assert!(handle.is_paused());
        let saved = folder.with_file_name("temporarily disconnected");
        // Windows permits renaming the open data file but can deny renaming its
        // parent while that file is a descendant. Unmount the fixture in two steps.
        let held_recording = temp.path().join("held-recording.wav");
        fs::rename(&recording, &held_recording).context("move the open recording aside")?;
        fs::rename(&folder, &saved).context("take the download folder offline")?;
        let check = engine.recheck(id, &hash).await;
        assert!(check.is_err());
        assert!(!folder.exists());
        assert!(handle.is_paused());
        assert_eq!(engine.piece_map(id, &hash, None)?.unwrap().verified, 2);
        fs::rename(&saved, &folder).context("restore the download folder")?;
        fs::rename(&held_recording, &recording).context("restore the recording")?;

        let locked = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&recording)?;
        fs2::FileExt::lock_exclusive(&locked)?;
        assert!(
            engine.recheck(id, &hash).await.is_err(),
            "a blocked read cannot prove that the piece is missing"
        );
        drop(locked);
        assert_eq!(fs::read(&recording)?, fs::read(&source)?);
        if handle.with_state(|s| matches!(s, librqbit::ManagedTorrentState::Error(_))) {
            engine.retry(id, &hash).await?;
            handle.wait_until_initialized().await?;
        } else {
            assert_eq!(
                engine.recheck(id, &hash).await?.verified_bytes,
                (PIECE + 9) as u64
            );
        }
        assert_eq!(engine.piece_map(id, &hash, None)?.unwrap().verified, 2);
        assert!(handle.is_paused(), "manual recovery must preserve the pause");
        engine.stop().await;
        Ok(())
    })
    .await?
}
