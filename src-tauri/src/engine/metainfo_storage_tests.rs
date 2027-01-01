use super::{tests::offline_options, *};
use std::time::{Duration, UNIX_EPOCH};

const METAINFO: &[u8] = b"d4:infod6:lengthi1e4:name9:coast.txt12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";

async fn open(downloads: &Path, state: &Path) -> Result<Engine> {
    Engine::with_options(
        downloads.into(),
        state.into(),
        offline_options(),
        &Default::default(),
    )
    .await
}

fn sidecar(state: &Path) -> Result<PathBuf> {
    let hash = librqbit::torrent_from_bytes(METAINFO)?.info_hash.as_string();
    Ok(state.join(format!("{hash}.torrent")))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forgetting_unavailable_metainfo_commits_before_cleanup_and_never_opens_the_payload() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    let engine = open(&downloads, &state).await?;
    engine.set_queue_limit(1).await?;
    let id = engine.import_prepared(METAINFO.to_vec(), None, vec![], false, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let folder = handle.output_folder().to_owned();
    let hash = handle.info_hash();
    let digest = hash.as_string();
    assert!(engine.forget_metainfo(id, hash).await.is_err());
    drop(handle);
    engine.stop().await;
    drop(engine);

    let payload = folder.join("coast.txt");
    let personal = folder.join("notes.txt");
    fs::write(&payload, b"p")?;
    fs::write(&personal, b"keep this note")?;
    fs::write(sidecar(&state)?, b"broken metainfo")?;
    let scenes = state.join(format!("{digest}.scenes.json"));
    fs::write(&scenes, b"{}")?;
    let index = state.join("session.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    let duplicate = id + 10;
    saved["torrents"][duplicate.to_string()] = saved["torrents"][id.to_string()].clone();
    fs::write(&index, serde_json::to_vec(&saved)?)?;
    let engine = open(&downloads, &state).await?;
    assert_eq!(engine.missing_metainfo_id(hash), Some(id));
    let destination = temp.path().join("other");
    fs::create_dir(&destination)?;
    engine.folders.schedule(&digest, &folder, &destination, &["coast.txt".into(), "notes.txt".into()])?;
    let other = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".parse()?;
    assert!(engine.forget_metainfo(id, other).await.is_err());
    assert!(engine.forget_metainfo(id + 1, hash).await.is_err());
    let queue = state.join("download-queue.json");
    engine.forget_metainfo(duplicate, hash).await?;
    assert!(engine.folders.status(&digest, &folder).pending_path.is_some());
    assert!(scenes.is_file());
    assert!(sidecar(&state)?.is_file());
    assert!(fs::read_to_string(&queue)?.contains(&digest));
    let blocked = state.join("session.json.tmp");
    fs::create_dir(&blocked)?;
    assert!(engine.forget_metainfo(id, hash).await.is_err());
    assert_eq!(engine.missing_metainfo_id(hash), Some(id));
    assert!(engine.folders.status(&digest, &folder).pending_path.is_some());
    assert!(scenes.exists());
    assert!(sidecar(&state)?.is_file());
    assert!(fs::read_to_string(&queue)?.contains(&digest));
    fs::remove_dir(blocked)?;

    engine.forget_metainfo(id, hash).await?;
    assert!(engine.missing_metainfo_id(hash).is_none());
    assert!(engine.folders.status(&digest, &folder).pending_path.is_none());
    assert!(!scenes.exists());
    assert!(!sidecar(&state)?.exists());
    assert!(!fs::read_to_string(queue)?.contains(&digest));
    assert!(engine.forget_metainfo(id, hash).await.is_err());
    engine.stop().await;
    drop(engine);
    let engine = open(&downloads, &state).await?;
    assert!(engine.missing_metainfo().is_empty());
    assert!(engine.list().is_empty());
    assert_eq!(fs::read(payload)?, b"p");
    assert_eq!(fs::read(personal)?, b"keep this note");
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_saved_metainfo_keeps_its_identity_and_accepts_a_small_original() -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};

    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    let engine = open(&downloads, &state).await?;
    let id = engine.import_prepared(METAINFO.to_vec(), None, vec![], true, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let hash = handle.info_hash();
    drop(handle);
    engine.stop().await;
    drop(engine);

    // Both copies have the original info dictionary and hash. Only the
    // outer publisher comment grows, by exactly one byte between starts.
    let path = sidecar(&state)?;
    let write_padded = |padding: usize| -> Result<()> {
        let mut file = fs::File::create(&path)?;
        write!(file, "d7:comment{padding}:")?;
        file.seek(SeekFrom::Current(padding as i64))?;
        file.write_all(&METAINFO[1..])?;
        Ok(())
    };
    let overhead = format!("7:comment{MAX_TORRENT_BYTES}:").len() + METAINFO.len();
    let padding = MAX_TORRENT_BYTES - overhead;
    write_padded(padding)?;
    assert_eq!(fs::metadata(&path)?.len(), MAX_TORRENT_BYTES as u64);
    let engine = open(&downloads, &state).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    engine.stop().await;
    drop(engine);

    write_padded(padding + 1)?;
    let engine = open(&downloads, &state).await?;
    assert!(engine.handle(id).is_err());
    assert_eq!(engine.missing_metainfo_id(hash), Some(id));
    let result = engine.repair_metainfo(id, hash, METAINFO.to_vec()).await?;
    assert_eq!(result.id, id);
    assert!(!result.created);
    engine.handle(id)?.wait_until_initialized().await?;
    assert!(engine.missing_metainfo().is_empty());
    assert_eq!(fs::read(path)?, METAINFO);
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn index_failure_retires_a_fresh_sidecar_and_preserves_a_preexisting_copy() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("state");
    let engine = open(&downloads, &state).await?;
    let path = sidecar(&state)?;
    let blocked = state.join("session.json.tmp");
    fs::create_dir(&blocked)?;
    let import = || engine.import_prepared(METAINFO.to_vec(), None, vec![], true, None);
    assert!(import().await.is_err());
    assert!(!path.exists());
    assert!(engine.list().is_empty());

    fs::write(&path, METAINFO)?;
    assert!(import().await.is_err());
    assert_eq!(fs::read(&path)?, METAINFO);
    fs::remove_dir(blocked)?;
    let id = import().await?.id;
    engine.handle(id)?.wait_until_initialized().await?;
    engine.stop().await;
    drop(engine);

    // An ordinary restart must preserve the original .torrent including its
    // timestamp. It is also safe for an archive tool to keep it open for reads.
    let original_time = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options().write(true).open(&path)?.set_modified(original_time)?;
    let expected = fs::metadata(&path)?.modified()?;
    let engine = open(&downloads, &state).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    assert_eq!(fs::metadata(&path)?.modified()?, expected);
    assert_eq!(fs::read(&path)?, METAINFO);
    engine.stop().await;
    Ok(())
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sharing_violation_leaves_the_original_metainfo_intact_until_import_is_retried() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let engine = open(&temp.path().join("downloads"), &state).await?;
    let path = sidecar(&state)?;
    let mut original = METAINFO.to_vec();
    original[16] ^= 1;
    fs::write(&path, &original)?;
    // FILE_SHARE_READ | FILE_SHARE_WRITE. In-place truncation is possible,
    // but Windows will reject an atomic replacement until the handle closes.
    let held = fs::File::options().read(true).share_mode(3).open(&path)?;
    let import = || engine.import_prepared(METAINFO.to_vec(), None, vec![], true, None);
    let error = import().await.err().expect("Windows should reject replacement");
    assert_eq!(error.to_string(), "Otro programa tiene abierto un archivo de la biblioteca. Ciérralo y vuelve a intentarlo.", "{error:#}");
    assert!(engine.list().is_empty());
    assert_eq!(fs::read(&path)?, original);
    for entry in fs::read_dir(&state)? {
        assert!(!entry?.file_name().to_string_lossy().starts_with(".tmp"));
    }
    drop(held);
    let original_permissions = fs::metadata(&path)?.permissions();
    let mut readonly = original_permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly)?;
    let denied = import().await;
    fs::set_permissions(&path, original_permissions)?;
    let denied = denied.err().expect("read-only metadata cannot be replaced");
    assert_eq!(denied.downcast_ref::<std::io::Error>().and_then(std::io::Error::raw_os_error), Some(5), "{denied:#}");
    assert_ne!(denied.to_string(), error.to_string());
    assert_eq!(fs::read(&path)?, original);
    let id = import().await?.id;
    engine.handle(id)?.wait_until_initialized().await?;
    assert_eq!(fs::read(&path)?, METAINFO);
    engine.stop().await;
    Ok(())
}
