use super::{tests::offline_options, *};
use sha1w::{ISha1, Sha1};

const PIECE: usize = 16 * 1024;

async fn open_library(root: &Path) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("session"),
        SessionOptions { disable_trackers: false, ..offline_options() },
        &Default::default(),
    ).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paused_import_preserves_file_lengths_across_restart_and_resumes_shared_pieces() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    let seed = Session::new_with_opts(
        source.clone(),
        SessionOptions {
            listen: Some(ListenerOptions {
                listen_addr: ([127, 0, 0, 1], 0).into(),
                ..Default::default()
            }),
            ..offline_options()
        },
    ).await?;
    let tracker = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/announce", tracker.local_addr()?);
    let mut announce = b"d8:intervali60e5:peers6:".to_vec();
    announce.extend([127, 0, 0, 1]);
    announce.extend(seed.listen_addr().unwrap().port().to_be_bytes());
    announce.push(b'e');
    let service = axum::Router::new().fallback(move || {
        let reply = announce.clone();
        async move { reply }
    });
    let tracker_task = tokio::spawn(async move { axum::serve(tracker, service).await });

    // A complete file, a short file, and an excluded file sharing the last
    // selected piece. The first piece is already verified on the destination.
    let a = vec![19; PIECE];
    let b = vec![23; PIECE + 3];
    let c = vec![31; PIECE];
    let mut torrent = format!(
        "d8:announce{}:{}4:infod5:filesld6:lengthi{}e4:pathl5:a.binee\
         d6:lengthi{}e4:pathl5:b.bineed6:lengthi{}e4:pathl5:c.bineee\
         4:name5:Atlas12:piece lengthi{PIECE}e6:pieces80:",
        url.len(), url, a.len(), b.len(), c.len(),
    ).into_bytes();
    for bytes in [a.as_slice(), b.as_slice(), c.as_slice()].concat().chunks(PIECE) {
        let mut hasher = Sha1::new();
        hasher.update(bytes);
        torrent.extend_from_slice(&hasher.finish());
    }
    torrent.extend_from_slice(b"ee");
    let hash = librqbit::torrent_from_bytes(&torrent)?.info_hash.as_string();
    for (name, bytes) in [("a.bin", &a), ("b.bin", &b), ("c.bin", &c)] {
        fs::write(source.join(name), bytes)?;
    }
    let seeder = seed.add_torrent(AddTorrent::from_bytes(torrent.clone()), Some(AddTorrentOptions {
        output_folder: Some(source.to_str().unwrap().to_owned()),
        overwrite: true, paused: true, ..Default::default()
    })).await?.into_handle().unwrap();
    seeder.wait_until_initialized().await?;
    assert!(seeder.stats().finished);
    seed.unpause(&seeder).await?;

    let engine = open_library(temp.path()).await?;
    let folder = engine.default_folder().join(&hash);
    fs::create_dir_all(&folder)?;
    let longer = [a.as_slice(), b"local suffix"].concat();
    fs::write(folder.join("a.bin"), &longer)?;
    fs::write(folder.join("b.bin"), &b[..17])?;
    let id = engine.add_prepared(torrent, None, vec![], true, Some(vec![0, 1])).await?;
    let check_paused = |handle: &ManagedTorrent| -> Result<()> {
        assert!(matches!(handle.stats().state, TorrentStatsState::Paused));
        assert_eq!(handle.only_files(), Some(vec![0, 1]));
        assert_eq!(handle.stats().progress_bytes, PIECE as u64);
        // b.bin has 17 bytes on disk, but its own first piece is missing.
        assert!(handle.file_byte_verified(0, 0));
        assert!(!handle.file_byte_verified(1, 0));
        assert!(!handle.file_byte_verified(2, 0));
        assert_eq!(fs::read(folder.join("a.bin"))?, longer);
        assert_eq!(fs::read(folder.join("b.bin"))?, &b[..17]);
        assert_eq!(fs::metadata(folder.join("c.bin"))?.len(), 0);
        Ok(())
    };
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    check_paused(&handle)?;
    engine.stop().await;
    drop(handle);
    drop(engine);

    let engine = open_library(temp.path()).await?;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    check_paused(&handle)?;
    engine.resume(id).await?;
    tokio::time::timeout(Duration::from_secs(20), handle.wait_until_completed()).await??;
    assert_eq!(fs::read(folder.join("b.bin"))?, b);
    assert_eq!(fs::read(folder.join("c.bin"))?, &c[..PIECE - 3]);
    assert!(handle.file_byte_verified(1, 0) && handle.file_byte_verified(2, 0));
    assert!(!handle.file_byte_verified(2, PIECE as u64 - 1));
    assert_eq!(handle.only_files(), Some(vec![0, 1]));
    engine.stop().await;
    seed.stop().await;
    tracker_task.abort();
    Ok(())
}
