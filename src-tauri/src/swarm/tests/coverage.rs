use super::*;
use sha1w::{ISha1, Sha1};
use std::fs;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn distinct_announced_pieces_follow_the_verified_local_file_selection() -> Result<()> {
    const PIECE: usize = 16 * 1024;
    let tmp = tempfile::tempdir()?;
    let mut torrent = format!(
        "d4:infod5:filesld6:lengthi{}e4:pathl5:a.binee\
         d6:lengthi{}e4:pathl5:b.bineed6:lengthi{}e4:pathl5:c.binee\
         d6:lengthi{}e4:pathl5:d.avieed4:attr1:p6:lengthi1e4:pathl3:padeee\
         4:name5:Atlas12:piece lengthi{PIECE}e6:pieces1360:",
        PIECE, PIECE / 2, PIECE * 63, PIECE * 5 / 2,
    ).into_bytes();
    let mut sha = Sha1::new();
    sha.update(&[37; PIECE]);
    torrent.extend(sha.finish().repeat(67));
    let mut padding = Sha1::new();
    padding.update(&[0]);
    torrent.extend_from_slice(&padding.finish());
    torrent.extend_from_slice(b"ee");
    let hash = librqbit::torrent_from_bytes(&torrent)?.info_hash.as_string();
    let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
    let folder = engine.default_folder().join(&hash);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("a.bin"), vec![37; PIECE])?;

    let first = TcpListener::bind("127.0.0.1:0").await?;
    let second = TcpListener::bind("127.0.0.1:0").await?;
    let addresses = [first.local_addr()?, second.local_addr()?];
    let id = engine.import_prepared(torrent, None, addresses.to_vec(), false, Some(vec![0, 1, 3])).await?.id;
    let handle = engine.handle(id)?;
    let inspect = |file, offset, expected, announcements: [Option<bool>; 2]| {
        let swarm = Swarm::peers_for_read(&handle, file, offset);
        assert_eq!(swarm.read_piece, expected);
        assert_eq!(swarm.peers.len(), 2);
        for (addr, expected) in addresses.iter().zip(announcements) {
            let peer = swarm.peers.iter().find(|p| p.address == addr.to_string()).unwrap();
            assert_eq!(peer.announces_read_piece, expected, "{addr}, file {file}, offset {offset}");
        }
    };
    let (mut a, mut b) = tokio::try_join!(accept_peer(&first), accept_peer(&second))?;
    let wait = |missing: u32, announced: u32, useful: [Option<u32>; 2]| {
        let handle = &handle;
        async move {
            timeout(Duration::from_secs(5), async {
                loop {
                    let swarm = Swarm::peers(handle);
                    if swarm.coverage == Some(PeerCoverage { missing, announced })
                        && addresses.iter().zip(useful).all(|(addr, count)| swarm.peers.iter().any(|p|
                            p.address == addr.to_string() && p.useful_pieces == count
                                && p.missing_selected_pieces == Some(missing)))
                    {
                        return;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            }).await.with_context(|| format!("expected {announced}/{missing} distinct pieces, peers {useful:?}"))
        }
    };
    // Piece 0 is locally verified. Pieces 1 and 64 straddle file boundaries.
    // The four missing pieces in the selected files are 1, 64, 65 and 66.
    wait(4, 0, [None, None]).await?;
    inspect(3, 0, Some(ReadPiece::Missing(64)), [None, None]);
    inspect(0, 0, Some(ReadPiece::Verified(0)), [None, None]);
    for (file, offset) in [(3, (PIECE * 5 / 2) as u64), (4, 0), (5, 0)] {
        inspect(file, offset, None, [None, None]); // EOF, a nonempty padding file, absent file.
    }
    // d.avi starts halfway into piece 64. File offsets must include the shared
    // boundary, even though the neighbouring file is excluded from downloading.
    let (_, movie) = engine.observed_media_url(id, 3, &hash).await?;
    assert_eq!(movie.piece_index_at(0), Some(64));
    assert_eq!(movie.piece_index_at((PIECE / 2 - 1) as u64), Some(64));
    assert_eq!(movie.piece_index_at((PIECE / 2) as u64), Some(65));
    assert_eq!(movie.piece_index_at((PIECE * 5 / 2) as u64), None);
    let sources = |announced, unknown| Some(librqbit::PieceSources { connected: 2, announced, unknown });
    assert_eq!(movie.piece_sources(0), sources(0, 2));
    assert_eq!(movie.piece_sources((PIECE * 5 / 2) as u64), None);
    let live = handle.live().unwrap();
    assert_eq!(live.missing_piece_sources(0, 0), None); // Already verified.
    assert_eq!(live.missing_piece_sources(4, 0), None);
    let bitfield = |pieces: &[usize]| {
        let mut msg = vec![0; 14];
        msg[3] = 10;
        msg[4] = 5;
        msg[13] = 0x0f; // The four spare wire bits describe no real piece.
        for &piece in pieces { msg[5 + piece / 8] |= 0x80 >> (piece % 8); }
        msg
    };
    a.write_all(&bitfield(&[0, 1, 4, 64])).await?;
    wait(4, 2, [Some(2), None]).await?;
    inspect(3, 0, Some(ReadPiece::Missing(64)), [Some(true), None]);
    assert_eq!(movie.piece_sources(0), sources(1, 1));
    b.write_all(&bitfield(&[1, 64, 65])).await?;
    wait(4, 3, [Some(2), Some(3)]).await?;
    inspect(3, (PIECE / 2 - 1) as u64, Some(ReadPiece::Missing(64)), [Some(true), Some(true)]);
    inspect(3, (PIECE / 2) as u64, Some(ReadPiece::Missing(65)), [Some(false), Some(true)]);
    inspect(3, (3 * PIECE / 2) as u64, Some(ReadPiece::Missing(66)), [Some(false), Some(false)]);
    let ordinary = Swarm::peers(&handle);
    assert!(ordinary.read_piece.is_none() && ordinary.peers.iter().all(|p| p.announces_read_piece.is_none()));
    assert_eq!(movie.piece_sources(0), sources(2, 0));
    assert_eq!(movie.piece_sources((PIECE / 2 - 1) as u64), sources(2, 0));
    assert_eq!(movie.piece_sources((PIECE / 2) as u64), sources(1, 0));
    assert_eq!(movie.piece_sources((3 * PIECE / 2) as u64), sources(0, 0));
    engine.set_file_selection(id, vec![2]).await?;
    assert_eq!(movie.piece_index_at(0), None);
    assert_eq!(movie.piece_sources(0), None);
    wait(64, 3, [Some(3), Some(2)]).await?;
    b.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 66]).await?;
    engine.set_file_selection(id, vec![0, 1, 3]).await?;
    wait(4, 4, [Some(2), Some(4)]).await?;
    inspect(3, (3 * PIECE / 2) as u64, Some(ReadPiece::Missing(66)), [Some(false), Some(true)]);
    let (_, reopened) = engine.observed_media_url(id, 3, &hash).await?;
    assert_eq!(reopened.piece_sources((3 * PIECE / 2) as u64), sources(1, 0));
    assert_eq!(movie.piece_sources(0), None);
    drop(b);
    let remaining = Some(librqbit::PieceSources { connected: 1, announced: 0, unknown: 0 });
    timeout(Duration::from_secs(5), async {
        while reopened.piece_sources((3 * PIECE / 2) as u64) != remaining {
            sleep(Duration::from_millis(10)).await;
        }
    }).await.context("the disconnected peer remained a playback source")?;
    let remaining = Swarm::peers_for_read(&handle, 3, (3 * PIECE / 2) as u64);
    assert_eq!(remaining.peers.len(), 1);
    assert_eq!(remaining.peers[0].announces_read_piece, Some(false));
    engine.set_file_selection(id, vec![0]).await?;
    let completed = Swarm::peers(&handle);
    assert_eq!(completed.coverage, Some(PeerCoverage::default()));
    assert!(completed.peers.iter().all(|peer| peer.useful_pieces == Some(0)));
    engine.pause(id).await?;
    let verified = Swarm::peers_for_read(&handle, 0, 0);
    assert_eq!(verified.read_piece, Some(ReadPiece::Verified(0)));
    assert!(verified.peers.is_empty());
    assert!(Swarm::peers_for_read(&handle, 3, 0).read_piece.is_none());
    assert!(handle.is_paused());
    engine.stop().await;
    Ok(())
}
