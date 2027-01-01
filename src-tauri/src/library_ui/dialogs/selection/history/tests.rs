use super::*;
use Direction::{Redo, Undo};
use FilePriority::{High, Low, Normal};

fn sample(import: bool) -> Selection {
    let files = [
        (30, "Show/One.mkv", 10),
        (8, "Show/One.es.srt", 1),
        (41, "Show/Two.mp4", 20),
        (70, "Other/Three.flac", 50),
        (13, "Other/Notes.txt", 2),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes }).to_vec();
    Selection::build(files, import, [(8, High), (41, Low)].into(), |_, _| [8, 41, 70].into())
}

#[test]
fn undoing_a_hidden_selection_refreshes_the_summary_and_preserves_the_query() {
    let mut draft = sample(false);
    draft.query = "Show".into();
    draft.rebuild();
    assert_eq!(draft.outside_rows(), &[3]);
    draft.review_outside();
    draft.set_scope(Choice::Check(false));
    assert!(draft.visible.is_empty());
    assert!(draft.leave_outside());
    assert_eq!(draft.outside_summary(), None);
    assert!(draft.outside_rows().is_empty());
    assert!(draft.replay(Undo));
    assert_eq!(draft.outside_summary(), Some((1, 50)));
    assert_eq!(draft.outside_rows(), &[3]);
    assert_eq!(draft.query, "Show");
    draft.review_outside();
    assert!(draft.replay(Redo));
    assert!(draft.visible.is_empty());
    assert!(draft.replay(Undo));
    assert_eq!(draft.visible, [(Entry::File(3), 0)]);
    assert_eq!(draft.wanted, [8, 41, 70].into());
}

#[test]
fn undo_restores_skipped_files_and_priorities_under_a_different_filter() {
    for import in [false, true] {
        let mut draft = sample(import);
        let folders = draft.folders.clone();
        let original = draft.wanted.clone();
        draft.query = "Show".into();
        draft.rebuild();
        draft.set_scope(Choice::Only(MediaKind::Video));
        assert_eq!(draft.changed_files(), (vec![30], vec![8]));
        assert_eq!(draft.selected_bytes(), 80);
        assert_eq!(draft.matched_bytes, 30);
        let folder = Entry::Folder(draft.tree.parent(Entry::File(0)));
        draft.set_priority(folder, Normal);
        assert_eq!(draft.changed_priorities(), [(8, Normal), (41, Normal)].into());
        draft.query = "*.srt *.flac".into();
        draft.sort_by(Column::Size);
        let order = draft.visible.clone();
        let revision = draft.wanted_revision();
        assert!(draft.replay(Undo));
        assert_eq!(draft.wanted_revision(), revision);
        assert_eq!(draft.priorities, draft.initial_priorities);
        assert!(draft.changed_priorities().is_empty());
        assert!(draft.replay(Undo));
        assert_eq!(draft.visible, order);
        assert_eq!(draft.folders, folders);
        assert_eq!(draft.wanted, original);
        assert_eq!(draft.matched_bytes, 51);
        assert_eq!(draft.selected_bytes(), 71);
        assert_eq!(draft.changed_files(), (vec![], vec![]));
        assert_eq!(draft.wanted_media().len(), 2);
        assert!(!draft.replay(Undo));
        draft.set_file(2, true); // A no-op must leave both redo steps available.
        assert!(draft.replay(Redo));
        assert_eq!(draft.wanted_media().len(), 3);
        assert_eq!(draft.matched_bytes, 50);
        assert!(draft.replay(Redo));
        assert_eq!(draft.priority(folder), Some(Normal));
        assert!(draft.replay(Undo));
        draft.set_file(4, true);
        assert!(!draft.replay(Redo));
        assert_eq!(draft.changed_files(), (vec![30, 13], vec![8]));
    }
}

#[test]
fn a_range_is_one_edit_even_after_it_empties_a_review() {
    let mut draft = sample(true);
    draft.set_review_filter(ReviewFilter::Skipped);
    assert_eq!(draft.visible.len(), 2);
    draft.apply_row_check(0, true, false);
    draft.apply_row_check(0, true, true);
    assert!(draft.visible.is_empty());
    assert!(draft.replay(Undo));
    assert_eq!(draft.visible.len(), 1);
    assert!(draft.replay(Undo));
    assert_eq!(draft.visible.len(), 2);
    draft.set_review_filter(ReviewFilter::All);
    draft.query = "Show".into();
    draft.rebuild();
    draft.set_file(0, true);
    draft.apply_row_check(0, true, false);
    let previous = draft.wanted.clone();
    draft.apply_row_check(2, false, true);
    assert_eq!(draft.wanted, [70].into());
    assert!(draft.replay(Undo));
    assert_eq!(draft.wanted, previous);
    draft.select_only_video(0);
    assert_eq!(draft.wanted, [8, 30].into());
    assert!(draft.replay(Undo));
    assert_eq!(draft.wanted, previous);
    draft.set_scope(Choice::Initial);
    assert_eq!(draft.changed_files(), (vec![], vec![]));
    assert!(draft.replay(Undo));
    assert_eq!(draft.wanted, previous);
}

#[test]
fn large_batches_retotal_folders_and_only_the_latest_fifty_gestures_survive() {
    let files = (0..1024).map(|i| PreviewFile {
        index: i * 3, bytes: 7, path: format!("Shows/S{}/{i}.mkv", i % 16),
    }).collect();
    let mut draft = Selection::for_import(files, InitialContent::All);
    let initial = draft.folders.clone();
    draft.set_scope(Choice::Check(false));
    draft.set_scope(Choice::Priority(High));
    let changed = draft.folders.clone();
    for _ in 0..3 {
        assert!(draft.replay(Undo) && draft.replay(Undo));
        assert_eq!(draft.folders, initial);
        assert_eq!(draft.wanted_media().len(), 1024);
        assert!(draft.replay(Redo) && draft.replay(Redo));
        assert_eq!(draft.folders, changed);
        assert_eq!(draft.wanted_media().len(), 0);
    }
    for pos in 0..MAX_EDITS + 1 {
        draft.set_file(pos, true);
    }
    for _ in 0..MAX_EDITS {
        assert!(draft.replay(Undo));
    }
    assert!(!draft.replay(Undo));
    assert_eq!(draft.wanted, [0].into());
    assert_eq!(draft.selected_bytes(), 7);
}

#[test]
fn shortcuts_belong_to_the_focused_search_and_otherwise_follow_event_order() {
    let ctx = Context::default();
    let mut draft = sample(false);
    let original = draft.wanted.clone();
    let draw = |draft: &mut Selection, keys: &[(Key, bool)]| {
        let mut input = egui::RawInput::default();
        for &(key, shift) in keys {
            input.events.extend([true, false].map(|pressed| Event::Key {
                key, physical_key: Some(key), pressed, repeat: false,
                modifiers: Modifiers { ctrl: true, command: true, shift, ..Modifiers::NONE },
            }));
        }
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| draft.show(ui, false));
        });
    };
    draw(&mut draft, &[]);
    draft.set_file(0, true);
    draft.set_file(1, false);
    let search = Selection::search_id(&ctx);
    ctx.memory_mut(|m| m.request_focus(search));
    draw(&mut draft, &[(Key::Z, false)]);
    assert_eq!(draft.changed_files(), (vec![30], vec![8]));
    ctx.memory_mut(|m| m.surrender_focus(search));
    draw(&mut draft, &[(Key::Z, false), (Key::Z, false), (Key::Y, false)]);
    assert_eq!(draft.changed_files(), (vec![30], vec![]));
    draw(&mut draft, &[(Key::Z, true)]);
    assert_eq!(draft.changed_files(), (vec![30], vec![8]));
    draw(&mut draft, &[(Key::Z, false), (Key::Z, false)]);
    assert_eq!(draft.wanted, original);
}
