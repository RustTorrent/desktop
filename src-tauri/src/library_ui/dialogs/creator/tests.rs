use super::*;
use std::sync::atomic::AtomicBool;

#[test]
fn opening_requires_a_fresh_exact_shortcut() {
    let ctx = Context::default();
    let command = egui::Modifiers::COMMAND;
    for (modifiers, repeat, opens) in [
        (command, false, true), (command, true, false), (egui::Modifiers::NONE, false, false),
        (command | egui::Modifiers::SHIFT, false, false),
    ] {
        let mut event = egui::Event::Key {
            key: Key::N, physical_key: Some(Key::N), pressed: true, repeat, modifiers,
        };
        let mut triggered = false;
        let _ = ctx.run(egui::RawInput { events: vec![event.clone()], modifiers, ..Default::default() }, |ctx| {
            triggered |= shortcut(ctx);
        });
        assert_eq!(triggered, opens);
        if opens { continue; }
        if let egui::Event::Key { pressed, .. } = &mut event { *pressed = false; }
        let _ = ctx.run(egui::RawInput { events: vec![event], ..Default::default() }, |_| {});
    }
}

#[test]
fn invalid_trackers_identify_physical_lines_without_repeating_private_urls() {
    let error = parse("\r\n https://unit.invalid/a \r\n \nfile:///private-token").unwrap_err();
    assert_eq!(error, tf("Revisa el tracker de la línea {0}.", &[&4]));
    assert!(!error.contains("private-token"));
    let parsed = parse("udp://UNIT.invalid:6969/A\nudp://unit.invalid:6969/A\nudp://unit.invalid:6969/a").unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].path(), "/A");
    assert_eq!(parsed[1].path(), "/a");
}

#[test]
fn tracker_limits_count_distinct_addresses_and_bound_the_draft() {
    let lines = (0..crate::trackers::MAX_TRACKERS).map(|i| format!("https://unit.invalid/{i}\n"))
        .collect::<String>();
    assert_eq!(parse(&format!("{lines}https://unit.invalid/0")).unwrap().len(), crate::trackers::MAX_TRACKERS);
    assert!(parse(&format!("{lines}https://unit.invalid/extra")).is_err());
    assert!(parse(&" ".repeat(MAX_TRACKER_TEXT + 1)).is_err());
}

#[test]
fn private_drafts_block_export_and_a_failed_rescan_invalidates_the_previous_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.txt");
    std::fs::write(&path, b"contents").unwrap();
    let plan = crate::engine::create::scan(&path, &AtomicBool::new(false), |_| {}).unwrap();
    let mut editor = Creator::default();
    assert!(!editor.ready());
    editor.complete(Outcome::Inspected(Arc::new(plan)), true);
    assert!(editor.ready());
    editor.private = true;
    assert_eq!(editor.hint(), Some(tr(PRIVATE_HINT)));
    assert!(!editor.ready());
    editor.urls = parse("https://unit.invalid/announce");
    assert!(editor.ready());
    editor.complete(Outcome::Dismissed, true);
    assert!(editor.ready());
    editor.preview = true;
    editor.filter = "archive".into();
    editor.visible = vec![0];
    assert!(editor.escape());
    assert!(editor.preview && editor.filter.is_empty() && editor.visible.is_empty());
    assert!(editor.escape());
    assert!(!editor.preview);
    editor.complete(Outcome::Failed("read".into()), true);
    assert!(!editor.ready());
    assert!(editor.plan.is_none());
    assert_eq!(editor.error.as_deref(), Some("read"));
}

#[test]
fn cancelled_and_conflicting_creations_leave_every_destination_intact() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let output = dir.path().join("data.torrent");
    let stopped = AtomicBool::new(false);
    assert!(crate::torrent_export::create(&output, &state, &[], &stopped, || {
        stopped.store(true, Ordering::Relaxed);
        Ok(vec![42])
    }).is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    stopped.store(false, Ordering::Relaxed);
    std::fs::write(&output, b"original").unwrap();
    assert!(crate::torrent_export::create(&output, &state, &[], &stopped, || panic!("must fail before hashing")).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"original");
    let late = dir.path().join("late.torrent");
    assert!(crate::torrent_export::create(&late, &state, &[], &stopped, || {
        std::fs::write(&late, b"another writer")?;
        Ok(vec![1])
    }).is_err());
    assert_eq!(std::fs::read(&late).unwrap(), b"another writer");
}
