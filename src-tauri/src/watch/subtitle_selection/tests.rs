use std::{fs, future::Future, path::Path, pin::Pin, task::{Context, Waker}};

use anyhow::Result;
use tokio_util::sync::CancellationToken;

use super::{Selection, SubtitleRequest, Wait, wait_for_subtitle};
use crate::engine::{Engine, TransferTarget};

struct Fixture {
    engine: Engine,
    torrent: Vec<u8>,
    target: TransferTarget,
    video: usize,
    subtitle: usize,
}

impl Fixture {
    async fn new(root: &Path) -> Result<Self> {
        let source = root.join("original");
        fs::create_dir_all(&source)?;
        let files = [("episode.mkv", "movie"), ("episode.srt", "a caption")];
        for (name, contents) in files {
            fs::write(source.join(name), contents)?;
        }
        let meta = librqbit::create_torrent(
            &source,
            librqbit::CreateTorrentOptions { piece_length: Some(16_384), ..Default::default() },
            &librqbit::spawn_utils::BlockingSpawner::new(1),
        ).await?;
        let torrent = meta.as_bytes()?.to_vec();
        let downloads = root.join("downloads");
        let output = downloads.join(meta.info_hash().as_string());
        fs::create_dir_all(&output)?;
        for (name, _) in files {
            fs::copy(source.join(name), output.join(name))?;
        }
        let engine = Engine::new(downloads, root.join("session"), false).await?;
        let id = engine.import_with_priorities(
            torrent.clone(), None, vec![], true, None, Default::default(),
        ).await?.id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let rows = engine.files(id)?;
        let video = rows.iter().find(|file| file.path.ends_with(".mkv")).unwrap().index;
        let subtitle = rows.iter().find(|file| file.path.ends_with(".srt")).unwrap().index;
        Ok(Self { engine, torrent, target: TransferTarget::from_handle(&handle), video, subtitle })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_omitted_verified_sidecar_needs_a_new_explicit_playback_choice() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Fixture::new(dir.path()).await?;
    let cancel = CancellationToken::new();
    // A request made while the picker reported a download, delivered after its
    // only piece (shared with the movie) became available.
    let waiting = wait_for_subtitle(&f.engine, &f.target, f.subtitle, SubtitleRequest::WaitForDownload, &cancel);
    f.engine.set_files_wanted(f.target.id, &f.target.hash, vec![f.subtitle], false).await?;
    let handle = f.target.resolve(&f.engine)?;
    assert_eq!(handle.stream_file_progress(f.subtitle), (false, Some(9)));
    assert!(waiting.await.unwrap_err().to_string().contains("omitido"));
    wait_for_subtitle(&f.engine, &f.target, f.subtitle, SubtitleRequest::UseReady, &cancel).await?;
    let snapshot = f.engine.subtitle_snapshot(&f.target, f.subtitle, || false)?;
    assert_eq!(fs::read(&snapshot.path)?, b"a caption");
    assert_eq!(handle.stream_file_progress(f.subtitle), (false, Some(9)));
    assert!(handle.is_paused());
    f.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_before_the_worker_starts_keeps_inclusion_without_attaching() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Fixture::new(dir.path()).await?;
    f.engine.set_files_wanted(f.target.id, &f.target.hash, vec![f.subtitle], false).await?;
    let cancel = CancellationToken::new();
    let (send, result) = std::sync::mpsc::channel();
    let mut selection = Selection {
        waiting: Some(Wait { index: f.subtitle, result, cancel: cancel.clone() }),
        ..Default::default()
    };
    selection.cancel_wait();
    assert!(cancel.is_cancelled());
    wait_for_subtitle(&f.engine, &f.target, f.subtitle, SubtitleRequest::IncludeAndUse, &cancel).await?;
    assert!(send.send(Ok(())).is_err());
    let handle = f.target.resolve(&f.engine)?;
    assert_eq!(handle.stream_file_progress(f.subtitle), (true, Some(9)));
    assert!(handle.is_paused());
    let disk: serde_json::Value = serde_json::from_slice(&fs::read(dir.path().join("session/session.json"))?)?;
    let row = &disk["torrents"][f.target.id.to_string()];
    assert!(row.is_object());
    assert!(row["only_files"].is_null() || row["only_files"].as_array().is_some_and(|v| v.contains(&f.subtitle.into())));
    f.engine.stop().await;
    Ok(())
}

fn assert_waiting(future: Pin<&mut impl Future>) {
    assert!(future.poll(&mut Context::from_waker(Waker::noop())).is_pending());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_inclusion_and_snapshot_cannot_follow_a_same_slot_reimport() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Fixture::new(dir.path()).await?;
    f.engine.set_files_wanted(f.target.id, &f.target.hash, vec![f.subtitle], false).await?;
    // Queue all three operations on the real library mutex, in FIFO order.
    // This places removal between the click's metadata read and its file edit.
    let guard = f.engine.hold_library_mutation().await;
    let mut remove = std::pin::pin!(f.engine.remove_group_confirmed(std::slice::from_ref(&f.target), None));
    assert_waiting(remove.as_mut());
    let mut import = std::pin::pin!(f.engine.import_with_priorities(
        f.torrent.clone(), None, vec![], true, Some(vec![f.video]), Default::default(),
    ));
    assert_waiting(import.as_mut());
    let cancel = CancellationToken::new();
    let mut old = std::pin::pin!(wait_for_subtitle(&f.engine, &f.target, f.subtitle, SubtitleRequest::IncludeAndUse, &cancel));
    assert_waiting(old.as_mut());
    drop(guard);
    let (removed, imported) = tokio::join!(remove, import);
    assert!(removed.errors.is_empty(), "{:?}", removed.errors);
    assert_eq!(imported?.id, f.target.id);
    let current = f.engine.handle(f.target.id)?;
    current.wait_until_initialized().await?;
    assert_eq!(current.info_hash().as_string(), f.target.hash);
    assert!(old.await.is_err());
    assert!(f.engine.subtitle_snapshot(&f.target, f.subtitle, || false).is_err());
    assert!(f.engine.subtitle_snapshot(&TransferTarget::from_handle(&current), f.subtitle, || false).is_ok());
    assert_eq!(current.stream_file_progress(f.subtitle), (false, Some(9)));
    assert!(current.is_paused());
    f.engine.stop().await;
    Ok(())
}
