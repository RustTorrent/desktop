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

fn saved(path: &Path) -> Result<serde_json::Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

async fn interrupt_queue_stop(engine: &Engine, done: &Arc<ManagedTorrent>, manual: Option<&Arc<ManagedTorrent>>) -> Result<()> {
    let queue = engine.state_dir.join("download-queue.json");
    let handles: Vec<_> = std::iter::once(done).chain(manual).cloned().collect();
    {
        // Hold off the scheduler until all rules are durable and only the
        // next session write is blocked. The queue can still save its stop.
        let _lock = engine.mutations.lock().await;
        engine.session.replace_transfer_limits_batch(&handles, None, None, Some(u16::MAX)).await?;
        assert_eq!(saved(&queue)?["order"], serde_json::json!([done.info_hash().as_string()]));
        fs::create_dir(engine.state_dir.join("session.json.tmp"))?;
    }
    timeout(WAIT, async {
        while !engine.queue_retrying() || !done.is_paused() {
            sleep(Duration::from_millis(25)).await;
        }
    }).await.context("the automatic pause did not reach the blocked session write")?;
    // Freeze the periodic retry under its own lock. The test can now either
    // close the profile or remove the transfer before the next tick.
    let _lock = engine.mutations.lock().await;
    engine.queue.cancel.cancel();
    assert_eq!(saved(&queue)?["order"], serde_json::json!([]));
    assert!(handles.iter().all(|h| h.is_paused() && h.share_target() == u16::MAX));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_after_a_saved_queue_stop_consumes_only_the_automatic_target() -> Result<()> {
    check_interrupted_restart(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_stop_survives_a_zero_queue_limit_and_later_metainfo_repair() -> Result<()> {
    check_interrupted_restart(true).await
}

async fn check_interrupted_restart(repair: bool) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let engine = open(root, false).await?;
    engine.set_queue_limit(1).await?;
    let done = add(&engine, "done.bin", 2, false, None).await?;
    let manual = add(&engine, "manual.bin", 2, true, None).await?;
    let ids = [done.id(), manual.id()];
    let queue = root.join("session/download-queue.json");
    let index = root.join("session/session.json");
    let mut missing = Vec::new();
    if repair {
        // Returning to unlimited downloads still leaves a queue policy.
        engine.set_queue_limit(0).await?;
        assert_eq!(saved(&queue)?["limit"], 0);
        for handle in [&done, &manual] {
            let hash = handle.info_hash();
            let path = root.join("session").join(format!("{}.torrent", hash.as_string()));
            missing.push((handle.id(), hash, fs::read(&path)?, path));
        }
    }
    interrupt_queue_stop(&engine, &done, Some(&manual)).await?;
    // Keep the failure in place through shutdown so no retry can finish the
    // interrupted operation. Both completed transfers still have the same
    // target in the session, but only one was stopped by the scheduler.
    engine.stop().await;
    drop((engine, done, manual));
    assert_eq!(saved(&queue)?["order"], serde_json::json!([]));
    let interrupted = saved(&index)?;
    for id in ids {
        assert_eq!(interrupted["torrents"][id.to_string()]["share_target"], u16::MAX);
    }
    fs::remove_dir(index.with_extension("json.tmp"))?;
    for (_, _, _, path) in &missing {
        fs::remove_file(path)?;
    }

    let restored = open(root, false).await?;
    assert_eq!(restored.queue_limit(), if repair { 0 } else { 1 });
    assert_eq!(restored.missing_metainfo_count(), missing.len());
    let recovered = saved(&index)?;
    let row = &recovered["torrents"][ids[0].to_string()];
    assert!(row.is_object() && row.get("share_target").is_none());
    assert_eq!(recovered["torrents"][ids[1].to_string()]["share_target"], u16::MAX);
    for (id, hash, bytes, _) in missing {
        assert_eq!(restored.missing_metainfo_id(hash), Some(id));
        // A fresh import default must not replace the recovered rules.
        let recovered = import(&restored, &bytes, false, 150, vec![]).await?;
        assert!(!recovered.created && recovered.id == id);
    }
    let [done, manual] = ids.map(|id| restored.handle(id).unwrap());
    for handle in [&done, &manual] {
        timeout(WAIT, handle.wait_until_initialized()).await??;
        assert!(handle.is_paused() && handle.stats().finished);
    }
    assert_eq!((done.share_target(), manual.share_target()), (0, u16::MAX));
    assert_eq!(row["info_hash"], done.info_hash().as_string());

    restored.resume(done.id()).await?;
    timeout(WAIT, done.wait_until_completed()).await??;
    restored.resume(manual.id()).await?;
    wait_for_pause(&manual).await?;
    assert!(!done.is_paused() && done.share_target() == 0);
    assert_eq!(saved(&queue)?["order"], serde_json::json!([done.info_hash().as_string()]));
    restored.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_stop_does_not_follow_a_reimport_with_the_same_id_hash_and_rule() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let engine = open(root, false).await?;
    engine.set_queue_limit(1).await?;
    let done = add(&engine, "again.bin", 2, false, None).await?;
    let id = done.id();
    let hash = done.info_hash();
    let bytes = fs::read(engine.state_dir.join(format!("{}.torrent", hash.as_string())))?;
    interrupt_queue_stop(&engine, &done, None).await?;
    fs::remove_dir(engine.state_dir.join("session.json.tmp"))?;
    engine.remove(id).await?;
    let added = import(&engine, &bytes, true, u16::MAX, vec![]).await?;
    assert!(added.created && added.id == id);
    let replacement = engine.handle(id)?;
    timeout(WAIT, replacement.wait_until_initialized()).await??;
    assert_eq!(replacement.info_hash(), hash);
    assert!(!Arc::ptr_eq(&done, &replacement));
    assert!(replacement.stats().finished && replacement.is_paused());
    // Neither the persisted recovery record nor an in-memory retry can
    // distinguish these imports by their number, hash or target alone.
    assert!(saved(&engine.state_dir.join("download-queue.json"))?.get("share_stops").is_none());
    {
        let _lock = engine.mutations.lock().await;
        engine.queue.settle_share_stops(&engine.session, std::iter::once((id, hash.as_string().as_str()))).await?;
    }
    assert_eq!(replacement.share_target(), u16::MAX);
    assert!(engine.queue.share_pause(&replacement).last.is_none());
    engine.stop().await;
    drop((done, replacement, engine));

    let restored = open(root, false).await?;
    let replacement = restored.handle(id)?;
    timeout(WAIT, replacement.wait_until_initialized()).await??;
    assert_eq!(replacement.info_hash(), hash);
    assert!(replacement.is_paused() && replacement.share_target() == u16::MAX);
    restored.resume(id).await?;
    wait_for_pause(&replacement).await?;
    restored.stop().await;
    Ok(())
}

async fn block_unqueued_stop(engine: &Engine, done: &Arc<ManagedTorrent>) -> Result<()> {
    let blocked = engine.state_dir.join("session.json.tmp");
    {
        // Install the write failure after arming the transfer but before its
        // first eligible scheduler pass, independent of the timer's phase.
        let _lock = engine.mutations.lock().await;
        engine.session.replace_transfer_limits_batch(
            std::slice::from_ref(done), None, None, Some(u16::MAX),
        ).await?;
        fs::create_dir(&blocked)?;
    }
    timeout(WAIT, async {
        while !engine.queue_retrying() {
            sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    assert!(done.is_paused() && done.share_target() == u16::MAX);
    // With no queue there is only the atomic session write. Its failure
    // must never leave a persisted manual pause carrying an expired rule.
    let index = saved(&engine.state_dir.join("session.json"))?;
    let row = &index["torrents"][done.id().to_string()];
    assert_eq!(row["is_paused"], false);
    assert_eq!(row["share_target"], u16::MAX);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_resume_rolls_back_on_a_failed_write_and_preserves_the_consumed_rule() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = open(tmp.path(), false).await?;
    let done = add(&engine, "resume.bin", 2, false, None).await?;
    arm(&engine, &done, u16::MAX).await?;
    wait_for_pause(&done).await?;
    let index = engine.state_dir.join("session.json");
    let blocked = index.with_extension("json.tmp");
    let before = saved(&index)?;
    assert_eq!(before["torrents"][done.id().to_string()]["is_paused"], true);
    fs::create_dir(&blocked)?;
    assert!(engine.resume(done.id()).await.is_err());
    assert!(done.is_paused() && done.share_target() == 0);
    assert_eq!(saved(&index)?, before);
    fs::remove_dir(&blocked)?;
    engine.resume(done.id()).await?;
    timeout(WAIT, done.wait_until_completed()).await??;
    assert!(!done.is_paused() && done.share_target() == 0);
    assert_eq!(saved(&index)?["torrents"][done.id().to_string()]["is_paused"], false);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_retries_a_blocked_stop_without_pausing_other_transfers_on_disk() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = open(tmp.path(), false).await?;
    let done = add(&engine, "retry.bin", 2, false, None).await?;
    let free = add(&engine, "free.bin", 2, false, None).await?;
    block_unqueued_stop(&engine, &done).await?;
    {
        let _lock = engine.mutations.lock().await;
        engine.queue.cancel.cancel();
        fs::remove_dir(engine.state_dir.join("session.json.tmp"))?;
    }
    engine.stop().await;
    let index = saved(&engine.state_dir.join("session.json"))?;
    let row = &index["torrents"][done.id().to_string()];
    assert_eq!(row["is_paused"], true);
    assert!(row.get("share_target").is_none());
    assert_eq!(index["torrents"][free.id().to_string()]["is_paused"], false);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_and_first_queue_activation_resolve_an_unwritten_stop_before_the_timer() -> Result<()> {
    for first_queue in [false, true] {
        let tmp = tempfile::tempdir()?;
        let engine = open(tmp.path(), false).await?;
        let done = add(&engine, "retry.bin", 2, false, None).await?;
        block_unqueued_stop(&engine, &done).await?;
        {
            let _lock = engine.mutations.lock().await;
            engine.queue.cancel.cancel();
        }
        if first_queue {
            assert!(engine.set_queue_limit(1).await.is_err());
            assert_eq!(engine.queue_limit(), 0);
            assert!(!engine.state_dir.join("download-queue.json").exists());
        } else {
            assert!(engine.resume(done.id()).await.is_err());
        }
        assert!(done.is_paused() && done.share_target() == u16::MAX);
        fs::remove_dir(engine.state_dir.join("session.json.tmp"))?;
        if first_queue {
            engine.set_queue_limit(1).await?;
            assert!(done.is_paused() && done.share_target() == 0);
        }
        engine.resume(done.id()).await?;
        timeout(WAIT, done.wait_until_completed()).await??;
        assert!(!done.is_paused() && done.share_target() == 0);
        let index = saved(&engine.state_dir.join("session.json"))?;
        let row = &index["torrents"][done.id().to_string()];
        assert!(row.is_object() && row.get("share_target").is_none());
        assert_eq!(engine.queue.share_pause(&done).last.map(|v| v.1), Some(u16::MAX));
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_session_write_keeps_sharing_stopped_and_retries_the_one_time_pause() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let engine = open(tmp.path(), false).await?;
    let done = add(&engine, "retry.bin", 2, false, None).await?;
    block_unqueued_stop(&engine, &done).await?;
    fs::remove_dir(engine.state_dir.join("session.json.tmp"))?;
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
