use super::*;
use std::future::{pending, ready};

#[test]
fn only_bounded_current_markers_with_an_explicit_exception_are_eligible() {
    let now = UNIX_EPOCH + Duration::from_secs(2_000_000_000);
    let good = b"panic_report\nrt1 0.208.1 1999999995\nplayer 123456789abcdef0\n";
    let report = recover(good, now, now).unwrap();
    assert_eq!(report.kind(), "panic");
    assert_eq!(report.version(), "0.208.1");
    assert_eq!(report.component(), "player");
    assert_eq!(report.uptime(), "under_1m");
    assert!(recover(good, now, now + MAX_AGE).is_some());
    assert!(recover(good, now, now + MAX_AGE + Duration::from_secs(1)).is_none());
    assert!(recover(good, now + Duration::from_secs(1), now).is_none());
    for value in [
        "",
        "session_open\n",
        "panic_report\n",
        "session_open\nnative_exception\n",
        "session_open\nrt1 0.208.1 1999999995\n",
        "session_open\nrt1 0.208.1 1999999995\nstartup_failed\n",
        "panic_report\nrt1 0.208.1 1999999995\n",
        "panic_report\nrt1 0.208.1 2000000001\nplayer unknown\n",
        "panic_report\nrt1 0.208.1 1999999995\nprivate-file.mkv unknown\n",
        "panic_report\nrt1 0.208.1 1999999995\nplayer private-file.mkv\n",
        "panic_report\nrt1 0.208.1 1999999995\nplayer 123456789ABCDEF0\n",
        "panic_report\nrt1 0.208.1 1999999995\nplayer 1234\n",
        "panic_report\nrt1 0.208.1 1999999995\nplayer unknown\nextra\n",
        "panic_report\nrt1 0.208.1 1999999995\nplayer unknown\nnative_exception\nextra\n",
    ] {
        assert!(recover(value.as_bytes(), now, now).is_none(), "{value:?}");
    }
    for version in [
        "1.2.3+personal", "1.2.3-local", "1.2.03", "+1.2.3", "999999999.2.3", "1.2", "2.3.", "1.2.3.4",
    ] {
        assert!(!version_ok(version));
    }
    assert!(recover(&[b'a'; 129], now, now).is_none());
    assert!(recover(&[255], now, now).is_none());
}

#[test]
fn grouping_is_stable_across_public_build_paths_and_never_includes_a_filenames_prefix() {
    let first = site("src-tauri/src/engine/queue.rs", 12, 34).unwrap();
    assert_eq!(first.0, "engine");
    assert_eq!(site(r"C:\build\test\src-tauri\src\engine\queue.rs", 12, 34), Some(first));
    assert_eq!(site("/home/person/src-tauri/src/engine/queue.rs", 12, 34), Some(first));
    assert_ne!(site("src-tauri/src/engine/queue.rs", 12, 35), Some(first));
    assert_eq!(site("vendor/librqbit/src/piece_tracker.rs", 1, 4).unwrap().0, "engine");
    assert_eq!(site("src/library_ui/dialogs.rs", 2, 3).unwrap().0, "library");
    assert_eq!(site("src/player.rs", 2, 3).unwrap().0, "player");
    assert!(site("/home/person/downloads/secret.rs", 3, 4).is_none());
    assert!(site("src/../secret.rs", 3, 4).is_none());
    assert!(site("src/player/private.mkv", 3, 4).is_none());
}

#[test]
fn the_wire_body_matches_the_review_and_has_no_device_or_history_fields() {
    let report = fixture();
    let id = report.reference().parse::<uuid::Uuid>().unwrap();
    assert_eq!(id.get_version_num(), 4);
    assert_eq!(id.to_string(), report.reference());
    assert_ne!(report.reference(), fixture().reference());
    assert_eq!(report.reference(), report.clone().reference());
    let bytes = serde_json::to_vec(&report.payload).unwrap();
    assert!(bytes.len() <= 1024);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        serde_json::json!({
            "schema": 1, "reference": report.reference(), "version": report.version(),
            "platform": report.platform(), "kind": report.kind(), "component": report.component(),
            "site": report.site(), "uptime": report.uptime()
        })
    );
    assert_eq!(report.uptime(), "1m_to_10m");
    assert_eq!(duration_bucket(59), "under_1m");
    assert_eq!(duration_bucket(60), "1m_to_10m");
    assert_eq!(duration_bucket(600), "10m_to_1h");
    assert_eq!(duration_bucket(3600), "over_1h");
}

#[tokio::test]
async fn cancelling_does_not_retry_and_two_windows_can_only_send_the_same_incident_once() {
    fn assert_send<T: Send>(_: T) {}
    fn forbidden() -> std::future::Ready<Result<(), ()>> {
        panic!("unexpected transmission");
    }
    let report = fixture();
    assert_send(report.submit()); // constructing or dropping the future never sends
    let second = report.clone();
    {
        let send = report.submit_once(pending);
        tokio::pin!(send);
        assert!(futures_util::poll!(send.as_mut()).is_pending());
        assert!(second.submit_once(forbidden).await.is_err());
    }
    assert_eq!(report.state.load(Ordering::Acquire), READY);
    assert!(second.submit_once(|| ready(Err(()))).await.is_err());
    assert_eq!(report.state.load(Ordering::Acquire), READY);
    assert!(report.submit_once(|| ready(Ok(()))).await.is_ok());
    assert!(second.submit_once(forbidden).await.is_ok());
    let mut expired = fixture();
    expired.recorded = UNIX_EPOCH;
    assert!(expired.submit_once(forbidden).await.is_err());
}
