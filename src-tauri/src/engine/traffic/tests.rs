use super::*;
use crate::engine::tests::offline_options;
use anyhow::Result;
use librqbit::{CreateTorrentOptions, ListenerOptions, SessionOptions};
use std::fs;
use tokio::time::timeout;

#[test]
fn rates_follow_elapsed_time_and_preserve_small_deltas_on_busy_sessions() {
    let start = Instant::now();
    let base = Reading { at: start, received: u64::MAX - 300, sent: u64::MAX - 100 };
    let mut history = History::new(base);
    let first = Reading {
        at: start + Duration::from_millis(1250),
        received: base.received + 100,
        sent: base.sent + 25,
    };
    history.record(first);
    history.record(first);
    history.record(Reading { at: first.at + Duration::from_secs(1), ..first });
    let points = history.samples(start + Duration::from_millis(2500));
    assert_eq!(points.len(), 2);
    assert_eq!((points[0].age_secs, points[1].age_secs), (1.25, 0.25));
    assert_eq!((points[0].download_bps, points[0].upload_bps), (80, 20));
    assert_eq!((points[1].download_bps, points[1].upload_bps), (0, 0));
}

#[test]
fn resuming_after_a_gap_does_not_invent_samples_or_average_unobserved_bytes() {
    let start = Instant::now();
    let read = |secs, received, sent| Reading {
        at: start + Duration::from_secs(secs),
        received,
        sent,
    };
    let mut history = History::new(read(0, 0, 0));
    history.record(read(1, 5, 10));
    history.record(read(40, 600, 800));
    history.record(read(41, 610, 803));
    let points = history.samples(start + Duration::from_secs(41));
    assert_eq!(points.len(), 2);
    assert!(points[0].age_secs - points[1].age_secs > TrafficSample::MAX_GAP_SECS);
    assert_eq!((points[1].download_bps, points[1].upload_bps), (10, 3));

    history.record(read(42, 650, 0));
    assert!(history.rates.is_empty());
    history.record(read(43, 660, 9));
    let fresh = history.samples(start + Duration::from_secs(43));
    assert_eq!(fresh.len(), 1);
    assert_eq!((fresh[0].download_bps, fresh[0].upload_bps), (10, 9));
}

#[test]
fn a_long_session_drops_expired_samples_even_before_the_first_tick_after_wake() {
    let start = Instant::now();
    let read = |secs| Reading {
        at: start + Duration::from_secs(secs),
        received: secs,
        sent: 0,
    };
    let mut history = History::new(read(0));
    for i in 1..=3600 {
        history.record(read(i));
    }
    let now = read(3600).at;
    let points = history.samples(now);
    assert_eq!(points.len(), 901);
    assert_eq!(points[0].age_secs, 900.);
    assert_eq!(points.last().unwrap().age_secs, 0.);
    assert!(history.samples(now + Duration::from_secs(901)).is_empty());
    history.record(read(4501));
    assert!(history.rates.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn only_peer_payload_counts_and_totals_survive_pause_and_removal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let input = root.join("survey.bin");
    // A partial last block makes protocol overhead or chunk rounding visible.
    let payload = vec![27u8; 16 * 1024 + 169];
    let size = payload.len() as u64;
    fs::write(&input, &payload)?;
    let meta = librqbit::create_torrent(
        &input,
        CreateTorrentOptions { piece_length: Some(16 * 1024), ..Default::default() },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    ).await?;
    let hash = meta.info_hash().as_string();
    let seed_root = root.join("seed");
    let output = seed_root.join(&hash);
    fs::create_dir_all(&output)?;
    fs::copy(&input, output.join("survey.bin"))?;
    let seeder = Engine::with_options(
        seed_root,
        root.join("seeding-session"),
        SessionOptions {
            listen: Some(ListenerOptions { listen_addr: ([127, 0, 0, 1], 0).into(), ..Default::default() }),
            ..offline_options()
        },
        &Default::default(),
    ).await?;
    let reader = Engine::with_options(
        root.join("reader"),
        root.join("reading-session"),
        offline_options(),
        &Default::default(),
    ).await?;
    let bytes = meta.as_bytes()?;
    let seed_id = seeder.add_bytes(bytes.to_vec()).await?;
    timeout(Duration::from_secs(15), seeder.handle(seed_id)?.wait_until_completed()).await??;
    assert_eq!(seeder.traffic().received, 0, "a local recheck is not a download");
    let peer = seeder.session.listen_addr().unwrap();
    let id = reader.add_prepared(bytes.to_vec(), None, vec![peer], false, None).await?;
    timeout(Duration::from_secs(20), reader.handle(id)?.wait_until_completed()).await??;
    assert_eq!(reader.traffic().received, size);
    assert_eq!(reader.traffic().sent, 0);
    reader.pause(id).await?;
    reader.remove_confirmed(id, false, Some(hash)).await?;
    assert!(reader.list().is_empty());
    assert_eq!(reader.traffic().received, size);
    assert_eq!(seeder.traffic().sent, size);
    // The history advances even with an empty library, without a UI consumer.
    // Wait on the recorder itself so fetching the snapshot cannot cause a tick.
    timeout(Duration::from_secs(10), async {
        while reader.traffic.0.lock().unwrap().rates.is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await?;
    let activity = reader.traffic();
    assert!(!activity.samples.is_empty());
    assert_eq!(activity.received, size);
    assert!(activity.samples.iter().all(|point| point.upload_bps == 0));
    reader.stop().await;
    seeder.stop().await;
    Ok(())
}
