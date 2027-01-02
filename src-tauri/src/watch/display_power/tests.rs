use super::*;

#[test]
fn a_window_or_decoder_change_never_keeps_a_stale_request() {
    for state in [
        None,
        Some(PlayState::Opening),
        Some(PlayState::Paused),
        Some(PlayState::Stopped),
        Some(PlayState::Ended),
        Some(PlayState::Error),
    ] {
        assert_eq!(activity(true, state, Some(10)), Activity::Stop);
    }
    for state in [PlayState::Playing, PlayState::Buffering] {
        assert_eq!(activity(false, Some(state), Some(12)), Activity::Stop);
        assert_eq!(activity(true, Some(state), None), Activity::Waiting);
    }
    assert_eq!(activity(true, Some(PlayState::Buffering), Some(12)), Activity::Waiting);
    assert_eq!(activity(true, Some(PlayState::Playing), Some(0)), Activity::Frame(0));
}

#[tokio::test]
async fn a_frozen_picture_cannot_renew_the_windows_request() {
    let now = Instant::now();
    let runtime = Handle::current();
    let mut power = DisplayPower::default();
    power.present(&runtime, 0, now);
    assert!(power.active(), "Windows did not grant both playback requests");
    let first = Arc::downgrade(power.held.as_ref().unwrap());
    let expiry = |power: &DisplayPower| {
        power.held.as_ref().unwrap().lock().unwrap().as_ref().unwrap().until
    };
    power.present(&runtime, 0, now + Duration::from_secs(2));
    assert_eq!(expiry(&power), now + GRACE);
    power.present(&runtime, 42_000, now + Duration::from_secs(3));
    assert_eq!(expiry(&power), now + Duration::from_secs(3) + GRACE);
    assert!(first.upgrade().is_some(), "each picture should share one OS request");

    // On wake the first frame may arrive before the expiry timer gets CPU time.
    power.present(&runtime, 55_000, now + GRACE * 2);
    assert!(first.upgrade().is_none());
    assert!(power.active());
    let second = Arc::downgrade(power.held.as_ref().unwrap());
    power.release();
    assert!(!power.active() && second.upgrade().is_none());
    power.present(&runtime, 55_000, now + GRACE * 2);
    assert!(power.active(), "resume can start at the same picture");
    let last = Arc::downgrade(power.held.as_ref().unwrap());
    drop(power);
    assert!(last.upgrade().is_none());
}

#[tokio::test]
async fn hiding_all_windows_releases_immediately_and_ignores_background_frames() {
    let runtime = Handle::current();
    let mut power = DisplayPower::default();
    let now = Instant::now();
    power.present(&runtime, 0, now);
    assert!(power.active());
    power.set_hidden_in_tray(true);
    assert!(!power.active());
    power.present(&runtime, 100, now + GRACE);
    assert!(!power.active());
    power.set_hidden_in_tray(false);
    assert!(!power.active());
    power.present(&runtime, 200, now + GRACE);
    assert!(power.active());
}

#[tokio::test]
async fn a_stopped_render_loop_loses_its_request_even_without_another_poll() {
    let runtime = Handle::current();
    let now = Instant::now();
    let (finished, released) = tokio::sync::oneshot::channel::<()>();
    let slot = Arc::new(Mutex::new(Some(Held {
        _request: finished,
        until: now + Duration::from_millis(30),
    })));
    // The first wake sees the renewed deadline. No UI frames follow.
    expire(&runtime, &slot, now);
    assert!(tokio::time::timeout(Duration::from_secs(3), released).await.unwrap().is_err());
    assert!(slot.lock().unwrap().is_none());
    assert!(now.elapsed() >= Duration::from_millis(30));
}

#[tokio::test]
async fn a_denied_request_does_not_retry_every_frame_or_block_a_later_retry() {
    let retry = Instant::now() + RETRY;
    let mut power = DisplayPower { retry: Some(retry), ..Default::default() };
    let runtime = Handle::current();
    for ms in 1..20 {
        power.present(&runtime, ms, retry - Duration::from_millis(1));
        assert!(!power.active());
    }
    power.present(&runtime, 19, retry);
    assert!(power.active());
    assert_eq!(power.retry, None);
}
