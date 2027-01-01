use super::*;
use librqbit::storage::TorrentStorage;

const PIECE: usize = 16 * 1024;

fn manifest(files: &[(&str, Vec<u8>, bool)]) -> Result<(Vec<u8>, String)> {
    let mut torrent = b"d4:infod5:filesl".to_vec();
    let mut data = Vec::new();
    for (name, bytes, padding) in files {
        torrent.extend_from_slice(if *padding { b"d4:attr1:p6:lengthi" } else { b"d6:lengthi" });
        torrent.extend_from_slice(format!("{}e4:pathl{}:{}ee", bytes.len(), name.len(), name).as_bytes());
        data.extend_from_slice(bytes);
    }
    torrent.extend_from_slice(format!("e4:name4:Demo12:piece lengthi{PIECE}e6:pieces{}:", data.len().div_ceil(PIECE) * 20).as_bytes());
    for piece in data.chunks(PIECE) {
        let mut hash = Sha1::new();
        hash.update(piece);
        torrent.extend_from_slice(&hash.finish());
    }
    torrent.extend_from_slice(b"ee");
    let hash = librqbit::torrent_from_bytes(&torrent)?.info_hash.as_string();
    Ok((torrent, hash))
}

#[test]
fn requires_real_cross_file_piece_and_rejects_conflicting_leaves_even_after_first_match() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (bytes, hash) = manifest(&[
        ("first.bin", vec![11; PIECE / 2], false),
        ("pad", vec![0; 9], true),
        ("second.bin", vec![17; PIECE], false),
        ("later.dat", vec![23; PIECE], false),
    ])?;
    let folder = temp.path().join(&hash);
    fs::create_dir(&folder)?;
    let first = folder.join("first.bin");
    let second = folder.join("second.bin");
    let later = folder.join("later.dat");
    fs::write(&first, vec![11; PIECE / 2])?;
    fs::write(&second, vec![18; PIECE / 2 - 9])?;
    assert!(validate_relink_candidate(&hash, &bytes, &folder).is_err());
    fs::write(&second, vec![17; PIECE / 2 - 9])?;
    let checked = validate_relink_candidate(&hash, &bytes, temp.path())?;
    assert_eq!(checked.path, dunce::canonicalize(&folder)?);
    assert!(!later.exists() && !folder.join("pad").exists());
    fs::write(&later, vec![23; PIECE + 1])?;
    assert!(checked.validate().is_err());
    assert!(validate_relink_candidate(&hash, &bytes, &folder).is_err());
    fs::remove_file(&later)?;
    fs::create_dir(&later)?;
    assert!(validate_relink_candidate(&hash, &bytes, &folder).is_err());
    fs::remove_dir(&later)?;
    fs::hard_link(&first, &later)?;
    assert!(validate_relink_candidate(&hash, &bytes, &folder).is_err());
    assert_eq!(fs::read(&first)?, vec![11; PIECE / 2]);
    fs::remove_file(&later)?;
    let storage = validate_relink_candidate(&hash, &bytes, &folder)?.storage()?;
    fs::write(&later, b"appeared after the check")?;
    assert!(storage.pwrite_all(3, 0, b"peer bytes").is_err());
    assert_eq!(fs::read(&later)?, b"appeared after the check");
    Ok(())
}

#[test]
fn a_padding_only_piece_is_not_a_match_and_the_picker_does_not_recurse() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (bytes, hash) = manifest(&[("padding", vec![0; PIECE], true), ("real", vec![5; 8], false)])?;
    let parent = temp.path().join("disk");
    let folder = parent.join(&hash);
    fs::create_dir_all(&folder)?;
    assert!(validate_relink_candidate(&hash, &bytes, &parent).is_err());
    fs::write(folder.join("real"), [5; 8])?;
    assert!(validate_relink_candidate(&hash, &bytes, temp.path()).is_err());
    validate_relink_candidate(&hash, &bytes, &folder)?;
    Ok(())
}

#[test]
fn cancellation_checked_inside_a_piece_leaves_partial_data_intact() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let payload = vec![14; 256 * 1024];
    let mut digest = Sha1::new();
    digest.update(&payload);
    let mut bytes = b"d4:infod6:lengthi262144e4:name4:clip12:piece lengthi262144e6:pieces20:".to_vec();
    bytes.extend_from_slice(&digest.finish());
    bytes.extend_from_slice(b"ee");
    let hash = librqbit::torrent_from_bytes(&bytes)?.info_hash.as_string();
    let folder = temp.path().join(&hash);
    fs::create_dir(&folder)?;
    let path = folder.join("clip");
    fs::write(&path, &payload)?;
    let visits = std::cell::Cell::new(0);
    let result = validate_relink_candidate_with(&hash, &bytes, &folder, || {
        visits.set(visits.get() + 1);
        ensure!(visits.get() < 6, "cancelled");
        Ok(())
    });
    assert_eq!(result.err().context("scan ignored cancellation")?.to_string(), "cancelled");
    assert_eq!(fs::read(path)?, payload);
    Ok(())
}

async fn open(downloads: &Path, state: &Path) -> Result<Engine> {
    Engine::with_options(downloads.into(), state.into(), SessionOptions {
        fastresume: true, ..super::super::tests::offline_options()
    }, &Default::default()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn restart_on_new_volume_preserves_intent_selection_and_drops_the_old_bitmap() -> Result<()> {
    for paused in [true, false] {
        let temp = tempfile::tempdir()?;
        let downloads = temp.path().join("original");
        let replacement = temp.path().join("replacement");
        let state = temp.path().join("session");
        let (torrent, hash) = manifest(&[
            ("clip.bin", vec![7; 4 * PIECE], false),
            ("extra.txt", vec![3; PIECE], false),
        ])?;
        let folder = downloads.join(&hash);
        let engine = open(&downloads, &state).await?;
        fs::create_dir(&folder)?;
        fs::write(folder.join("clip.bin"), vec![7; 4 * PIECE])?;
        let wanted = Some(vec![0]);
        let id = engine.import_with_priorities(torrent, None, vec![], paused, wanted.clone(), [(0, FilePriority::High)].into()).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        engine.stop().await;
        drop(engine);
        fs::rename(&downloads, &replacement)?;
        let target = replacement.join(&hash);
        // This shorter video still has a good piece behind two changed pieces.
        // A cached bitfield from the previous folder must not survive.
        let mut partial = vec![0; 2 * PIECE];
        partial.extend(std::iter::repeat_n(7, PIECE));
        fs::write(target.join("clip.bin"), &partial)?;
        fs::remove_file(target.join("extra.txt"))?;
        fs::write(state.join(format!("{hash}.bitv")), [0xf8])?;
        let engine = open(&downloads, &state).await?;
        assert!(engine.handle(id)?.storage_restore_failed());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(engine.schedule_folder_relink(id, &hash, replacement.clone(), cancel).await?.is_none());
        assert!(engine.folder_status(id)?.pending_relink.is_none());
        let scheduled = engine.schedule_folder_relink(id, &hash, replacement.clone(), CancellationToken::new()).await?;
        assert_eq!(scheduled, Some(dunce::canonicalize(&target)?));
        assert!(engine.retry(id, &hash).await.is_err());
        assert!(engine.resume_confirmed(id, &hash).await.is_err());
        assert!(!downloads.exists() && !target.join("extra.txt").exists());
        engine.stop().await;
        drop(engine);
        let engine = open(&downloads, &state).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        assert_eq!(handle.output_folder(), dunce::canonicalize(&target)?);
        assert_eq!(handle.is_paused(), paused);
        assert_eq!(handle.only_files(), wanted);
        assert_eq!(handle.file_priorities().get(&0), Some(&FilePriority::High));
        assert_eq!(handle.stats().progress_bytes, PIECE as u64);
        assert!(engine.folder_status(id)?.pending_relink.is_none());
        assert!(!downloads.exists() && !target.join("extra.txt").exists());
        assert_eq!(fs::read(target.join("clip.bin"))?, partial);
        engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn lost_destination_and_cancel_never_bind_a_foreign_original() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("session");
    let (torrent, hash) = manifest(&[
        ("clip.bin", vec![8; PIECE], false), ("extra.txt", vec![6; PIECE], false),
    ])?;
    let engine = open(&downloads, &state).await?;
    let source = downloads.join(&hash);
    fs::create_dir(&source)?;
    fs::write(source.join("clip.bin"), vec![8; PIECE])?;
    let id = engine.import_prepared(torrent.clone(), None, vec![], true, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    // As in schedule_target_relink, persist the same spelling as the session.
    // Windows may supply the temporary root under its short DOS name.
    let source = handle.output_folder().to_owned();
    assert_eq!(source, dunce::canonicalize(downloads.join(&hash))?);
    let original = handle.shared().storage_folder_id().context("missing original directory identity")?;
    let picked = temp.path().join("replacement").join(&hash);
    fs::create_dir_all(&picked)?;
    fs::write(picked.join("clip.bin"), vec![8; PIECE])?;
    let checked = validate_relink_candidate(&hash, &torrent, &picked)?;
    engine.folders.schedule_relink(id, &hash, &source, &checked.path, checked.identity, Some(original))?;
    drop(checked);
    engine.stop().await;
    drop(handle);
    drop(engine);

    let parked = temp.path().join("unplugged");
    fs::rename(&source, &parked)?;
    fs::rename(&picked, temp.path().join("lost-replacement"))?;
    fs::create_dir(&source)?;
    fs::write(source.join("clip.bin"), b"belongs to someone else")?;
    for pending in [true, false] {
        let engine = open(&downloads, &state).await?;
        let handle = engine.handle(id)?;
        assert!(handle.storage_restore_failed());
        assert_eq!(handle.shared().storage_folder_id(), Some(original));
        assert_eq!(engine.folder_status(id)?.pending_relink.is_some(), pending);
        if pending {
            engine.cancel_move(&engine.transfer_target(id, &hash), engine.folder_status(id)?.pending_token.unwrap()).await?;
        }
        assert!(engine.recovery_volume_space(id, &hash, &source).is_none());
        assert!(engine.retry(id, &hash).await.is_err());
        assert_eq!(fs::read(source.join("clip.bin"))?, b"belongs to someone else");
        assert!(!source.join("extra.txt").exists());
        engine.stop().await;
    }
    fs::rename(&source, temp.path().join("foreign"))?;
    fs::rename(parked, &source)?;
    let engine = open(&downloads, &state).await?;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    assert!(handle.is_paused());
    assert_eq!(handle.stats().progress_bytes, PIECE as u64);
    engine.stop().await;
    Ok(())
}
