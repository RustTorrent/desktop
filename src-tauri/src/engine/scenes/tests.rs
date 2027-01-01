use super::*;
use crate::engine::tests::offline_options;

fn add(at_ms: i64, name: &str) -> Edit {
    Edit::Add {
        at_ms,
        name: name.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transfer_scene_list_resolves_exact_members_and_verified_skipped_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("Programs");
    let downloads = temp.path().join("downloads");
    let state = temp.path().join("session");
    const PIECE: usize = 16 * 1024;
    for (name, byte) in [("Season 1", 1), ("Season 2", 2)] {
        fs::create_dir_all(source.join(name))?;
        fs::write(source.join(name).join("Episode.wav"), vec![byte; PIECE])?;
    }
    fs::write(source.join("Notes.txt"), vec![3; PIECE])?;
    let meta = librqbit::create_torrent(
        &source,
        librqbit::CreateTorrentOptions { piece_length: Some(PIECE as u32), ..Default::default() },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    ).await?;
    let hash = meta.info_hash().as_string();
    let bytes = meta.as_bytes()?.to_vec();
    let folder = downloads.join(&hash);
    fs::create_dir_all(folder.join("Season 2"))?;
    fs::copy(source.join("Season 2/Episode.wav"), folder.join("Season 2/Episode.wav"))?;
    let engine = Engine::with_options(downloads, state.clone(), offline_options(), &Default::default()).await?;
    let id = engine.import_prepared(bytes.clone(), None, vec![], true, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    assert!(engine.transfer_scenes(handle.clone()).await?.is_empty());
    assert!(!file_path(&state, &hash).exists());
    let files = engine.files(id)?;
    let index = |path: &str| files.iter().find(|f| f.path == path).unwrap().index;
    let first = index("Season 1/Episode.wav");
    let second = index("Season 2/Episode.wav");
    let notes = index("Notes.txt");
    engine.set_file_selection(id, vec![notes]).await?;
    engine.edit_scene(id, &hash, second, add(0, "")).await?;
    engine.edit_scene(id, &hash, first, add(4_000, "Next")).await?;
    engine.edit_scene(id, &hash, first, add(1_234, "Start")).await?;
    // An older sidecar may reference an unsupported or absent file. Opening
    // the list should preserve those entries on disk and show the valid rows.
    let store = file_path(&state, &hash);
    access(&store, notes, Some(add(2, "not a video")), &engine.scene_revision)?;
    access(&store, 999, Some(add(3, "not in this manifest")), &engine.scene_revision)?;
    let original = fs::read(&store)?;
    let revision = engine.scenes_revision();
    let groups = engine.transfer_scenes(handle.clone()).await?;
    assert_eq!(groups.len(), 2);
    assert_eq!((groups[0].file.path.as_str(), groups[0].file.index), ("Season 1/Episode.wav", first));
    assert_eq!((groups[1].file.path.as_str(), groups[1].file.index), ("Season 2/Episode.wav", second));
    assert_eq!(groups[0].scenes, vec![
        Scene { at_ms: 1_234, name: "Start".into() }, Scene { at_ms: 4_000, name: "Next".into() }
    ]);
    assert_eq!(groups[1].scenes, vec![Scene { at_ms: 0, name: String::new() }]);
    assert!(!groups[0].file.wanted && !groups[0].file.available_for_playback());
    assert!(!groups[1].file.wanted && groups[1].file.available_for_playback());
    assert_eq!(engine.scenes_revision(), revision);
    assert_eq!(fs::read(&store)?, original);
    fs::write(&store, b"{")?;
    let error = engine.transfer_scenes(handle.clone()).await.err().context("corrupt scene list accepted")?;
    assert_eq!(error.to_string(), READ_ERROR);
    assert_eq!(fs::read(&store)?, b"{");

    engine.remove(id).await?;
    let replacement = engine.session.add_torrent(AddTorrent::from_bytes(bytes), Some(AddTorrentOptions {
        preferred_id: Some(id), output_folder: Some(folder.to_string_lossy().into_owned()),
        paused: true, overwrite: true, ..Default::default()
    })).await?.into_handle().unwrap();
    replacement.wait_until_initialized().await?;
    assert_eq!(replacement.id(), handle.id());
    assert_eq!(replacement.info_hash(), handle.info_hash());
    assert!(engine.transfer_scenes(handle).await.is_err());
    assert!(engine.transfer_scenes(replacement).await?.is_empty());
    engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_edits_survive_relocation_and_removal_clears_only_the_removed_transfer()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let source = root.join("atlas");
    let state = root.join("session");
    let downloads = root.join("downloads");
    let destination = root.join("archive");
    fs::create_dir(&source)?;
    fs::create_dir(&destination)?;
    fs::write(source.join("north.wav"), vec![1; 4096])?;
    fs::write(source.join("south.wav"), vec![2; 4096])?;
    let b = librqbit::spawn_utils::BlockingSpawner::new(1);
    let meta = librqbit::create_torrent(&source, Default::default(), &b).await?;
    let bytes = meta.as_bytes()?.to_vec();
    let hash = meta.info_hash().as_string();
    let other = librqbit::create_torrent(&source.join("north.wav"), Default::default(), &b).await?;
    let other_hash = other.info_hash().as_string();

    let e = Engine::with_options(
        downloads.clone(),
        state.clone(),
        offline_options(),
        &Default::default(),
    )
    .await?;
    let id = e
        .import_prepared(bytes.clone(), None, vec![], true, None)
        .await?
        .id;
    let other_id = e
        .import_prepared(other.as_bytes()?.to_vec(), None, vec![], true, None)
        .await?
        .id;
    e.handle(id)?.wait_until_initialized().await?;
    e.handle(other_id)?.wait_until_initialized().await?;
    assert!(e.scenes(id, &hash, 0).await?.is_empty());
    assert!(!file_path(&state, &hash).exists());
    assert!(
        e.edit_scene(id, &other_hash, 0, add(3, "wrong transfer"))
            .await
            .is_err()
    );
    assert!(
        e.edit_scene(id, &hash, 9, add(3, "wrong file"))
            .await
            .is_err()
    );

    let (one, two) = tokio::join!(
        e.edit_scene(id, &hash, 0, add(42_000, "  Horizonte  ")),
        e.edit_scene(id, &hash, 0, add(1_000, "")),
    );
    one?;
    two?;
    let before = e.scenes(id, &hash, 0).await?;
    assert_eq!(before[0].at_ms, 1_000);
    assert_eq!(before[1].name, "Horizonte");
    let revision = e.scenes_revision();
    assert_eq!(e.edit_scene(id, &hash, 0, add(1_000, "")).await?, before);
    assert!(
        e.edit_scene(id, &hash, 0, add(1_000, "different label"))
            .await
            .is_err()
    );
    assert_eq!(e.scenes_revision(), revision);
    let edit = Edit::Rename {
        expected: before[1].clone(),
        name: "Atardecer".into(),
    };
    let after = e.edit_scene(id, &hash, 0, edit).await?;
    assert!(
        e.edit_scene(id, &hash, 0, Edit::Remove(before[1].clone()))
            .await
            .is_err()
    );
    assert_eq!(e.scenes(id, &hash, 0).await?, after);
    e.edit_scene(id, &hash, 1, add(0, "Comienzo")).await?;
    let other_scenes = e
        .edit_scene(other_id, &other_hash, 0, add(3_000, "Other transfer"))
        .await?;
    let disk = fs::read_to_string(file_path(&state, &hash))?;
    assert!(!disk.contains("north.wav") && !disk.contains("south.wav") && !disk.contains(&hash));
    e.schedule_move(id, &hash, destination.clone()).await?;
    e.stop().await;
    drop(e);

    let e = Engine::with_options(
        downloads,
        state.clone(),
        offline_options(),
        &Default::default(),
    )
    .await?;
    let handle = e.handle(id)?;
    handle.wait_until_initialized().await?;
    assert_eq!(
        handle.output_folder(),
        dunce::canonicalize(&destination)?.join(&hash)
    );
    assert_eq!(e.scenes(id, &hash, 0).await?, after);
    assert_eq!(e.scenes(id, &hash, 1).await?[0].name, "Comienzo");
    let retained = handle.output_folder().to_owned();
    drop(handle);
    e.remove_confirmed(id, false, Some(hash.clone())).await?;
    assert!(retained.exists());
    assert!(!file_path(&state, &hash).exists());
    assert!(
        e.edit_scene(id, &hash, 0, add(9, "closed player"))
            .await
            .is_err()
    );
    // Simulate the crash boundary after library detachment but before sidecar cleanup.
    fs::write(file_path(&state, &hash), disk)?;
    let again = e.import_prepared(bytes, None, vec![], true, None).await?.id;
    e.handle(again)?.wait_until_initialized().await?;
    assert!(e.scenes(again, &hash, 0).await?.is_empty());
    assert_eq!(e.scenes(other_id, &other_hash, 0).await?, other_scenes);
    e.edit_scene(again, &hash, 1, add(12, "new")).await?;
    e.remove_confirmed(again, true, Some(hash.clone())).await?;
    assert!(!file_path(&state, &hash).exists());
    e.stop().await;
    Ok(())
}

#[test]
fn an_invalid_or_unwritable_store_preserves_names_positions_and_the_last_revision() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("scenes.json");
    let rev = AtomicU64::new(0);
    let saved = access(&path, 1, Some(add(3, "Résumé")), &rev)?;
    let bytes = fs::read(&path)?;
    for bad in [
        add(-1, "negative"),
        add(5, &"界".repeat(NAME_LIMIT + 1)),
        add(5, "a\nb"),
    ] {
        assert!(access(&path, 1, Some(bad), &rev).is_err());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)?;
        assert!(access(&path, 1, Some(add(5, "another")), &rev).is_err());
        assert!(access(&path, 1, Some(Edit::Remove(saved[0].clone())), &rev).is_err());
        drop(held);
    }
    assert_eq!(rev.load(Ordering::Acquire), 1);
    assert_eq!(fs::read(&path)?, bytes);
    access(&path, 1, Some(Edit::Remove(saved[0].clone())), &rev)?;
    assert!(!path.exists());
    fs::write(&path, b"{")?;
    assert!(access(&path, 1, Some(add(2, "")), &rev).is_err());
    assert_eq!(fs::read(&path)?, b"{");
    assert_eq!(rev.load(Ordering::Acquire), 2);
    Ok(())
}
