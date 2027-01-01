use super::*;
use crate::engine::tests::offline_options;
use librqbit::storage::TorrentStorage;
use std::sync::atomic::AtomicI32;

#[cfg(windows)]
mod live_loss;

// Only the peer writer receives the chosen OS error. Reads, piece checks and
// retries use real files without exhausting or disconnecting the host disk.
#[derive(Clone)]
struct FaultingWrites(Arc<AtomicI32>);

struct FaultingStorage {
    fs: Box<dyn TorrentStorage>,
    os_error: Arc<AtomicI32>,
}

impl StorageFactory for FaultingWrites {
    type Storage = FaultingStorage;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        meta: &TorrentMetadata,
    ) -> Result<FaultingStorage> {
        Ok(FaultingStorage {
            fs: Box::new(CheckedStorage::default().create(shared, meta)?),
            os_error: self.0.clone(),
        })
    }
    fn is_type_id(&self, id: TypeId) -> bool {
        CheckedStorage::default().is_type_id(id)
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl TorrentStorage for FaultingStorage {
    fn init(&mut self, shared: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<()> {
        self.fs.init(shared, meta)
    }
    fn pread_exact(&self, id: usize, at: u64, buf: &mut [u8]) -> Result<()> {
        self.fs.pread_exact(id, at, buf)
    }
    fn pwrite_all(&self, id: usize, at: u64, buf: &[u8]) -> Result<()> {
        let code = self.os_error.load(Ordering::Acquire);
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code).into());
        }
        self.fs.pwrite_all(id, at, buf)
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self {
            fs: self.fs.take()?,
            os_error: self.os_error.clone(),
        }))
    }
    fn ensure_file_length(&self, id: usize, len: u64) -> Result<()> {
        self.fs.ensure_file_length(id, len)
    }
    fn remove_file(&self, id: usize, name: &Path) -> Result<()> {
        self.fs.remove_file(id, name)
    }
    fn remove_directory_if_empty(&self, path: &Path) -> Result<()> {
        self.fs.remove_directory_if_empty(path)
    }
}

async fn wait_until(mut ready: impl FnMut() -> bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    Ok(())
}

const PIECE: usize = 16 * 1024;

struct PeerFixture {
    session: Arc<Session>,
    seeder: Arc<ManagedTorrent>,
    torrent: Vec<u8>,
    tracker_url: String,
    tracker_task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl PeerFixture {
    async fn stop(self) {
        self.session.stop().await;
        self.tracker_task.abort();
    }
}

async fn serve_folder(source: &Path) -> Result<PeerFixture> {
    let seed_session = Session::new_with_opts(
        source.to_owned(),
        SessionOptions {
            listen: Some(ListenerOptions {
                listen_addr: ([127, 0, 0, 1], 0).into(),
                ..Default::default()
            }),
            ..offline_options()
        },
    )
    .await?;
    let (torrent, seeder) = seed_session
        .create_and_serve_torrent(
            source,
            librqbit::CreateTorrentOptions {
                piece_length: Some(PIECE as u32),
                ..Default::default()
            },
        )
        .await?;
    seeder.wait_until_completed().await?;
    let tracker = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let tracker_url = format!("http://{}/announce", tracker.local_addr()?);
    let mut announce = b"d8:intervali60e5:peers6:".to_vec();
    announce.extend([127, 0, 0, 1]);
    announce.extend(seed_session.listen_addr().unwrap().port().to_be_bytes());
    announce.push(b'e');
    let service = axum::Router::new().fallback(move || {
        let reply = announce.clone();
        async move { reply }
    });
    let tracker_task = tokio::spawn(async move { axum::serve(tracker, service).await });
    Ok(PeerFixture {
        session: seed_session, seeder, torrent: torrent.as_bytes()?.to_vec(), tracker_url, tracker_task,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enospc_preserves_verified_pieces_and_only_retries_the_same_incident_after_space_returns()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("survey");
    fs::create_dir(&source)?;
    fs::write(source.join("current.bin"), vec![19; PIECE * 2])?;
    fs::write(source.join("optional.bin"), vec![23; PIECE])?;
    let peer = serve_folder(&source).await?;
    let seeder = &peer.seeder;
    let hash = seeder.info_hash().as_string();
    let selected = seeder
        .with_metadata(|m| {
            m.file_infos
                .iter()
                .position(|f| f.relative_filename.ends_with("current.bin"))
        })?
        .unwrap();
    let skip = seeder
        .with_metadata(|m| {
            m.file_infos
                .iter()
                .position(|f| f.relative_filename.ends_with("optional.bin"))
        })?
        .unwrap();
    let dir = temp.path();
    let downloads = dir.join("downloads");
    let engine = Engine::with_options(
        downloads.clone(),
        dir.join("session"),
        SessionOptions {
            disable_trackers: false,
            ..offline_options()
        },
        &Default::default(),
    )
    .await?;
    let desktop = Arc::new(crate::Desktop {
        engine,
        downloads: downloads.clone(),
        network: crate::NetworkSettings::load(dir)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: dir.into(),
        resources: dir.into(),
        restart: false.into(),
    });
    let engine = &desktop.engine;
    let folder = downloads.join(&hash);
    fs::create_dir(&folder)?;
    fs::write(folder.join("current.bin"), vec![19; PIECE])?;
    let fault = Arc::new(AtomicI32::new(if cfg!(windows) { 112 } else { 28 }));
    let handle = engine
        .session
        .add_torrent(
            AddTorrent::from_bytes(peer.torrent.clone()),
            Some(AddTorrentOptions {
                output_folder: Some(folder.to_str().unwrap().to_owned()),
                storage_factory: Some(FaultingWrites(fault.clone()).boxed()),
                overwrite: true,
                paused: true,
                only_files: Some(vec![selected]),
                trackers: Some(vec![peer.tracker_url.clone()]),
                ..Default::default()
            }),
        )
        .await?
        .into_handle()
        .unwrap();
    let id = handle.id();
    handle.wait_until_initialized().await?;
    engine
        .set_file_priorities(id, &hash, vec![selected], FilePriority::High)
        .await?;
    engine.set_queue_limit(1).await?;
    engine.resume(id).await?;
    wait_until(|| engine.disk_full_incident(id, &hash).is_some()).await?;
    let first = engine.disk_full_incident(id, &hash).unwrap();
    let (directory, _) = available_at_root(&folder).context("test download directory")?;
    let disk_probe: Arc<Probe> = Arc::new(available_at_root);
    let row = engine.list().pop().context("missing disk-full transfer")?;
    assert_eq!(row.issue_kind(), Some(crate::diagnostics::IssueKind::DiskFull));
    let lease = Arc::downgrade(&handle);
    assert_eq!(engine.playback_storage_context(id, &hash, &lease),
        Some(PlaybackStorageContext::DiskFull { waiting: false }));
    assert_eq!(engine.playback_storage_context(id, &hash, &Arc::downgrade(seeder)), None);
    assert_eq!(engine.playback_storage_context(id, "wrong hash", &lease), None);
    assert!(!row.can_locate_folder);
    assert_eq!(first.remaining, Some(PIECE as u64));
    assert_eq!(first.piece_bytes, PIECE as u64);
    let overview = handle.stats_without_file_progress();
    assert!(overview.progress_available);
    assert_eq!(overview.failed_file_index, Some(selected));
    assert_eq!(overview.file_progress.capacity(), 0);
    assert_eq!(overview.progress_bytes, PIECE as u64);
    assert_eq!(overview.total_bytes, (2 * PIECE) as u64);
    assert_eq!(handle.stats().file_progress[selected], PIECE as u64);
    assert!(engine.disk_full_incident(id, "different").is_none());
    let (generation, verified) = handle.disk_full_verified_pieces().context("missing failed writer bitmap")?;
    let first_piece = handle.with_metadata(|meta| meta.file_infos[selected].piece_range.start as usize)?;
    assert_eq!(generation, first.generation);
    assert!(verified[first_piece] && !verified[first_piece + 1]);
    assert!(matches!(
        engine.preview_selection_space(id, &hash, &folder, &[skip], &[], &|| false)?,
        crate::engine::resume_space::ResumeSpace::Fits { .. }
    ));
    let free = PIECE as u64 - 1;
    let draft = engine.preview_selection_space_at(id, &hash, &folder, &[skip], &[selected], &|| false,
        |path| available_at_root(path).map(|(directory, _)| (directory, free)))?;
    assert_eq!(draft, crate::engine::resume_space::ResumeSpace::Short { free, missing: 1 });
    assert_eq!(handle.only_files(), Some(vec![selected]));
    assert_eq!(engine.disk_full_incident(id, &hash), Some(first.clone()));
    assert!(engine.space_waits.snapshot().is_empty());

    engine.set_files_wanted(id, &hash, vec![skip], true).await?;
    assert_eq!(
        engine.disk_full_incident(id, &hash).unwrap().remaining,
        Some((2 * PIECE) as u64)
    );
    // An already admitted observation for the old selection cannot restart a larger download.
    let old_free: Arc<crate::space_wait::Probe> = Arc::new(move |_| Some((directory, PIECE as u64)));
    assert_eq!(engine.retry_disk_full(&first, &CancellationToken::new(), directory, old_free).await?, DiskRetry::Waiting);
    engine
        .set_files_wanted(id, &hash, vec![skip], false)
        .await?;
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(engine.retry_disk_full(&first, &cancel, directory, disk_probe.clone()).await?, DiskRetry::Retired);
    // A second failure at the same path and byte position has its own generation.
    #[cfg(windows)]
    fault.store(1295, Ordering::Release);
    engine.retry(id, &hash).await?;
    wait_until(|| {
        engine
            .disk_full_incident(id, &hash)
            .is_some_and(|now| now.generation != first.generation)
    })
    .await?;
    #[cfg(windows)]
    assert_eq!(engine.list().pop().context("missing quota-limited transfer")?.issue_kind(),
        Some(crate::diagnostics::IssueKind::DiskQuota));
    assert_eq!(engine.retry_disk_full(&first, &CancellationToken::new(), directory, disk_probe.clone()).await?, DiskRetry::Retired);
    let incident = engine.disk_full_incident(id, &hash).unwrap();
    assert_eq!(handle.disk_full_verified_pieces().unwrap().0, incident.generation);
    let replacement = (directory.0, directory.1.wrapping_add(1));
    assert_eq!(engine.retry_disk_full(&incident, &CancellationToken::new(), replacement, disk_probe).await?, DiskRetry::Retired);
    assert_eq!(engine.disk_full_incident(id, &hash), Some(incident.clone()));

    let interval = Duration::from_millis(25);
    assert_eq!(incident.original_directory, Some(directory));
    assert!(desktop.wait_for_space_probed(id, &hash,
        Arc::new(move |_| Some((replacement, u64::MAX))), interval).await.is_err());
    assert!(desktop.wait_for_space_probed(id, &hash, Arc::new(|_| None), interval).await.is_err());
    assert!(engine.space_waits.snapshot().is_empty());
    let measured = Arc::new(AtomicU64::new(0));
    let samples = Arc::new(AtomicU64::new(0));
    let ready_samples = Arc::new(AtomicU64::new(0));
    let free = measured.clone();
    let count = samples.clone();
    let ready = ready_samples.clone();
    let expected_folder = folder.clone();
    desktop.wait_for_space_probed(
        id,
        &hash,
        Arc::new(move |path| {
            assert_eq!(path, expected_folder);
            let bytes = free.load(Ordering::Acquire);
            if bytes >= PIECE as u64 { ready.fetch_add(1, Ordering::Release); }
            count.fetch_add(1, Ordering::Release);
            Some((directory, bytes))
        }),
        interval,
    ).await?;
    wait_until(|| samples.load(Ordering::Relaxed) > 1).await?;
    let threshold = engine.space_waits.snapshot()[&id].1;
    assert!(matches!(handle.stats().state, TorrentStatsState::Error));
    assert_eq!(threshold, PIECE as u64);
    let playback_issue = if cfg!(windows) {
        PlaybackStorageContext::StorageQuota { waiting: true }
    } else {
        PlaybackStorageContext::DiskFull { waiting: true }
    };
    assert_eq!(engine.playback_storage_context(id, &hash, &lease), Some(playback_issue));
    assert!(engine.recover_playback_transfer(id, &hash, &lease, crate::stream::TransferState::Failed).await.is_err());
    assert_eq!(engine.disk_full_incident(id, &hash), Some(incident.clone()));
    assert_eq!(engine.space_waits.snapshot()[&id].1, threshold);
    fault.store(0, Ordering::Release);
    // A ready poll must not retry on its old reading after another mutation
    // takes the space. The same wait must recover on a later fresh measurement.
    let mutation = engine.mutations.lock().await;
    measured.store(threshold, Ordering::Release);
    wait_until(|| ready_samples.load(Ordering::Acquire) > 0).await?;
    measured.store(threshold - 1, Ordering::Release);
    let before_unlock = samples.load(Ordering::Acquire);
    drop(mutation);
    wait_until(|| samples.load(Ordering::Acquire) >= before_unlock + 2).await?;
    assert_eq!(engine.disk_full_incident(id, &hash), Some(incident.clone()));
    assert!(engine.space_waits.snapshot().contains_key(&id));
    // Selecting another missing file immediately raises the target displayed by the inspector.
    // The old amount stays available throughout both edits. Only the smaller selection may restart.
    engine.set_files_wanted(id, &hash, vec![skip], true).await?;
    assert_eq!(engine.space_waits.snapshot()[&id].1, 2 * threshold);
    assert_eq!(engine.playback_storage_context(id, &hash, &lease), Some(playback_issue));
    measured.store(threshold, Ordering::Release);
    let before_edit = samples.load(Ordering::Acquire);
    wait_until(|| samples.load(Ordering::Acquire) >= before_edit + 2).await?;
    assert_eq!(engine.disk_full_incident(id, &hash).unwrap().generation, incident.generation);
    assert_eq!(engine.space_waits.snapshot()[&id].1, 2 * threshold);
    engine.set_files_wanted(id, &hash, vec![skip], false).await?;
    wait_until(|| handle.stats().finished && engine.space_waits.snapshot().is_empty()).await?;
    assert!(handle.disk_full_verified_pieces().is_none());
    assert_eq!(engine.playback_storage_context(id, &hash, &lease), None);
    assert_eq!(handle.stats().failed_file_index, None);
    assert_eq!(
        handle
            .stats()
            .live
            .unwrap()
            .snapshot
            .downloaded_and_checked_bytes,
        PIECE as u64
    );
    assert_eq!(handle.only_files(), Some(vec![selected]));
    assert_eq!(handle.file_priority(selected), FilePriority::High);
    assert_eq!(fs::read(folder.join("current.bin"))?, vec![19; PIECE * 2]);
    assert_eq!(fs::metadata(folder.join("optional.bin"))?.len(), 0);
    engine.stop().await;
    peer.stop().await;
    Ok(())
}
