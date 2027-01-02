use super::{Engine, ImportAttempt, ImportResult, TransferLimitEdit, import_space::ImportApproval, tests::offline_options};
use anyhow::{Context, Result};
use librqbit::{CreateTorrentOptions, ListenerOptions, ManagedTorrent, SessionOptions, limits::LimitsConfig};
use std::{fs, net::SocketAddr, num::NonZeroU32, path::Path, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(15);
const PIECE: usize = 16 * 1024;

async fn open(root: &Path, listen: bool) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("session"),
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

async fn source_bytes(engine: &Engine, name: &str, local_pieces: usize) -> Result<Vec<u8>> {
    let source = engine.default_folder().join(name);
    let data = [vec![14; PIECE], vec![75; PIECE]].concat();
    fs::write(&source, &data)?;
    let meta = librqbit::create_torrent(
        &source,
        CreateTorrentOptions { piece_length: Some(PIECE as u32), ..Default::default() },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    ).await?;
    if local_pieces > 0 {
        let folder = engine.default_folder().join(meta.info_hash().as_string());
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(name), &data[..local_pieces * PIECE])?;
    }
    Ok(meta.as_bytes()?.to_vec())
}

async fn add(
    engine: &Engine, name: &str, local_pieces: usize, paused: bool, peer: Option<&Engine>,
) -> Result<Arc<ManagedTorrent>> {
    let bytes = source_bytes(engine, name, local_pieces).await?;
    let peers: Vec<SocketAddr> = peer.into_iter().map(|peer| {
        let addr = peer.session.listen_addr().unwrap();
        assert!(addr.ip().is_loopback());
        addr
    }).collect();
    let id = engine.add_prepared(bytes, None, peers, paused, None).await?;
    let handle = engine.handle(id)?;
    timeout(WAIT, handle.wait_until_initialized()).await??;
    if !paused && (local_pieces == 2 || peer.is_some()) {
        timeout(WAIT, handle.wait_until_completed()).await??;
    }
    Ok(handle)
}

async fn import(
    engine: &Engine, bytes: &[u8], paused: bool, target: u16, peers: Vec<SocketAddr>,
) -> Result<ImportResult> {
    let preview = crate::imports::preview(bytes).map_err(anyhow::Error::msg)?;
    let approval = ImportApproval {
        demand: Arc::new(preview.layout.demand(&[0].into())),
        layout: Arc::new(preview.layout),
        allow_reuse: true,
        paused_for_space: false,
    };
    let ImportAttempt::Added(result) = engine.import_with_share_target(
        bytes.to_vec(), None, peers, paused, None, Default::default(), Some(approval), target,
    ).await? else { anyhow::bail!("unexpected destination review") };
    Ok(result)
}

fn edit(engine: &Engine, handle: &ManagedTorrent) -> Result<TransferLimitEdit> {
    engine.begin_transfer_limits(handle.id(), &handle.info_hash().as_string())
}

async fn arm(engine: &Engine, handle: &ManagedTorrent, target: u16) -> Result<()> {
    engine.save_transfer_policies(&[edit(engine, handle)?], None, None, Some(target)).await
}

async fn wait_for_pause(handle: &ManagedTorrent) -> Result<()> {
    timeout(WAIT, async {
        while !handle.is_paused() || handle.share_target() != 0 {
            sleep(Duration::from_millis(25)).await;
        }
    }).await.with_context(|| format!("transfer {} did not consume its share target", handle.id()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_imported_ratio_survives_duplicate_import_restart_and_metainfo_repair() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let engine = open(root, false).await?;
    let bytes = source_bytes(&engine, "archive.bin", 2).await?;
    let hash = crate::imports::preview(&bytes).unwrap().hash;
    let cache = root.join("session").join(format!("{hash}.torrent"));
    let index = root.join("session/session.json");
    let before = fs::read(&index).ok();
    assert!(import(&engine, &bytes, false, 10_001, vec![]).await.is_err());
    assert_eq!(fs::read(&index).ok(), before);
    assert!(engine.list().is_empty() && !cache.exists());

    // A failed first write must leave neither a running entry nor a rule
    // that the next import of this hash could inherit.
    let blocked = index.with_extension("json.tmp");
    fs::create_dir(&blocked)?;
    assert!(import(&engine, &bytes, false, u16::MAX, vec![]).await.is_err());
    fs::remove_dir(&blocked)?;
    assert_eq!(fs::read(&index).ok(), before);
    assert!(engine.list().is_empty() && !cache.exists());
    let added = import(&engine, &bytes, true, 150, vec![]).await?;
    assert!(added.created);
    let id = added.id;
    let saved = fs::read(&index)?;
    let state: serde_json::Value = serde_json::from_slice(&saved)?;
    let row = &state["torrents"][id.to_string()];
    assert_eq!(row["share_target"], 150);
    assert_eq!(row["is_paused"], true);
    let handle = engine.handle(id)?;
    timeout(WAIT, handle.wait_until_initialized()).await??;
    let duplicate = import(&engine, &bytes, false, 0, vec![]).await?;
    assert!(!duplicate.created && duplicate.id == id);
    assert!(handle.is_paused() && handle.share_target() == 150);
    assert_eq!(fs::read(&index)?, saved);
    engine.stop().await;
    drop((engine, handle));

    fs::remove_file(&cache)?;
    let engine = open(root, false).await?;
    let repaired = import(&engine, &bytes, false, u16::MAX, vec![]).await?;
    assert!(!repaired.created && repaired.id == id);
    let handle = engine.handle(id)?;
    timeout(WAIT, handle.wait_until_initialized()).await??;
    assert!(handle.is_paused() && handle.share_target() == 150);
    assert_eq!(fs::read(&cache)?, bytes);
    engine.stop().await;
    drop((engine, handle));

    let engine = open(root, false).await?;
    let handle = engine.handle(id)?;
    timeout(WAIT, handle.wait_until_initialized()).await??;
    assert!(handle.is_paused() && handle.share_target() == 150);
    assert_eq!(handle.payload_totals(), (0, 0));
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_new_transfer_can_pause_on_first_completion_without_a_followup_limits_edit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let seed = open(&tmp.path().join("seed"), true).await?;
    let _source = add(&seed, "first.bin", 2, false, None).await?;
    let addr = seed.session.listen_addr().unwrap();
    assert!(addr.ip().is_loopback());
    let root = tmp.path().join("reader");
    let engine = open(&root, false).await?;
    let bytes = source_bytes(&engine, "first.bin", 1).await?;
    let result = import(&engine, &bytes, false, u16::MAX, vec![addr]).await?;
    let handle = engine.handle(result.id)?;
    wait_for_pause(&handle).await?;
    assert_eq!(handle.payload_totals(), (PIECE as u64, 0));
    assert_eq!(fs::read(handle.output_folder().join("first.bin"))?, fs::read(seed.default_folder().join("first.bin"))?);
    let index: serde_json::Value = serde_json::from_slice(&fs::read(root.join("session/session.json"))?)?;
    let row = &index["torrents"][result.id.to_string()];
    assert_eq!(row["is_paused"], true);
    assert_eq!(row["payload_received"], PIECE as u64);
    assert!(row.get("share_target").is_none());
    tokio::join!(engine.stop(), seed.stop());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn imported_completion_pause_keeps_the_active_media_range_and_later_seeks_readable() -> Result<()> {
    use crate::stream::{PieceWait, TransferState};
    use tokio::{net::TcpListener, sync::mpsc};

    timeout(Duration::from_secs(40), async {
        let tmp = tempfile::tempdir()?;
        let seed = open(&tmp.path().join("seed"), true).await?;
        let _source = add(&seed, "clip.wav", 2, false, None).await?;
        let addr = seed.session.listen_addr().unwrap();
        assert!(addr.ip().is_loopback());
        let original = fs::read(seed.default_folder().join("clip.wav"))?;
        let engine = open(&tmp.path().join("reader"), false).await?;
        let bytes = source_bytes(&engine, "clip.wav", 1).await?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let added = import(&engine, &bytes, false, u16::MAX, vec![listener.local_addr()?]).await?;
        let handle = engine.handle(added.id)?;
        handle.wait_until_initialized().await?;
        let (url, activity) = engine.observed_media_url(added.id, 0, &handle.info_hash().as_string()).await?;
        let http = reqwest::Client::builder().no_proxy().build()?;
        let mut playing = http.get(&url).header("Range", "bytes=0-").send().await?;
        assert_eq!(playing.status().as_u16(), 206);
        let mut received = Vec::new();
        while received.len() < PIECE {
            received.extend(playing.chunk().await?.context("missing verified prefix")?);
        }
        assert_eq!(received, original[..PIECE]);

        // Hold the handshake until the player is waiting on the last piece.
        let waiting = PieceWait { offset: PIECE as u64, state: TransferState::Downloading };
        while activity.waiting() != Some(waiting) {
            sleep(Duration::from_millis(10)).await;
        }
        let (tx, mut requests) = mpsc::unbounded_channel();
        let proxy = tokio::spawn(super::playback_tests::observe_peer(listener, addr, tx));
        assert_eq!(requests.recv().await, Some(1));
        wait_for_pause(&handle).await?;
        received.extend(playing.bytes().await?);
        assert_eq!(received, original);

        // Reuse the same player grant and seek across the piece boundary.
        let range = format!("bytes={}-{}", PIECE - 13, PIECE + 18);
        let seek = http.get(&url).header("Range", range).send().await?;
        assert_eq!(seek.status().as_u16(), 206);
        assert_eq!(&seek.bytes().await?[..], &original[PIECE - 13..PIECE + 19]);
        assert_eq!(activity.state(), Some(TransferState::Paused));
        assert!(activity.waiting().is_none() && handle.is_paused());
        assert_eq!(handle.payload_totals(), (PIECE as u64, 0));
        proxy.abort();
        tokio::join!(engine.stop(), seed.stop());
        Ok(())
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_reaches_one_copy_of_peer_data_without_uploading_the_whole_file() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let origin = open(&tmp.path().join("origin"), true).await?;
    let relay = open(&tmp.path().join("relay"), true).await?;
    let sink = open(&tmp.path().join("sink"), false).await?;
    let seed = add(&origin, "atlas.bin", 2, false, None).await?;
    arm(&origin, &seed, 1).await?;
    let middle = add(&relay, "atlas.bin", 1, false, Some(&origin)).await?;
    assert_eq!(middle.payload_totals(), (PIECE as u64, 0));
    arm(&relay, &middle, 100).await?;

    // Let each scheduler make a positive decision before checking the two
    // transfers with a zero denominator or a ratio below the requested goal.
    for engine in [&origin, &relay] {
        let control = add(engine, "control.bin", 2, false, None).await?;
        arm(engine, &control, u16::MAX).await?;
        wait_for_pause(&control).await?;
    }
    assert_eq!(seed.payload_totals(), (0, PIECE as u64));
    assert!(!seed.is_paused() && seed.share_target() == 1);
    assert!(!middle.is_paused() && middle.share_target() == 100);

    let copy = add(&sink, "atlas.bin", 1, false, Some(&relay)).await?;
    wait_for_pause(&middle).await?;
    assert_eq!(middle.payload_totals(), (PIECE as u64, PIECE as u64));
    assert_eq!(copy.payload_totals(), (PIECE as u64, 0));
    assert_eq!(fs::read(copy.output_folder().join("atlas.bin"))?, fs::read(origin.default_folder().join("atlas.bin"))?);
    assert!(middle.stats().finished);
    tokio::join!(origin.stop(), relay.stop(), sink.stop());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn completion_pauses_once_and_ignores_manual_pauses_and_incomplete_downloads_across_restarts() -> Result<()> {
    for limit in [0, 1] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let engine = open(root, false).await?;
        if limit != 0 {
            engine.set_queue_limit(limit).await?;
        }
        let done = add(&engine, "done.bin", 2, false, None).await?;
        let manual = add(&engine, "manual.bin", 2, true, None).await?;
        let free = add(&engine, "free.bin", 2, false, None).await?;
        let pending = add(&engine, "pending.bin", 0, false, None).await?;
        let group = [edit(&engine, &done)?, edit(&engine, &manual)?, edit(&engine, &pending)?];
        engine.save_transfer_policies(&group, None, None, Some(u16::MAX)).await?;
        wait_for_pause(&done).await?;
        assert!(manual.is_paused() && manual.share_target() == u16::MAX);
        assert!(!pending.is_paused() && pending.share_target() == u16::MAX);
        assert!(!free.is_paused() && free.share_target() == 0);
        let ids = [done.id(), manual.id(), free.id(), pending.id()];
        engine.stop().await;
        drop((done, manual, free, pending, engine));

        let restored = open(root, false).await?;
        assert_eq!(restored.queue_limit(), limit);
        let [done, manual, free, pending] = ids.map(|id| restored.handle(id).unwrap());
        for h in [&done, &manual, &free, &pending] {
            timeout(WAIT, h.wait_until_initialized()).await??;
        }
        assert!(done.is_paused() && done.share_target() == 0);
        assert!(manual.is_paused() && manual.share_target() == u16::MAX);
        restored.resume(done.id()).await?;
        timeout(WAIT, done.wait_until_completed()).await??;
        restored.resume(manual.id()).await?;
        wait_for_pause(&manual).await?;
        assert!(!done.is_paused() && done.share_target() == 0);
        assert!(!free.is_paused() && free.share_target() == 0);
        assert!(!pending.is_paused() && pending.share_target() == u16::MAX);
        restored.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_session_write_keeps_sharing_stopped_and_retries_the_one_time_pause() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = open(tmp.path(), false).await?;
    let done = add(&engine, "retry.bin", 2, false, None).await?;
    let blocked = tmp.path().join("session/session.json.tmp");
    {
        // Install the write failure after arming the transfer but before its
        // first eligible scheduler pass, independent of the timer's phase.
        let _lock = engine.mutations.lock().await;
        engine.session.replace_transfer_limits_batch(
            std::slice::from_ref(&done), None, None, Some(u16::MAX),
        ).await?;
        fs::create_dir(&blocked)?;
    }
    timeout(WAIT, async {
        while !engine.queue_retrying() {
            sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    assert!(done.is_paused() && done.share_target() == u16::MAX);
    fs::remove_dir(&blocked)?;
    wait_for_pause(&done).await?;
    // Wait for the pass that cleared the target to publish its retry status.
    {
        let _lock = engine.mutations.lock().await;
        assert!(!engine.queue_retrying());
        let rows = engine.list();
        let (_, goal) = rows.iter().find(|row| row.id == done.id()).unwrap().share_pause.last.unwrap();
        assert_eq!(goal, u16::MAX);
    }
    let index: serde_json::Value = serde_json::from_slice(&fs::read(tmp.path().join("session/session.json"))?)?;
    let saved = &index["torrents"][done.id().to_string()];
    assert_eq!(saved["is_paused"], true);
    assert!(saved.get("share_target").is_none());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_queue_write_stops_sharing_even_if_another_action_reconciles_first() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = open(tmp.path(), false).await?;
    engine.set_queue_limit(1).await?;
    let done = add(&engine, "done.bin", 2, false, None).await?;
    let other = add(&engine, "other.bin", 0, false, None).await?;
    let path = tmp.path().join("session/download-queue.json");
    {
        let _lock = engine.mutations.lock().await;
        engine.session.replace_transfer_limits_batch(
            std::slice::from_ref(&done), None, None, Some(u16::MAX),
        ).await?;
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
    }
    timeout(WAIT, async {
        while !engine.queue_retrying() || !done.is_paused() {
            sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    {
        let _lock = engine.mutations.lock().await;
        assert_eq!(done.share_target(), u16::MAX);
        assert!(engine.queue.reconcile(&engine.session).await.is_err());
        fs::remove_dir(&path)?;
        engine.queue.reconcile(&engine.session).await?;
        assert!(done.is_paused() && !other.is_paused());
        let policy: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(policy["order"], serde_json::json!([other.info_hash().as_string()]));
    }
    wait_for_pause(&done).await?;
    {
        let _lock = engine.mutations.lock().await;
        assert!(!engine.queue_retrying());
    }
    engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn group_changes_preserve_exact_rates_and_reject_failed_writes_and_recycled_targets() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = open(tmp.path(), false).await?;
    let first = add(&engine, "first.bin", 0, true, None).await?;
    let second = add(&engine, "second.bin", 0, true, None).await?;
    let edits = [edit(&engine, &first)?, edit(&engine, &second)?];
    let rates = |down, up| LimitsConfig {
        download_bps: NonZeroU32::new(down), upload_bps: NonZeroU32::new(up),
    };
    engine.session.replace_rate_limits(&first, rates(901, 3047)).await?;
    engine.session.replace_rate_limits(&second, rates(7501, 17)).await?;
    engine.save_transfer_policies(&edits, None, None, Some(125)).await?;
    assert_eq!(first.rate_limits(), rates(901, 3047));
    assert_eq!(second.rate_limits(), rates(7501, 17));
    arm(&engine, &second, 10_000).await?;
    engine.save_transfer_policies(&edits, None, Some(3), None).await?;
    let unchanged = || {
        assert_eq!(first.rate_limits(), rates(901, 3072));
        assert_eq!(second.rate_limits(), rates(7501, 3072));
        assert_eq!((first.share_target(), second.share_target()), (125, 10_000));
    };
    unchanged();
    let index = tmp.path().join("session/session.json");
    let prior = fs::read(&index)?;
    assert!(engine.save_transfer_policies(&edits, Some(1), None, Some(10_001)).await.is_err());
    let blocked = index.with_extension("json.tmp");
    fs::create_dir(&blocked)?;
    assert!(engine.save_transfer_policies(&edits, Some(1), Some(2), Some(0)).await.is_err());
    fs::remove_dir(&blocked)?;
    unchanged();
    assert_eq!(fs::read(&index)?, prior);

    engine.remove(second.id()).await?;
    let replacement = add(&engine, "second.bin", 0, true, None).await?;
    assert_eq!(replacement.id(), second.id());
    assert_eq!(replacement.info_hash(), second.info_hash());
    let prior = fs::read(&index)?;
    assert!(engine.save_transfer_policies(&edits, Some(0), None, Some(0)).await.is_err());
    assert_eq!(first.rate_limits(), rates(901, 3072));
    assert_eq!((first.share_target(), replacement.share_target()), (125, 0));
    assert_eq!(fs::read(&index)?, prior);
    engine.stop().await;
    Ok(())
}
