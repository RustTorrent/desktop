use super::*;

fn damaged(profile: &Path) -> std::io::Result<Vec<PathBuf>> {
    fs::read_dir(profile)?
        .map(|entry| entry.map(|e| e.path()))
        .filter(|p| p.as_ref().is_ok_and(|p| p.extension().is_some_and(|e| e == "damaged")))
        .collect()
}

#[test]
fn rotation_falls_back_to_the_previous_intact_generation_and_preserves_the_original() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path();
    let path = profile.join(Kind::Language.name());
    for language in [Preference::English, Preference::French, Preference::Spanish] {
        crate::folders::write_json(&path, &language)?;
        capture(profile);
    }
    let store = Store::open(profile, false)?;
    assert_eq!(fs::read_dir(&store.directory)?.count(), 2);
    let (slot, latest) = store.latest(Kind::Language, SystemTime::now()).unwrap();
    assert_eq!(latest.generation, 3);
    assert!(latest.settings == Settings::Language(Preference::Spanish));
    fs::write(&Kind::Language.slots(&store.directory)[slot], b"{")?;
    // A valid preference still wins over an older snapshot.
    assert!(!recover(profile));
    assert_eq!(fs::read(&path)?, br#""es""#);
    let broken = [0xFF, 0xFE, 0x00, 0x7B];
    fs::write(&path, broken)?;
    assert!(recover(profile));
    assert_eq!(fs::read(&path)?, br#""fr""#);
    let originals = damaged(profile)?;
    assert_eq!(originals.len(), 1);
    assert_eq!(fs::read(&originals[0])?, broken);
    assert!(!recover(profile));
    assert_eq!(damaged(profile)?, originals);
    Ok(())
}

#[test]
fn deleted_preferences_stay_deleted_and_an_unreadable_choice_never_enables_updates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path();
    let path = profile.join(Kind::Updates.name());
    assert!(load_updates(profile) == UpdatePrefs::default());
    for bytes in [b"{".as_slice(), br#"{"check":true}"#, br#"{"install":true}"#, b"{}"] {
        fs::write(&path, bytes)?;
        recover(profile);
        assert_eq!(fs::read(&path)?, bytes);
        assert!(load_updates(profile) == DISABLED);
    }
    let enabled = UpdatePrefs { check: true, install: true };
    crate::folders::write_json(&path, &enabled)?;
    capture(profile);
    assert!(load_updates(profile) == enabled);
    crate::folders::write_json(&path, &DISABLED)?;
    capture(profile);
    let directory = profile.join(DIRECTORY);
    // Simulate losing the opt-out snapshot. The older record must not opt in.
    fs::write(&Kind::Updates.slots(&directory)[1], b"invalid")?;
    fs::write(&path, b"{")?;
    recover(profile);
    assert!(serde_json::from_slice::<UpdatePrefs>(&fs::read(&path)?)? == DISABLED);
    assert!(load_updates(profile) == DISABLED);
    fs::remove_file(&path)?;
    recover(profile);
    assert!(!path.exists());
    assert!(load_updates(profile) == DISABLED);
    assert_eq!(damaged(profile)?.len(), 1);
    Ok(())
}

#[test]
fn recovery_uses_only_local_typed_preferences_without_activating_background_features() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path();
    let view = profile.join(Kind::Library.name());
    let player = profile.join(Kind::Player.name());
    let before = ViewPrefs {
        compact: true, close_to_tray: true, desktop_notifications: true,
        notification_transfer_names: true, use_last_folder: true,
        ..Default::default()
    };
    let mut json = serde_json::to_value(before)?;
    json["future"] = serde_json::json!({"path": "synthetic-private-value"});
    crate::folders::write_json(&view, &json)?;
    let options = ViewingOptions { fill: true, autoplay: true, short_seek_seconds: 15, ..Default::default() };
    crate::folders::write_json(&player, &options)?;
    let excluded = ["usage-consent.json", "usage-last-quarter.json", "recent-folders.json",
                    "categories.json", "session.json", "incoming-enabled", "debug.log"];
    for name in excluded { fs::write(profile.join(name), b"synthetic-private-value")?; }
    capture(profile);
    let files = fs::read_dir(profile.join(DIRECTORY))?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 2);
    for file in files {
        let content = fs::read_to_string(file.path())?;
        assert!(!content.contains("synthetic-private-value"));
        assert!(!content.contains("future"));
    }
    fs::write(&view, b"broken")?;
    fs::write(&player, b"broken")?;
    recover(profile);
    let restored = ViewPrefs::load(profile);
    assert!(restored.compact);
    assert!(!restored.close_to_tray && !restored.desktop_notifications);
    assert!(!restored.notification_transfer_names && !restored.use_last_folder);
    let (restored, _) = ViewingOptions::snapshot(profile);
    assert!(restored.fill && !restored.autoplay);
    assert_eq!(restored.short_seek_seconds, 15);
    for name in excluded { assert_eq!(fs::read(profile.join(name))?, b"synthetic-private-value"); }
    assert_eq!(damaged(profile)?.len(), 2);
    Ok(())
}

#[test]
fn expired_future_foreign_and_corrupt_records_leave_the_live_file_intact() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let store = Store::open(first.path(), true)?;
    let other = Store::open(second.path(), true)?;
    let kind = Kind::Language;
    let now = SystemTime::now();
    let path = first.path().join(kind.name());
    crate::folders::write_json(&path, &Preference::French)?;
    store.capture(kind, now)?;
    fs::write(&path, b"incomplete")?;
    assert!(!store.recover(kind, now + MAX_AGE + Duration::from_secs(1))?);
    assert!(!store.recover(kind, now - Duration::from_secs(1))?);
    let [source, _] = kind.slots(&store.directory);
    let [destination, _] = kind.slots(&other.directory);
    fs::copy(&source, &destination)?;
    fs::write(second.path().join(kind.name()), b"incomplete")?;
    assert!(!other.recover(kind, now)?);
    fs::write(&source, b"{}")?;
    assert!(!store.recover(kind, now)?);
    for p in [first.path(), second.path()] {
        assert_eq!(fs::read(p.join(kind.name()))?, b"incomplete");
        assert!(damaged(p)?.is_empty());
    }
    Ok(())
}

#[test]
fn unavailable_storage_shared_files_and_denied_replacement_do_not_damage_the_profile() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path();
    let path = profile.join(Kind::Language.name());
    fs::write(profile.join(DIRECTORY), b"occupied")?;
    crate::folders::write_json(&path, &Preference::English)?;
    capture(profile);
    assert_eq!(fs::read(profile.join(DIRECTORY))?, b"occupied");
    fs::remove_file(profile.join(DIRECTORY))?;
    capture(profile);
    let outside = tempfile::tempdir()?;
    let other = outside.path().join("unrelated");
    fs::write(&path, b"broken")?;
    fs::hard_link(&path, &other)?;
    recover(profile);
    assert_eq!(fs::read(&other)?, b"broken");
    assert_eq!(fs::read(&path)?, b"broken");
    fs::remove_file(other)?;
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(&path)?;
    recover(profile);
    assert_eq!(fs::read(&path)?, b"broken");
    drop(held);
    assert!(recover(profile));
    assert_eq!(fs::read(&path)?, br#""en""#);
    Ok(())
}

#[test]
fn concurrent_snapshot_requests_do_not_cross_profiles_or_duplicate_generations() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let profiles = [(first.path(), Preference::French), (second.path(), Preference::Spanish)];
    for (path, language) in profiles {
        crate::folders::write_json(&path.join(Kind::Language.name()), &language)?;
    }
    std::thread::scope(|scope| {
        for _ in 0..4 {
            for (path, _) in profiles { scope.spawn(move || capture(path)); }
        }
    });
    for (profile, language) in profiles {
        let store = Store::open(profile, false)?;
        let (_, latest) = store.latest(Kind::Language, SystemTime::now()).unwrap();
        assert_eq!(latest.generation, 1);
        assert!(latest.settings == Settings::Language(language));
    }
    Ok(())
}
