use super::{tests::offline_options, *};
use tokio::time::timeout;

const PIECE: usize = 16 * 1024;

fn piece_options() -> librqbit::CreateTorrentOptions<'static> {
    librqbit::CreateTorrentOptions {
        piece_length: Some(PIECE as u32),
        ..Default::default()
    }
}

async fn open_library(downloads: &Path, state: &Path) -> Result<Engine> {
    let options = SessionOptions { fastresume: true, ..offline_options() };
    Engine::with_options(downloads.into(), state.into(), options, &Default::default()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn restoring_disconnected_storage_keeps_the_transfer_and_its_run_intent() -> Result<()> {
    for (queue, paused) in [(false, true), (false, false), (true, true), (true, false)] {
        let temp = tempfile::tempdir()?;
        let downloads = temp.path().join("downloads");
        let state = temp.path().join("state");
        let source = temp.path().join("album");
        fs::create_dir(&source)?;
        fs::write(source.join("video.bin"), vec![23; 2 * PIECE])?;
        fs::write(source.join("extra.txt"), vec![47; PIECE])?;
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(1);
        let torrent = librqbit::create_torrent(&source, piece_options(), &spawner).await?.as_bytes()?;
        let preview = crate::imports::preview(&torrent).unwrap();
        let hash = preview.hash;
        let video = preview.files.iter().find(|f| f.path == "video.bin").unwrap().index;
        let only = Some(vec![video]);
        let priorities = [(video, FilePriority::High)].into();
        let engine = open_library(&downloads, &state).await?;
        if queue { engine.set_queue_limit(1).await?; }
        let folder = downloads.join(&hash);
        fs::create_dir(&folder)?;
        fs::write(folder.join("video.bin"), vec![23; PIECE])?;
        let id = engine.import_with_priorities(torrent.to_vec(), None, vec![], paused, only.clone(), priorities).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        let trackers = vec!["http://127.0.0.1:1/announce".to_owned(), "http://127.0.0.1:2/announce".into()];
        engine.set_tracker_list(id, engine.tracker_list(id)?.urls, trackers.clone()).await?;
        engine.stop().await;
        drop(engine);

        // The session no longer maps this bitmap. An old cache claims every
        // piece is present, although the video holds only its first piece.
        fs::write(state.join(format!("{hash}.bitv")), [0xe0])?;
        let parked = temp.path().join("detached");
        fs::rename(&downloads, &parked)?;
        let restored = open_library(&downloads, &state).await?;
        assert!(!downloads.exists());
        let handle = restored.handle(id)?;
        assert!(handle.storage_restore_failed());
        let row = restored.list().into_iter().find(|row| row.info_hash == hash).unwrap();
        assert_eq!(row.state, "error");
        assert!(row.error.as_ref().is_some_and(|raw| raw.contains(SAVED_FOLDER_UNAVAILABLE)));
        assert_eq!(restored.playback_storage_context(id, &hash, &Arc::downgrade(&handle)),
            Some(PlaybackStorageContext::DriveUnavailable));
        assert_eq!(handle.only_files(), only);
        assert_eq!(handle.file_priorities().get(&video), Some(&FilePriority::High));
        assert_eq!(restored.tracker_list(id)?.urls, trackers);
        assert!(restored.retry(id, &hash).await.is_err());
        assert!(!downloads.exists());

        // An explicit import to another volume is independent of the missing data.
        let other = librqbit::create_torrent(&source.join("extra.txt"), piece_options(), &spawner).await?;
        let other_id = restored.import_with_priorities(other.as_bytes()?.to_vec(), Some(source.clone()),
            vec![], true, None, Default::default()).await?.id;
        assert_ne!(other_id, id);
        restored.handle(other_id)?.wait_until_initialized().await?;
        assert!(Arc::ptr_eq(&handle, &restored.handle(id)?));
        // A mount point coming back empty must not cause a new download there.
        fs::create_dir(&downloads)?;
        assert!(restored.retry(id, &hash).await.is_err());
        assert!(!folder.exists());
        fs::remove_dir(&downloads)?;
        fs::rename(parked, &downloads)?;
        restored.retry(id, &hash).await?;
        handle.wait_until_initialized().await?;
        assert_eq!(handle.is_paused(), paused);
        assert_eq!(handle.stats().progress_bytes, PIECE as u64);
        assert_eq!(fs::read(folder.join("video.bin"))?[..PIECE], vec![23; PIECE]);
        assert_eq!(fs::metadata(folder.join("extra.txt"))?.len(), 0);
        assert_eq!(restored.tracker_list(id)?.urls, trackers);
        restored.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_session_without_a_data_folder_is_upgraded_after_its_first_open() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    fs::create_dir(&downloads)?;
    fs::create_dir(&state)?;
    let source = temp.path().join("video.bin");
    fs::write(&source, vec![8; PIECE])?;
    let torrent = librqbit::create_torrent(&source, piece_options(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await?;
    let hash = torrent.info_hash().as_string();
    let folder = downloads.join(&hash);
    fs::write(state.join(format!("{hash}.torrent")), torrent.as_bytes()?)?;
    let database = state.join("session.json");
    fs::write(&database, serde_json::to_vec(&serde_json::json!({"torrents":{"7":{
        "info_hash": hash, "output_folder": folder, "is_paused": true, "trackers": [],
    }}}))?)?;
    let engine = open_library(&downloads, &state).await?;
    engine.handle(7)?.wait_until_initialized().await?;
    assert!(folder.join("video.bin").exists());
    let record: serde_json::Value = serde_json::from_slice(&fs::read(&database)?)?;
    assert_eq!(record["torrents"]["7"]["output_folder_initialized"], true);
    engine.stop().await;
    drop(engine);
    fs::rename(&folder, temp.path().join("disconnected"))?;
    let restored = open_library(&downloads, &state).await?;
    assert!(restored.handle(7)?.storage_restore_failed());
    assert!(!folder.exists());
    restored.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn retry_rechecks_local_data_and_rejects_stale_or_duplicate_requests() -> Result<()> {
    timeout(Duration::from_secs(20), async {
        let temp = tempfile::tempdir()?;
        let downloads = temp.path().join("descargas");
        let state = temp.path().join("sesión");
        let source = temp.path().join("fuente");
        fs::create_dir(&source)?;
        let original = source.join("dos piezas.bin");
        fs::write(&original, vec![13; PIECE * 2])?;
        fs::write(source.join("opcional.bin"), vec![7; PIECE])?;
        let seeder = Session::new_with_opts(source.clone(), offline_options()).await?;
        let (torrent, _) = seeder
            .create_and_serve_torrent(&source, piece_options())
            .await?;
        let hash = torrent.info_hash().as_string();
        let engine = Engine::with_options(
            downloads.clone(),
            state.clone(),
            SessionOptions {
                fastresume: true,
                ..offline_options()
            },
            &Default::default(),
        )
        .await?;
        let folder = downloads.join(&hash);
        fs::create_dir(&folder)?;
        fs::copy(&original, folder.join("dos piezas.bin"))?;
        // The metadata store must fail after hashing. No actual disk is filled.
        let obstacle = state.join(format!("{hash}.bitv.tmp"));
        fs::create_dir(&obstacle)?;
        let id = engine.add_bytes(torrent.as_bytes()?.to_vec()).await?;
        let handle = engine.handle(id)?;
        assert!(handle.wait_until_initialized().await.is_err());
        assert_eq!(engine.list()[0].state, "error");
        assert!(engine.retry(id, "wrong-info-hash").await.is_err());
        assert_eq!(engine.list()[0].state, "error");
        for paused in [true, false] {
            let error = engine
                .set_group_paused(&[(id, hash.clone())], paused)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("Usa Reintentar"));
            assert_eq!(engine.list()[0].state, "error");
        }

        let files = engine.files(id)?;
        let original_index = files.iter().find(|f| f.path.ends_with("dos piezas.bin")).unwrap().index;
        let optional_index = files.iter().find(|f| f.path.ends_with("opcional.bin")).unwrap().index;
        let selection_obstacle = state.join("session.json.tmp");
        fs::create_dir(&selection_obstacle)?;
        assert!(engine.set_files_wanted(id, &hash, vec![optional_index], false).await.is_err(),
            "a file selection that could not be saved was reported as successful");
        assert_eq!(handle.only_files(), None);
        fs::remove_dir(selection_obstacle)?;
        engine.set_files_wanted(id, &hash, vec![optional_index], false).await?;
        assert_eq!(handle.only_files(), Some(vec![original_index]));
        assert_eq!(engine.list()[0].state, "error");

        fs::remove_dir(&obstacle)?;
        // A stale bitmap claims all three pieces are valid. Only the first
        // piece of the original file still matches its source.
        fs::write(state.join(format!("{hash}.bitv")), [0xe0])?;
        let mut partial = vec![13u8; PIECE];
        partial.resize(PIECE * 2, 0);
        fs::write(folder.join("dos piezas.bin"), &partial)?;
        let (a, b) = tokio::join!(engine.retry(id, &hash), engine.retry(id, &hash));
        assert_ne!(a.is_ok(), b.is_ok());
        handle.wait_until_initialized().await?;
        let rows = engine.list();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, &rows[0].info_hash), (id, &hash));
        assert_eq!(rows[0].state, "downloading");
        assert_eq!(rows[0].progress_bytes, PIECE as u64);
        assert_eq!(fs::read(folder.join("dos piezas.bin"))?, partial);
        engine.stop().await;
        seeder.stop().await;
        Ok(())
    })
    .await?
}

// Windows enforces byte-range locks across independently opened file handles.
// This exercises the actual peer writer and a real recoverable filesystem error.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_after_live_write_failure_finishes_only_the_missing_selected_pieces() -> Result<()> {
    recover_live_write_failure(false).await
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relocate_after_live_write_failure_preserves_edited_selection_priorities_and_queue() -> Result<()> {
    recover_live_write_failure(true).await
}

#[cfg(windows)]
async fn recover_live_write_failure(relocate: bool) -> Result<()> {
    timeout(Duration::from_secs(35), async {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("original");
        let album = source.join("álbum");
        fs::create_dir_all(&album)?;
        fs::write(album.join("completo.bin"), vec![1; PIECE])?;
        fs::write(album.join("pendiente.wav"), vec![2; PIECE * 3])?;
        fs::write(album.join("omitido.bin"), vec![3; PIECE])?;
        let seeder = Session::new_with_opts(
            source,
            SessionOptions {
                listen: Some(ListenerOptions {
                    listen_addr: ([127, 0, 0, 1], 0).into(),
                    ..Default::default()
                }),
                ..offline_options()
            },
        )
        .await?;
        let (torrent, seed) = seeder
            .create_and_serve_torrent(&album, piece_options())
            .await?;
        seed.wait_until_completed().await?;
        let hash = torrent.info_hash().as_string();
        let wanted = seed.with_metadata(|meta| {
            meta.file_infos
                .iter()
                .enumerate()
                .filter(|(_, file)| {
                    !file.attrs.padding && !file.relative_filename.ends_with("omitido.bin")
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        })?;
        assert_eq!(wanted.len(), 2);
        let downloads = temp.path().join("destino");
        let state = temp.path().join("sesión");
        let options = || SessionOptions {
            disable_trackers: false,
            ..offline_options()
        };
        let engine = Engine::with_options(
            downloads.clone(), state.clone(), options(),
            &Default::default(),
        )
        .await?;
        let folder = downloads.join(&hash);
        fs::create_dir(&folder)?;
        fs::copy(album.join("completo.bin"), folder.join("completo.bin"))?;
        fs::write(folder.join("pendiente.wav"), vec![2; PIECE])?;
        let id = engine
            .add_prepared(
                torrent.as_bytes()?.to_vec(),
                None,
                Vec::new(),
                true,
                Some(wanted.clone()),
            )
            .await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        assert_eq!(handle.stats().progress_bytes, (2 * PIECE) as u64);
        if relocate {
            engine.set_queue_limit(1).await?;
        }
        engine.resume(id).await?;
        let audio_index = engine
            .files(id)?
            .into_iter()
            .find(|f| f.path.ends_with("pendiente.wav"))
            .unwrap()
            .index;
        let audio_url = engine.media_url(id, audio_index).await?;
        let (playback_url, observation) = engine.observed_media_url(id, audio_index, &hash).await?;
        // This player reads the verified prefix, then waits for a missing piece.
        let http = reqwest::Client::builder().no_proxy().build()?;
        let mut playing = http.get(&playback_url).send().await?.error_for_status()?;
        let mut prefix = Vec::new();
        while prefix.len() < PIECE {
            prefix.extend(playing.chunk().await?.context("missing verified prefix")?);
        }
        assert_eq!(prefix, vec![2; PIECE]);
        let blocked_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(folder.join("pendiente.wav"))?;
        fs2::FileExt::lock_exclusive(&blocked_file)?;
        let tracker = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let trackers = vec![format!("http://{}/announce", tracker.local_addr()?)];
        let mut reply = b"d8:intervali60e5:peers6:".to_vec();
        reply.extend([127, 0, 0, 1]);
        reply.extend(seeder.listen_addr().unwrap().port().to_be_bytes());
        reply.push(b'e');
        let service = axum::Router::new().fallback(move || {
            let reply = reply.clone();
            async move { reply }
        });
        let tracker_task = tokio::spawn(async move { axum::serve(tracker, service).await });
        engine
            .set_tracker_list(id, vec![], trackers.clone())
            .await?;
        loop {
            if matches!(handle.stats().state, TorrentStatsState::Error) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            handle
                .stats()
                .error
                .unwrap_or_default()
                .contains("error writing to file")
        );
        fs2::FileExt::unlock(&blocked_file)?;
        drop(blocked_file);
        assert_eq!(
            observation.state(),
            Some(crate::stream::TransferState::Failed)
        );
        if relocate {
            engine.set_file_priorities(id, &hash, vec![audio_index], FilePriority::High).await?;
            engine.set_file_selection(id, vec![audio_index]).await?;
            assert!(matches!(handle.scheduling_state().0, TorrentStatsState::Error));
            let other = album.with_file_name("en curso.bin");
            fs::write(&other, vec![4; PIECE * 2])?;
            let (blocker, _) = seeder.create_and_serve_torrent(&other, piece_options()).await?;
            let active = engine.add_bytes(blocker.as_bytes()?.to_vec()).await?;
            engine.handle(active)?.wait_until_initialized().await?;
            assert_eq!(engine.list().iter().find(|r| r.id == active).unwrap().state, "downloading");
            let destination = temp.path().join("otra carpeta");
            fs::create_dir(&destination)?;
            engine.schedule_move(id, &hash, destination.clone()).await?;
            engine.stop().await;
            drop(playing);
            drop(observation);
            drop(handle);
            drop(engine);
            let restored = Engine::with_options(downloads, state, options(), &Default::default()).await?;
            let handle = restored.handle(id)?;
            handle.wait_until_initialized().await?;
            assert_eq!(
                handle.output_folder(),
                dunce::canonicalize(destination.join(&hash))?
            );
            assert!(!folder.exists());
            assert_eq!(handle.only_files(), Some(vec![audio_index]));
            assert_eq!(handle.file_priority(audio_index), FilePriority::High);
            assert_eq!(restored.tracker_list(id)?.urls, trackers);
            assert!(restored.is_queued(&hash));
            assert_eq!(handle.stats().progress_bytes, PIECE as u64);
            restored.pause(active).await?;
            handle.wait_until_completed().await?;
            assert_eq!(handle.stats().live.unwrap().snapshot.downloaded_and_checked_bytes, (2 * PIECE) as u64);
            assert_eq!(fs::read(handle.output_folder().join("pendiente.wav"))?, vec![2; PIECE * 3]);
            assert_eq!(fs::read(handle.output_folder().join("completo.bin"))?, vec![1; PIECE]);
            assert_eq!(fs::metadata(handle.output_folder().join("omitido.bin"))?.len(), 0);
            restored.stop().await;
            seeder.stop().await;
            tracker_task.abort();
            return Ok(());
        }
        engine.retry(id, &hash).await?;
        assert!(!matches!(playing.chunk().await, Ok(Some(_))));
        handle.wait_until_completed().await?;
        let stats = handle.stats();
        assert_eq!(stats.progress_bytes, (4 * PIECE) as u64);
        assert_eq!(
            stats.live.unwrap().snapshot.downloaded_and_checked_bytes,
            (2 * PIECE) as u64
        );
        assert!(Arc::ptr_eq(&handle, &engine.handle(id)?));
        assert_eq!(handle.only_files(), Some(wanted));
        assert_eq!(engine.tracker_list(id)?.urls, trackers);
        assert_eq!(engine.media_url(id, audio_index).await?, audio_url);
        assert!(observation.waiting().is_none());
        assert_eq!(
            observation.state(),
            Some(crate::stream::TransferState::Downloading)
        );
        let read_audio = super::tests::request(&playback_url, "GET", Some("bytes=-32")).await?;
        assert_eq!(read_audio.1, vec![2; 32]);
        assert_eq!(fs::read(folder.join("pendiente.wav"))?, vec![2; PIECE * 3]);
        assert_eq!(fs::metadata(folder.join("omitido.bin"))?.len(), 0);
        engine.stop().await;
        seeder.stop().await;
        tracker_task.abort();
        Ok(())
    })
    .await?
}
