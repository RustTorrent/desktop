use super::{tests::offline_options, *};
use tokio::time::timeout;

const PIECE: usize = 16 * 1024;

#[cfg(windows)]
#[test]
fn a_quota_on_the_library_names_the_index_that_could_not_be_saved() {
    let cause = std::io::Error::from_raw_os_error(1295);
    let error = anyhow::Error::new(cause).context(librqbit::PersistenceWriteError);
    assert_eq!(metainfo_recovery::library_write_error(error).to_string(),
        "Se ha alcanzado la cuota de almacenamiento de la biblioteca. Libera espacio o amplía la cuota para guardar el índice.");
}

fn private_torrent(name: &str) -> Vec<u8> {
    format!("d4:infod6:lengthi1e4:name{}:{name}12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrst7:privatei1eee", name.len()).into_bytes()
}

fn with_trackers(metadata: &[u8], urls: &[&str]) -> Vec<u8> {
    let mut bytes = format!("d8:announce{}:{}13:announce-listl", urls[0].len(), urls[0]).into_bytes();
    for url in urls {
        bytes.extend_from_slice(format!("l{}:{url}e", url.len()).as_bytes());
    }
    bytes.push(b'e');
    bytes.extend_from_slice(&metadata[1..]);
    bytes
}

async fn open(downloads: &Path, state: &Path) -> Result<Engine> {
    Engine::with_options(downloads.into(), state.into(),
        SessionOptions { fastresume: true, disable_trackers: false, ..offline_options() },
        &Default::default()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn damaged_missing_and_swapped_torrents_open_independently_without_discovery() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    fs::create_dir(&downloads)?;
    fs::create_dir(&state)?;
    let tracker = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tracker_url = format!("http://{}/announce", tracker.local_addr()?);
    let originals = ["missing.txt", "short.txt", "swapped.txt", "healthy.txt"].map(private_torrent);
    let hashes = originals.each_ref().map(|bytes| librqbit::torrent_from_bytes(bytes).unwrap().info_hash);
    let mut records = serde_json::Map::new();
    for (id, hash) in hashes.iter().enumerate() {
        let folder = downloads.join(hash.as_string());
        let urls = if id == 3 {vec![]} else {vec![tracker_url.clone()]};
        records.insert(id.to_string(), serde_json::json!({
            "info_hash": hash.as_string(), "trackers": urls, "use_saved_trackers": true,
            "output_folder": folder, "is_paused": true, "only_files": [0],
            "output_folder_initialized": true
        }));
        if id == 3 { fs::create_dir(&folder)?; }
    }
    let index = state.join("session.json");
    fs::write(&index, serde_json::to_vec(&serde_json::json!({"torrents": records}))?)?;
    let before = fs::read(&index)?;
    let cache = |id: usize| state.join(format!("{}.torrent", hashes[id].as_string()));
    fs::write(cache(1), b"d4:infod6:le")?;
    fs::write(cache(2), &originals[3])?;
    fs::write(cache(3), &originals[3])?;

    let engine = timeout(Duration::from_secs(5), open(&downloads, &state)).await??;
    engine.handle(3)?.wait_until_initialized().await?;
    assert_eq!(engine.list().iter().map(|r| r.id).collect::<Vec<_>>(), [3]);
    assert_eq!(engine.session.unavailable_torrents(), [(0, hashes[0]), (1, hashes[1]), (2, hashes[2])]);
    assert!(timeout(Duration::from_millis(120), tracker.accept()).await.is_err());
    assert!(engine.session.repair_torrent_metadata(2, hashes[2], originals[3].clone().into(), false).await.is_err());
    assert!(engine.session.repair_torrent_metadata(2, hashes[0], originals[0].clone().into(), false).await.is_err());
    assert_eq!(fs::read(cache(2))?, originals[3]);
    assert_eq!(fs::read(index)?, before);
    for hash in &hashes[..3] {
        assert!(!downloads.join(hash.as_string()).exists());
    }
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn local_repair_restores_saved_choices_and_verifies_the_original_files() -> Result<()> {
    for (offline_folder, queued, paused) in [(false, false, true), (true, true, true), (false, true, false)] {
        let temp = tempfile::tempdir()?;
        let downloads = temp.path().join("downloads");
        let state = temp.path().join("state");
        let source = temp.path().join("collection");
        fs::create_dir(&source)?;
        fs::write(source.join("coast.bin"), vec![23; 2 * PIECE])?;
        fs::write(source.join("other.bin"), vec![42; PIECE])?;
        let torrent = librqbit::create_torrent(&source, librqbit::CreateTorrentOptions {
            piece_length: Some(PIECE as u32), ..Default::default()
        }, &librqbit::spawn_utils::BlockingSpawner::new(1)).await?;
        let bytes = torrent.as_bytes()?;
        let hash = torrent.info_hash();
        let wanted = crate::imports::preview(&bytes).unwrap().files.into_iter().find(|f| f.path == "coast.bin").unwrap().index;
        let choices = Some(vec![wanted]);
        let engine = open(&downloads, &state).await?;
        if queued && paused { engine.set_queue_limit(1).await?; }
        let folder = downloads.join(hash.as_string());
        fs::create_dir(&folder)?;
        fs::write(folder.join("coast.bin"), vec![23; PIECE])?;
        let id = engine.import_with_priorities(bytes.to_vec(), None, vec![], paused, choices.clone(),
            [(wanted, FilePriority::High)].into()).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        engine.stop().await;
        drop(engine);
        let cache = state.join(format!("{}.torrent", hash.as_string()));
        fs::remove_file(&cache)?;
        fs::write(state.join(format!("{}.bitv", hash.as_string())), [0xe0])?;
        let unmounted = temp.path().join("unmounted");
        if offline_folder { fs::rename(&folder, &unmounted)?; }

        let engine = open(&downloads, &state).await?;
        assert_eq!(engine.session.unavailable_torrents(), [(id, hash)]);
        assert_eq!(engine.session.unavailable_torrent_name(id, hash).as_deref(), Some("collection"));
        if queued && !paused { engine.set_queue_limit(1).await?; }
        // A temporarily unwritable metadata destination must keep the offer to retry.
        fs::create_dir(&cache)?;
        let failure = engine.session.repair_torrent_metadata(id, hash, bytes.clone(), queued).await;
        assert!(failure.err().is_some_and(|e| e.downcast_ref::<librqbit::PersistenceWriteError>().is_some()));
        assert!(engine.handle(id).is_err());
        assert_eq!(engine.session.unavailable_torrents(), [(id, hash)]);
        fs::remove_dir(&cache)?;
        fs::write(state.join(format!("{}.bitv", hash.as_string())), [0xe0])?;
        // Reopening the original through the ordinary import route must use the saved destination,
        // file selection, priority and run intent, even when different defaults are supplied.
        let result = engine.import_prepared(bytes.to_vec(), Some(source.clone()), vec![], false, None).await?;
        assert_eq!(result.id, id);
        assert!(!result.created);
        assert!(engine.session.unavailable_torrents().is_empty());
        assert_eq!(fs::read(&cache)?, bytes);
        assert_eq!(engine.handle(id)?.storage_restore_failed(), offline_folder);
        if offline_folder {
            assert!(!folder.exists());
            fs::rename(&unmounted, &folder)?;
            engine.retry(id, &hash.as_string()).await?;
        }
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        if !paused {
            timeout(Duration::from_secs(5), async {
                while handle.is_paused() { tokio::time::sleep(Duration::from_millis(25)).await; }
            }).await?;
        }
        assert_eq!(handle.is_paused(), paused);
        assert_eq!(handle.output_folder(), dunce::canonicalize(&folder)?);
        assert_eq!(handle.only_files(), choices);
        assert_eq!(handle.file_priority(wanted), FilePriority::High);
        assert_eq!(handle.stats().progress_bytes, PIECE as u64);
        drop(handle);
        engine.stop().await;
        drop(engine);
        let engine = open(&downloads, &state).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        if !paused {
            timeout(Duration::from_secs(5), async {
                while handle.is_paused() { tokio::time::sleep(Duration::from_millis(25)).await; }
            }).await?;
        }
        assert_eq!(handle.is_paused(), paused);
        assert_eq!(handle.only_files(), choices);
        assert_eq!(handle.stats().progress_bytes, PIECE as u64);
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_adds_allocate_distinct_ids_with_one_storage_worker() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let downloads = temp.path().join("downloads");
    fs::create_dir(&downloads)?;
    let session = Session::new_with_opts(downloads.clone(), SessionOptions {
        runtime_worker_threads: Some(1),
        persistence: Some(SessionPersistenceConfig::Json { folder: Some(state.clone()) }),
        ..offline_options()
    }).await?;
    let add = |name| {
        let bytes = private_torrent(name);
        let hash = librqbit::torrent_from_bytes(&bytes).unwrap().info_hash;
        session.add_torrent(AddTorrent::from_bytes(bytes), Some(AddTorrentOptions {
            paused: true, sub_folder: Some(hash.as_string()), ..Default::default()
        }))
    };
    let (left, right) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(add("first.txt"), add("second.txt"))
    }).await??;
    let handles = [left.into_handle().unwrap(), right.into_handle().unwrap()];
    assert_ne!(handles[0].id(), handles[1].id());
    for handle in &handles { handle.wait_until_initialized().await?; }
    let expected = handles.map(|h| (h.id(), h.info_hash()));
    session.stop().await;
    drop(session);
    let restored = open(&downloads, &state).await?;
    for (id, hash) in expected {
        let handle = restored.handle(id)?;
        assert_eq!(handle.info_hash(), hash);
        handle.wait_until_initialized().await?;
    }
    restored.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repairing_a_private_legacy_row_preserves_its_trackers_and_requested_id() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    fs::create_dir(&downloads)?;
    fs::create_dir(&state)?;
    let primary = "http://127.0.0.1:1/primary";
    let backup = "http://127.0.0.1:2/backup";
    let previous = "http://127.0.0.1:3/older";
    let extra = "http://127.0.0.1:4/other";
    let bytes = with_trackers(&private_torrent("saved.bin"), &[extra, primary, backup]);
    let hash = librqbit::torrent_from_bytes(&bytes)?.info_hash;
    let folder = downloads.join(hash.as_string());
    fs::create_dir(&folder)?;
    let record = serde_json::json!({
        "info_hash": hash.as_string(), "trackers": [backup, previous, primary],
        "output_folder": folder, "is_paused": true, "output_folder_initialized": true
    });
    fs::write(state.join("session.json"), serde_json::to_vec(&serde_json::json!({
        "torrents": {"7": record, "18": record}
    }))?)?;
    let engine = open(&downloads, &state).await?;
    assert_eq!(engine.session.unavailable_torrents(), [(7, hash), (18, hash)]);
    let handle = engine.session.repair_torrent_metadata(18, hash, bytes.clone().into(), false).await?;
    handle.wait_until_initialized().await?;
    assert_eq!(handle.id(), 18);
    assert_eq!(engine.tracker_list(18)?.urls, [primary, backup, previous]);
    assert!(engine.session.repair_torrent_metadata(7, hash, bytes.into(), false).await.is_err());
    assert!(engine.handle(7).is_err());
    assert_eq!(engine.session.unavailable_torrents(), [(7, hash)]);
    engine.stop().await;
    Ok(())
}
