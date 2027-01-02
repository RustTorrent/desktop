use super::*;
use std::slice;

fn download(hash: &str, id: usize) -> TorrentRow {
    TorrentRow {
        id,
        info_hash: hash.into(),
        name: String::new(),
        state: "downloading",
        manual_transfer_state: None,
        needs_space_review: false,
        can_locate_folder: false,
        queue_position: None,
        progress_available: true,
        progress_bytes: 0,
        fetched_bytes: 0,
        verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
        total_bytes: 8 * 1024 * 1024,
        download_bps: 0,
        upload_bps: 0,
        peers: 0,
        seeders: 0,
        leechers: 0,
        unknown_peers: 0,
        error: None,
        discovery_hint: None,
    }
}

fn observe_for(history: &mut HealthHistory, row: &TorrentRow, clock: &mut Instant, seconds: u64) {
    for _ in 0..seconds {
        *clock += Duration::from_secs(1);
        history.observe(slice::from_ref(row), *clock);
    }
}

#[test]
fn idle_time_belongs_to_the_current_kind_of_wait() {
    let mut time = Instant::now();
    let mut history = HealthHistory::default();
    let mut row = download("a", 1);
    history.observe(slice::from_ref(&row), time);
    observe_for(&mut history, &row, &mut time, 29);
    assert_eq!(history.status(&row), None);
    observe_for(&mut history, &row, &mut time, 1);
    assert_eq!(history.status(&row), Some(TransferHealth::WaitingForPeers { idle_for: IDLE_INTERVAL }));

    row.peers = 1;
    observe_for(&mut history, &row, &mut time, 1);
    assert_eq!(history.status(&row), None);
    for _ in 0..8 {
        // Data arrives in blocks. No complete piece or rounded speed yet.
        row.fetched_bytes += 16_384;
        observe_for(&mut history, &row, &mut time, 5);
        assert_eq!(history.status(&row), None);
    }
    observe_for(&mut history, &row, &mut time, 26);
    assert_eq!(history.status(&row), Some(TransferHealth::WaitingForData { idle_for: IDLE_INTERVAL }));
    row.peers = 2;
    observe_for(&mut history, &row, &mut time, 1);
    assert!(matches!(history.status(&row), Some(TransferHealth::WaitingForData { .. })));
    row.progress_bytes += 16_384;
    observe_for(&mut history, &row, &mut time, 1);
    assert_eq!(history.status(&row), None);
}

#[test]
fn other_states_suspension_and_reimport_cannot_inherit_a_wait() {
    let mut time = Instant::now();
    let mut history = HealthHistory::default();
    let mut row = download("a", 1);
    for state in ["checking", "paused", "queued", "complete", "error"] {
        history.observe(slice::from_ref(&row), time);
        observe_for(&mut history, &row, &mut time, 30);
        assert!(history.status(&row).is_some());
        row.state = state;
        row.discovery_hint = Some("test");
        observe_for(&mut history, &row, &mut time, 1);
        assert_eq!(history.status(&row), None);
        row.state = "downloading";
        row.discovery_hint = None;
        assert_eq!(history.status(&row), None);
    }
    history.observe(slice::from_ref(&row), time);
    observe_for(&mut history, &row, &mut time, 30);
    time += Duration::from_secs(90);
    history.observe(slice::from_ref(&row), time);
    assert_eq!(history.status(&row), None);
    observe_for(&mut history, &row, &mut time, 30);
    row.id += 1;
    history.observe(slice::from_ref(&row), time);
    assert_eq!(history.status(&row), None);
    observe_for(&mut history, &row, &mut time, 30);
    history.observe(&[], time);
    history.observe(slice::from_ref(&row), time);
    assert_eq!(history.status(&row), None);
    row.progress_bytes = row.total_bytes;
    observe_for(&mut history, &row, &mut time, 35);
    assert_eq!(history.status(&row), None);
}

#[test]
fn changing_selection_and_reusing_an_id_starts_a_fresh_observation() {
    let mut time = Instant::now();
    let mut history = HealthHistory::default();
    let mut row = download("a", 3);
    history.observe(slice::from_ref(&row), time);
    observe_for(&mut history, &row, &mut time, 30);
    row.total_bytes += 10;
    observe_for(&mut history, &row, &mut time, 1);
    assert_eq!(history.status(&row), None);
    observe_for(&mut history, &row, &mut time, 30);
    let replacement = download("b", 3);
    history.observe(slice::from_ref(&replacement), time);
    assert_eq!(history.status(&replacement), None);
    assert_eq!(history.status(&row), None);
}

#[test]
fn discovery_uses_only_the_trackers_the_session_can_announce_to() {
    let unsupported = Url::parse("ftp://unused.invalid/announce").unwrap();
    let supported = Url::parse("https://publisher.invalid/announce").unwrap();
    let trackers = [unsupported, supported];
    assert!(discovery_hint(true, &trackers, true).is_some());
    assert!(discovery_hint(true, &trackers[1..], false).is_none());
    assert!(discovery_hint(false, &trackers, false).is_none());
    assert!(discovery_hint(false, &[], true).is_none());
    assert!(discovery_hint(false, &[], false).is_some());

    let mut history = HealthHistory::default();
    let mut row = download("a", 1);
    row.discovery_hint = discovery_hint(true, &[], true);
    let time = Instant::now();
    history.observe(slice::from_ref(&row), time);
    assert_eq!(history.status(&row), Some(TransferHealth::NoDiscovery));
    row.discovery_hint = None;
    history.observe(slice::from_ref(&row), time);
    assert_eq!(history.status(&row), None);
}
