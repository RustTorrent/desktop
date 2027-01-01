use super::*;
use egui::ImeEvent;
use egui::accesskit::{Action, ActionRequest, TreeUpdate};

struct Picker {
    ctx: Context,
    selection: Selection,
}

impl Picker {
    fn new(importing: bool) -> Self {
        let files = (0..2_000).map(|n| PreviewFile {
            index: n * 3 + 5,
            path: format!("Series/{n:04}/Episodio.mkv"),
            bytes: (n + 1) as u64,
        }).collect();
        let selection = Selection::build(files, importing, BTreeMap::new(), |_, _| BTreeSet::new());
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut this = Self { ctx, selection };
        this.draw(vec![]);
        this
    }

    fn draw(&mut self, events: Vec<Event>) -> TreeUpdate {
        self.draw_in(egui::ViewportId::ROOT, false, events)
    }

    fn draw_in(&mut self, host: egui::ViewportId, compact: bool, events: Vec<Event>) -> TreeUpdate {
        self.draw_at_height(host, compact, 610., events)
    }

    fn draw_at_height(&mut self, host: egui::ViewportId, compact: bool, height: f32, events: Vec<Event>) -> TreeUpdate {
        let mut input = egui::RawInput {
            viewport_id: host,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(620., height))),
            events, ..Default::default()
        };
        input.viewports.entry(host).or_default();
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.push_id(host, |ui| self.selection.show(ui, compact));
            });
        }).platform_output.accesskit_update.unwrap()
    }

    fn focus(&mut self, label: &str) {
        let tree = self.draw(vec![]);
        let id = tree.nodes.iter().find(|(_, node)| node.label() == Some(label)).unwrap().0;
        self.draw(vec![Event::AccessKitActionRequest(ActionRequest { target: id, action: Action::Focus, data: None })]);
    }

    fn keys(&mut self, key: Key) {
        let [down, up] = keypress(key);
        self.draw(vec![down]);
        self.draw(vec![]);
        self.draw(vec![up]);
    }

    fn focused_label(&mut self) -> String {
        let tree = self.draw(vec![]);
        let node = &tree.nodes.iter().find(|(id, _)| *id == tree.focus)
            .expect("focused control must be present on screen").1;
        node.label().unwrap().to_owned()
    }
}

fn keypress(key: Key) -> [Event; 2] {
    modified_key(key, Modifiers::NONE)
}

fn modified_key(key: Key, modifiers: Modifiers) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key {
        key, physical_key: None, modifiers, pressed, repeat: false,
    })
}

fn checkbox(path: &str) -> String {
    tf("Seleccionar {0}", &[&path])
}

#[test]
fn review_returns_to_the_same_result_after_a_sort_and_folder_visit() {
    for importing in [true, false] {
        let mut picker = Picker::new(importing);
        picker.selection.set_file(0, true);
        picker.focus(tr("Buscar en los archivos"));
        let mut events = vec![Event::Text("19".into())];
        events.extend(keypress(Key::ArrowDown));
        picker.draw(events);
        picker.keys(Key::End);
        picker.keys(Key::ArrowUp);
        picker.keys(Key::ArrowUp);
        let label = checkbox("Series/1997/Episodio.mkv");
        assert_eq!(picker.focused_label(), label);

        picker.selection.review_outside();
        picker.draw(vec![]);
        picker.selection.sort_by(Column::Size);
        assert!(picker.selection.show_in_folder(0));
        picker.draw(vec![]);
        assert!(picker.selection.return_to_results());
        picker.draw(vec![]);
        assert!(picker.selection.leave_outside());
        assert_eq!(picker.focused_label(), label);
        assert_eq!(picker.selection.query, "19");
        assert_eq!(picker.selection.wanted, BTreeSet::from([5]));
        picker.keys(Key::ArrowDown);
        assert_eq!(picker.focused_label(), checkbox("Series/1996/Episodio.mkv"));
    }
}

#[test]
fn review_position_handles_partial_rows_resize_and_a_missing_result() {
    let mut rows: Vec<_> = (0..100).map(|i| (Entry::File(i), 0)).collect();
    let capture = |focus| ListViewport::capture(egui::ViewportId::ROOT, 250., 120., 20., focus);
    let wheel = capture(None).remember(&rows, None, false).unwrap();
    assert_eq!(wheel.restore(&rows, 150., 30.), Some((375., None)));
    let target = Some(Target::Row(17, Entry::File(17)));
    let key = capture(target).remember(&rows, None, false).unwrap();
    let menu = capture(None).remember(&rows, Some(key), false).unwrap();
    assert_eq!(menu.restore(&rows, 120., 20.), Some((250., Some(17))));
    assert_eq!(menu.restore(&rows, 60., 20.), Some((300., Some(17))));
    assert!(!capture(None).remember(&rows, Some(key), true).unwrap().focused);
    rows.remove(0);
    assert_eq!(menu.restore(&rows, 120., 20.), Some((230., Some(16))));
    rows.truncate(12);
    assert_eq!(menu.restore(&rows, 120., 20.), Some((120., Some(11))));
    assert_eq!(menu.restore(&[], 120., 20.), None);
}

#[test]
fn moving_a_visited_folder_between_viewports_preserves_the_live_scroll_position() {
    let detached = egui::ViewportId::from_hash_of("file editor");
    for importing in [true, false] {
        let mut picker = Picker::new(importing);
        picker.selection.query = "1956".to_owned();
        picker.selection.rebuild();
        assert!(picker.selection.show_in_folder(1956));
        let label = checkbox("Series/1956/Episodio.mkv");
        assert_eq!(picker.focused_label(), label);
        let moved = picker.draw_in(detached, true, vec![]);
        let focused = moved.nodes.iter().find(|(id, _)| *id == moved.focus).unwrap();
        assert_eq!(focused.1.label(), Some(label.as_str()));

        // Browse away using the wheel. Docking must keep these folders on screen,
        // even though the toolbar still names the file we originally visited.
        picker.draw_in(detached, true, vec![
            Event::PointerMoved(pos2(210., 140.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 4000.),
                modifiers: Modifiers::NONE,
            },
        ]);
        let mut scrolled = picker.draw_in(detached, true, vec![]);
        for _ in 0..40 {
            scrolled = picker.draw_in(detached, true, vec![]);
        }
        let folders = |tree: &TreeUpdate| -> Vec<String> {
            tree.nodes.iter().filter_map(|(_, node)| node.label())
                .filter(|label| label.starts_with(&checkbox("Series/"))).map(str::to_owned).collect()
        };
        let before = folders(&scrolled);
        assert!(before.len() >= 3 && !before.contains(&label), "{before:?}");
        let docked = picker.draw(vec![]);
        let after = folders(&docked);
        assert!(after.contains(&before[2]), "{before:?} -> {after:?}");
        assert!(!after.contains(&label));
        assert!(picker.selection.return_to_results());
        assert_eq!(picker.focused_label(), label);
    }
}

#[test]
fn the_visited_file_stays_visible_when_the_detached_editor_shrinks_after_its_first_frame() {
    let detached = egui::ViewportId::from_hash_of("file editor");
    for importing in [true, false] {
        let mut picker = Picker::new(importing);
        picker.selection.query = "1999".to_owned();
        picker.selection.rebuild();
        assert!(picker.selection.show_in_folder(1999));
        let label = checkbox("Series/1999/Episodio.mkv");
        assert_eq!(picker.focused_label(), label);
        for height in [820., 820., 250., 165., 165.] {
            let tree = picker.draw_at_height(detached, true, height, vec![]);
            let node = tree.nodes.iter().find(|(_, n)| n.label() == Some(label.as_str()))
                .unwrap_or_else(|| panic!("the visited file scrolled out of view at height {height}"));
            assert_eq!(tree.focus, node.0);
        }
    }
}

#[test]
fn the_folder_toolbar_names_the_containing_folder_and_starts_a_new_search() {
    let mut picker = Picker::new(true);
    let search = tr("Buscar en los archivos");
    picker.focus(search);
    picker.draw(vec![Event::Text("1999".into())]);
    picker.keys(Key::ArrowDown);
    picker.keys(Key::ArrowRight);
    assert_eq!(picker.focused_label(), checkbox("Series/1999/Episodio.mkv"));
    let tree = picker.draw(vec![]);
    let folder = tree.nodes.iter().find(|(_, n)| n.description() == Some(tr("Carpeta del resultado"))).unwrap();
    assert_eq!(folder.1.label(), Some("Series/1999"));
    assert_eq!(folder.1.value(), Some("Series/1999"));
    let button = tree.nodes.iter().find(|(_, n)| n.label() == Some(search)
        && n.role() == egui::accesskit::Role::Button).unwrap().0;
    picker.draw(vec![Event::AccessKitActionRequest(ActionRequest {
        target: button, action: Action::Click, data: None,
    })]);
    assert_eq!(picker.focused_label(), search);
    picker.draw(vec![Event::Text("0007".into())]);
    picker.keys(Key::ArrowDown);
    assert_eq!(picker.focused_label(), checkbox("Series/0007/Episodio.mkv"));
    assert!(!picker.selection.has_search_return());
    assert!(picker.selection.wanted.is_empty());
}

#[test]
fn shift_space_uses_the_key_event_even_if_shift_was_released_before_repaint() {
    let mut picker = Picker::new(true);
    picker.focus(tr("Buscar en los archivos"));
    let mut events = vec![Event::Text("Episodio".into())];
    events.extend(keypress(Key::ArrowDown));
    picker.draw(events);
    picker.keys(Key::Space);
    picker.keys(Key::ArrowDown);
    picker.keys(Key::ArrowDown);
    let mut events = keypress(Key::Space);
    if let Event::Key { modifiers, .. } = &mut events[0] {
        *modifiers = Modifiers::SHIFT;
    }
    let activated = picker.draw(Vec::from(events));
    assert_eq!(picker.selection.wanted, BTreeSet::from([5, 8, 11]));
    for episode in 0..3 {
        let label = checkbox(&format!("Series/{episode:04}/Episodio.mkv"));
        let (_, node) = activated.nodes.iter().find(|(_, node)| node.label() == Some(&label)).unwrap();
        assert_eq!(node.toggled(), Some(egui::accesskit::Toggled::True));
    }
}

#[test]
fn holding_a_range_key_does_not_toggle_the_next_reviewed_file() {
    for (key, importing, filter) in [
        (Key::Space, true, ReviewFilter::Skipped),
        (Key::Enter, false, ReviewFilter::Included),
    ] {
        let mut picker = Picker::new(importing);
        if filter == ReviewFilter::Included {
            picker.selection.set_scope(Choice::Check(true));
        }
        picker.selection.set_review_filter(filter);
        picker.focus(&checkbox("Series/0000/Episodio.mkv"));
        let revision = picker.selection.wanted_revision();
        picker.keys(key);
        picker.keys(Key::ArrowDown);
        assert_eq!(picker.focused_label(), checkbox("Series/0002/Episodio.mkv"));
        let [mut down, up] = modified_key(key, Modifiers::SHIFT);
        picker.draw(vec![down.clone()]);
        let next = checkbox("Series/0003/Episodio.mkv");
        assert_eq!(picker.focused_label(), next);
        assert_eq!(picker.selection.wanted_revision(), revision + 3);
        if let Event::Key { repeat, .. } = &mut down {
            *repeat = true;
        }
        for _ in 0..3 {
            picker.draw(vec![down.clone()]);
            assert_eq!(picker.focused_label(), next);
            assert_eq!(picker.selection.wanted_revision(), revision + 3);
        }
        picker.draw(vec![up]);
        picker.keys(key);
        assert_eq!(picker.selection.wanted_revision(), revision + 4);
        assert_eq!(picker.focused_label(), checkbox("Series/0004/Episodio.mkv"));
    }
}

#[test]
fn undo_reveals_the_same_file_and_redo_returns_to_the_start_of_the_gap() {
    for (importing, filter) in [
        (true, ReviewFilter::Skipped),
        (false, ReviewFilter::Included),
        (true, ReviewFilter::Outside { included_only: false }),
    ] {
        let mut picker = Picker::new(importing);
        if filter != ReviewFilter::Skipped {
            picker.selection.set_scope(Choice::Check(true));
        }
        if matches!(filter, ReviewFilter::Outside { .. }) {
            picker.selection.query = "1999".to_owned();
            picker.selection.rebuild();
            picker.selection.review_outside();
        } else {
            picker.selection.set_review_filter(filter);
        }
        picker.focus(&checkbox("Series/0000/Episodio.mkv"));
        picker.keys(Key::Space);
        for _ in 0..5 {
            picker.keys(Key::PageDown);
        }
        picker.draw(Vec::from(modified_key(Key::Space, Modifiers::SHIFT)));
        let (Entry::File(pos), _) = picker.selection.visible[0] else { panic!("expected a file") };
        assert!(pos > 10);
        let label = checkbox(&picker.selection.files[pos].path);
        let top = |tree: &TreeUpdate| {
            let node = &tree.nodes.iter().find(|(id, _)| *id == tree.focus)
                .expect("the focused row must be rendered during the shortcut").1;
            assert_eq!(node.label(), Some(label.as_str()));
            node.bounds().unwrap().y0
        };
        let before = top(&picker.draw(vec![]));
        let undo = picker.draw(Vec::from(modified_key(Key::Z, Modifiers::COMMAND)));
        assert!((top(&undo) - before).abs() <= 1.);
        assert_eq!(picker.selection.visible[0].0, Entry::File(1));
        assert_eq!(picker.focused_label(), label);
        picker.keys(Key::ArrowUp);
        assert_eq!(picker.focused_label(), checkbox(&picker.selection.files[pos - 1].path));
        let redo = picker.draw(Vec::from(modified_key(Key::Y, Modifiers::COMMAND)));
        assert!((top(&redo) - before).abs() <= 1.);
        assert_eq!(picker.selection.visible[0].0, Entry::File(pos));
        picker.keys(Key::Space);
        assert_eq!(picker.selection.visible[0].0, Entry::File(pos + 1));
    }
}

#[test]
fn searching_and_paging_reveal_offscreen_checkboxes_without_editing_other_files() {
    for importing in [true, false] {
        let mut picker = Picker::new(importing);
        let search = tr("Buscar en los archivos");
        picker.focus(search);
        let mut events = vec![Event::Text("Episodio".into())];
        events.extend(keypress(Key::ArrowDown));
        picker.draw(events);
        assert_eq!(picker.focused_label(), checkbox("Series/0000/Episodio.mkv"));
        picker.keys(Key::PageDown);
        let next_page = picker.focused_label();
        assert_ne!(next_page, checkbox("Series/0000/Episodio.mkv"));
        assert_ne!(next_page, checkbox("Series/0001/Episodio.mkv"));
        picker.keys(Key::PageUp);
        assert_eq!(picker.focused_label(), checkbox("Series/0000/Episodio.mkv"));
        picker.keys(Key::End);
        assert_eq!(picker.focused_label(), checkbox("Series/1999/Episodio.mkv"));
        assert!(picker.selection.wanted.is_empty());
        picker.keys(Key::Space);
        assert_eq!(picker.selection.wanted, BTreeSet::from([1999 * 3 + 5]));
        picker.keys(Key::Home);
        assert_eq!(picker.focused_label(), checkbox("Series/0000/Episodio.mkv"));
        picker.keys(Key::Space);
        assert_eq!(picker.selection.wanted, BTreeSet::from([5, 1999 * 3 + 5]));
        picker.keys(Key::ArrowUp);
        assert_eq!(picker.focused_label(), search);
        assert_eq!(picker.selection.query, "Episodio");
    }
}

#[test]
fn tree_keys_expand_enter_return_and_collapse_the_same_folder() {
    let mut picker = Picker::new(false);
    picker.focus(&checkbox("Series"));
    for (key, destination) in [
        (Key::ArrowRight, "Series"), (Key::ArrowRight, "Series/0000"),
        (Key::ArrowRight, "Series/0000"), (Key::ArrowRight, "Series/0000/Episodio.mkv"),
        (Key::ArrowLeft, "Series/0000"), (Key::ArrowLeft, "Series/0000"),
        (Key::ArrowLeft, "Series"), (Key::ArrowLeft, "Series"),
    ] {
        picker.keys(key);
        assert_eq!(picker.focused_label(), checkbox(destination), "{key:?}");
    }
    assert!(picker.selection.expanded.is_empty() && picker.selection.wanted.is_empty());
}

#[test]
fn ime_candidates_and_an_empty_result_leave_focus_in_the_search_field() {
    let mut picker = Picker::new(true);
    let search = tr("Buscar en los archivos");
    picker.focus(search);
    picker.draw(vec![Event::Ime(ImeEvent::Enabled), Event::Ime(ImeEvent::Preedit("Series".into()))]);
    picker.keys(Key::ArrowDown);
    assert_eq!(picker.focused_label(), search);
    let mut commit = vec![Event::Ime(ImeEvent::Commit("zzz".into()))];
    commit.extend(keypress(Key::ArrowDown));
    picker.draw(commit);
    assert_eq!(picker.focused_label(), search);
    picker.keys(Key::ArrowDown);
    assert_eq!(picker.focused_label(), search);
    assert!(picker.selection.visible.is_empty() && picker.selection.wanted.is_empty());
}
