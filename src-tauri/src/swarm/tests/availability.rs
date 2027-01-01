use super::*;
use crate::stream::{PieceWait, TransferState};
use sha1w::{ISha1, Sha1};
use tokio::net::TcpStream;

const PIECE: u32 = 16 * 1024;

// A real loopback peer. Each piece fits in one wire request, so the requested
// byte range, the wire index and the verified response are independently known.
async fn expect_request(peer: &mut TcpStream, index: u32) -> Result<()> {
    timeout(Duration::from_secs(2), async {
        loop {
            let size = peer.read_u32().await?;
            assert!(size <= 64 * 1024);
            let mut message = vec![0; size as usize];
            peer.read_exact(&mut message).await?;
            if message.first() == Some(&6) {
                assert_eq!(size, 13);
                assert_eq!(message[1..5], index.to_be_bytes());
                assert_eq!(message[5..9], 0u32.to_be_bytes());
                assert_eq!(message[9..13], PIECE.to_be_bytes());
                return anyhow::Ok(());
            }
        }
    })
    .await
    .with_context(|| format!("piece {index} waited for the five-second requester timer"))?
}

async fn supply(peer: &mut TcpStream, index: u32) -> Result<()> {
    peer.write_u32(9 + PIECE).await?;
    peer.write_u8(7).await?;
    peer.write_u32(index).await?;
    peer.write_u32(0).await?;
    peer.write_all(&vec![index as u8 + 1; PIECE as usize])
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn idle_peer_serves_seek_and_selection_changes_without_polling() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut info = format!(
        "d4:infod5:filesld6:lengthi{}e4:pathl5:a.waveed6:lengthi{PIECE}e4:pathl5:b.waveee\
         4:name5:Atlas12:piece lengthi{PIECE}e6:pieces60:",
        2 * PIECE
    )
    .into_bytes();
    for byte in 1..=3 {
        let mut sha = Sha1::new();
        sha.update(&vec![byte; PIECE as usize]);
        info.extend(sha.finish());
    }
    info.extend_from_slice(b"ee");
    let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let id = engine
        .import_prepared(info, None, vec![listener.local_addr()?], false, Some(vec![0]))
        .await?
        .id;
    let handle = engine.handle(id)?;
    let mut peer = accept_peer(&listener).await?;
    // Only piece 2 is advertised, and its file is excluded. Allow requests.
    peer.write_all(&[0, 0, 0, 2, 5, 0x20, 0, 0, 0, 1, 1]).await?;
    let (url, activity) = engine
        .observed_media_url(id, 0, &handle.info_hash().as_string())
        .await?;
    let http = reqwest::Client::builder().no_proxy().build()?;
    let start = u64::from(PIECE) + 17;
    let read = async {
        let response = http
            .get(url)
            .header("Range", format!("bytes={start}-{}", start + 7))
            .send()
            .await?;
        assert_eq!(response.status().as_u16(), 206);
        assert_eq!(&response.bytes().await?[..], &[2; 8]);
        anyhow::Ok(())
    };
    let advertise = async {
        let waiting = PieceWait {
            offset: start,
            state: TransferState::Downloading,
        };
        while activity.waiting() != Some(waiting) {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(activity.piece_sources(start).unwrap().announced, 0);
        // HAVE announces the missing playback piece on the same connection.
        peer.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 1]).await?;
        expect_request(&mut peer, 1).await?;
        supply(&mut peer, 1).await
    };
    timeout(Duration::from_secs(10), async {
        tokio::try_join!(read, advertise)
    })
    .await??;
    assert!(handle.file_byte_verified(0, start));
    // Replace {1, 2} with {0, 2}. The count alone would miss the change.
    peer.write_all(&[0, 0, 0, 2, 5, 0xa0]).await?;
    expect_request(&mut peer, 0).await?;
    // Hold piece 0 in flight so the transfer stays active. Selecting file 1
    // must wake the same idle peer without another announcement or reconnect.
    engine.set_file_selection(id, vec![0, 1]).await?;
    expect_request(&mut peer, 2).await?;
    supply(&mut peer, 0).await?;
    supply(&mut peer, 2).await?;
    timeout(Duration::from_secs(5), handle.wait_until_completed()).await??;
    assert!(handle.file_byte_verified(1, 0));
    engine.stop().await;
    Ok(())
}
