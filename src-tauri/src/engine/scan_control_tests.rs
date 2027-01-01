use super::{tests::offline_options, *};
use std::io::Write;
use tokio::{task::JoinHandle, time::timeout};

const PIECE: usize = 16 * 1024;
const FULL_PIECES: usize = 12;
const TAIL: usize = 31;
const LIMIT: Duration = Duration::from_secs(10);

async fn engine_at(root: &Path) -> Result<Engine> {
    Engine::with_options(
        root.join("downloads"),
        root.join("session"),
        SessionOptions {
            concurrent_init_limit: Some(1),
            fastresume: true,
            ..offline_options()
        },
        &Default::default(),
    )
    .await
}

async fn metainfo(path: &Path) -> Result<(Vec<u8>, String)> {
    let torrent = librqbit::create_torrent(
        path,
        librqbit::CreateTorrentOptions {
            piece_length: Some(PIECE as u32),
            ..Default::default()
        },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    Ok((
        torrent.as_bytes()?.to_vec(),
        torrent.info_hash().as_string(),
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_initial_disk_check_of_a_paused_import_defers_automatic_updates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let source = root.join("clip.wav");
    fs::write(&source, b"audio")?;
    let (bytes, hash) = metainfo(&source).await?;
    let engine = Engine::with_options(
        root.join("downloads"), root.join("session"),
        SessionOptions { concurrent_init_limit: Some(0), ..offline_options() },
        &Default::default(),
    ).await?;
    let id = engine.add_prepared(bytes, None, vec![], true, None).await?;
    assert_eq!(engine.list()[0].state, "paused");
    assert!(matches!(engine.checked_handle(id, &hash)?.scheduling_state().0, TorrentStatsState::Initializing { paused: true }));
    assert!(!engine.idle_for_update());
    engine.stop().await;
    drop(engine);

    let engine = engine_at(root).await?;
    timeout(LIMIT, engine.checked_handle(id, &hash)?.wait_until_initialized()).await??;
    assert!(engine.idle_for_update());
    engine.stop().await;
    Ok(())
}

struct Transfer {
    engine: Arc<Engine>,
    id: usize,
    hash: String,
    path: PathBuf,
    backup: PathBuf,
    original: Vec<u8>,
}

impl Transfer {
    async fn new(root: &Path, paused: bool) -> Result<Self> {
        let engine = Arc::new(engine_at(root).await?);
        let backup = root.join("backup");
        fs::create_dir(&backup)?;
        let source = backup.join("recording.wav");
        let original: Vec<_> = (0..FULL_PIECES * PIECE + TAIL)
            .map(|i| (i % 251) as u8)
            .collect();
        fs::write(&source, &original)?;
        let (bytes, hash) = metainfo(&source).await?;
        let folder = engine.default_folder().join(&hash);
        fs::create_dir_all(&folder)?;
        let path = folder.join("recording.wav");
        fs::copy(source, &path)?;
        let id = engine
            .add_prepared(bytes, None, vec![], paused, None)
            .await?;
        engine.handle(id)?.wait_until_initialized().await?;
        Ok(Self {
            engine,
            id,
            hash,
            path,
            backup,
            original,
        })
    }

    fn damage_every_piece(&self) -> Result<Vec<u8>> {
        let mut damaged = self.original.clone();
        for piece in damaged.chunks_mut(PIECE) {
            piece[0] ^= 255;
        }
        fs::write(&self.path, &damaged)?;
        Ok(damaged)
    }

    fn assert_scan_row(&self, intent: &str) {
        let row = self.engine.list().into_iter().find(|row| row.id == self.id).unwrap();
        assert_eq!(row.state, "checking");
        assert_eq!(row.transfer_state(), intent);
    }

    // Starting and initializing another transfer exercises both the engine's
    // mutations lock and the session's single initialization permit.
    async fn add_other(&self, root: &Path) -> Result<Arc<ManagedTorrent>> {
        let source = root.join("other.bin");
        fs::write(&source, b"other torrent")?;
        let (bytes, _) = metainfo(&source).await?;
        let id = self.engine.add_bytes(bytes).await?;
        let other = self.engine.handle(id)?;
        timeout(LIMIT, other.wait_until_initialized())
            .await
            .context("unrelated torrent could not use the initialization slot")??;
        Ok(other)
    }

    fn pause_after(&self, backup: Option<PathBuf>, progress: u64) -> Scan {
        let control = LocalCheckControl::default();
        let observer_control = control.clone();
        let worker_control = control.clone().with_progress_observer(move |bytes| {
            assert_eq!(observer_control.checked_bytes(), bytes);
            if bytes == progress {
                observer_control.set_paused(true);
            }
        });
        let engine = self.engine.clone();
        let id = self.id;
        let hash = self.hash.clone();
        let worker = tokio::spawn(async move {
            if let Some(backup) = backup {
                engine
                    .recover_from_folder_controlled(id, &hash, backup, worker_control)
                    .await
            } else {
                engine.recheck_controlled(id, &hash, worker_control).await
            }
        });
        Scan { control, worker }
    }
}

struct Scan {
    control: LocalCheckControl,
    worker: JoinHandle<Result<RecheckResult>>,
}

impl Scan {
    async fn wait_paused(&mut self) -> Result<()> {
        tokio::select! {
            result = &mut self.worker => bail!("scan ended before acknowledging pause: {result:?}"),
            paused = timeout(LIMIT, async {
                while self.control.state() != LocalCheckState::Paused {
                    tokio::task::yield_now().await;
                }
            }) => paused.context("scan did not acknowledge pause"),
        }
    }

    async fn finish(&mut self) -> Result<RecheckResult> {
        self.control.set_paused(false);
        timeout(LIMIT, &mut self.worker).await??
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        // Release the worker if an assertion fails while the scan is paused.
        self.control.set_paused(false);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn suspended_verification_revokes_readers_and_leaves_queue_and_download_controls_usable()
-> Result<()> {
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let t = Transfer::new(temp.path(), false).await?;
        let handle = t.engine.handle(t.id)?;
        t.engine.set_queue_limit(1).await?;
        let (old_url, old_reader) = t.engine.observed_media_url(t.id, 0, &t.hash).await?;
        let mut damaged = t.original.clone();
        damaged[FULL_PIECES * PIECE] ^= 255;
        fs::write(&t.path, &damaged)?;

        let progress = (2 * PIECE) as u64;
        let mut scan = t.pause_after(None, progress);
        scan.wait_paused().await?;
        t.assert_scan_row("complete");
        assert_eq!(handle.stats().progress_bytes, progress);
        assert_eq!(scan.control.checked_bytes(), progress);
        assert!(!handle.is_paused());
        assert!(old_reader.revoked());
        assert!(t.engine.observed_media_url(t.id, 0, &t.hash).await.is_err());
        assert!(t.engine.piece_map(t.id, &t.hash, None)?.is_none());
        assert!(t.engine.recheck(t.id, &t.hash).await.is_err());

        let other = t.add_other(temp.path()).await?;
        t.engine.pause_confirmed(t.id, &t.hash).await?;
        assert!(handle.is_paused());
        t.assert_scan_row("paused");
        t.engine.resume_confirmed(t.id, &t.hash).await?;
        assert!(!handle.is_paused());
        t.assert_scan_row("complete");
        assert_eq!(scan.control.state(), LocalCheckState::Paused);
        assert_eq!(handle.stats().progress_bytes, progress);
        assert!(!scan.worker.is_finished());

        let report = scan.finish().await?;
        assert_eq!(
            report,
            RecheckResult {
                verified_bytes: (FULL_PIECES * PIECE) as u64,
                lost_bytes: TAIL as u64,
                changed_files: vec![RecheckFileChange { file_index: 0, lost_bytes: TAIL as u64, recovered_bytes: 0 }],
                ..Default::default()
            }
        );
        assert_eq!(fs::read(&t.path)?, damaged);
        assert!(t.engine.is_queued(&t.hash));
        assert!(!other.is_paused());
        let mut queued_scan = t.pause_after(None, progress);
        queued_scan.wait_paused().await?;
        t.assert_scan_row("queued");
        t.engine.pause(other.id()).await?;
        assert!(!handle.is_paused());
        t.assert_scan_row("downloading");
        queued_scan.finish().await?;
        assert_eq!(
            t.engine
                .piece_map(t.id, &t.hash, None)?
                .unwrap()
                .readable_prefix,
            report.verified_bytes
        );
        let (new_url, new_reader) = t.engine.observed_media_url(t.id, 0, &t.hash).await?;
        assert!(old_reader.revoked() && !new_reader.revoked());
        assert_ne!(old_url, new_url);
        let (status, bytes) = tests::request(&new_url, "GET", Some("bytes=0-63")).await?;
        assert!(status.starts_with("http/1.1 206"));
        assert_eq!(bytes, t.original[..64]);
        t.engine.stop().await;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn recovery_stops_writing_at_acknowledgment_and_resumes_with_the_transfer_still_paused()
-> Result<()> {
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let t = Transfer::new(temp.path(), true).await?;
        let handle = t.engine.handle(t.id)?;
        let damaged = t.damage_every_piece()?;
        let mut donor = t.original.clone();
        donor[FULL_PIECES * PIECE] ^= 1;
        fs::write(t.backup.join("recording.wav"), &donor)?;

        // Recovery displays half of the donor bytes inspected, followed by
        // the independent destination verification in the second half.
        let progress = PIECE as u64;
        let mut scan = t.pause_after(Some(t.backup.clone()), progress);
        scan.wait_paused().await?;
        t.assert_scan_row("paused");
        let mut expected = damaged.clone();
        expected[..2 * PIECE].copy_from_slice(&t.original[..2 * PIECE]);
        assert_eq!(fs::read(&t.path)?, expected);
        assert_eq!(handle.stats().progress_bytes, progress);
        assert_eq!(scan.control.checked_bytes(), progress);
        assert!(handle.is_paused());
        let other = t.add_other(temp.path()).await?;
        t.engine.pause(other.id()).await?;
        assert_eq!(fs::read(&t.path)?, expected);
        assert_eq!(handle.stats().progress_bytes, progress);
        assert_eq!(scan.control.state(), LocalCheckState::Paused);

        let report = scan.finish().await?;
        let repaired = FULL_PIECES * PIECE;
        assert_eq!(
            report,
            RecheckResult {
                copied_bytes: repaired as u64,
                verified_bytes: repaired as u64,
                lost_bytes: TAIL as u64,
                recovered_bytes: 0,
                changed_files: vec![RecheckFileChange { file_index: 0, lost_bytes: TAIL as u64, recovered_bytes: 0 }],
            }
        );
        expected[..repaired].copy_from_slice(&t.original[..repaired]);
        assert_eq!(fs::read(&t.path)?, expected);
        assert_eq!(fs::read(t.backup.join("recording.wav"))?, donor);
        let map = t.engine.piece_map(t.id, &t.hash, None)?.unwrap();
        assert_eq!(
            (map.verified, map.readable_prefix),
            (FULL_PIECES as u32, repaired as u64)
        );
        assert!(handle.is_paused());
        t.engine.stop().await;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn editing_an_already_checked_piece_with_its_original_mtime_never_publishes_stale_bytes()
-> Result<()> {
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let t = Transfer::new(temp.path(), true).await?;
        let handle = t.engine.handle(t.id)?;
        let (old_url, reader) = t.engine.observed_media_url(t.id, 0, &t.hash).await?;
        let mut scan = t.pause_after(None, (2 * PIECE) as u64);
        scan.wait_paused().await?;
        let modified = fs::metadata(&t.path)?.modified()?;
        // An NTFS change time can be shared by writes in the same clock tick.
        // Give the external edit a distinct tick after the scan observed the file.
        tokio::time::sleep(Duration::from_millis(40)).await;
        {
            let mut file = fs::OpenOptions::new().write(true).open(&t.path)?;
            file.write_all(&[t.original[0] ^ 255])?;
            file.sync_all()?;
        }
        fs::OpenOptions::new()
            .write(true)
            .open(&t.path)?
            .set_modified(modified)?;
        let metadata = fs::metadata(&t.path)?;
        assert_eq!(metadata.len(), t.original.len() as u64);
        assert_eq!(metadata.modified()?, modified);

        match scan.finish().await {
            Ok(report) => assert_eq!(report.lost_bytes, PIECE as u64),
            Err(_) => {
                assert!(handle.manual_recheck_failed());
                assert!(t.engine.piece_map(t.id, &t.hash, None)?.is_none());
                t.engine.retry(t.id, &t.hash).await?;
            }
        }
        let map = t.engine.piece_map(t.id, &t.hash, None)?.unwrap();
        assert_eq!(map.readable_prefix, 0);
        assert_eq!(map.verified_bytes, (t.original.len() - PIECE) as u64);
        assert!(reader.revoked());
        let (status, _) = tests::request(&old_url, "HEAD", None).await?;
        assert!(status.starts_with("http/1.1 404"));
        assert!(handle.is_paused());
        t.engine.stop().await;
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn shutdown_wakes_a_suspended_recovery_and_restart_verifies_only_the_committed_pieces()
-> Result<()> {
    timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let t = Transfer::new(temp.path(), false).await?;
        let mut on_disk = t.damage_every_piece()?;
        let mut scan = t.pause_after(Some(t.backup.clone()), PIECE as u64);
        scan.wait_paused().await?;
        on_disk[..2 * PIECE].copy_from_slice(&t.original[..2 * PIECE]);
        assert_eq!(fs::read(&t.path)?, on_disk);
        t.engine.pause_confirmed(t.id, &t.hash).await?;
        timeout(LIMIT, t.engine.stop()).await?;
        let outcome = timeout(LIMIT, &mut scan.worker).await??;
        assert!(outcome.is_err());
        assert_eq!(fs::read(&t.path)?, on_disk);
        let (id, hash) = (t.id, t.hash.clone());
        drop(scan);
        drop(t);

        let engine = engine_at(temp.path()).await?;
        let handle = engine.checked_handle(id, &hash)?;
        timeout(LIMIT, handle.wait_until_initialized()).await??;
        assert!(handle.is_paused());
        let map = engine.piece_map(id, &hash, None)?.unwrap();
        assert_eq!((map.verified, map.readable_prefix), (2, (2 * PIECE) as u64));
        let report = engine.recheck(id, &hash).await?;
        assert_eq!(report.verified_bytes, (2 * PIECE) as u64);
        assert_eq!((report.recovered_bytes, report.lost_bytes), (0, 0));
        engine.stop().await;
        Ok(())
    })
    .await?
}
