use super::{MIN_PIECE, Plan, build, scan, seed_storage, seed_storage_monitored};
use crate::engine::{
    Engine,
    seed::{SEED_BUSY, SeedFailure, SeedStatus},
    tests::offline_options,
};
use anyhow::Result;
use librqbit::{
    AddTorrent, AddTorrentOptions, ListenerOptions, ManagedTorrent, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStatsState, torrent_from_bytes,
};
use std::{
    fs,
    path::Path,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    sync::watch,
    time::{sleep, timeout},
};
use url::Url;

const WAIT: Duration = Duration::from_secs(15);

fn published(path: &Path, trackers: &[Url]) -> (Arc<Plan>, Vec<u8>) {
    let cancel = AtomicBool::new(false);
    let plan = scan(path, &cancel, |_| {}).unwrap();
    let bytes = build(&plan, None, !trackers.is_empty(), trackers, &cancel, |_| {}).unwrap();
    (Arc::new(plan), bytes)
}

fn loopback() -> ListenerOptions {
    ListenerOptions { listen_addr: ([127, 0, 0, 1], 0).into(), ..Default::default() }
}

async fn receive(
    source: &Session, bytes: Vec<u8>, target: &Path,
) -> Result<(Arc<Session>, Arc<ManagedTorrent>)> {
    let peer = source.listen_addr().unwrap();
    assert!(peer.ip().is_loopback());
    let receiver = Session::new_with_opts(target.to_owned(), offline_options()).await?;
    let handle = receiver.add_torrent(AddTorrent::from_bytes(bytes), Some(AddTorrentOptions {
        output_folder: Some(target.to_str().unwrap().to_owned()),
        initial_peers: Some(vec![peer]),
        ..Default::default()
    })).await?.into_handle().unwrap();
    Ok((receiver, handle))
}

async fn expect_refusal(
    engine: &Engine, plan: &Arc<Plan>, bytes: &[u8], reason: SeedFailure,
) -> Result<()> {
    let (send, receive) = watch::channel(SeedStatus::Checking(0));
    timeout(WAIT, engine.share_created(plan.clone(), Arc::new(bytes.to_vec()), send)).await?;
    assert_eq!(*receive.borrow(), SeedStatus::Stopped(reason));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn closing_creator_releases_the_hash_and_duplicates_cannot_replace_private_trackers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("Original.bin");
    fs::write(&source, b"sample")?;
    let tracker = TcpListener::bind("127.0.0.1:0").await?;
    let other = TcpListener::bind("127.0.0.1:0").await?;
    let url = Url::parse(&format!("http://{}/announce", tracker.local_addr()?))?;
    let alt = Url::parse(&format!("http://{}/announce", other.local_addr()?))?;
    let (plan, bytes) = published(&source, std::slice::from_ref(&url));
    let (_, duplicate) = published(&source, &[alt]);
    let hash = torrent_from_bytes(&bytes)?.info_hash;
    assert_eq!(torrent_from_bytes(&duplicate)?.info_hash, hash);
    let engine = Arc::new(Engine::with_options(
        tmp.path().join("Library"), tmp.path().join("State"),
        SessionOptions { disable_trackers: false, ..offline_options() },
        &Default::default(),
    ).await?);
    let (_, isolated) = published(&source, &[]);
    expect_refusal(&engine, &plan, &isolated, SeedFailure::NoDiscovery).await?;

    let (send, mut receive) = watch::channel(SeedStatus::Checking(0));
    let worker = engine.clone();
    let inventory = plan.clone();
    let metadata = Arc::new(bytes.clone());
    let task = tokio::spawn(async move { worker.share_created(inventory, metadata, send).await });
    let status = *timeout(WAIT, receive.wait_for(|s| !matches!(s, SeedStatus::Checking(_)))).await??;
    assert!(matches!(status, SeedStatus::Sharing { .. }));
    let (_connection, _) = timeout(WAIT, tracker.accept()).await??;
    expect_refusal(&engine, &plan, &duplicate, SeedFailure::Duplicate).await?;
    let error = engine.add_prepared(duplicate.clone(), None, vec![], true, None).await.unwrap_err();
    assert_eq!(error.to_string(), SEED_BUSY);
    assert!(engine.list().is_empty());
    assert!(engine.session.has_temporary_seed(hash));
    assert!(matches!(*receive.borrow(), SeedStatus::Sharing { .. }));

    // Closing the creator drops the only status receiver. No explicit stop
    // call is made from the window close path.
    drop(receive);
    timeout(WAIT, task).await??;
    assert!(!engine.session.has_temporary_seed(hash));
    let id = engine.add_prepared(bytes, None, vec![], true, None).await?;
    let handle = engine.handle(id)?;
    timeout(WAIT, handle.wait_until_initialized()).await??;
    expect_refusal(&engine, &plan, &duplicate, SeedFailure::Duplicate).await?;
    assert!(matches!(handle.stats().state, TorrentStatsState::Paused));
    assert_eq!(engine.tracker_list(id)?.urls, [url.to_string()]);
    assert!(timeout(Duration::from_millis(200), other.accept()).await.is_err());
    engine.stop().await;
    assert_eq!(fs::read(source)?, b"sample");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_reads_originals_across_file_boundaries_without_creating_a_library_copy() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("Source");
    let downloads = tmp.path().join("Library");
    let state = tmp.path().join("Session");
    let target = tmp.path().join("Receiver");
    for folder in [&source, &downloads, &state, &target] {
        fs::create_dir(folder)?;
    }
    fs::create_dir(source.join("Part 2"))?;
    let files = [
        ("Atlas.bin", vec![7; MIN_PIECE as usize - 19]),
        ("Part 2/Atlas.bin", vec![13; MIN_PIECE as usize + 82]),
    ];
    for (name, contents) in &files {
        fs::write(source.join(name), contents)?;
    }
    fs::write(source.join(".notes"), b"excluded")?;
    let (plan, bytes) = published(&source, &[]);
    let hash = torrent_from_bytes(&bytes)?.info_hash;
    // A leftover resume map for the same hash must not be read, cleared or updated.
    let bitmap = state.join(format!("{}.bitv", hash.as_string()));
    fs::write(&bitmap, [0x40])?;
    let session = Session::new_with_opts(downloads.clone(), SessionOptions {
        listen: Some(loopback()),
        fastresume: true,
        persistence: Some(SessionPersistenceConfig::Json { folder: Some(state.clone()) }),
        ..offline_options()
    }).await?;
    let mut seed = session.prepare_seed(bytes.clone(), seed_storage(plan.clone())).await?;
    assert!(session.has_temporary_seed(hash));
    assert!(session.get(hash.into()).is_none());
    assert!(session.with_torrents(|items| items.next().is_none()));
    assert!(session.prepare_seed(bytes.clone(), seed_storage(plan.clone())).await.is_err());
    let add = || session.add_torrent(AddTorrent::from_bytes(bytes.clone()), Some(AddTorrentOptions {
        paused: true, ..Default::default()
    }));
    assert!(add().await.is_err());
    timeout(WAIT, seed.start()).await??;
    assert!(matches!(seed.stats().state, TorrentStatsState::Live));
    assert!(seed.stats().finished);

    let (receiver, download) = receive(&session, bytes.clone(), &target).await?;
    timeout(WAIT, download.wait_until_completed()).await??;
    assert_eq!(download.stats().progress_bytes, plan.total);
    assert!(seed.stats().uploaded_bytes >= plan.total);
    for (name, contents) in &files {
        assert_eq!(fs::read(target.join(name))?.as_slice(), contents.as_slice());
    }
    assert!(!target.join(".notes").exists());
    assert_eq!(fs::read_dir(&downloads)?.count(), 0);
    assert_eq!(fs::read_dir(&state)?.count(), 1);
    assert_eq!(fs::read(&bitmap)?, [0x40]);

    drop(seed);
    assert!(!session.has_temporary_seed(hash));
    assert_eq!(fs::read_dir(&state)?.count(), 1);
    assert_eq!(fs::read(&bitmap)?, [0x40]);
    // A fresh import owns independent storage and now reserves the hash itself.
    let managed = add().await?.into_handle().unwrap();
    timeout(WAIT, managed.wait_until_initialized()).await??;
    assert!(matches!(managed.stats().state, TorrentStatsState::Paused));
    assert!(session.prepare_seed(bytes.clone(), seed_storage(plan)).await.is_err());
    assert!(Arc::ptr_eq(&managed, &session.get(hash.into()).unwrap()));
    tokio::join!(session.stop(), receiver.stop());
    for (name, contents) in &files {
        assert_eq!(fs::read(source.join(name))?.as_slice(), contents.as_slice());
    }
    assert_eq!(fs::read(source.join(".notes"))?, b"excluded");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_after_verification_stops_the_first_peer_read_before_upload() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("Original.bin");
    let target = tmp.path().join("Receiver");
    fs::create_dir(&target)?;
    fs::write(&source, b"old data")?;
    let (plan, bytes) = published(&source, &[]);
    let fault = Arc::new(AtomicBool::new(false));
    let session = Session::new_with_opts(tmp.path().join("Library"), SessionOptions {
        listen: Some(loopback()), ..offline_options()
    }).await?;
    let mut seed = session.prepare_seed(bytes.clone(), seed_storage_monitored(plan, fault.clone())).await?;
    timeout(WAIT, seed.start()).await??;
    assert!(!fault.load(Ordering::Acquire));
    fs::write(&source, b"new data")?;
    let (receiver, download) = receive(&session, bytes, &target).await?;
    timeout(WAIT, async {
        while !fault.load(Ordering::Acquire) {
            sleep(Duration::from_millis(10)).await;
        }
    }).await?;
    assert_eq!(seed.stats().uploaded_bytes, 0);
    assert!(!download.stats().finished);
    drop(seed);
    tokio::join!(session.stop(), receiver.stop());
    assert_eq!(fs::read(source)?, b"new data");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_private_source_announces_only_after_start_and_a_complete_piece_check() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("Origin.bin");
    let downloads = tmp.path().join("Library");
    fs::create_dir(&downloads)?;
    let tracker = TcpListener::bind("127.0.0.1:0").await?;
    let trackers = [Url::parse(&format!("http://{}/announce", tracker.local_addr()?))?];
    let session = Session::new_with_opts(downloads, SessionOptions {
        disable_trackers: false, ..offline_options()
    }).await?;
    fs::write(&source, b"old data")?;
    let (old_plan, old_bytes) = published(&source, &trackers);
    fs::write(&source, b"new data")?;
    let (new_plan, bytes) = published(&source, &trackers);
    // Detect both stale file identities and valid current files whose contents
    // no longer match the original piece table. Neither may reach the tracker.
    for plan in [old_plan, new_plan.clone()] {
        if let Ok(mut seed) = session.prepare_seed(old_bytes.clone(), seed_storage(plan)).await {
            assert!(timeout(WAIT, seed.start()).await?.is_err());
        }
    }
    assert_eq!(fs::read(&source)?, b"new data");
    let cancelled = session.prepare_seed(bytes.clone(), seed_storage(new_plan.clone())).await?;
    drop(cancelled);
    let mut seed = session.prepare_seed(bytes, seed_storage(new_plan)).await?;
    assert!(timeout(Duration::from_millis(200), tracker.accept()).await.is_err());
    timeout(WAIT, seed.start()).await??;
    let (stream, _) = timeout(WAIT, tracker.accept()).await??;
    let mut request = String::new();
    timeout(WAIT, BufReader::new(stream).read_line(&mut request)).await??;
    let query = request.split_ascii_whitespace().nth(1).unwrap().strip_prefix("/announce?").unwrap();
    assert!(query.split('&').any(|field| field == "left=0"));
    assert!(query.split('&').any(|field| field == "downloaded=8"));
    drop(seed);
    session.stop().await;
    assert_eq!(fs::read(&source)?, b"new data");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_saved_torrent_keeps_its_hash_and_recovery_record() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("Original.bin");
    let downloads = tmp.path().join("Library");
    let state = tmp.path().join("State");
    fs::create_dir(&downloads)?;
    fs::create_dir(&state)?;
    fs::write(&source, b"data")?;
    let (plan, bytes) = published(&source, &[]);
    let hash = torrent_from_bytes(&bytes)?.info_hash;
    let original = serde_json::to_vec(&serde_json::json!({"torrents": {"7": {
        "info_hash": hash.as_string(), "trackers": [], "is_paused": true,
        "output_folder": downloads.join(hash.as_string()), "output_folder_initialized": true
    }}}))?;
    let index = state.join("session.json");
    fs::write(&index, &original)?;
    let session = Session::new_with_opts(downloads, SessionOptions {
        persistence: Some(SessionPersistenceConfig::Json { folder: Some(state.clone()) }),
        ..offline_options()
    }).await?;
    assert_eq!(session.unavailable_torrents(), [(7, hash)]);
    assert!(session.prepare_seed(bytes, seed_storage(plan)).await.is_err());
    assert_eq!(session.unavailable_torrents(), [(7, hash)]);
    session.stop().await;
    assert_eq!(fs::read(index)?, original);
    assert_eq!(fs::read_dir(state)?.count(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_empty_file_blocks_sharing_even_when_every_piece_is_present() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().join("Album");
    fs::create_dir(&folder)?;
    fs::write(folder.join("data"), b"original")?;
    let empty = folder.join("empty");
    fs::write(&empty, [])?;
    let (plan, bytes) = published(&folder, &[]);
    fs::remove_file(&empty)?;
    let session = Session::new_with_opts(tmp.path().join("library"), offline_options()).await?;
    let mut seed = session.prepare_seed(bytes, seed_storage(plan)).await?;
    assert!(timeout(WAIT, seed.start()).await?.is_err());
    assert!(!empty.exists());
    assert_eq!(seed.stats().uploaded_bytes, 0);
    drop(seed);
    session.stop().await;
    Ok(())
}
