use super::{Engine, tests::offline_options};
use anyhow::Result;
use librqbit::{CreateTorrentOptions, ListenerOptions, ManagedTorrent, SessionOptions};
use std::{fs, net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

const PIECE: usize = 16 * 1024;
const WAIT: Duration = Duration::from_secs(15);

async fn library(root: &Path, listen: bool) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("state"),
        SessionOptions {
            listen: listen.then(|| ListenerOptions {
                listen_addr: ([127, 0, 0, 1], 0).into(),
                ..Default::default()
            }),
            ..offline_options()
        },
        &Default::default(),
    ).await
}

fn peer(engine: &Engine) -> SocketAddr {
    let addr = engine.session.listen_addr().unwrap();
    assert!(addr.ip().is_loopback());
    addr
}

async fn complete(engine: &Engine, bytes: &[u8], peers: Vec<SocketAddr>) -> Result<Arc<ManagedTorrent>> {
    let id = engine.add_prepared(bytes.to_vec(), None, peers, false, None).await?;
    let handle = engine.handle(id)?;
    timeout(WAIT, handle.wait_until_completed()).await??;
    Ok(handle)
}

async fn wait_for_upload(handle: &ManagedTorrent, size: u64) -> Result<()> {
    // The receiving peer can finish the piece before the sender's write callback runs.
    timeout(WAIT, async {
        while handle.payload_totals().1 < size {
            sleep(Duration::from_millis(10)).await;
        }
    }).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_peer_bytes_survive_checks_pauses_and_restart_until_this_transfer_is_removed() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let source = root.join("recording.bin");
    let data = vec![27u8; PIECE + 169];
    let size = data.len() as u64;
    let tail = size - PIECE as u64;
    fs::write(&source, &data)?;
    let meta = librqbit::create_torrent(
        &source,
        CreateTorrentOptions { piece_length: Some(PIECE as u32), ..Default::default() },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    ).await?;
    let hash = meta.info_hash().as_string();
    let bytes = meta.as_bytes()?.to_vec();
    let origin = library(&root.join("origin"), true).await?;
    let profile = root.join("relay");
    let relay = library(&profile, true).await?;
    let sink = library(&root.join("sink"), false).await?;
    let prior = relay.default_folder().join(&hash);
    fs::create_dir_all(&prior)?;
    fs::write(prior.join("recording.bin"), &data[..PIECE])?;
    let full = origin.default_folder().join(&hash);
    fs::create_dir_all(&full)?;
    fs::copy(&source, full.join("recording.bin"))?;

    let seed = complete(&origin, &bytes, vec![]).await?;
    assert_eq!(seed.payload_totals(), (0, 0));
    let middle = complete(&relay, &bytes, vec![peer(&origin)]).await?;
    let id = middle.id();
    wait_for_upload(&seed, tail).await?;
    assert_eq!(seed.payload_totals(), (0, tail));
    assert_eq!(middle.payload_totals(), (tail, 0));

    // A failed checkpoint must preserve the old index and leave the delta pending.
    let index = profile.join("state/session.json");
    let blocked = index.with_extension("json.tmp");
    let original = fs::read(&index)?;
    fs::create_dir(&blocked)?;
    assert!(relay.session.checkpoint_payload_totals().await.is_err());
    assert_eq!(fs::read(&index)?, original);
    assert_eq!(middle.payload_totals(), (tail, 0));
    fs::remove_dir(&blocked)?;
    relay.session.checkpoint_payload_totals().await?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    assert_eq!(saved["torrents"][id.to_string()]["payload_received"], tail);
    fs::create_dir(&blocked)?;
    relay.session.checkpoint_payload_totals().await?;
    fs::remove_dir(&blocked)?;

    relay.pause(id).await?;
    assert_eq!(middle.payload_totals(), (tail, 0));
    assert_eq!(relay.recheck(id, &hash).await?.verified_bytes, size);
    assert_eq!(middle.payload_totals(), (tail, 0));
    relay.resume(id).await?;
    let last = complete(&sink, &bytes, vec![peer(&relay)]).await?;
    wait_for_upload(&middle, size).await?;
    assert_eq!(last.payload_totals(), (size, 0));
    assert_eq!(middle.payload_totals(), (tail, size));
    assert_eq!(fs::read(last.output_folder().join("recording.bin"))?, data);

    // No explicit checkpoint after the upload. Shutdown must persist both directions.
    tokio::join!(origin.stop(), relay.stop(), sink.stop());
    drop((middle, relay, seed, origin, last, sink));
    let restored = library(&profile, false).await?;
    let old = restored.handle(id)?;
    timeout(WAIT, old.wait_until_initialized()).await??;
    assert_eq!(old.payload_totals(), (tail, size));
    assert_eq!((restored.traffic().received, restored.traffic().sent), (0, 0));
    restored.remove(id).await?;
    let replacement = complete(&restored, &bytes, vec![]).await?;
    assert_eq!(replacement.id(), id);
    assert_eq!(replacement.info_hash(), old.info_hash());
    assert!(!Arc::ptr_eq(&old, &replacement));
    restored.session.checkpoint_payload_totals().await?;
    assert_eq!(replacement.payload_totals(), (0, 0));
    restored.stop().await;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    let record = &saved["torrents"][id.to_string()];
    assert!(record.is_object());
    assert!(record.get("payload_received").is_none() && record.get("payload_sent").is_none());
    Ok(())
}

#[tokio::test]
async fn legacy_torrents_start_at_zero_beside_large_saved_counters() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = library(tmp.path(), false).await?;
    let mut ids = vec![];
    for name in ["first", "second"] {
        let bytes = format!(
            "d4:infod6:lengthi5e4:name{}:{name}12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee",
            name.len()
        );
        let id = engine.add_prepared(bytes.into_bytes(), None, vec![], true, None).await?;
        timeout(WAIT, engine.handle(id)?.wait_until_initialized()).await??;
        ids.push(id);
    }
    engine.stop().await;
    drop(engine);
    let index = tmp.path().join("state/session.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    let old = &saved["torrents"][ids[0].to_string()];
    assert!(old.is_object() && old.get("payload_received").is_none() && old.get("payload_sent").is_none());
    let large = &mut saved["torrents"][ids[1].to_string()];
    let counts = (1u64 << 40, (1u64 << 42) + 1);
    large["payload_received"] = counts.0.into();
    large["payload_sent"] = counts.1.into();
    fs::write(&index, serde_json::to_vec(&saved)?)?;

    let engine = library(tmp.path(), false).await?;
    for (&id, totals) in ids.iter().zip([(0, 0), counts]) {
        let handle = engine.handle(id)?;
        timeout(WAIT, handle.wait_until_initialized()).await??;
        assert!(handle.is_paused());
        assert_eq!(handle.payload_totals(), totals);
    }
    let blocked = index.with_extension("json.tmp");
    fs::create_dir(&blocked)?;
    engine.session.checkpoint_payload_totals().await?;
    fs::remove_dir(&blocked)?;
    engine.stop().await;
    let after: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    assert_eq!(after["torrents"], saved["torrents"]);
    Ok(())
}
