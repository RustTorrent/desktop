use super::{playback_tests::observe_peer, tests::offline_options, *};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};

const PIECE: usize = 16 * 1024;
const BLOCK: u32 = 16 * 1024;
const LENGTH: u32 = 2 * BLOCK;

async fn accept_peer(listener: &TcpListener, bits: u8) -> Result<TcpStream> {
    let (mut peer, _) = listener.accept().await?;
    peer.set_nodelay(true)?;
    let mut hello = [0; 68];
    peer.read_exact(&mut hello).await?;
    hello[20..28].fill(0);
    hello[48..].copy_from_slice(b"-RT0001-123456789012");
    hello[63..68].copy_from_slice(format!("{:05}", listener.local_addr()?.port()).as_bytes());
    peer.write_all(&hello).await?;
    peer.write_all(&[0, 0, 0, 2, 5, bits, 0, 0, 0, 1, 1]).await?;
    Ok(peer)
}

async fn expect_block(peer: &mut TcpStream, kind: u8, index: u32, offset: u32) -> Result<()> {
    loop {
        let size = peer.read_u32().await?;
        ensure!(size <= 64 * 1024, "oversized loopback message");
        let mut message = vec![0; size as usize];
        peer.read_exact(&mut message).await?;
        if matches!(message.first().copied(), Some(6 | 8)) {
            assert_eq!(size, 13);
            assert_eq!(message[0], kind);
            assert_eq!(message[1..5], index.to_be_bytes());
            assert_eq!(message[5..9], offset.to_be_bytes());
            assert_eq!(message[9..13], BLOCK.to_be_bytes());
            return Ok(());
        }
    }
}

async fn supply(peer: &mut TcpStream, index: u32, offset: u32, byte: u8) -> Result<()> {
    peer.write_u32(9 + BLOCK).await?;
    peer.write_u8(7).await?;
    peer.write_u32(index).await?;
    peer.write_u32(offset).await?;
    peer.write_all(&vec![byte; BLOCK as usize]).await?;
    Ok(())
}

// Four distinct two-block pieces and one outstanding request per connection.
async fn two_peer_transfer(root: &Path, paused: bool) -> Result<(Engine, usize, TcpListener, TcpListener)> {
    use sha1w::{ISha1, Sha1};

    let mut info = format!(
        "d4:infod6:lengthi{}e4:name5:a.wav12:piece lengthi{LENGTH}e6:pieces80:",
        4 * LENGTH
    ).into_bytes();
    for byte in 1..=4 {
        let mut sha = Sha1::new();
        sha.update(&vec![byte; LENGTH as usize]);
        info.extend(sha.finish());
    }
    info.extend_from_slice(b"ee");
    let mut options = offline_options();
    options.connect.get_or_insert_default().peer_opts.get_or_insert_default()
        .max_request_window = Some(1);
    let engine = Engine::with_options(
        root.join("files"), root.join("state"), options, &Default::default(),
    ).await?;
    let slow = TcpListener::bind("127.0.0.1:0").await?;
    let fast = TcpListener::bind("127.0.0.1:0").await?;
    let peers = vec![slow.local_addr()?, fast.local_addr()?];
    let id = engine.add_prepared(info, None, peers, paused, None).await?;
    Ok((engine, id, slow, fast))
}

#[derive(Clone, Copy, PartialEq)]
enum OwnerReply {
    Silent,
    FirstBlockOnly,
    CorruptFirstBlock,
    DisconnectAfterFirstBlock,
    DisconnectAfterCorruptBlock,
    BothBlocks,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_yields_a_blocked_range_to_a_new_peer_without_a_speed_sample() -> Result<()> {
    check_blocked_range(OwnerReply::Silent).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_yields_only_the_missing_block_after_a_fresh_timeout() -> Result<()> {
    check_blocked_range(OwnerReply::FirstBlockOnly).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_mixed_piece_retries_both_blocks_on_the_same_helper_after_a_bad_hash() -> Result<()> {
    check_blocked_range(OwnerReply::CorruptFirstBlock).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_disconnect_requeues_only_the_missing_block() -> Result<()> {
    check_blocked_range(OwnerReply::DisconnectAfterFirstBlock).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_disconnect_keeps_the_helper_for_a_clean_retry_after_a_bad_hash() -> Result<()> {
    check_blocked_range(OwnerReply::DisconnectAfterCorruptBlock).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_timer_keeps_a_source_that_continues_to_deliver_blocks() -> Result<()> {
    check_blocked_range(OwnerReply::BothBlocks).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_yields_the_next_gap_on_the_first_verified_read() -> Result<()> {
    check_read_ahead_takeover(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn stalled_peer_ignores_read_ahead_from_a_superseded_range() -> Result<()> {
    check_read_ahead_takeover(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn closing_a_probe_wakes_an_idle_peer_for_the_original_blocked_get() -> Result<()> {
    use tokio::time::{Instant, sleep, timeout_at};

    const REQUEST: u8 = 6;
    const CANCEL: u8 = 8;
    const TARGET: u32 = 2;
    const ONLY_TARGET: u8 = 0x80 >> TARGET;
    timeout(Duration::from_secs(15), async {
        let tmp = tempfile::tempdir()?;
        let (engine, id, slow, fresh) = two_peer_transfer(tmp.path(), true).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let hash = handle.info_hash().as_string();
        let (url, activity) = engine.observed_media_url(id, 0, &hash).await?;
        let offset = u64::from(TARGET * LENGTH);
        let end = offset + u64::from(LENGTH) - 1;
        let original = reqwest::Client::builder().no_proxy().build()?
            .get(&url).header("Range", format!("bytes={offset}-{end}"))
            .send().await?.error_for_status()?;
        while !activity.pending_reads().still_waiting() {
            sleep(Duration::from_millis(10)).await;
        }
        let wait = activity.pending_reads();
        engine.resume_confirmed(id, &hash).await?;
        let mut owner = accept_peer(&slow, ONLY_TARGET).await?;
        expect_block(&mut owner, REQUEST, TARGET, 0).await?;
        supply(&mut owner, TARGET, 0, 3).await?;
        expect_block(&mut owner, REQUEST, TARGET, BLOCK).await?;
        let requested = Instant::now();

        // Neither peer has byte zero. Connect the helper only once this probe
        // has displaced the original GET, so it has no earlier retry timer.
        let endpoint = Url::parse(&url)?;
        let mut probe = TcpStream::connect(("127.0.0.1", endpoint.port().unwrap())).await?;
        probe.write_all(format!(
            "GET {} HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-0\r\nConnection: close\r\n\r\n",
            endpoint.path(),
        ).as_bytes()).await?;
        while !activity.still_downloading_at(0) {
            sleep(Duration::from_millis(10)).await;
        }
        assert!(!wait.still_waiting());
        let connected = Instant::now();
        let mut helper = accept_peer(&fresh, ONLY_TARGET).await?;
        while activity.piece_sources(offset).context("unexpected verification")?.announced != 2 {
            sleep(Duration::from_millis(10)).await;
        }
        {
            // Preserve one socket read across the two-second stall deadline.
            let takeover = expect_block(&mut helper, REQUEST, TARGET, BLOCK);
            tokio::pin!(takeover);
            assert!(timeout_at(requested + Duration::from_millis(2250), takeover.as_mut()).await.is_err());
            assert!(activity.still_downloading_at(0));
            drop(probe);
            // No new read, peer announcement or payload can wake the helper.
            timeout_at(connected + Duration::from_millis(4500), async {
                takeover.await?;
                expect_block(&mut owner, CANCEL, TARGET, BLOCK).await
            }).await.context("restored GET waited for the five-second idle poll")??;
        }
        assert!(wait.still_waiting(), "the original GET and its wait must survive the probe");
        assert_eq!(handle.payload_totals(), (u64::from(BLOCK), 0));
        supply(&mut helper, TARGET, BLOCK, 3).await?;
        assert_eq!(&original.bytes().await?[..], &vec![3; LENGTH as usize][..]);
        assert_eq!(handle.stats().progress_bytes, u64::from(LENGTH));
        assert_eq!(handle.payload_totals(), (u64::from(LENGTH), 0));
        engine.stop().await;
        Ok(())
    }).await?
}

async fn check_read_ahead_takeover(supersede: bool) -> Result<()> {
    use tokio::time::{Instant, sleep, timeout_at};

    const REQUEST: u8 = 6;
    const CANCEL: u8 = 8;
    const ISLAND: u32 = 1;
    const GAP: u32 = 2;

    timeout(Duration::from_secs(15), async {
        let tmp = tempfile::tempdir()?;
        let (engine, id, slow, fresh) = two_peer_transfer(tmp.path(), true).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let latest = Arc::new(AtomicU64::new(1));
        let start = u64::from(ISLAND * LENGTH);
        let gap = u64::from(GAP * LENGTH);
        let size = u64::from(2 * LENGTH);
        let open = |request| handle.clone().stream_range_with_request(
            0, start, size, Some((request, latest.clone())),
        );
        let mut reader = open(1).await?;
        engine.resume_confirmed(id, &handle.info_hash().as_string()).await?;

        // Piece zero stays missing. The player can drain piece one while
        // the owner of piece two withholds its second block.
        let mut owner = accept_peer(&slow, 0x60).await?;
        for offset in [0, BLOCK] {
            expect_block(&mut owner, REQUEST, ISLAND, offset).await?;
            supply(&mut owner, ISLAND, offset, 2).await?;
        }
        handle.wait_for_verified_offsets(0, &[start]).await?;
        expect_block(&mut owner, REQUEST, GAP, 0).await?;
        supply(&mut owner, GAP, 0, 3).await?;
        expect_block(&mut owner, REQUEST, GAP, BLOCK).await?;
        let requested = Instant::now();

        // Leave the previous request alive, with a successful read on the
        // same island. Only the latest range may justify a takeover.
        let previous = if supersede {
            let mut prefix = [0; 4096];
            reader.read_exact(&mut prefix).await?;
            assert_eq!(prefix, [2; 4096]);
            latest.store(2, Ordering::Release);
            Some(std::mem::replace(&mut reader, open(2).await?))
        } else {
            None
        };
        let live = handle.live().context("missing live download")?;
        let mut helper = accept_peer(&fresh, 0x20).await?; // Only the gap, no speed sample.
        timeout_at(requested + Duration::from_millis(1500), async {
            while live.missing_piece_sources(0, gap).context("unexpected verification")?.announced != 2 {
                sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, anyhow::Error>(())
        }).await.context("helper did not announce the gap before the stall deadline")??;

        let mut bytes = vec![0; 4096];
        {
            // Keep the same socket read across the deadline so a partial
            // message cannot be lost. Registration alone must stay silent.
            let takeover = expect_block(&mut helper, REQUEST, GAP, BLOCK);
            tokio::pin!(takeover);
            assert!(
                timeout_at(requested + Duration::from_millis(2250), takeover.as_mut()).await.is_err(),
                "helper took over before the current range consumed any bytes"
            );
            reader.read_exact(&mut bytes).await?;
            assert_eq!(reader.get_ref().position(), start + bytes.len() as u64);
            assert!(!reader.get_ref().waiting_for_piece());
            timeout_at(requested + Duration::from_millis(4500), async {
                takeover.await?;
                expect_block(&mut owner, CANCEL, GAP, BLOCK).await
            }).await.context("the verified read did not wake the idle helper")??;
        }

        assert_eq!(handle.stats().progress_bytes, u64::from(LENGTH));
        assert_eq!(handle.payload_totals(), (u64::from(LENGTH + BLOCK), 0));
        assert!(!handle.file_byte_verified(0, gap));
        supply(&mut helper, GAP, BLOCK, 3).await?;
        // Never poll the reader at the gap until the helper has repaired it.
        handle.wait_for_verified_offsets(0, &[gap]).await?;
        assert!(reader.get_ref().position() < gap);
        reader.read_to_end(&mut bytes).await?;
        assert_eq!(bytes.len() as u64, size);
        let (first, second) = bytes.split_at(LENGTH as usize);
        assert!(first.iter().all(|&byte| byte == 2));
        assert!(second.iter().all(|&byte| byte == 3));
        assert!(!handle.file_byte_verified(0, 0));
        assert!(!handle.file_byte_verified(0, start + size));
        assert_eq!(handle.stats().progress_bytes, size);
        assert_eq!(handle.payload_totals(), (size, 0));
        let stats = live.per_peer_stats_snapshot(Default::default());
        let secondary = &stats.peers[&fresh.local_addr()?.to_string()].counters;
        assert_eq!(secondary.times_i_stole, 1);
        assert_eq!(secondary.fetched_chunks, 1);
        assert_eq!(secondary.downloaded_and_checked_pieces, 0);
        drop(previous);
        drop(reader);
        engine.stop().await;
        Ok(())
    }).await?
}

async fn check_blocked_range(reply: OwnerReply) -> Result<()> {
    use tokio::time::{Instant, sleep, sleep_until, timeout_at};

    const REQUEST: u8 = 6;
    const CANCEL: u8 = 8;
    const TARGET: u32 = 2;
    const ONLY_TARGET: u8 = 0x80 >> TARGET;

    let disconnect = matches!(
        reply,
        OwnerReply::DisconnectAfterFirstBlock | OwnerReply::DisconnectAfterCorruptBlock
    );
    let corrupt = matches!(
        reply,
        OwnerReply::CorruptFirstBlock | OwnerReply::DisconnectAfterCorruptBlock
    );
    let expected_live = if disconnect { 1 } else { 2 };

    timeout(Duration::from_secs(15), async {
        let tmp = tempfile::tempdir()?;
        let (engine, id, slow, fresh) = two_peer_transfer(tmp.path(), true).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let hash = handle.info_hash().as_string();
        let (url, activity) = engine.observed_media_url(id, 0, &hash).await?;
        let offset = u64::from(TARGET * LENGTH);
        let end = offset + u64::from(LENGTH) - 1;
        let response = reqwest::Client::builder().no_proxy().build()?
            .get(url).header("Range", format!("bytes={offset}-{end}"))
            .send().await?.error_for_status()?;
        while activity.waiting().map(|wait| wait.offset) != Some(offset) {
            sleep(Duration::from_millis(10)).await;
        }
        engine.resume_confirmed(id, &hash).await?;

        // The helper gets no other work, speed sample or further announcements.
        let mut owner = accept_peer(&slow, ONLY_TARGET).await?;
        expect_block(&mut owner, REQUEST, TARGET, 0).await?;
        let first_request = Instant::now();
        let mut helper = accept_peer(&fresh, ONLY_TARGET).await?;
        let live = handle.live().context("missing live download")?;
        let address = slow.local_addr()?.to_string();
        let (missing, requested) = if reply == OwnerReply::Silent {
            (0, first_request)
        } else {
            if disconnect {
                // Make the helper available before the disconnect. A late
                // arrival could otherwise hide a missed wake-up.
                while activity.piece_sources(offset).context("unexpected verification")?.announced != 2 {
                    sleep(Duration::from_millis(10)).await;
                }
            } else {
                // Each delay is below two seconds, but together they cross
                // the original deadline.
                sleep_until(first_request + Duration::from_millis(1250)).await;
                assert_eq!(activity.piece_sources(offset).context("unexpected verification")?.announced, 2);
            }
            let first_byte = if corrupt { 98 } else { 3 };
            supply(&mut owner, TARGET, 0, first_byte).await?;
            // The one-request window only opens once the first block arrives.
            expect_block(&mut owner, REQUEST, TARGET, BLOCK).await?;
            (BLOCK, Instant::now())
        };

        if disconnect {
            drop(owner);
            timeout(Duration::from_millis(1800), expect_block(&mut helper, REQUEST, TARGET, BLOCK))
                .await.context("the helper waited for the stalled-peer timer after a disconnect")??;
            assert_eq!(activity.piece_sources(offset).context("unexpected verification")?.announced, 1);
            assert!(activity.still_downloading_at(offset));
            assert!(!handle.file_byte_verified(0, offset));
            assert_eq!(handle.stats().progress_bytes, 0);
            assert_eq!(handle.payload_totals(), (u64::from(BLOCK), 0));
            supply(&mut helper, TARGET, BLOCK, 3).await?;
        } else if reply == OwnerReply::BothBlocks {
            sleep_until(requested + Duration::from_millis(1250)).await;
            assert!(first_request.elapsed() > Duration::from_secs(2));
            assert!(activity.still_downloading_at(offset));
            assert!(!handle.file_byte_verified(0, offset));
            assert_eq!(handle.payload_totals(), (u64::from(BLOCK), 0));
            supply(&mut owner, TARGET, BLOCK, 3).await?;
        } else {
            timeout_at(requested + Duration::from_millis(4500), async {
                // The very first request to the helper must skip any saved block.
                expect_block(&mut helper, REQUEST, TARGET, missing).await?;
                // Dispatch is timestamped slightly before we read the socket.
                assert!(requested.elapsed() >= Duration::from_millis(1900), "premature handoff");
                expect_block(&mut owner, CANCEL, TARGET, missing).await
            }).await.context("the new source waited for the five-second idle timer")??;
            assert!(activity.still_downloading_at(offset));

            if corrupt {
                // The late reply below travels on this same TCP stream. Seeing
                // it in the counters proves CHOKE was handled before the failed
                // hash check, leaving only the helper able to retry the piece.
                owner.write_all(&[0, 0, 0, 1, 0]).await?;
            }
            // A late, wrong block must reach the wire counters without
            // contributing to the payload or completing the pending read.
            supply(&mut owner, TARGET, missing, 99).await?;
            loop {
                let stats = live.per_peer_stats_snapshot(Default::default());
                let old = stats.peers.get(&address).context("original peer disconnected")?;
                if old.counters.fetched_chunks == 1 + missing / BLOCK {
                    assert_eq!(old.counters.times_stolen_from_me, 1);
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(activity.piece_sources(offset).context("unexpected verification")?.announced, 2);
            assert_eq!(handle.payload_totals(), (u64::from(missing), 0));
            if missing == 0 {
                supply(&mut helper, TARGET, 0, 3).await?;
                expect_block(&mut helper, REQUEST, TARGET, BLOCK).await?;
            }
            assert!(!handle.file_byte_verified(0, offset));
            supply(&mut helper, TARGET, BLOCK, 3).await?;
        }
        if corrupt {
            // Both peers contributed. The helper that supplied the correct
            // tail must stay online and retry the entire piece from scratch.
            timeout(Duration::from_secs(3), expect_block(&mut helper, REQUEST, TARGET, 0))
                .await.context("missing clean retry after a mixed-source hash failure")??;
            assert!(activity.still_downloading_at(offset));
            assert_eq!(handle.payload_totals(), (u64::from(LENGTH), 0));
            assert_eq!(handle.stats().progress_bytes, 0);
            assert_eq!(live.stats_snapshot().peer_stats.live, expected_live);
            supply(&mut helper, TARGET, 0, 3).await?;
            expect_block(&mut helper, REQUEST, TARGET, BLOCK).await?;
            assert!(!handle.file_byte_verified(0, offset));
            assert!(!handle.file_byte_verified(0, end));
            supply(&mut helper, TARGET, BLOCK, 3).await?;
        }
        assert_eq!(&response.bytes().await?[..], &vec![3u8; LENGTH as usize][..]);
        assert!(handle.file_byte_verified(0, offset));
        assert!(handle.file_byte_verified(0, end));
        let attempts = if corrupt { 2 } else { 1 };
        assert_eq!(handle.payload_totals(), (u64::from(LENGTH) * attempts, 0));
        assert_eq!(handle.stats().progress_bytes, u64::from(LENGTH));
        assert_eq!(live.stats_snapshot().peer_stats.live, expected_live);
        let stats = live.per_peer_stats_snapshot(Default::default());
        let secondary = &stats.peers[&fresh.local_addr()?.to_string()].counters;
        let expected = match reply {
            OwnerReply::Silent => 2,
            OwnerReply::FirstBlockOnly | OwnerReply::DisconnectAfterFirstBlock => 1,
            OwnerReply::CorruptFirstBlock | OwnerReply::DisconnectAfterCorruptBlock => 3,
            OwnerReply::BothBlocks => 0,
        };
        assert_eq!(secondary.fetched_chunks, expected);
        assert_eq!(secondary.times_i_stole, u32::from(expected > 0 && !disconnect));
        // Only a clean retry or a completely silent owner leaves the helper
        // with an entire piece to count towards a speed sample.
        assert_eq!(
            secondary.downloaded_and_checked_pieces,
            u32::from(corrupt || reply == OwnerReply::Silent),
        );
        engine.stop().await;
        Ok(())
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_blocked_reader_changes_peer_without_requesting_the_cancelled_tail() -> Result<()> {
    use tokio::time::{Instant, sleep, sleep_until};

    const REQUEST: u8 = 6;
    const CANCEL: u8 = 8;

    timeout(Duration::from_secs(20), async {
        let tmp = tempfile::tempdir()?;
        let (engine, id, slow, fast) = two_peer_transfer(tmp.path(), false).await?;
        let handle = engine.handle(id)?;
        let mut reader = handle.clone().stream(0).await?;
        let mut bytes = vec![0; LENGTH as usize];
        let mut read = Box::pin(reader.read_exact(&mut bytes));
        assert!(futures_util::poll!(read.as_mut()).is_pending());

        // One outstanding block fills the first peer's entire window. Its
        // requester is waiting to send the second block of piece zero.
        let mut owner = accept_peer(&slow, 0x90).await?; // 0, 3
        expect_block(&mut owner, REQUEST, 0, 0).await?;
        let started = Instant::now();
        let mut helper = accept_peer(&fast, 0x40).await?; // 1
        expect_block(&mut helper, REQUEST, 1, 0).await?;
        sleep(Duration::from_millis(10)).await; // Give the millisecond counter a real sample.
        supply(&mut helper, 1, 0, 2).await?;
        expect_block(&mut helper, REQUEST, 1, BLOCK).await?;
        supply(&mut helper, 1, BLOCK, 2).await?;
        handle.wait_for_verified_offsets(0, &[u64::from(LENGTH)]).await?;

        let live = handle.live().context("expected a live transfer")?;
        let address = fast.local_addr()?.to_string();
        let measured = loop {
            let stats = live.per_peer_stats_snapshot(Default::default());
            let counters = &stats.peers.get(&address).context("missing helper peer")?.counters;
            if counters.downloaded_and_checked_pieces == 1 {
                break counters.total_piece_download_ms;
            }
            tokio::task::yield_now().await;
        };
        assert!(measured > 0);
        sleep_until(started + Duration::from_millis((10 * measured).max(450) + 20)).await;
        assert!(futures_util::poll!(read.as_mut()).is_pending());

        // Announce the stalled piece and a free read-ahead piece together.
        // The bitfield must wake the requester before its five-second timer.
        helper.write_all(&[0, 0, 0, 2, 5, 0xe0]).await?;
        timeout(Duration::from_secs(3), async {
            expect_block(&mut helper, REQUEST, 0, 0).await?;
            expect_block(&mut owner, CANCEL, 0, 0).await?;
            // The next request is positive evidence the cancelled loop exited.
            expect_block(&mut owner, REQUEST, 3, 0).await
        }).await.context("the handover waited for the idle peer timer")??;
        supply(&mut owner, 0, 0, 99).await?; // Late response to the cancelled request.
        supply(&mut owner, 3, 0, 4).await?;
        expect_block(&mut owner, REQUEST, 3, BLOCK).await?;
        supply(&mut helper, 0, 0, 1).await?;
        expect_block(&mut helper, REQUEST, 0, BLOCK).await?;
        assert!(futures_util::poll!(read.as_mut()).is_pending());
        supply(&mut helper, 0, BLOCK, 1).await?;
        read.await?;
        assert_eq!(bytes, vec![1; LENGTH as usize]);
        assert!(handle.file_byte_verified(0, 0));
        assert!(!handle.file_byte_verified(0, u64::from(2 * LENGTH)));
        drop(reader);
        engine.stop().await;
        Ok(())
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn reselecting_an_episode_after_seeder_retirement_restores_its_requests() -> Result<()> {
    use sha1w::{ISha1, Sha1};

    async fn expect_requests(peer: &mut TcpStream, index: u32) -> Result<()> {
        for offset in [0, BLOCK] {
            expect_block(peer, 6, index, offset).await?;
        }
        Ok(())
    }

    timeout(Duration::from_secs(15), async {
        let tmp = tempfile::tempdir()?;
        let mut info = format!(
            "d4:infod5:filesld6:lengthi{LENGTH}e4:pathl5:a.waveed6:lengthi{LENGTH}e4:pathl5:b.waveee\
             4:name5:Atlas12:piece lengthi{LENGTH}e6:pieces40:"
        ).into_bytes();
        for byte in [1, 2] {
            let mut sha = Sha1::new();
            sha.update(&vec![byte; LENGTH as usize]);
            info.extend(sha.finish());
        }
        info.extend_from_slice(b"ee");
        let engine = Engine::with_options(
            tmp.path().join("files"),
            tmp.path().join("state"),
            offline_options(),
            &Default::default(),
        ).await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let id = engine
            .add_prepared(info, None, vec![listener.local_addr()?], false, None)
            .await?;
        let handle = engine.handle(id)?;
        let mut peer = accept_peer(&listener, 0xc0).await?;
        let live = handle.live().context("expected a live transfer")?;
        expect_requests(&mut peer, 0).await?;
        expect_requests(&mut peer, 1).await?;
        engine.set_file_selection(id, vec![0]).await?;

        // The outstanding second file gets an untrusted partial block before
        // completing the first file makes the client disconnect this seeder.
        supply(&mut peer, 1, 0, 99).await?;
        supply(&mut peer, 0, 0, 1).await?;
        supply(&mut peer, 0, BLOCK, 1).await?;
        while live.stats_snapshot().peer_stats.not_needed != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(peer);
        assert!(handle.file_byte_verified(0, 0));
        assert!(!handle.file_byte_verified(1, 0));
        engine.set_file_selection(id, vec![0, 1]).await?;
        assert!(Arc::ptr_eq(&live, &handle.live().unwrap()));
        let mut reader = handle.clone().stream_range(1, 0, LENGTH.into()).await?;
        let mut peer = accept_peer(&listener, 0xc0).await?;
        // The same socket address cannot steal a stale reservation from itself.
        timeout(Duration::from_secs(3), expect_requests(&mut peer, 1))
            .await.context("the retired seeder still owns the second file")??;
        // Send the other block first. The stale block must never complete a piece.
        supply(&mut peer, 1, BLOCK, 2).await?;
        supply(&mut peer, 1, 0, 2).await?;
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        assert_eq!(bytes, vec![2; LENGTH as usize]);
        assert_eq!(handle.stats().file_progress, vec![u64::from(LENGTH); 2]);
        drop(reader);
        engine.stop().await;
        Ok(())
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn group_inclusion_and_open_editor_deltas_preserve_other_files_streams_and_priorities() -> Result<()> {
    // One piece, four audio files and a padding entry at index 1. No peers are needed.
    let bytes = concat!(
        "d4:infod5:filesl",
        "d6:lengthi1e4:pathl5:a.wavee",
        "d4:attr1:p6:lengthi1e4:pathl3:padee",
        "d6:lengthi1e4:pathl5:b.wavee",
        "d6:lengthi1e4:pathl5:c.wavee",
        "d6:lengthi1e4:pathl5:d.wavee",
        "e4:name5:Atlas12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee",
    ).as_bytes().to_vec();
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
    let id = engine.import_with_priorities(bytes, None, vec![], true, None,
        BTreeMap::from([(2, FilePriority::Low), (4, FilePriority::High)])).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let hash = handle.info_hash().as_string();
    let wanted = |rows: Vec<FileRow>| rows.into_iter().filter(|f| f.wanted).map(|f| f.index).collect::<Vec<_>>();
    assert_eq!(wanted(engine.files(id)?), [0, 2, 3, 4]);
    let (_, reader) = engine.observed_media_url(id, 2, &hash).await?;
    let rev = engine.selection_revision();
    assert!(engine.set_files_wanted(id, "old hash", vec![2], false).await.is_err());
    assert!(engine.set_files_wanted(id, &hash, vec![], true).await.is_err());
    assert!(engine.set_files_wanted(id, &hash, vec![2, 1], false).await.is_err());
    assert!(engine.set_files_wanted(id, &hash, vec![2, 99], false).await.is_err());
    assert!(engine.change_file_selection(id, &hash, vec![2], vec![2]).await.is_err());
    assert!(engine.set_files_wanted(id, &hash, vec![0, 2, 3, 4], false).await.is_err());
    let before = handle.file_choices();
    let saved = fs::read(state.join("session.json"))?;
    let priority_edit = BTreeMap::from([(4, FilePriority::Normal)]);
    // Reject the whole draft, even if the other field is valid.
    assert!(engine.edit_file_choices(id, &hash, vec![], vec![2], BTreeMap::from([(1, FilePriority::High)])).await.is_err());
    assert!(engine.edit_file_choices(id, &hash, vec![], vec![0, 2, 3, 4], priority_edit.clone()).await.is_err());
    assert_eq!(handle.file_choices(), before);
    let obstacle = state.join("session.json.tmp");
    fs::create_dir(&obstacle)?;
    assert!(engine.set_files_wanted(id, &hash, vec![2], false).await.is_err());
    assert!(engine.edit_file_choices(id, &hash, vec![], vec![2], priority_edit).await.is_err());
    assert_eq!(handle.file_choices(), before);
    assert_eq!(fs::read(state.join("session.json"))?, saved);
    // A no-op needs neither a writable session nor a stream/queue update.
    assert_eq!(wanted(engine.set_files_wanted(id, &hash, vec![2, 2], true).await?), [0, 2, 3, 4]);
    assert_eq!(wanted(engine.change_file_selection(id, &hash, vec![], vec![]).await?), [0, 2, 3, 4]);
    assert_eq!(wanted(engine.edit_file_choices(id, &hash, vec![2], vec![], BTreeMap::from([(2, FilePriority::Low)])).await?), [0, 2, 3, 4]);
    assert_eq!(engine.selection_revision(), rev);
    assert!(!reader.revoked());
    assert_eq!(handle.only_files(), None);
    fs::remove_dir(&obstacle)?;

    // The editor opens with file 4 omitted, checks 4 and unchecks 2. A library
    // operation also skips 3 and changes its priority. Each edit owns its deltas.
    engine.set_files_wanted(id, &hash, vec![4], false).await?;
    let (library, editor) = tokio::join!(
        engine.edit_file_choices(id, &hash, vec![], vec![3, 3], BTreeMap::from([(3, FilePriority::Low)])),
        engine.edit_file_choices(id, &hash, vec![4], vec![2], BTreeMap::from([(4, FilePriority::Normal)])),
    );
    library?;
    editor?;
    assert_eq!(wanted(engine.files(id)?), [0, 4]);
    assert_eq!(engine.selection_revision(), rev + 3);
    assert!(reader.revoked());
    assert!(handle.is_paused());
    let expected = BTreeMap::from([(2, FilePriority::Low), (3, FilePriority::Low)]);
    assert_eq!(handle.file_priorities(), expected);
    // Swap the only wanted file in one commit without an intermediate empty download.
    engine.set_files_wanted(id, &hash, vec![0], false).await?;
    assert_eq!(wanted(engine.change_file_selection(id, &hash, vec![2], vec![4]).await?), [2]);
    assert_eq!(handle.file_priority(2), FilePriority::Low);
    assert_eq!(handle.file_priorities(), expected);
    engine.stop().await;
    drop(handle);
    drop(engine);
    let restored = Engine::new(downloads, state, false).await?;
    let handle = restored.handle(id)?;
    handle.wait_until_initialized().await?;
    assert!(handle.is_paused());
    assert_eq!(wanted(restored.files(id)?), [2]);
    assert_eq!(handle.file_priority(2), FilePriority::Low);
    assert_eq!(handle.file_priorities(), expected);
    restored.stop().await;
    Ok(())
}

fn make_files(root: &Path) -> Result<()> {
    fs::create_dir(root)?;
    for (index, name) in ["a.wav", "b.wav", "c.wav", "d.wav"].iter().enumerate() {
        fs::write(root.join(name), vec![index as u8 + 1; PIECE + PIECE / 2])?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_priorities_drive_wire_requests_on_shared_pieces_and_yield_to_streaming() -> Result<()>
{
    check_wire_order(None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn next_episode_prepares_its_prefix_and_index_after_foreground_lookahead() -> Result<()> {
    check_wire_order(Some(1)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn next_track_reserves_a_bounded_index_at_an_unaligned_end() -> Result<()> {
    check_wire_order(Some(256 * 1024)).await
}

async fn check_wire_order(tail_bytes: Option<u64>) -> Result<()> {
    let prepare_next = tail_bytes.is_some();
    let large_index = tail_bytes.is_some_and(|bytes| bytes > 1);
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("seed");
        make_files(&source)?;
        if prepare_next {
            let count = if large_index { 90 } else { 70 };
            fs::write(source.join("c.wav"), vec![3; count * PIECE + PIECE / 2])?;
        }
        let seeder = Session::new_with_opts(
            source.clone(),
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
            .create_and_serve_torrent(
                &source,
                librqbit::CreateTorrentOptions {
                    piece_length: Some(PIECE as u32),
                    ..Default::default()
                },
            )
            .await?;
        seed.wait_until_completed().await?;
        let engine = Engine::new(
            temp.path().join("downloads"),
            temp.path().join("state"),
            false,
        )
        .await?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let hash = torrent.info_hash().as_string();
        let id = engine
            .import_with_priorities(
                torrent.as_bytes()?.to_vec(),
                None,
                vec![listener.local_addr()?],
                false,
                None,
                BTreeMap::from([
                    (0, FilePriority::Low),
                    (1, FilePriority::High),
                    (2, FilePriority::High),
                ]),
            )
            .await?
            .id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        assert!(handle.live().is_some());
        // Change the selection and priority together before the first handshake.
        engine
            .edit_file_choices(id, &hash, vec![], vec![1], BTreeMap::from([(2, FilePriority::Normal)]))
            .await?;
        engine
            .set_file_priorities(id, &hash, vec![3], FilePriority::High)
            .await?;
        let captured_choices = handle.file_choices();
        let stream_length = if prepare_next { (PIECE + 1) as u64 } else { 1 };
        let stream = handle.clone().stream_range(0, 0, stream_length).await?;
        let old = handle.prepare_next_file(2, true).unwrap();
        let next = if let Some(bytes) = tail_bytes {
            assert_eq!(old.progress(), Some((0, 65)));
            let next = handle.prepare_next_file_with_tail(2, bytes).unwrap();
            assert!(old.progress().is_none());
            Some(next)
        } else {
            // The two file pieces cover both the prefix and end; count them once.
            assert_eq!(old.progress(), Some((0, 2)));
            let short = handle.prepare_next_file_with_tail(2, u64::MAX).unwrap();
            assert_eq!(short.progress(), Some((0, 2)));
            None
        };
        drop(old);
        assert!(handle.prepare_next_file(1, true).is_none(), "file 1 is excluded");
        assert_eq!(handle.file_choices(), captured_choices);
        let (tx, mut requests) = mpsc::unbounded_channel();
        let proxy = tokio::spawn(observe_peer(listener, seeder.listen_addr().unwrap(), tx));
        handle.wait_until_completed().await?;
        // File 0 (low) shares piece 1 with excluded high-priority file 1.
        // File 2 (normal) shares piece 4 with high-priority file 3.
        // Only file 1 owns piece 2. A one-byte stream needs piece 0 first.
        let mut observed = Vec::new();
        while let Ok(piece) = requests.try_recv() {
            observed.push(piece);
        }
        if let Some(next) = next {
            // Foreground read and lookahead, both boundaries of file 2,
            // remaining prefix and suffix, high-priority neighbour, then gap.
            // A 256 KiB suffix spans 17 unaligned pieces. Only 16 qualify.
            let (last, first, total) = if large_index { (93, 78, 80) } else { (73, 73, 65) };
            let expected: Vec<_> = [0, 1, 3, last].into_iter().chain(4..67)
                .chain((first..last).rev()).chain([last + 1]).chain(67..first).collect();
            assert_eq!(observed, expected);
            assert_eq!(next.progress(), Some((total, total)));
            let partial = handle.prepare_next_file_with_tail(2, PIECE as u64).unwrap();
            assert_eq!(partial.progress(), Some((66, 66)));
            assert!(next.progress().is_none());
            drop(next);
            engine.set_files_wanted(id, &hash, vec![2], false).await?;
            assert!(partial.progress().is_none());
            assert!(handle.prepare_next_file(2, true).is_none());
            engine.set_files_wanted(id, &hash, vec![2], true).await?;
            let ready = handle.prepare_next_file(2, false).unwrap();
            assert_eq!(ready.progress(), Some((64, 64)));
            engine.pause(id).await?;
            assert!(ready.progress().is_none());
            assert!(handle.prepare_next_file(2, false).is_none());
        } else {
            assert_eq!(observed, [0, 4, 5, 3, 1]);
        }
        for file in engine.files(id)?.iter().filter(|f| f.wanted) {
            assert_eq!(file.progress_bytes, Some(file.bytes));
            assert_eq!(
                fs::read(handle.output_folder().join(&file.path))?,
                fs::read(source.join(&file.path))?,
            );
        }
        drop(stream);
        proxy.abort();
        engine.stop().await;
        seeder.stop().await;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn priorities_survive_restart_failed_save_exclusion_and_duplicate_imports() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("seed");
    make_files(&source)?;
    let torrent = librqbit::create_torrent(
        &source,
        Default::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    let hash = torrent.info_hash().as_string();
    let bytes = torrent.as_bytes()?.to_vec();
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
    let id = engine
        .import_with_priorities(
            bytes.clone(),
            None,
            vec![],
            true,
            None,
            BTreeMap::from([(0, FilePriority::High)]),
        )
        .await?
        .id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    engine
        .set_file_priorities(id, &hash, vec![1, 2], FilePriority::Low)
        .await?;
    engine.set_file_selection(id, vec![1, 3]).await?;
    assert!(handle.is_paused());
    let changed = engine
        .import_with_priorities(
            bytes,
            None,
            vec![],
            false,
            None,
            BTreeMap::from([(0, FilePriority::Low)]),
        )
        .await?;
    assert!(!changed.created);
    assert!(
        engine
            .set_file_priorities(id, "other", vec![0], FilePriority::Normal)
            .await
            .is_err()
    );
    assert!(
        engine
            .set_files_wanted(id, "other", vec![2], true)
            .await
            .is_err()
    );
    assert_eq!(
        handle
            .only_files()
            .unwrap()
            .into_iter()
            .collect::<HashSet<_>>(),
        HashSet::from([1, 3])
    );
    assert!(
        engine
            .set_file_priorities(id, &hash, vec![1, 99], FilePriority::High)
            .await
            .is_err()
    );
    let blocker = state.join("session.json.tmp");
    fs::create_dir(&blocker)?;
    assert!(
        engine
            .set_file_priorities(id, &hash, vec![1, 2], FilePriority::High)
            .await
            .is_err()
    );
    fs::remove_dir(blocker)?;
    assert_eq!(
        handle.file_priorities(),
        BTreeMap::from([
            (0, FilePriority::High),
            (1, FilePriority::Low),
            (2, FilePriority::Low),
        ])
    );
    drop(handle);
    engine.stop().await;
    drop(engine);
    let engine = Engine::new(downloads, state.clone(), false).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    assert!(engine.handle(id)?.is_paused());
    let files = engine.files(id)?;
    assert_eq!(
        files
            .iter()
            .map(|f| (f.wanted, f.priority))
            .collect::<Vec<_>>(),
        [
            (false, FilePriority::High),
            (true, FilePriority::Low),
            (false, FilePriority::Low),
            (true, FilePriority::Normal),
        ]
    );
    let rows = engine.set_file_selection(id, vec![0, 1, 2, 3]).await?;
    assert!(rows[0].wanted && rows[0].priority == FilePriority::High);
    engine
        .set_file_priorities(id, &hash, vec![0, 1, 2], FilePriority::Normal)
        .await?;
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("session.json"))?)?;
    assert!(
        persisted["torrents"][id.to_string()]
            .get("file_priorities")
            .is_none()
    );
    engine.stop().await;
    Ok(())
}
