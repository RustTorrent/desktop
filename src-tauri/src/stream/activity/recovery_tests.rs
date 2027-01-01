use super::*;
use std::{sync::atomic::{AtomicUsize, Ordering}, task::Wake};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) { self.wake_by_ref(); }
    fn wake_by_ref(self: &Arc<Self>) { self.0.fetch_add(1, Ordering::SeqCst); }
}

fn fixture(
    activity: &Activity, target: u64, end: u64, now: Instant,
) -> (ObservedReader<DuplexStream>, DuplexStream) {
    let request = activity.start(0, CancellationToken::new());
    request.set_end(end);
    activity.0.lock().unwrap().ranges.get_mut(&request.id).unwrap()
        .reserve(ReserveSizing::new(0, 0, false, target), 1.0, now);
    let (source, peer) = tokio::io::duplex(64);
    (request.observe(source), peer)
}

fn read_at<R: AsyncRead + Unpin>(
    reader: &mut ObservedReader<R>, now: Instant, wake: &Waker, size: usize,
) -> Option<Vec<u8>> {
    let mut raw = vec![0; size];
    let mut buf = ReadBuf::new(&mut raw);
    match reader.poll_at(&mut Context::from_waker(wake), &mut buf, || now) {
        Poll::Pending => None,
        Poll::Ready(result) => { result.unwrap(); Some(buf.filled().to_vec()) }
    }
}

#[tokio::test]
async fn disk_contention_is_not_a_missing_piece_during_playback_or_recovery() {
    let now = Instant::now();
    let activity = Activity::default();
    let wake = Waker::noop();
    let request = activity.start(0, CancellationToken::new());
    request.set_end(64);
    let (source, mut writer) = tokio::io::duplex(64);
    let mut reader = request.observe_with(source, |_| false, |_| {});
    assert_eq!(read_at(&mut reader, now, wake, 1), None);
    assert!(activity.pending_reads().pending.is_empty());
    writer.write_all(b"ab").await.unwrap();
    assert_eq!(read_at(&mut reader, now, wake, 2).unwrap(), b"ab");
    drop(reader);

    let (mut reader, mut writer) = fixture(&activity, 4, 32, now);
    reader.waiting_for_piece = |_| false;
    writer.write_all(b"cd").await.unwrap();
    assert_eq!(read_at(&mut reader, now, wake, 4), None);
    assert!(activity.pending_reads().pending.is_empty());
    reader.waiting_for_piece = |_| true;
    assert_eq!(read_at(&mut reader, now, wake, 4), None);
    assert!(activity.pending_reads().still_waiting());
    writer.write_all(b"ef").await.unwrap();
    assert_eq!(read_at(&mut reader, now, wake, 4).unwrap(), b"cdef");
    assert!(activity.pending_reads().pending.is_empty());
}

#[tokio::test]
async fn draining_a_prefix_releases_queued_and_granted_disk_slots_before_http_backpressure() {
    use futures_util::FutureExt;
    use tokio::sync::Semaphore;
    use tokio_util::sync::PollSemaphore;

    // The verified prefix is ready. Reading its next byte competes with
    // peer writes for the only disk slot.
    const PREFIX: usize = 64 * 1024;
    struct DiskRead { slots: PollSemaphore, position: usize }
    impl AsyncRead for DiskRead {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            if self.position < PREFIX {
                let count = buf.remaining().min(PREFIX - self.position);
                buf.initialize_unfilled_to(count).fill(1);
                buf.advance(count);
                self.position += count;
            } else if self.position == PREFIX && buf.remaining() != 0 {
                let _permit = std::task::ready!(self.slots.poll_acquire(cx)).unwrap();
                buf.put_slice(&[2]);
                self.position += 1;
            }
            Poll::Ready(Ok(()))
        }
    }

    for action in ["release", "seek", "deadline", "speed"] {
        for granted in [false, true] {
            let slots = Arc::new(Semaphore::new(1));
            let mut busy = Some(slots.try_acquire().unwrap());
            let (probe, stream, _) = stalled_range(0, 1_000_000);
            assert!(probe.buffer_after_stall(&settled_read(&probe), 10_000, false));
            let disk = DiskRead { slots: PollSemaphore::new(slots.clone()), position: 0 };
            let mut reader = stream.request.observe_with(disk, |_| false,
                |disk| disk.slots = PollSemaphore::new(disk.slots.clone_inner()));
            let mut now = Instant::now();
            assert!(read_at(&mut reader, now, Waker::noop(), 1).is_none());
            assert_eq!(probe.reserve().unwrap().available, PREFIX as u64);
            assert!(probe.pending_reads().pending.is_empty());
            let mut writer = std::pin::pin!(slots.acquire());
            assert!(writer.as_mut().now_or_never().is_none());
            if granted {
                drop(busy.take());
                assert!(writer.as_mut().now_or_never().is_none(), "the reader must be first in line");
            }
            let _seek = match action {
                "seek" => Some(probe.0.activity.start(700_000, CancellationToken::new())),
                "release" => { probe.release_reserve(); None }
                "deadline" => { now += PREFIX_DEADLINE; None }
                "speed" => { probe.update_reserve_speed(0.25); None }
                _ => unreachable!(),
            };
            assert_eq!(read_at(&mut reader, now, Waker::noop(), 1).unwrap(), [1]);
            drop(busy);
            // No second poll of the HTTP reader and no grace period.
            let permit = writer.as_mut().now_or_never().expect("disk slot held by a slow decoder").unwrap();
            drop(permit);
            assert_eq!(read_at(&mut reader, now, Waker::noop(), PREFIX).unwrap(), vec![1; PREFIX - 1]);
            assert_eq!(read_at(&mut reader, now, Waker::noop(), 1).unwrap(), [2]);
            assert_eq!(reader.request.offset, (PREFIX + 1) as u64);
        }
    }
}

#[tokio::test]
async fn trickling_pieces_keep_one_deadline_from_the_first_verified_byte() {
    let start = Instant::now();
    let first = start + Duration::from_secs(30);
    let deadline = first + PREFIX_DEADLINE;
    let activity = Activity::default();
    let (mut reader, mut peer) = fixture(&activity, 20, 50, start);
    let wake = Waker::noop();
    assert_eq!(read_at(&mut reader, start, wake, 2), None);
    assert!(reader.deadline.is_none());
    assert_eq!(read_at(&mut reader, first, wake, 2), None);
    assert!(reader.deadline.is_none());
    for (offset, data) in [(0, b"ab"), (3000, b"cd"), (7999, b"ef")] {
        peer.write_all(data).await.unwrap();
        assert_eq!(read_at(&mut reader, first + Duration::from_millis(offset), wake, 2), None);
        assert_eq!(reader.deadline.as_ref().unwrap().deadline().into_std(), deadline);
        assert!(activity.0.lock().unwrap().last_recovery.is_none());
    }
    // More data arrives exactly at the deadline. Deliver the existing prefix
    // immediately and leave these new bytes in order for subsequent reads.
    peer.write_all(b"gh").await.unwrap();
    assert_eq!(read_at(&mut reader, deadline, wake, 2).unwrap(), b"ab");
    let sample = activity.0.lock().unwrap().last_recovery.unwrap();
    assert_eq!(sample, RecoverySample { available: 6, target: 20, elapsed: deadline - start,
        reason: RecoveryReason::Deadline, delivered_at: deadline });
    assert!(reader.deadline.is_none());
    peer.shutdown().await.unwrap();
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest, b"cdefgh");
    assert_eq!(activity.0.lock().unwrap().last_recovery, Some(sample));
}

#[tokio::test]
async fn an_expired_timer_wakes_the_reader_without_another_piece() {
    struct Signal(tokio::sync::Notify);
    impl Wake for Signal {
        fn wake(self: Arc<Self>) { self.0.notify_one(); }
        fn wake_by_ref(self: &Arc<Self>) { self.0.notify_one(); }
    }
    let activity = Activity::default();
    let now = Instant::now();
    let (mut reader, mut peer) = fixture(&activity, 12, 42, now);
    peer.write_all(b"abc").await.unwrap();
    let signal = Arc::new(Signal(tokio::sync::Notify::new()));
    let wake = Waker::from(signal.clone());
    assert_eq!(read_at(&mut reader, now, &wake, 8), None);
    // Shorten this already registered timer. Wait for the reader's own waker
    // rather than giving AsyncRead a second poll at an outer timeout.
    reader.deadline.as_mut().unwrap().as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(30));
    tokio::time::timeout(Duration::from_secs(3), signal.0.notified()).await.unwrap();
    assert_eq!(read_at(&mut reader, Instant::now(), &wake, 8).unwrap(), b"abc");
    assert_eq!(activity.0.lock().unwrap().last_recovery.unwrap().reason, RecoveryReason::Deadline);
}

#[tokio::test]
async fn releasing_or_superseding_a_hold_wakes_its_reader_and_never_records_a_recovery() {
    let now = Instant::now();
    for action in ["release", "replace", "reset", "rearm"] {
        let activity = Activity::default();
        let (mut reader, mut peer) = fixture(&activity, 16, 42, now);
        peer.write_all(b"abc").await.unwrap();
        let count = Arc::new(WakeCount::default());
        let wake = Waker::from(count.clone());
        assert!(read_at(&mut reader, now, &wake, 2).is_none());
        let before = count.0.load(Ordering::SeqCst);
        let mut newer = None;
        match action {
            "release" => activity.release_reserve(),
            "replace" => newer = Some(activity.start(15, CancellationToken::new())),
            "reset" => activity.reset(),
            "rearm" => {
                activity.release_reserve();
                activity.0.lock().unwrap().ranges.get_mut(&reader.request.id).unwrap()
                    .reserve(ReserveSizing::new(0, 0, false, 1), 1.0, now);
            }
            _ => unreachable!(),
        }
        assert!(count.0.load(Ordering::SeqCst) > before, "{action}");
        assert_eq!(read_at(&mut reader, now, &wake, 2).unwrap(), b"ab");
        assert_eq!(read_at(&mut reader, now, &wake, 2).unwrap(), b"c");
        assert!(activity.0.lock().unwrap().last_recovery.is_none());
        drop(reader);
        if let Some(range) = newer { assert!(activity.0.lock().unwrap().ranges.contains_key(&range.id)); }
    }
}

fn stalled_range(start: u64, end: u64) -> (ReadActivity, ObservedReader<DuplexStream>, DuplexStream) {
    let activity = Activity::default();
    let grant = CancellationToken::new();
    let mut request = activity.start(start, grant.child_token());
    request.set_end(end);
    request.set_pending(true);
    let probe = ReadActivity(Arc::new(Lease {
        token: Uuid::new_v4(), torrent: Weak::new(), grants: Weak::new(),
        lifetime: grant, activity, file_index: 0, file_bytes: 1_000_000, complete_at_open: false,
    }));
    let (source, peer) = tokio::io::duplex(512 * 1024);
    (probe, request.observe(source), peer)
}

fn settled_read(probe: &ReadActivity) -> PlaybackRead {
    let (_, since) = probe.0.activity.current_wait().unwrap();
    probe.playback_read(since + NOTICE_DELAY)
}

fn assert_completion(probe: &ReadActivity, permitted: bool) {
    assert_eq!(probe.permits_eof(), permitted);
    assert_eq!(probe.blocks_completion(), !permitted);
}

#[tokio::test]
async fn only_the_observed_stall_can_arm_a_reserve_after_progress_or_a_seek_to_the_same_byte() {
    let (probe, mut reader, mut peer) = stalled_range(100, 200);
    let first = settled_read(&probe);
    peer.write_all(b"abc").await.unwrap();
    assert_eq!(read_at(&mut reader, Instant::now(), Waker::noop(), 8).unwrap(), b"abc");
    assert_completion(&probe, true);
    assert!(read_at(&mut reader, Instant::now(), Waker::noop(), 8).is_none());
    let next = settled_read(&probe);
    assert_eq!(next.pending_offset, Some(103));
    assert!(!probe.buffer_after_stall(&first, 0, false));

    let cancel = probe.0.lifetime.child_token();
    let mut seek = probe.0.activity.start(103, cancel.clone());
    seek.set_end(150);
    assert_completion(&probe, true);
    seek.set_pending(true);
    assert_completion(&probe, false);
    let replacement = settled_read(&probe);
    assert_eq!(replacement.pending_offset, next.pending_offset);
    assert!(!probe.buffer_after_stall(&next, 0, true));
    assert!(probe.reserve().is_none());
    assert!(probe.buffer_after_stall(&replacement, 0, false));
    assert_eq!(probe.reserve().unwrap().target, 47);
    probe.release_reserve();
    // The same byte is still missing, but the original approval has been used.
    assert_completion(&probe, false);
    assert!(!probe.buffer_after_stall(&replacement, 0, false));
    let retry = settled_read(&probe);
    cancel.cancel();
    assert!(!probe.buffer_after_stall(&retry, 0, false));
    assert_completion(&probe, true);
}

#[tokio::test]
async fn a_yielded_prefix_blocks_completion_until_released_without_inventing_a_missing_byte() {
    let (probe, mut reader, mut peer) = stalled_range(0, 500_000);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 0, false));
    let prefix = vec![1; 16 * 16 * 1024];
    peer.write_all(&prefix).await.unwrap();
    assert!(read_at(&mut reader, Instant::now(), Waker::noop(), 32).is_none());
    assert_eq!(probe.playback_read(Instant::now()).pending_offset, None);
    assert_completion(&probe, false);
    probe.release_reserve();
    assert_eq!(read_at(&mut reader, Instant::now(), Waker::noop(), prefix.len()).unwrap(), prefix);
    assert_completion(&probe, true);
    assert!(probe.recovery_snapshot().1.is_none());
}

#[tokio::test]
async fn the_visible_reserve_follows_each_pending_byte_until_delivery() {
    let (probe, mut reader, mut peer) = stalled_range(70, 82);
    let activity = &probe.0.activity;
    let (_, since) = activity.current_wait().unwrap();
    let early = probe.playback_read(since + NOTICE_DELAY - Duration::from_millis(1));
    assert_eq!(early.pending_offset, None);
    assert_completion(&probe, false);
    assert!(!probe.buffer_after_stall(&early, 0, false));
    let ready = probe.playback_read(since + NOTICE_DELAY);
    assert_eq!(ready.pending_offset, Some(70));
    assert!(probe.buffer_after_stall(&ready, 0, false));
    for (chunk, next) in [(b"abc", 73), (b"def", 76)] {
        let before = probe.pending_reads();
        peer.write_all(chunk).await.unwrap();
        assert!(read_at(&mut reader, Instant::now(), Waker::noop(), 32).is_none());
        let (offset, changed) = activity.current_wait().unwrap();
        assert_eq!(offset, next);
        let read = probe.playback_read(changed);
        assert_eq!(read.pending_offset, Some(next));
        assert_eq!(read.buffer.unwrap().available, next - 70);
        assert_completion(&probe, false);
        assert!(!before.still_waiting());
        assert!(activity.waiting(changed).is_none());
    }
    peer.write_all(b"ghijkl").await.unwrap();
    assert_eq!(read_at(&mut reader, Instant::now(), Waker::noop(), 32).unwrap(), b"abcdefghijkl");
    let finished = probe.playback_read(Instant::now());
    assert!(finished.pending_offset.is_none() && finished.buffer.is_none());
    assert_eq!(finished.last_recovery.unwrap().available, 12);
    assert_completion(&probe, true);
}

#[tokio::test]
async fn a_reader_yield_or_new_seek_never_inherits_a_missing_piece() {
    let (probe, mut reader, mut peer) = stalled_range(0, 500_000);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 0, false));
    // Sixteen ready chunks yield to the runtime before polling for more data.
    let prefix = vec![1; 16 * 16 * 1024];
    peer.write_all(&prefix).await.unwrap();
    assert!(read_at(&mut reader, Instant::now(), Waker::noop(), 32).is_none());
    let yielding = probe.playback_read(Instant::now());
    assert_eq!(yielding.buffer.unwrap().available, prefix.len() as u64);
    assert_eq!(yielding.pending_offset, None);
    assert_completion(&probe, false);
    assert!(read_at(&mut reader, Instant::now(), Waker::noop(), 32).is_none());
    let next = prefix.len() as u64;
    assert_eq!(probe.playback_read(Instant::now()).pending_offset, Some(next));
    let activity = &probe.0.activity;
    let cancel = CancellationToken::new();
    let mut seek = activity.start(next, cancel.clone());
    seek.set_pending(true);
    let (_, since) = activity.current_wait().unwrap();
    let fresh = probe.playback_read(since);
    assert!(fresh.buffer.is_none() && fresh.pending_offset.is_none());
    assert_completion(&probe, false);
    assert_eq!(probe.playback_read(since + NOTICE_DELAY).pending_offset, Some(next));
    cancel.cancel();
    assert!(probe.playback_read(since + NOTICE_DELAY).pending_offset.is_none());
    assert_completion(&probe, true);
    activity.reset();
    assert!(probe.playback_read(since + NOTICE_DELAY).pending_offset.is_none());
}

#[tokio::test]
async fn speed_changes_use_the_original_range_and_a_sufficient_prefix_wakes_without_another_piece() {
    let (probe, mut reader, mut peer) = stalled_range(300_000, 710_000);
    probe.update_reserve_speed(0.75);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 10_000, false));
    assert_eq!(probe.reserve().unwrap().target, 187_500);
    let armed = probe.0.activity.0.lock().unwrap().ranges[&reader.request.id].reserve.as_ref().unwrap().requested_at;
    let first = armed + Duration::from_secs(12);
    let data: Vec<_> = (0..410_000).map(|i| (i % 251) as u8).collect();
    let count = Arc::new(WakeCount::default());
    let wake = Waker::from(count.clone());
    peer.write_all(&data[..100_000]).await.unwrap();
    assert_eq!(read_at(&mut reader, first, &wake, 1), None);
    probe.update_reserve_speed(2.0);
    // 410 kB remained at the original stall, 310 kB at the latest pending read.
    assert_eq!(probe.reserve().unwrap(), BufferSample { target: 410_000, available: 100_000, holding: true });
    peer.write_all(&data[100_000..200_000]).await.unwrap();
    assert_eq!(read_at(&mut reader, first + Duration::from_secs(1), &wake, 1), None);
    assert_eq!(reader.deadline.as_ref().unwrap().deadline().into_std(), first + PREFIX_DEADLINE);

    let before = count.0.load(Ordering::SeqCst);
    probe.update_reserve_speed(0.5);
    assert!(count.0.load(Ordering::SeqCst) > before);
    let delivered = first + Duration::from_secs(2);
    let mut received = read_at(&mut reader, delivered, &wake, 37).unwrap();
    assert_eq!(probe.recovery_snapshot(), (None, Some(RecoverySample {
        target: 125_000, available: 200_000, elapsed: delivered - armed, reason: RecoveryReason::Target,
        delivered_at: delivered,
    })));
    peer.write_all(&data[200_000..]).await.unwrap();
    peer.shutdown().await.unwrap();
    reader.read_to_end(&mut received).await.unwrap();
    assert_eq!(received, data);
    assert_eq!(reader.request.offset, 710_000);
}

#[tokio::test]
async fn speed_changes_keep_the_repeat_budget_and_first_byte_deadline_in_an_unknown_duration_file() {
    let (probe, mut reader, mut peer) = stalled_range(0, 1_000_000);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 0, true));
    assert_eq!(probe.reserve().unwrap().target, 1_000_000);
    let armed = probe.0.activity.0.lock().unwrap().ranges[&reader.request.id].reserve.as_ref().unwrap().requested_at;
    let first = armed + Duration::from_secs(6);
    peer.write_all(b"abc").await.unwrap();
    assert_eq!(read_at(&mut reader, first, Waker::noop(), 8), None);
    probe.update_reserve_speed(0.5);
    assert_eq!(probe.reserve().unwrap().target, 655_360);
    let deadline = first + PREFIX_DEADLINE;
    assert_eq!(read_at(&mut reader, deadline - Duration::from_millis(1), Waker::noop(), 8), None);
    assert_eq!(read_at(&mut reader, deadline, Waker::noop(), 8).unwrap(), b"abc");
    assert_eq!(probe.recovery_snapshot(), (None, Some(RecoverySample {
        available: 3, target: 655_360, elapsed: deadline - armed, reason: RecoveryReason::Deadline,
        delivered_at: deadline,
    })));
}

#[tokio::test]
async fn a_seek_keeps_the_confirmed_speed_and_replaces_the_previous_hold() {
    let (probe, mut old, mut peer) = stalled_range(0, 1_000_000);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 10_000, true));
    probe.update_reserve_speed(2.0);
    peer.write_all(b"old").await.unwrap();
    assert_eq!(read_at(&mut old, Instant::now(), Waker::noop(), 4), None);

    let mut seek = probe.0.activity.start(200_000, probe.0.lifetime.child_token());
    seek.set_end(1_000_000);
    seek.set_pending(true);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 10_000, false));
    assert_eq!(read_at(&mut old, Instant::now(), Waker::noop(), 4).unwrap(), b"old");
    assert_eq!(probe.recovery_snapshot(), (Some(BufferSample { available: 0, target: 500_000, holding: true }), None));
}

#[tokio::test]
async fn a_rate_confirmed_during_the_last_read_prevents_delivery_at_the_old_target() {
    struct ChangeSpeedOnRead { source: DuplexStream, probe: Option<ReadActivity> }
    impl AsyncRead for ChangeSpeedOnRead {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            if let Some(probe) = self.probe.take() { probe.update_reserve_speed(2.0); }
            Pin::new(&mut self.source).poll_read(cx, buf)
        }
    }
    let (probe, reader, mut peer) = stalled_range(0, 1_000_000);
    probe.update_reserve_speed(0.5);
    assert!(probe.buffer_after_stall(&settled_read(&probe), 10_000, false));
    assert_eq!(probe.reserve().unwrap().target, 125_000);
    let mut reader = reader.request.observe(ChangeSpeedOnRead { source: reader.reader, probe: Some(probe.clone()) });
    let first = Instant::now();
    let data: Vec<_> = (0..500_000).map(|i| (i % 251) as u8).collect();
    peer.write_all(&data[..125_000]).await.unwrap();
    assert_eq!(read_at(&mut reader, first, Waker::noop(), 32), None);
    assert_eq!(probe.recovery_snapshot(), (Some(BufferSample { available: 125_000, target: 500_000, holding: true }), None));
    peer.write_all(&data[125_000..]).await.unwrap();
    peer.shutdown().await.unwrap();
    let mut received = Vec::new();
    reader.read_to_end(&mut received).await.unwrap();
    assert_eq!(received, data);
    let sample = probe.recovery_snapshot().1.unwrap();
    assert_eq!((sample.available, sample.target, sample.reason), (500_000, 500_000, RecoveryReason::Target));
}

#[tokio::test]
async fn target_end_and_empty_eof_record_only_positive_delivery_for_the_current_grant() {
    let activity = Activity::default();
    let now = Instant::now();
    let (mut reader, mut peer) = fixture(&activity, 3, 50, now);
    peer.write_all(b"abc").await.unwrap();
    assert_eq!(read_at(&mut reader, now, Waker::noop(), 0).unwrap(), b"");
    assert!(activity.0.lock().unwrap().last_recovery.is_none());
    assert_eq!(read_at(&mut reader, now, Waker::noop(), 2).unwrap(), b"ab");
    assert_eq!(activity.0.lock().unwrap().last_recovery.unwrap().reason, RecoveryReason::Target);
    for (target, end) in [(6, 50), (2, 2)] {
        let (mut last, mut peer) = fixture(&activity, target, end, now);
        peer.write_all(b"ef").await.unwrap();
        peer.shutdown().await.unwrap();
        assert_eq!(read_at(&mut last, now, Waker::noop(), 8).unwrap(), b"ef");
        let sample = activity.0.lock().unwrap().last_recovery.unwrap();
        assert_eq!((sample.reason, sample.target, sample.available), (RecoveryReason::EndOfRange, target, 2));
    }
    let previous = activity.0.lock().unwrap().last_recovery;
    assert_eq!(read_at(&mut reader, now, Waker::noop(), 2).unwrap(), b"c");
    let (mut empty, mut peer) = fixture(&activity, 8, 50, now);
    peer.shutdown().await.unwrap();
    assert_eq!(read_at(&mut empty, now, Waker::noop(), 8).unwrap(), b"");
    assert_eq!(activity.0.lock().unwrap().last_recovery, previous);
    activity.reset();
    assert!(activity.0.lock().unwrap().last_recovery.is_none());
}
