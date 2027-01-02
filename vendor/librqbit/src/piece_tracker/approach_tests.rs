fn approach_request(
    tracker: &mut PieceTracker,
    files: &FileInfos,
    candidate: PeerHandle,
    windows: &[std::ops::Range<u64>],
    blocked: &[ValidPieceIndex],
    offered: &[ValidPieceIndex],
    can_write: bool,
) -> AcquireResult {
    tracker.acquire_for_playback(
        AcquireRequest {
            peer: candidate,
            peer_avg_time: None,
            waiting_pieces: blocked,
            read_ahead: offered.iter().copied(),
            upcoming_pieces: &[],
            file_priorities: &make_default_file_priorities(files),
            file_infos: files,
            peer_has_piece: |piece| offered.contains(&piece),
            can_steal: |_| can_write,
        },
        windows,
    )
}

fn expire_sent_request(owner: &InflightPiece) {
    *owner.progress.lock().unwrap().waiting_since.as_mut().unwrap() -= Duration::from_secs(2);
}

#[test]
fn approaching_gap_yields_to_free_then_stalled_blocked_reads() {
    let (mut tracker, pieces @ [near, stalled, free], files) = slow_stream();
    tracker.reserve_piece(stalled, peer(1));
    for piece in [near, stalled] {
        let owner = tracker.get_inflight(piece).unwrap();
        owner.request_sent(peer(1));
        expire_sent_request(owner);
    }
    let range = 0..files[0].len;
    let acquire = |tracker: &mut PieceTracker| {
        approach_request(
            tracker, &files, peer(2), std::slice::from_ref(&range), &[stalled, free], &pieces, true,
        )
    };
    assert!(matches!(acquire(&mut tracker), AcquireResult::Reserved(p) if p == free));
    assert!(matches!(acquire(&mut tracker), AcquireResult::Stolen { piece, .. } if piece == stalled));
    assert!(tracker.owns_download(near, peer(1)));
}

#[test]
fn approaching_gap_advances_after_verification_and_precedes_distant_read_ahead() {
    let (mut tracker, checking, files) = checking_first_piece(3);
    let lengths = tracker.chunks().get_lengths();
    let len = u64::from(lengths.default_piece_length());
    let near = lengths.validate_piece_index(1).unwrap();
    let distant = lengths.validate_piece_index(2).unwrap();
    tracker.reserve_piece(near, peer(1));
    let owner = tracker.get_inflight(near).unwrap();
    owner.request_sent(peer(1));
    expire_sent_request(owner);
    let acquire = |tracker: &mut PieceTracker, end, offered: &[ValidPieceIndex]| {
        let range = len - 1..end;
        approach_request(tracker, &files, peer(2), std::slice::from_ref(&range), &[], offered, true)
    };
    // Until the check finishes, this window's first gap is still the first piece.
    assert!(matches!(
        acquire(&mut tracker, len + 1, &[checking, near]),
        AcquireResult::NoneAvailable
    ));
    assert!(tracker.finish_verification(checking, &files, Ok(true)).unwrap());
    assert!(matches!(
        acquire(&mut tracker, len, &[checking, near]),
        AcquireResult::NoneAvailable
    ));
    assert!(matches!(
        acquire(&mut tracker, len + 1, &[distant, near]),
        AcquireResult::Stolen { piece, from_peer } if piece == near && from_peer == peer(1)
    ));
    assert!(!tracker.is_inflight(distant));
}

#[test]
fn approaching_gap_is_per_reader_even_when_the_helper_only_has_a_later_piece() {
    let (mut tracker, [first, later, _], files) = slow_stream();
    let len = u64::from(tracker.chunks().get_lengths().default_piece_length());
    tracker.reserve_piece(later, peer(1));
    let owner = tracker.get_inflight(later).unwrap();
    owner.request_sent(peer(1));
    expire_sent_request(owner);
    let windows = [1..2 * len, len + 5..len + 6];
    assert!(matches!(
        approach_request(&mut tracker, &files, peer(2), &windows[..1], &[], &[later], true),
        AcquireResult::NoneAvailable
    ));
    assert!(matches!(
        approach_request(&mut tracker, &files, peer(2), &windows, &[], &[later], true),
        AcquireResult::Stolen { piece, .. } if piece == later
    ));
    assert!(tracker.owns_download(first, peer(1)));
}

#[test]
fn approaching_gap_counts_only_sent_requests_and_cannot_bounce_back() {
    let (mut tracker, [piece, ..], files) = slow_stream();
    let range = 0..files[0].len;
    let acquire = |tracker: &mut PieceTracker, id, writable| {
        approach_request(tracker, &files, peer(id), std::slice::from_ref(&range), &[], &[piece], writable)
    };
    // A local rate limit has held this reservation for three seconds.
    assert!(matches!(
        acquire(&mut tracker, 2, true),
        AcquireResult::RetryAfter(delay) if delay == Duration::from_secs(2)
    ));
    tracker.get_inflight(piece).unwrap().request_sent(peer(1));
    assert!(matches!(
        acquire(&mut tracker, 2, true),
        AcquireResult::RetryAfter(delay) if !delay.is_zero()
    ));
    expire_sent_request(tracker.get_inflight(piece).unwrap());
    assert!(matches!(acquire(&mut tracker, 1, true), AcquireResult::NoneAvailable));
    assert!(matches!(acquire(&mut tracker, 2, false), AcquireResult::RetryAfter(_)));
    assert!(matches!(acquire(&mut tracker, 2, true), AcquireResult::Stolen { .. }));
    let replacement = tracker.get_inflight(piece).unwrap();
    replacement.request_sent(peer(2));
    expire_sent_request(replacement);
    assert!(matches!(acquire(&mut tracker, 1, true), AcquireResult::NoneAvailable));
    assert!(tracker.owns_download(piece, peer(2)));
}

#[test]
fn approaching_gap_preserves_interrupted_blocks_and_waits_for_local_writes() {
    let (mut tracker, piece, files) = irregular_piece();
    let chunks: Vec<_> = tracker.chunks().get_lengths().iter_chunk_infos(piece).collect();
    let range = 0..files[0].len;
    let acquire = |tracker: &mut PieceTracker, id| {
        approach_request(tracker, &files, peer(id), std::slice::from_ref(&range), &[], &[piece], true)
    };
    let block = [7; CHUNK_SIZE as usize];
    tracker.reserve_piece(piece, peer(1));
    tracker.mark_chunk_downloaded(&Piece::from_data(0, 0, &block));
    assert_eq!(tracker.release_pieces_owned_by(peer(1)).released, 1);
    assert!(matches!(acquire(&mut tracker, 2), AcquireResult::Reserved(p) if p == piece));
    let owner = tracker.get_inflight(piece).unwrap();
    owner.request_sent(peer(2));
    owner.request_sent(peer(2));
    expire_sent_request(owner);
    assert!(owner.block_received(peer(2)));
    assert!(matches!(acquire(&mut tracker, 3), AcquireResult::RetryAfter(_)));
    tracker.mark_chunk_downloaded(&Piece::from_data(0, CHUNK_SIZE, &block));
    tracker.block_stored(piece);
    assert!(matches!(
        acquire(&mut tracker, 3),
        AcquireResult::RetryAfter(delay) if !delay.is_zero()
    ));
    expire_sent_request(tracker.get_inflight(piece).unwrap());
    assert!(matches!(
        acquire(&mut tracker, 3),
        AcquireResult::Stolen { from_peer, .. } if from_peer == peer(2)
    ));
    for (index, chunk) in chunks.iter().enumerate() {
        assert_eq!(tracker.chunks().is_chunk_stored(chunk), index < 2);
        assert!(!tracker.chunks().is_chunk_ready_to_upload(chunk));
    }
    assert!(matches!(
        tracker.mark_chunk_downloaded(&Piece::from_data(0, 2 * CHUNK_SIZE, &[7; 11])),
        Some(ChunkMarkingResult::Completed)
    ));
    assert!(matches!(tracker.begin_verification(piece), Some((_, true))));
    assert!(tracker.finish_verification(piece, &files, Ok(true)).unwrap());
    assert_eq!(tracker.chunks().get_remaining_bytes(), 0);
    assert!(chunks.iter().all(|chunk| tracker.chunks().is_chunk_ready_to_upload(chunk)));
}

#[test]
fn approaching_gap_cannot_be_stolen_early_by_a_measured_helper() {
    let (mut tracker, [piece, ..], files) = slow_stream();
    let range = 0..files[0].len;
    let acquire = |tracker: &mut PieceTracker| {
        tracker.acquire_for_playback(
            AcquireRequest {
                peer: peer(2),
                peer_avg_time: Some(Duration::from_millis(20)),
                waiting_pieces: &[],
                read_ahead: std::iter::once(piece),
                upcoming_pieces: &[],
                file_priorities: &make_default_file_priorities(&files),
                file_infos: &files,
                peer_has_piece: |p| p == piece,
                can_steal: |_| true,
            },
            std::slice::from_ref(&range),
        )
    };
    assert!(matches!(acquire(&mut tracker), AcquireResult::RetryAfter(_)));
    tracker.get_inflight(piece).unwrap().request_sent(peer(1));
    assert!(matches!(acquire(&mut tracker), AcquireResult::RetryAfter(_)));
    assert!(tracker.owns_download(piece, peer(1)));
    expire_sent_request(tracker.get_inflight(piece).unwrap());
    assert!(matches!(acquire(&mut tracker), AcquireResult::Stolen { piece: p, .. } if p == piece));
}

#[test]
fn measured_helper_times_the_first_request_when_an_approaching_gap_blocks() {
    let (mut tracker, [piece, ..], files) = slow_stream();
    let range = 0..files[0].len;
    let acquire = |tracker: &mut PieceTracker, blocked: bool| {
        let head = [piece];
        tracker.acquire_for_playback(
            AcquireRequest {
                peer: peer(2),
                peer_avg_time: Some(Duration::from_millis(20)),
                waiting_pieces: if blocked { &head } else { &[] },
                read_ahead: std::iter::empty(),
                upcoming_pieces: &[],
                file_priorities: &make_default_file_priorities(&files),
                file_infos: &files,
                peer_has_piece: |p| p == piece,
                can_steal: |_| true,
            },
            if blocked { &[] } else { std::slice::from_ref(&range) },
        )
    };
    // The transfer is locally rate-limited for three seconds. The reader
    // catches up to the gap before the owner can send the first request.
    assert!(matches!(acquire(&mut tracker, false), AcquireResult::RetryAfter(_)));
    assert!(matches!(acquire(&mut tracker, true),
        AcquireResult::RetryAfter(wait) if wait == MIN_STREAM_TAKEOVER));
    tracker.get_inflight(piece).unwrap().request_sent(peer(1));
    assert!(matches!(acquire(&mut tracker, true),
        AcquireResult::RetryAfter(wait) if !wait.is_zero() && wait <= MIN_STREAM_TAKEOVER));
    // A measured helper can still respond faster than an unmeasured one.
    let owner = tracker.get_inflight(piece).unwrap();
    *owner.progress.lock().unwrap().waiting_since.as_mut().unwrap() -= MIN_STREAM_TAKEOVER;
    owner.request_sent(peer(1));
    assert!(matches!(acquire(&mut tracker, true),
        AcquireResult::Stolen { piece: p, from_peer } if p == piece && from_peer == peer(1)));
}
