use super::{tests::offline_options, *};
use std::time::Instant;
use tokio::time::{sleep, timeout};

async fn paused_file(engine: &Engine, name: &str) -> Result<(TransferTarget, PathBuf)> {
    let metainfo = format!("d4:infod6:lengthi4e4:name{}:{}12:piece lengthi16384e6:pieces20:01234567890123456789ee", name.len(), name);
    let id = engine.import_prepared(metainfo.into_bytes(), None, vec![], true, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    fs::create_dir_all(handle.output_folder())?;
    let path = handle.output_folder().join(name);
    fs::write(&path, b"keep")?;
    Ok((TransferTarget::from_handle(&handle), path))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_removal_requires_a_fresh_review_for_a_same_length_replacement() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("session");
    let engine = Engine::with_options(
        temp.path().join("downloads"), state.clone(), offline_options(), &Default::default(),
    ).await?;
    let (changed, path) = paused_file(&engine, "episode.mkv").await?;
    let (other, other_path) = paused_file(&engine, "other.mkv").await?;
    let reviewed = engine.removal_preview_confirmed(&changed).await?;
    let other_review = engine.removal_preview_confirmed(&other).await?;
    assert_eq!((reviewed.file_count, reviewed.file_bytes), (Some(1), Some(4)));

    // Keep the original alive so its file ID cannot be reused for the replacement.
    let backup = path.with_file_name("original.mkv");
    fs::rename(&path, &backup)?;
    fs::write(&path, b"mine")?;
    let result = engine.remove_group_confirmed(
        &[changed.clone(), other.clone()], Some(&[reviewed, other_review]),
    ).await;
    assert_eq!(result.removed, [(other.id, other.hash)]);
    assert_eq!(result.errors.len(), 1);
    assert!(result.errors[0].contains(PREVIEW_CHANGED), "{:?}", result.errors);
    assert!(!other_path.exists());
    assert!(changed.resolve(&engine)?.is_paused());
    assert_eq!(fs::read(&path)?, b"mine");
    assert_eq!(fs::read(&backup)?, b"keep");
    assert!(!state.join("removals").join(format!("{}.json", changed.hash)).exists());

    let fresh = engine.removal_preview_confirmed(&changed).await?;
    assert_eq!((fresh.file_count, fresh.file_bytes), (Some(1), Some(4)));
    let result = engine.remove_group_confirmed(std::slice::from_ref(&changed), Some(&[fresh])).await;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.removed, [(changed.id, changed.hash)]);
    assert!(engine.list().is_empty());
    assert!(!path.exists());
    assert_eq!(fs::read(backup)?, b"keep");
    engine.stop().await;
    Ok(())
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_removal_survives_a_short_session_index_lock_and_preserves_files_on_a_long_lock() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let temp = tempfile::tempdir()?;
    let state = temp.path().join("session");
    let downloads = temp.path().join("downloads");
    let engine = Engine::with_options(downloads.clone(), state.clone(), offline_options(), &Default::default()).await?;
    let mut targets = Vec::new();
    let mut files = Vec::new();
    for name in ["north.txt", "south.txt"] {
        let (target, path) = paused_file(&engine, name).await?;
        targets.push(target);
        files.push(path);
    }

    let index = state.join("session.json");
    let reader = fs::File::options().read(true).share_mode(3).open(&index)?;
    let denied = engine.remove_group_confirmed(&targets[..1], None).await;
    assert!(denied.removed.is_empty() && denied.errors.len() == 1);
    assert_eq!(engine.list().len(), 2);
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    assert_eq!(saved["torrents"].as_object().unwrap().len(), 2);

    // The failed attempt may have left a scratch index for removing north.
    // Wait for the opposite edit to be staged before releasing the reader.
    targets.reverse();
    let remaining = targets[1].id.to_string();
    let scratch = index.with_extension("json.tmp");
    let release = std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            let staged = fs::read(&scratch).ok().and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok());
            if staged.as_ref().is_some_and(|db| db["torrents"].get(&remaining).is_some()
                && db["torrents"].as_object().is_some_and(|rows| rows.len() == 1)) {
                std::thread::sleep(Duration::from_millis(45));
                drop(reader);
                return true;
            }
            if started.elapsed() > Duration::from_secs(5) { return false; }
            std::thread::sleep(Duration::from_millis(3));
        }
    });
    let removed = engine.remove_group_confirmed(&targets, None).await;
    assert!(release.join().unwrap(), "The pending session index was never staged");
    assert!(removed.errors.is_empty(), "{:?}", removed.errors);
    assert_eq!(removed.removed.len(), 2);
    engine.stop().await;
    drop(engine);
    let reopened = Engine::with_options(downloads, state, offline_options(), &Default::default()).await?;
    assert!(reopened.list().is_empty());
    for file in files { assert_eq!(fs::read(file)?, b"keep"); }
    reopened.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_after_interrupted_removal_recovers_data_and_the_previous_pause_choice() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let sample = temp.path().join("muestra.bin");
    fs::write(&sample, vec![49; 32 * 1024])?;
    let meta = librqbit::create_torrent(
        &sample,
        Default::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    ).await?;
    let downloads = temp.path().join("descargas");
    let state = temp.path().join("sesión");
    let folder = downloads.join(meta.info_hash().as_string());
    fs::create_dir_all(&folder)?;
    let saved = folder.join("muestra.bin");
    fs::write(&saved, vec![49; 16 * 1024])?;
    let engine = Engine::with_options(
        downloads.clone(), state.clone(), offline_options(), &Default::default(),
    ).await?;
    let id = engine.add_bytes(meta.as_bytes()?.to_vec()).await?;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let mut removal = Engine::removal_plan(&handle)?;
    engine.session.pause_for_removal(&handle)?;
    removal.prepare(&state, None)?;
    removal.stage()?;
    assert!(!saved.exists());
    // At this commit boundary the journal exists, but the session row still
    // owns the data. A launch must undo staging and keep the transfer active.
    engine.stop().await;
    drop(handle);
    drop(engine);
    let restored = Engine::with_options(
        downloads, state, offline_options(), &Default::default(),
    ).await?;
    let handle = restored.handle(id)?;
    handle.wait_until_initialized().await?;
    assert_eq!(restored.list()[0].state, "downloading");
    assert_eq!(&fs::read(saved)?[..16 * 1024], vec![49; 16 * 1024]);
    restored.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_a_download_interrupts_an_open_http_body_waiting_for_its_next_piece() -> Result<()> {
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let seed_root = temp.path().join("seed");
        fs::create_dir(&seed_root)?;
        let sample = seed_root.join("muestra.wav");
        let size = 2 * 1024 * 1024;
        fs::write(&sample, vec![23; size])?;
        let limits = crate::bandwidth::Bandwidth {
            upload_kib: 128,
            ..Default::default()
        };
        let seed = Session::new_with_opts(
            seed_root,
            SessionOptions {
                listen: Some(ListenerOptions {
                    listen_addr: ([127, 0, 0, 1], 0).into(),
                    ..Default::default()
                }),
                ratelimits: limits.config()?,
                ..offline_options()
            },
        ).await?;
        let piece_options = librqbit::CreateTorrentOptions {
            piece_length: Some(16 * 1024),
            ..Default::default()
        };
        let (meta, seeding) = seed.create_and_serve_torrent(&sample, piece_options).await?;
        seeding.wait_until_completed().await?;
        let hash = meta.info_hash().as_string();
        let state = temp.path().join("session");
        let downloads = temp.path().join("downloads");
        let engine = Engine::with_options(
            downloads, state.clone(), offline_options(), &Default::default(),
        ).await?;
        let id = engine.add_prepared(
            meta.as_bytes()?.to_vec(), None, vec![seed.listen_addr().unwrap()], false, None,
        ).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let folder = handle.output_folder();
        fs::write(folder.join("mis notas.txt"), b"keep")?;
        let (url, observation) = engine.observed_media_url(id, 0, &hash).await?;
        let (_, prefix) = super::tests::request(&url, "GET", Some("bytes=0-63")).await?;
        assert_eq!(prefix, [23; 64]);
        let stats = handle.stats();
        assert!(stats.live.unwrap().snapshot.peer_stats.live > 0);
        assert!(stats.progress_bytes > 0 && stats.progress_bytes < size as u64);

        // Keep the download running, but stop the peer so a real HTTP body
        // stays open after its verified prefix until removal cancels the read.
        seed.pause(&seeding).await?;
        let http = reqwest::Client::builder().no_proxy().build()?;
        let mut body = http.get(&url).send().await?.error_for_status()?;
        assert!(!body.chunk().await?.context("missing verified prefix")?.is_empty());
        timeout(Duration::from_secs(4), async {
            while observation.waiting().is_none() { sleep(Duration::from_millis(10)).await; }
        }).await.context("the HTTP response never waited for a missing piece")?;
        let target = engine.transfer_target(id, &hash);
        let preview = engine.removal_preview_confirmed(&target).await?;
        assert_eq!(preview.file_count, Some(1));
        let mut stale = preview.clone();
        stale.folder = temp.path().join("old location");
        let rejected = engine.remove_group_confirmed(std::slice::from_ref(&target), Some(&[stale])).await;
        assert!(rejected.removed.is_empty() && rejected.errors.iter().any(|e| e.contains(PREVIEW_CHANGED)));
        assert!(observation.waiting().is_some());
        assert!(http.head(&url).send().await?.status().is_success());
        let start = Instant::now();
        let result = timeout(Duration::from_secs(4),
            engine.remove_group_confirmed(std::slice::from_ref(&target), Some(&[preview]))).await?;
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.removed, [(id, hash.clone())]);
        eprintln!("Confirmed removal with a stalled HTTP body took {:?}", start.elapsed());
        assert!(timeout(Duration::from_secs(2), body.bytes()).await?.is_err());
        assert!(observation.state().is_none());
        assert!(engine.handle(id).is_err());
        assert!(!folder.join("muestra.wav").exists());
        assert_eq!(fs::read(folder.join("mis notas.txt"))?, b"keep");
        let (status, _) = super::tests::request(&url, "GET", Some("bytes=0-63")).await?;
        assert!(status.starts_with("http/1.1 404"));
        assert!(!state.join("removals").join(format!("{hash}.json")).exists());
        sleep(Duration::from_millis(100)).await;
        assert!(!folder.join("muestra.wav").exists());
        engine.stop().await;
        seed.stop().await;
        Ok(())
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_player_cannot_block_another_range_or_prevent_removal() -> Result<()> {
    timeout(Duration::from_secs(30), remove_with_an_unread_response()).await?
}

async fn remove_with_an_unread_response() -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpSocket;

    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let engine = Engine::with_options(
        downloads.clone(), temp.path().join("session"),
        SessionOptions { runtime_worker_threads: Some(1), ..offline_options() },
        &Default::default(),
    ).await?;
    let mut transfers = Vec::new();
    for (name, size) in [("long.wav", 24 * 1024 * 1024), ("next.wav", 64 * 1024)] {
        let source = temp.path().join(name);
        fs::write(&source, vec![19; size])?;
        let meta = librqbit::create_torrent(&source, Default::default(),
            &librqbit::spawn_utils::BlockingSpawner::new(1)).await?;
        let hash = meta.info_hash().as_string();
        let folder = downloads.join(&hash);
        fs::create_dir_all(&folder)?;
        fs::hard_link(&source, folder.join(name))?;
        let id = engine.add_prepared(meta.as_bytes()?.to_vec(), None, vec![], true, None).await?;
        engine.handle(id)?.wait_until_initialized().await?;
        transfers.push((id, hash));
    }
    let (id, hash) = &transfers[0];
    let target = engine.transfer_target(*id, hash);
    let folder = downloads.join(hash);
    fs::write(folder.join("my notes.txt"), b"keep")?;
    let (url, player) = engine.observed_media_url(*id, 0, hash).await?;
    let endpoint = Url::parse(&url)?;
    let socket = TcpSocket::new_v4()?;
    socket.set_recv_buffer_size(4096)?;
    let addr = ([127, 0, 0, 1], endpoint.port().unwrap()).into();
    let mut slow = BufReader::new(socket.connect(addr).await?);
    let request = format!("GET {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n", endpoint.path());
    slow.get_mut().write_all(request.as_bytes()).await?;
    let mut header = String::new();
    slow.read_line(&mut header).await?;
    assert!(header.starts_with("HTTP/1.1 200"));
    loop {
        header.clear();
        ensure!(slow.read_line(&mut header).await? != 0, "missing HTTP headers");
        if header == "\r\n" { break; }
    }
    assert_eq!(slow.read_u8().await?, 19);
    // Leave the first socket unread. A seek must finish before we revoke
    // either player, even though the session only has one disk slot.
    let http = reqwest::Client::builder().no_proxy().build()?;
    let (queued_url, queued_player) = engine.observed_media_url(*id, 0, hash).await?;
    let seek = timeout(Duration::from_secs(3), async {
        http.get(&queued_url).header("Range", "bytes=0-63").send().await?.error_for_status()?.bytes().await
    }).await.context("a slow socket blocked a second range")??;
    assert_eq!(&seek[..], [19; 64]);
    assert!(queued_player.first_request().is_some());
    assert!(queued_player.waiting().is_none());
    let result = timeout(Duration::from_secs(4),
        engine.remove_group_confirmed(std::slice::from_ref(&target), None)).await?;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.removed, [(*id, hash.clone())]);
    assert!(queued_player.state().is_none());
    assert_eq!(http.head(&queued_url).send().await?.status().as_u16(), 404);
    assert!(player.state().is_none());
    assert_eq!(http.head(&url).send().await?.status().as_u16(), 404);
    let (next, next_hash) = &transfers[1];
    let (next_url, _next_player) = engine.observed_media_url(*next, 0, next_hash).await?;
    let next_bytes = timeout(Duration::from_secs(2), async {
        http.get(next_url).header("Range", "bytes=0-63").send().await?.error_for_status()?.bytes().await
    }).await.context("the unread HTTP body still owns the only read permit")??;
    assert_eq!(&next_bytes[..], [19; 64]);
    assert_eq!(fs::metadata(folder.join("long.wav"))?.len(), 24 * 1024 * 1024);
    assert_eq!(fs::read(folder.join("my notes.txt"))?, b"keep");
    drop(slow);
    engine.stop().await;
    Ok(())
}
