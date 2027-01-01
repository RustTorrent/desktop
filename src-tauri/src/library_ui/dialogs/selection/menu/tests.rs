use super::super::*;
use egui::accesskit::{Action, ActionRequest, HasPopup, Node, NodeId, TreeUpdate};
use egui::{Event, Modifiers};

const COMMANDS: [&str; 6] = [
    "Marcar todos", "Desmarcar todos", "Solo vídeos", "Solo audio",
    "Seleccionar solo este vídeo y 2 subtítulos", "Restaurar selección inicial",
];

struct Editor {
    ctx: Context,
    picker: Selection,
    size: egui::Vec2,
    time: f64,
    viewport_focused: bool,
}

impl Editor {
    fn new(size: egui::Vec2) -> Self {
        let files = [
            (37, "Faro.mkv"), (5, "Faro.es.srt"), (19, "Faro.en.vtt"),
            (27, "Banda.flac"), (81, "Notas.txt"),
        ].map(|(index, path)| PreviewFile { index, path: path.into(), bytes: 7 }).into();
        let ctx = Context::default();
        ctx.enable_accesskit();
        Self { ctx, size, time: 0., viewport_focused: true, picker: Selection::for_import(files, InitialContent::All) }
    }

    fn frame(&mut self, events: Vec<Event>) -> TreeUpdate {
        self.time += 1. / 60.;
        let area = Rect::from_min_size(egui::Pos2::ZERO, self.size);
        self.ctx.run(egui::RawInput {
            screen_rect: Some(area), events, focused: self.viewport_focused, time: Some(self.time), ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(44.); // Place the toolbar below the detached editor's title.
                self.picker.toolbar(ui);
            });
        }).platform_output.accesskit_update.unwrap()
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> TreeUpdate {
        self.frame([true, false].map(|pressed| Event::Key {
            key, physical_key: Some(key), modifiers, pressed, repeat: false,
        }).into());
        self.frame(vec![]);
        self.frame(vec![])
    }

    fn open(&mut self) -> TreeUpdate {
        self.frame(vec![]);
        let closed = self.frame(vec![]);
        let (id, anchor) = node(&closed, tr("Seleccionar"));
        assert_eq!(anchor.has_popup(), Some(HasPopup::Menu));
        near(anchor.bounds().unwrap().height(), f64::from(CONTROL_HEIGHT));
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: *id, action: Action::Focus, data: None,
        })]);
        self.frame(vec![]);
        let opened = self.key(Key::Enter, Modifiers::NONE);
        focused(&opened, tr(COMMANDS[0]));
        opened
    }

    fn go(&mut self, key: Key, label: &str) -> TreeUpdate {
        let tree = self.key(key, Modifiers::NONE);
        focused(&tree, label);
        tree
    }
}

fn node<'a>(tree: &'a TreeUpdate, label: &str) -> &'a (NodeId, Node) {
    tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing menu control: {label}"))
}

fn focused(tree: &TreeUpdate, label: &str) {
    let (id, _) = node(tree, label);
    let actual = tree.nodes.iter().find(|(n, _)| *n == tree.focus).and_then(|(_, n)| n.label());
    assert_eq!(tree.focus, *id, "Expected focus on {label}, found {actual:?}");
}

fn near(value: f64, expected: f64) {
    assert!((value - expected).abs() <= 1., "{value} should be within one pixel of {expected}");
}

fn command_label(pos: usize) -> String {
    if pos == 4 {
        tf("Seleccionar solo este vídeo y {0} subtítulos", &[&2])
    } else {
        tr(COMMANDS[pos]).to_owned()
    }
}

#[test]
fn every_command_and_priority_has_a_full_target_in_the_spacious_menu() {
    let mut editor = Editor::new(vec2(700., 520.));
    let tree = editor.open();
    let mut last_bottom = 0.;
    let mut first_edges = None;
    for pos in 0..COMMANDS.len() {
        let label = command_label(pos);
        let item = &node(&tree, &label).1;
        assert!(item.supports_action(Action::Click) && !item.is_disabled(), "{label}");
        let rect = item.bounds().unwrap();
        near(rect.height(), f64::from(CONTROL_HEIGHT));
        assert!(rect.y0 >= last_bottom && rect.y1 <= f64::from(editor.size.y), "{label}");
        let (left, right) = *first_edges.get_or_insert((rect.x0, rect.x1));
        near(rect.x0, left);
        near(rect.x1, right);
        last_bottom = rect.y1;
    }
    let lows = &node(&tree, tr("Baja")).1;
    let low = lows.bounds().unwrap();
    let mut prev = None;
    for level in ["Baja", "Normal", "Alta"] {
        let item = &node(&tree, tr(level)).1;
        let rect = item.bounds().unwrap();
        near(rect.height(), f64::from(CONTROL_HEIGHT));
        near(rect.width(), low.width());
        near(rect.y0, low.y0);
        assert!(rect.y0 >= last_bottom && rect.y1 <= f64::from(editor.size.y));
        if let Some(edge) = prev { assert!(rect.x0 > edge); }
        prev = Some(rect.x1);
        assert_eq!(item.description(), Some(tr("Prioridad de todos los archivos")));
    }
}

#[test]
fn the_last_command_scrolls_above_the_fixed_priorities_and_keyboard_focus_returns_to_select() {
    let mut editor = Editor::new(vec2(460., 240.));
    let opened = editor.open();
    let low = node(&opened, tr("Baja")).1.bounds().unwrap();
    let first_y = node(&opened, tr(COMMANDS[0])).1.bounds().unwrap().y0;
    let mut tree = opened;
    for pos in 1..COMMANDS.len() {
        tree = editor.go(Key::ArrowDown, &command_label(pos));
    }
    let restore = node(&tree, tr(COMMANDS[5])).1.bounds().unwrap();
    near(restore.height(), f64::from(CONTROL_HEIGHT));
    assert!(restore.y0 >= first_y - 1. && restore.y1 <= low.y0);
    near(node(&tree, tr("Baja")).1.bounds().unwrap().y0, low.y0);
    editor.go(Key::ArrowDown, tr("Baja"));
    editor.go(Key::ArrowRight, tr("Normal"));
    editor.go(Key::ArrowRight, tr("Alta"));
    editor.go(Key::Tab, tr(COMMANDS[0]));
    focused(&editor.key(Key::Tab, Modifiers::SHIFT), tr("Alta"));
    editor.go(Key::Home, tr(COMMANDS[0]));
    editor.go(Key::End, tr("Alta"));
    editor.go(Key::ArrowUp, tr(COMMANDS[5]));
    editor.go(Key::Escape, tr("Seleccionar"));
    assert!(!egui::Popup::is_any_open(&editor.ctx));
    assert_eq!(editor.picker.wanted.len(), 5);

    editor.go(Key::ArrowDown, tr(COMMANDS[0]));
    for pos in 1..=4 {
        editor.go(Key::ArrowDown, &command_label(pos));
    }
    editor.go(Key::Enter, tr("Seleccionar"));
    assert!(!egui::Popup::is_any_open(&editor.ctx));
    assert_eq!(editor.picker.wanted, [5, 19, 37].into_iter().collect());
}

#[test]
fn series_command_uses_preset_matches_only_in_the_unfiltered_tree() {
    let files: Vec<_> = [
        (37, "Faro.mkv"), (5, "Faro.es.srt"), (18, "Sur.mp4"),
        (21, "Sur.fr.srt"), (44, "Otro.srt"), (81, "Notas.txt"),
    ].map(|(index, path)| PreviewFile { index, path: path.into(), bytes: 7 }).into();
    let expected = Selection::for_import(files.clone(), InitialContent::VideoSubtitles);
    let mut editor = Editor::new(vec2(560., 400.));
    editor.picker = Selection::for_import(files, InitialContent::All);
    assert!(editor.picker.series_subtitles.is_none());
    editor.open();
    editor.go(Key::ArrowDown, tr("Desmarcar todos"));
    editor.go(Key::ArrowDown, tr("Solo vídeos"));
    editor.go(Key::ArrowDown, tr("Vídeos y subtítulos"));
    editor.go(Key::Enter, tr("Seleccionar"));
    assert_eq!(editor.picker.wanted, expected.wanted);
    assert_eq!(editor.picker.selected_bytes(), 28);
    editor.picker.set_scope(Choice::Initial);
    assert_eq!(editor.picker.wanted.len(), 6);
    editor.picker.query = "Faro".into();
    editor.picker.rebuild();
    assert!(!editor.picker.menu_rows().iter().any(|r| matches!(r.command, super::Command::VideoSubtitles)));
}

#[test]
fn empty_media_never_enables_a_bulk_action_but_stays_selectable_by_hand() {
    let mut editor = Editor::new(vec2(640., 440.));
    let files = [
        (5, "Extras/Clip.mkv", 0), (12, "Extras/Track.flac", 0), (8, "Extras/Notes.txt", 19),
        (93, "Season/Clip.mkv", 1_000), (11, "Season/Track.flac", 250),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes });
    let mut picker = Selection::for_import(files[..3].to_vec(), InitialContent::Video);
    assert_eq!(picker.wanted.len(), 3);
    assert_eq!(picker.wanted_media().count(), 0);
    assert!(!picker.menu_rows().iter().any(|row| matches!(row.command, super::Command::Scope(Choice::Only(_)))));

    for (kind, preset, index) in [
        (MediaKind::Video, InitialContent::Video, 93),
        (MediaKind::Audio, InitialContent::Audio, 11),
    ] {
        let expected = Selection::for_import(files.to_vec(), preset);
        picker = Selection::for_import(files.to_vec(), InitialContent::All);
        picker.set_scope(Choice::Only(kind));
        assert_eq!(picker.wanted, BTreeSet::from([index]));
        assert_eq!(picker.wanted, expected.wanted);
        assert_eq!(picker.wanted_media().count(), 1);
        assert_eq!(picker.selected_bytes(), expected.selected_bytes());
    }
    picker.query = "extras".into();
    picker.rebuild();
    picker.set_scope(Choice::Check(true));
    assert_eq!(picker.wanted, BTreeSet::from([5, 8, 11, 12]));
    assert_eq!((picker.matched_checked, picker.matched_bytes), (3, 19));
    editor.picker = picker;
    let tree = editor.open();
    for label in ["Solo vídeos", "Solo audio"] {
        assert!(node(&tree, tr(label)).1.is_disabled());
    }
    assert_eq!(editor.picker.selected_bytes(), 269);
}

#[test]
fn keyboard_navigation_skips_media_kinds_outside_the_search() {
    let mut editor = Editor::new(vec2(700., 520.));
    editor.picker.query = "Banda".into();
    editor.picker.rebuild();
    let tree = editor.open();
    assert!(node(&tree, tr("Solo vídeos")).1.is_disabled());
    editor.go(Key::ArrowDown, tr("Desmarcar todos"));
    editor.go(Key::ArrowDown, tr("Solo audio"));
    editor.go(Key::ArrowUp, tr("Desmarcar todos"));
}

#[test]
fn accessibility_focus_reveals_an_offscreen_command_above_the_fixed_priority_controls() {
    let mut editor = Editor::new(vec2(460., 240.));
    let opened = editor.open();
    let start = node(&opened, tr("Marcar todos")).1.bounds().unwrap().y0;
    let footer = node(&opened, tr("Baja")).1.bounds().unwrap().y0;
    let (id, item) = node(&opened, tr("Solo audio"));
    assert!(item.bounds().unwrap().y0 >= footer, "The requested row must begin outside the list");

    editor.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *id, action: Action::Focus, data: None,
    })]);
    editor.frame(vec![]);
    let visible = editor.frame(vec![]);
    focused(&visible, tr("Solo audio"));
    let rect = node(&visible, tr("Solo audio")).1.bounds().unwrap();
    assert!(rect.y0 >= start - 1. && rect.y1 <= footer, "{rect:?} outside {start}..{footer}");
    near(rect.height(), f64::from(CONTROL_HEIGHT));
    near(node(&visible, tr("Baja")).1.bounds().unwrap().y0, footer);
    editor.go(Key::Escape, tr("Seleccionar"));
    assert_eq!(editor.picker.wanted.len(), 5);
}

#[test]
fn a_down_key_delivered_to_the_focused_anchor_opens_its_menu_before_viewport_activation() {
    let mut editor = Editor::new(vec2(460., 240.));
    editor.viewport_focused = false;
    editor.frame(vec![]);
    let closed = editor.frame(vec![]);
    let anchor = node(&closed, tr("Seleccionar")).0;
    editor.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: anchor, action: Action::Focus, data: None,
    })]);
    focused(&editor.frame(vec![]), tr("Seleccionar"));
    assert!(!editor.ctx.input(|i| i.focused));
    assert!(!egui::Popup::is_any_open(&editor.ctx));
    let opened = editor.key(Key::ArrowDown, Modifiers::NONE);
    focused(&opened, tr("Marcar todos"));
    assert!(egui::Popup::is_any_open(&editor.ctx));
    assert_eq!(editor.picker.wanted.len(), 5);
}
