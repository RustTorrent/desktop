use super::{tests::offline_options, *};
use crate::stream::{PieceWait, ReadActivity, TransferState};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};

/// Forward a real loopback swarm connection and report each wire request.
pub(super) async fn observe_peer(
    listener: TcpListener,
    seeder: SocketAddr,
    requests: mpsc::UnboundedSender<u32>,
) -> Result<()> {
    observe_batch(listener, seeder, requests, 0).await
}

/// Hold the first batch until the client fills its request window, so the
/// seeder cannot advance the HTTP reader while we measure the opening order.
async fn observe_batch(
    listener: TcpListener,
    seeder: SocketAddr,
    requests: mpsc::UnboundedSender<u32>,
    mut remaining: usize,
) -> Result<()> {
    let (client, _) = listener.accept().await?;
    let peer = TcpStream::connect(seeder).await?;
    let (mut client_in, mut client_out) = client.into_split();
    let (mut peer_in, mut peer_out) = peer.into_split();
    let from_client = async move {
        let mut hello = [0; 68];
        client_in.read_exact(&mut hello).await?;
        peer_out.write_all(&hello).await?;
        let mut batch = Vec::new();
        loop {
            let size = client_in.read_u32().await?;
            ensure!(size <= 64 * 1024, "unexpected message length in test swarm");
            let mut message = vec![0; size as usize];
            client_in.read_exact(&mut message).await?;
            if size == 13 && message[0] == 6 {
                let piece = u32::from_be_bytes(message[1..5].try_into().unwrap());
                let _ = requests.send(piece);
                if remaining > 0 {
                    remaining -= 1;
                    batch.extend_from_slice(&size.to_be_bytes());
                    batch.extend_from_slice(&message);
                    if remaining == 0 {
                        peer_out.write_all(&batch).await?;
                    }
                    continue;
                }
            }
            peer_out.write_u32(size).await?;
            peer_out.write_all(&message).await?;
            if requests.is_closed() {
                break;
            }
        }
        tokio::io::copy(&mut client_in, &mut peer_out).await?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::try_join!(from_client, async {
        tokio::io::copy(&mut peer_in, &mut client_out).await?;
        Ok::<(), anyhow::Error>(())
    })?;
    Ok(())
}

async fn wait_for_piece(reads: &ReadActivity, offset: u64) -> Result<()> {
    timeout(Duration::from_secs(5), async {
        while reads.waiting()
            != Some(PieceWait {
                offset,
                state: TransferState::Paused,
            })
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("the HTTP range did not become the active missing piece")
}

struct PlaybackSwarm {
    engine: Engine,
    seeder: Arc<Session>,
    listener: TcpListener,
    id: usize,
    hash: String,
    folder: PathBuf,
    original: Vec<u8>,
    piece: usize,
    _temp: tempfile::TempDir,
}

const PIECE: usize = 16 * 1024;

async fn paused_playback(max_request_window: Option<usize>) -> Result<PlaybackSwarm> {
    let original = (0..5 * PIECE).map(|i| (i % 251) as u8).collect();
    paused_media(max_request_window, "muestra.wav", original).await
}

async fn paused_media(max_request_window: Option<usize>, name: &str, original: Vec<u8>) -> Result<PlaybackSwarm> {
    let temp = tempfile::tempdir()?;
    let seed_folder = temp.path().join("seed");
    fs::create_dir(&seed_folder)?;
    let piece = PIECE;
    let source = seed_folder.join(name);
    fs::write(&source, &original)?;
    let seeder = Session::new_with_opts(
        seed_folder,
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
                piece_length: Some(piece as u32),
                ..Default::default()
            },
        )
        .await?;
    seed.wait_until_completed().await?;
    let hash = torrent.info_hash().as_string();
    let downloads = temp.path().join("downloads");
    let folder = downloads.join(&hash);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(name), &original[..piece])?;
    // Both paused HTTP readers and the peer that eventually supplies the
    // missing piece must make progress with one shared disk slot.
    let mut options = SessionOptions { runtime_worker_threads: Some(1), ..offline_options() };
    if let Some(limit) = max_request_window {
        options.connect.get_or_insert_default().peer_opts.get_or_insert_default()
            .max_request_window = Some(limit);
    }
    let engine = Engine::with_options(
        downloads, temp.path().join("state"), options, &Default::default(),
    ).await?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let proxy_addr = listener.local_addr()?;
    let id = engine
        .add_prepared(
            torrent.as_bytes()?.to_vec(),
            None,
            vec![proxy_addr],
            true,
            None,
        )
        .await?;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    assert_eq!(handle.stats().progress_bytes, piece as u64);
    Ok(PlaybackSwarm { engine, seeder, listener, id, hash, folder, original, piece, _temp: temp })
}

// Only piece zero is present when playback starts. The mdat length points
// halfway into piece four. The following box spans pieces four and five.
fn indexed_media() -> Vec<u8> {
    let mut bytes = vec![0x51; 6 * PIECE];
    let index = 4 * PIECE + PIECE / 2;
    let index_size = bytes.len() - index;
    bytes[..24].copy_from_slice(b"\0\0\0\x18ftypisom\0\0\0\0isommp42");
    bytes[24..28].copy_from_slice(&((index - 24) as u32).to_be_bytes());
    bytes[28..32].copy_from_slice(b"mdat");
    bytes[index..index + 4].copy_from_slice(&(index_size as u32).to_be_bytes());
    bytes[index + 4..index + 8].copy_from_slice(b"moov");
    bytes
}

#[derive(Clone, Copy)]
enum OpeningRead {
    Full,
    ReopenPartial,
    Seek,
}

async fn observe_index_order(case: OpeningRead, expected: [u32; 5]) -> Result<()> {
    let name = if matches!(case, OpeningRead::Full) { "Coast.m4a" } else { "Coast.mp4" };
    let PlaybackSwarm { engine, seeder, listener, id, hash, folder, original, _temp, .. } =
        paused_media(Some(5), name, indexed_media()).await?;
    engine.set_file_priorities(id, &hash, vec![0], FilePriority::Low).await?;
    let handle = engine.handle(id)?;
    let choices = handle.file_choices();
    let http = reqwest::Client::builder().no_proxy().build()?;
    let (url, mut activity) = engine.observed_media_url(id, 0, &hash).await?;
    let mut opening = http.get(&url).send().await?.error_for_status()?;
    wait_for_piece(&activity, PIECE as u64).await?;
    let mut end = original.len();
    let mut seek = None;
    match case {
        OpeningRead::Full => {}
        OpeningRead::ReopenPartial => {
            // Revoke the full read. Even a range missing just the last byte
            // must retain its normal bounded read-ahead when opened afresh.
            drop(activity);
            assert!(opening.bytes().await.is_err());
            let (new_url, next) = engine.observed_media_url(id, 0, &hash).await?;
            activity = next;
            end -= 1;
            opening = http.get(new_url).header("Range", format!("bytes=0-{}", end - 1))
                .send().await?.error_for_status()?;
            wait_for_piece(&activity, PIECE as u64).await?;
        }
        OpeningRead::Seek => {
            // Leave the first connection open. Its blocked piece is still
            // useful, but its speculative requests must yield to the seek.
            let offset = 2 * PIECE;
            seek = Some(http.get(&url).header("Range", format!("bytes={offset}-"))
                .send().await?.error_for_status()?);
            wait_for_piece(&activity, offset as u64).await?;
        }
    }
    assert!(handle.is_paused());
    assert_eq!(handle.file_choices(), choices);
    assert_eq!(handle.stats().progress_bytes, PIECE as u64);
    let (tx, mut requests) = mpsc::unbounded_channel();
    let proxy = tokio::spawn(observe_batch(listener, seeder.listen_addr().unwrap(), tx, expected.len()));
    engine.resume_confirmed(id, &hash).await?;
    let mut order = Vec::new();
    for _ in expected {
        order.push(requests.recv().await.context("peer closed before the first batch")?);
    }
    assert_eq!(order, expected);
    if let Some(seek) = seek {
        assert_eq!(&seek.bytes().await?[..], &original[2 * PIECE..]);
    }
    assert_eq!(&opening.bytes().await?[..], &original[..end]);
    handle.wait_until_completed().await?;
    assert_eq!(handle.file_choices(), choices);
    assert_eq!(fs::read(folder.join(name))?, original);
    engine.stop().await;
    seeder.stop().await;
    proxy.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opening_index_interleaves_with_playback_after_the_blocked_piece() -> Result<()> {
    timeout(Duration::from_secs(30), observe_index_order(OpeningRead::Full, [1, 4, 2, 5, 3])).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opening_index_yields_to_a_seek_and_cannot_follow_a_reopened_short_range() -> Result<()> {
    timeout(Duration::from_secs(40), async {
        observe_index_order(OpeningRead::Seek, [2, 1, 3, 4, 5]).await?;
        observe_index_order(OpeningRead::ReopenPartial, [1, 2, 3, 4, 5]).await
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seek_outranks_an_older_blocked_range_on_the_same_player() -> Result<()> {
    timeout(Duration::from_secs(40), async {
        let PlaybackSwarm { engine, seeder, listener, id, hash, original, piece, _temp, .. } =
            paused_playback(Some(1)).await?;
        let (url, activity) = engine.observed_media_url(id, 0, &hash).await?;
        let http = reqwest::Client::builder().no_proxy().build()?;
        let read_from = |offset: usize| {
            let get = http.get(&url).header("Range", format!("bytes={offset}-"));
            tokio::spawn(async move { get.send().await?.error_for_status()?.bytes().await })
        };

        // The decoder can keep sequential and probe requests open across a seek.
        // All three must actually block before the peer connection is released.
        let sequential = read_from(0);
        wait_for_piece(&activity, piece as u64).await?;
        let probe = read_from(2 * piece);
        wait_for_piece(&activity, (2 * piece) as u64).await?;
        let offset = 4 * piece + 4;
        let seek = read_from(offset);
        wait_for_piece(&activity, offset as u64).await?;
        let target = activity.pending_reads();

        // A newer probe temporarily takes focus. Closing it must restore the
        // actual seek, including its priority, without another read on the socket.
        let endpoint = Url::parse(&url)?;
        let mut transient = TcpStream::connect(("127.0.0.1", endpoint.port().unwrap())).await?;
        transient.write_all(format!(
            "GET {} HTTP/1.1\r\nHost: localhost\r\nRange: bytes={}-\r\nConnection: close\r\n\r\n",
            endpoint.path(), 3 * piece
        ).as_bytes()).await?;
        wait_for_piece(&activity, (3 * piece) as u64).await?;
        assert!(!target.still_waiting());
        drop(transient);
        wait_for_piece(&activity, offset as u64).await?;
        assert!(target.still_waiting());

        let (tx, mut requests) = mpsc::unbounded_channel();
        let proxy = tokio::spawn(observe_peer(listener, seeder.listen_addr().unwrap(), tx));
        engine.resume_confirmed(id, &hash).await?;
        assert_eq!(requests.recv().await, Some((offset / piece) as u32));
        assert_eq!(&seek.await??[..], &original[offset..]);
        assert_eq!(&probe.await??[..], &original[2 * piece..]);
        assert_eq!(&sequential.await??[..], &original[..]);
        engine.stop().await;
        seeder.stop().await;
        proxy.abort();
        Ok(())
    }).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observed_player_tracks_the_requested_range_and_recovers_via_a_real_peer() -> Result<()> {
    timeout(Duration::from_secs(40), exercise_observed_playback()).await?
}

async fn exercise_observed_playback() -> Result<()> {
    let PlaybackSwarm { engine, seeder, listener, id, hash, folder, original, piece, _temp } =
        paused_playback(None).await?;
    let (first_tx, mut first_piece) = mpsc::unbounded_channel();
    let handle = engine.handle(id)?;
    {
        use futures_util::FutureExt;
        use std::io::SeekFrom;
        use tokio::io::AsyncSeekExt;
        let mut stream = handle.clone().stream(0).await?;
        stream.seek(SeekFrom::Start(piece as u64)).await?;
        assert!(stream.read_u8().now_or_never().is_none());
        assert!(stream.waiting_for_piece());
        let local = timeout(Duration::from_secs(2), handle.read_verified_window(0, 0, 32))
            .await.context("waiting for a peer prevented a verified disk read")??;
        assert_eq!(local, &original[..32]);
        assert!(stream.seek(SeekFrom::End(i64::MAX)).await.is_err());
        assert_eq!(stream.position(), piece as u64);
        assert!(stream.waiting_for_piece());
        stream.seek(SeekFrom::Start(7)).await?;
        assert!(!stream.waiting_for_piece());
        assert_eq!(stream.read_u8().await?, original[7]);
    }
    assert!(
        engine
            .observed_media_url(id, 0, "wrong torrent")
            .await
            .is_err()
    );
    assert!(engine.media_url(id, 0).await.is_err());
    let (url, activity) = engine.observed_media_url(id, 0, &hash).await?;
    let (other, second_player) = engine.observed_media_url(id, 0, &hash).await?;
    assert_ne!(other, url);
    assert_eq!(activity.state(), Some(TransferState::Paused));
    // A header probe ends at the first missing piece, even with a larger budget
    // and a live grant. Inspecting the header must leave the transfer paused.
    let (prefix, length) = timeout(Duration::from_secs(2), activity.opening_prefix(3 * piece))
        .await?.context("missing opening bytes")?;
    assert_eq!(prefix, original[..piece]);
    assert_eq!(length, original.len() as u64);
    assert!(activity.waiting().is_none() && handle.is_paused());
    let http = reqwest::Client::builder().no_proxy().build()?;
    assert!(http.head(&url).send().await?.status().is_success());
    let ready = http
        .get(&url)
        .header("Range", "bytes=0-31")
        .send()
        .await?
        .bytes()
        .await?;
    assert_eq!(&ready[..], &original[..32]);
    assert!(activity.waiting().is_none());
    let mut playing = http.get(&url).send().await?.error_for_status()?;
    let mut received = Vec::new();
    while received.len() < piece {
        received.extend(playing.chunk().await?.context("missing verified prefix")?);
    }
    wait_for_piece(&activity, piece as u64).await?;
    assert!(second_player.waiting().is_none());
    let endpoint = Url::parse(&url)?;
    let mut seek = TcpStream::connect(("127.0.0.1", endpoint.port().unwrap())).await?;
    let offset = 4 * piece + 4;
    seek.write_all(format!("GET {} HTTP/1.1\r\nHost: localhost\r\nRange: bytes={offset}-\r\nConnection: close\r\n\r\n", endpoint.path()).as_bytes()).await?;
    wait_for_piece(&activity, offset as u64).await?;
    drop(seek);
    wait_for_piece(&activity, piece as u64).await?;
    assert_eq!(received, original[..piece]);
    let old_ranges = activity.pending_reads();
    assert!(old_ranges.still_waiting());
    // An older HTTP range can still own read-ahead for most of the file
    // while the player is waiting for its replacement after a seek.
    let ahead = handle
        .clone()
        .stream_range(0, 0, original.len() as u64)
        .await?;
    let tail = http.get(&other).header("Range", format!("bytes={offset}-"));
    let tail = tokio::spawn(async move { tail.send().await?.error_for_status()?.bytes().await });
    wait_for_piece(&second_player, offset as u64).await?;
    assert_eq!(
        timeout(Duration::from_secs(2), handle.read_verified_window(0, 0, 64))
            .await.context("idle and waiting ranges exhausted the disk slots")??,
        &original[..64]
    );
    // Withhold the peer handshake while both a sequential read and a seek are
    // pending. A manual pause must keep both original HTTP requests alive.
    let seek_read = second_player.pending_reads();
    engine.resume_confirmed(id, &hash).await?;
    let (delayed, _) = listener.accept().await?;
    assert_eq!(second_player.waiting(), Some(PieceWait { offset: offset as u64, state: TransferState::Downloading }));
    engine.pause_confirmed(id, &hash).await?;
    drop(delayed);
    assert!(old_ranges.still_waiting() && seek_read.still_waiting());
    wait_for_piece(&second_player, offset as u64).await?;
    // The old demuxer never switched ranges, even though its replacement
    // already issued a successful seek. Revoke only the old player's grant.
    assert!(old_ranges.still_waiting());
    drop(activity);
    assert!(!old_ranges.still_waiting());
    assert!(playing.chunk().await.is_err());
    assert_eq!(http.get(&url).send().await?.status().as_u16(), 404);
    wait_for_piece(&second_player, offset as u64).await?;
    assert!(engine.resume_confirmed(id, "wrong torrent").await.is_err());
    assert!(handle.is_paused());
    let proxy = tokio::spawn(observe_peer(listener, seeder.listen_addr().unwrap(), first_tx));
    engine.recover_playback_transfer(id, &hash, &second_player.source(), TransferState::Paused).await?;
    assert_eq!(first_piece.recv().await, Some((offset / piece) as u32));
    assert_eq!(&tail.await??[..], &original[offset..]);
    assert!(!seek_read.still_waiting());
    drop(ahead);
    handle.wait_until_completed().await?;
    assert_eq!(fs::read(folder.join("muestra.wav"))?, original);
    assert_eq!(second_player.state(), Some(TransferState::Downloading));
    assert!(second_player.waiting().is_none());
    assert!(http.head(&other).send().await?.status().is_success());
    engine.remove(id).await?;
    assert_eq!(second_player.state(), None);
    assert!(second_player.opening_prefix(32).await.is_none());
    assert_eq!(http.head(&other).send().await?.status().as_u16(), 404);
    engine.stop().await;
    seeder.stop().await;
    proxy.abort();
    Ok(())
}
