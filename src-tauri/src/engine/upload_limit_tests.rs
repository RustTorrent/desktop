use super::{tests::offline_options, *};
use crate::bandwidth::{Bandwidth, TransferLimits};
use tokio::time::{sleep, timeout};

const BLOCK: usize = 16 * 1024;

async fn wait_for_download(receiver: &ManagedTorrent, bytes: usize) {
    // The library's progress_bytes also counts disk scans during initialization.
    // Only verified pieces received from the peer belong in this measurement.
    while !receiver.live().is_some_and(|live| live.get_downloaded_bytes() >= bytes as u64) {
        sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_obeys_the_torrent_and_global_limits_on_an_existing_connection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let input = temp.path().join("survey.bin");
    let payload: Vec<u8> = (0..16 * BLOCK).map(|i| ((i / BLOCK + i % 251) % 256) as u8).collect();
    fs::write(&input, &payload)?;
    let meta = librqbit::create_torrent(
        &input,
        librqbit::CreateTorrentOptions { piece_length: Some(BLOCK as u32), ..Default::default() },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    ).await?;
    let hash = meta.info_hash().as_string();
    let seed_root = temp.path().join("seed");
    let output = seed_root.join(&hash);
    fs::create_dir_all(&output)?;
    fs::copy(input, output.join("survey.bin"))?;
    let seeder = Engine::with_options(
        seed_root,
        temp.path().join("seeding-session"),
        SessionOptions {
            listen: Some(ListenerOptions { listen_addr: ([127, 0, 0, 1], 0).into(), ..Default::default() }),
            ..offline_options()
        },
        &Default::default(),
    ).await?;
    let bytes = meta.as_bytes()?;
    let seed_id = seeder.add_bytes(bytes.to_vec()).await?;
    timeout(Duration::from_secs(10), seeder.handle(seed_id)?.wait_until_completed()).await??;
    let limited = TransferLimits { upload_kib: 1, ..Default::default() };
    let edit = seeder.begin_transfer_limits(seed_id, &hash)?;
    seeder.save_transfer_limits(&edit, limited).await?;

    let reader = Engine::with_options(
        temp.path().join("reader"),
        temp.path().join("reading-session"),
        offline_options(),
        &Default::default(),
    ).await?;
    let id = reader.add_prepared(bytes.to_vec(), None, vec![seeder.session.listen_addr().unwrap()], false, None).await?;
    let receiver = reader.handle(id)?;
    // A 1 KiB/s bucket admits one complete block immediately and takes 16 s to refill.
    timeout(Duration::from_secs(10), wait_for_download(&receiver, BLOCK)).await.context("first block under torrent cap")?;
    assert!(timeout(Duration::from_millis(350), wait_for_download(&receiver, 2 * BLOCK)).await.is_err());
    let global = seeder.bandwidth();
    seeder.set_bandwidth(Bandwidth { upload_kib: 1, ..global }).await?;
    let edit = seeder.begin_transfer_limits(seed_id, &hash)?;
    seeder.save_transfer_limits(&edit, TransferLimits::default()).await?;
    timeout(Duration::from_secs(6), wait_for_download(&receiver, 2 * BLOCK)).await.context("first block under global cap")?;
    assert!(timeout(Duration::from_millis(350), wait_for_download(&receiver, 3 * BLOCK)).await.is_err());

    seeder.set_bandwidth(global).await?;
    timeout(Duration::from_secs(8), receiver.wait_until_completed()).await.context("release the existing upload")??;
    assert_eq!(fs::read(receiver.output_folder().join("survey.bin"))?, payload);
    reader.stop().await;
    seeder.stop().await;
    Ok(())
}
