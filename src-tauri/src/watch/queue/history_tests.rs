use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId, TreeUpdate};
use egui::{Event, Key, Modifiers, Rect, pos2, vec2};

struct Playlist {
    ctx: egui::Context,
    queue: Queue,
    search: Search,
    history: HashMap<usize, FileProgress>,
    width: f32,
}

const TITLE: &str = "An unusually long episode title.avi";
const FOLDER_A: &str = "Season A/Documentary archive";
const FOLDER_B: &str = "Season B/Restored documentary archive";

impl Playlist {
    fn new() -> Self {
        Self::with_paths(172., [
            format!("{FOLDER_A}/{TITLE}"),
            format!("{FOLDER_B}/{TITLE}"),
            format!("Other/{TITLE}"),
        ])
    }

    fn with_paths(width: f32, paths: [String; 3]) -> Self {
        let files = [64, 12, 4].into_iter().zip(paths).map(|(index, path)| FileRow {
            index,
            path,
            bytes: 1024,
            mime: "video/avi".into(),
            playable: true,
            wanted: true,
            progress_bytes: Some(1024),
            priority: Default::default(),
        }).collect::<Vec<_>>();
        let queue = Queue::from_files(42, "season", &files, &[1, 0, 2], Some(64)).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        Self {
            ctx,
            queue,
            search: Search::default(),
            width,
            history: HashMap::from([
                (64, FileProgress::Finished),
                (12, FileProgress::Resume(3_723_000)),
            ]),
        }
    }

    fn draw(
        &mut self,
        events: Vec<Event>,
    ) -> (
        Option<QueueAction>,
        TreeUpdate,
        Vec<egui::epaint::ClippedShape>,
    ) {
        let mut action = None;
        let frame = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(self.width, 183.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = self.queue.show(ui, &mut self.search, false, &self.history);
                });
            },
        );
        (
            action,
            frame.platform_output.accesskit_update.unwrap(),
            frame.shapes,
        )
    }
}

fn node<'a>(tree: &'a TreeUpdate, name: &str) -> &'a (NodeId, Node) {
    tree.nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name))
        .unwrap_or_else(|| panic!("Missing {name}"))
}

fn request(tree: &TreeUpdate, name: &str, action: Action) -> Event {
    let (id, n) = node(tree, name);
    assert!(n.supports_action(action));
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target: *id,
        data: None,
    })
}

fn tap(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        })
        .into()
}

#[test]
fn short_next_marker_and_folder_align_below_their_titles_in_the_player_sidebar() {
    let mut list = Playlist::with_paths(308., [
        "01 - Norte.avi".into(),
        "Costa/02 - Sur.avi".into(),
        "03 - Bruma.avi".into(),
    ]);
    assert!(list.queue.set_next_file(4));
    list.draw(vec![]);
    let (_, _, shapes) = list.draw(vec![]);
    let painted = |label: &str| {
        shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => Some(text),
            _ => None,
        }).unwrap_or_else(|| panic!("Missing painted {label}"))
    };
    for (title, subtitle) in [
        ("03 - Bruma.avi", tr("A continuación")),
        ("02 - Sur.avi", "Costa"),
    ] {
        let title = painted(title);
        let subtitle = painted(subtitle);
        assert!(!subtitle.galley.elided);
        assert!(subtitle.pos.y > title.pos.y);
        assert!(
            (subtitle.pos.x - title.pos.x).abs() <= 1.,
            "Subtitle starts at {}, title starts at {}", subtitle.pos.x, title.pos.x,
        );
    }
    assert!(painted("Costa").visual_bounding_rect().right() < painted("1:02:03").visual_bounding_rect().left());
}

#[test]
fn compact_playlist_shows_the_correct_history_for_same_named_episodes_after_filtering() {
    let mut list = Playlist::new();
    list.draw(vec![]);
    let (_, tree, shapes) = list.draw(vec![]);
    let resume = tf("Continuar desde {0}", &[&"1:02:03"]);
    let playing = format!(
        "{FOLDER_A}/{TITLE} · {} · {}",
        tr("Archivo actual"),
        tr("Reproducción finalizada")
    );
    let marked = format!("{FOLDER_B}/{TITLE} · {resume}");
    let fresh = format!("Other/{TITLE}");
    let (_, finished) = node(&tree, &playing);
    assert_eq!(finished.toggled(), Some(egui::accesskit::Toggled::True));
    assert!(finished.supports_action(Action::ShowContextMenu));
    assert!(
        node(&tree, &marked)
            .1
            .supports_action(Action::ShowContextMenu)
    );
    assert!(
        node(&tree, &fresh)
            .1
            .supports_action(Action::ShowContextMenu)
    );

    let painted = |label: &str| {
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some((text.visual_bounding_rect(), text.galley.elided))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing painted {label}"))
    };
    let (stamp, _) = painted("1:02:03");
    let (folder, shortened) = painted(FOLDER_B);
    let more = tf("Opciones de {0}", &[&format!("{FOLDER_B}/{TITLE}")]);
    let button = node(&tree, &more).1.bounds().unwrap();
    let row = node(&tree, &marked).1.bounds().unwrap();
    assert!(row.x1 < button.x0 && button.x1 <= 172. && button.y0 >= row.y0 && button.y1 <= row.y1);
    assert_eq!(button.x1 - button.x0, f64::from(crate::CONTROL_HEIGHT));
    assert_eq!(button.y1 - button.y0, f64::from(crate::CONTROL_HEIGHT));
    assert_eq!(
        shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Circle(dot)
        if dot.radius == 1.5 && dot.center.x > button.x0 as f32 && dot.center.x < button.x1 as f32
            && dot.center.y > button.y0 as f32 && dot.center.y < button.y1 as f32))
            .count(),
        3
    );
    let untouched = tf("Opciones de {0}", &[&fresh]);
    let fresh_button = node(&tree, &untouched).1.bounds().unwrap();
    assert_eq!((fresh_button.x0, fresh_button.x1), (button.x0, button.x1));
    assert_eq!(fresh_button.y1 - fresh_button.y0, button.y1 - button.y0);
    assert!(
        shortened && folder.right() < stamp.left() && stamp.right() <= button.x0 as f32,
        "{folder:?} {stamp:?}"
    );
    let (title, shortened) = painted(TITLE);
    assert!(shortened && title.right() <= button.x0 as f32 && title.bottom() <= stamp.top());
    let finished_rect = finished.bounds().unwrap();
    assert!(shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Path(path)
        if path.points.len() == 3 && path.points.iter().all(|point| point.x > finished_rect.x1 as f32 - 30.
            && point.y > finished_rect.y0 as f32 && point.y < finished_rect.y1 as f32))));
    list.search.text = "season b".into();
    list.search.dirty = true;
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(list.search.matches, [0]);
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(playing.as_str()))
    );
    assert_eq!(
        list.draw(vec![request(&tree, &marked, Action::Click)]).0,
        Some(QueueAction::Play(0))
    );
    list.history.insert(12, FileProgress::Resume(i64::MAX));
    let (_, tree, shapes) = list.draw(vec![]);
    let stamp = controls::time(i64::MAX);
    let current = node(
        &tree,
        &format!(
            "{FOLDER_B}/{TITLE} · {}",
            tf("Continuar desde {0}", &[&stamp])
        ),
    );
    let bounds = current.1.bounds().unwrap();
    assert!(
        shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
        if text.galley.job.text == stamp && shape.clip_rect.left() >= bounds.x0 as f32 + 34.
            && shape.clip_rect.right() <= bounds.x1 as f32))
    );
}

#[test]
fn visible_options_open_the_history_menu_by_tab_invoke_and_pointer_without_playing_the_row() {
    let mut list = Playlist::new();
    list.draw(vec![]);
    let (_, tree, _) = list.draw(vec![]);
    let resume = tf("Continuar desde {0}", &[&"1:02:03"]);
    let path = format!("{FOLDER_B}/{TITLE}");
    let marked = format!("{path} · {resume}");
    let more = tf("Opciones de {0}", &[&path]);
    assert_eq!(node(&tree, &more).1.role(), egui::accesskit::Role::Button);
    list.draw(vec![request(&tree, &marked, Action::Focus)]);
    list.draw(tap(Key::Tab, Modifiers::NONE));
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &more).0);
    assert_eq!(list.draw(tap(Key::Enter, Modifiers::NONE)).0, None);
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(menu.focus, node(&menu, &resume).0);
    assert_eq!(list.draw(tap(Key::Escape, Modifiers::NONE)).0, None);
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &more).0);

    assert_eq!(
        list.draw(vec![request(&tree, &more, Action::Click)]).0,
        None
    );
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(
        list.draw(vec![request(&menu, &resume, Action::Click)]).0,
        Some(QueueAction::PlayFrom(0, StartingPoint::Saved))
    );
    let (_, tree, _) = list.draw(vec![]);
    let bounds = node(&tree, &more).1.bounds().unwrap();
    let point = pos2(
        (bounds.x0 + bounds.x1) as f32 * 0.5,
        (bounds.y0 + bounds.y1) as f32 * 0.5,
    );
    for pressed in [true, false] {
        assert_eq!(
            list.draw(vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }
            ])
            .0,
            None
        );
    }
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(
        list.draw(vec![request(
            &menu,
            tr("Olvidar el progreso"),
            Action::Click
        )])
        .0,
        Some(QueueAction::Forget(0))
    );
    list.history.remove(&12);
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &path).0);
    assert_eq!(list.queue.current, 1);
}

#[test]
fn context_actions_target_the_focused_episode_without_playing_on_open() {
    let mut list = Playlist::new();
    list.draw(vec![]);
    let (_, tree, _) = list.draw(vec![]);
    let resume = tf("Continuar desde {0}", &[&"1:02:03"]);
    let marked = format!("{FOLDER_B}/{TITLE} · {resume}");
    assert_eq!(
        list.draw(vec![request(&tree, &marked, Action::Focus)]).0,
        None
    );
    assert_eq!(list.draw(tap(Key::F10, Modifiers::SHIFT)).0, None);
    let (act, menu, _) = list.draw(vec![]);
    assert_eq!(act, None);
    assert_eq!(menu.focus, node(&menu, &resume).0);
    assert_eq!(list.draw(tap(Key::Escape, Modifiers::NONE)).0, None);
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &marked).0);
    assert!(!egui::Popup::is_any_open(&list.ctx));
    assert_eq!(list.draw(tap(Key::F10, Modifiers::SHIFT)).0, None);
    let (_, menu, _) = list.draw(vec![]);
    let beginning = tr("Desde el principio");
    list.draw(vec![request(&menu, beginning, Action::Focus)]);
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(menu.focus, node(&menu, beginning).0);
    assert_eq!(
        list.draw(tap(Key::Enter, Modifiers::NONE)).0,
        Some(QueueAction::PlayFrom(0, StartingPoint::Beginning))
    );
    let (_, tree, _) = list.draw(vec![]);
    list.draw(vec![request(&tree, &marked, Action::Focus)]);
    list.draw(tap(Key::F10, Modifiers::SHIFT));
    list.draw(vec![]);
    assert_eq!(
        list.draw(tap(Key::Enter, Modifiers::NONE)).0,
        Some(QueueAction::PlayFrom(0, StartingPoint::Saved))
    );
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(
        list.draw(vec![request(&tree, &marked, Action::ShowContextMenu)])
            .0,
        None
    );
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(
        list.draw(vec![request(
            &menu,
            tr("Olvidar el progreso"),
            Action::Click
        )])
        .0,
        Some(QueueAction::Forget(0))
    );
    let (_, tree, _) = list.draw(vec![]);
    let playing = format!(
        "{FOLDER_A}/{TITLE} · {} · {}",
        tr("Archivo actual"),
        tr("Reproducción finalizada")
    );
    let bounds = node(&tree, &playing).1.bounds().unwrap();
    let point = pos2(bounds.x0 as f32 + 10., bounds.y0 as f32 + 14.);
    for pressed in [true, false] {
        assert_eq!(
            list.draw(vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }
            ])
            .0,
            None
        );
    }
    let (_, menu, _) = list.draw(vec![]);
    assert!(
        !menu
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(resume.as_str()))
    );
    assert!(!menu.nodes.iter().any(|(_, n)| n.label() == Some(tr("Reproducir a continuación"))));
    assert_eq!(
        list.draw(vec![request(
            &menu,
            tr("Olvidar el progreso"),
            Action::Click
        )])
        .0,
        Some(QueueAction::Forget(1))
    );
    assert_eq!(list.queue.current, 1);
}

#[test]
fn choosing_an_unstarted_episode_then_replacing_it_from_a_filtered_menu_keeps_the_current_file() {
    let mut list = Playlist::new();
    list.draw(vec![]);
    let (_, tree, _) = list.draw(vec![]);
    let fresh = format!("Other/{TITLE}");
    let fresh_options = tf("Opciones de {0}", &[&fresh]);
    let next = tr("Reproducir a continuación");
    let clear = tr("Restablecer el orden de la lista");
    let marker = tr("A continuación");
    assert_eq!(list.draw(vec![request(&tree, &fresh_options, Action::Click)]).0, None);
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(menu.focus, node(&menu, next).0);
    for unavailable in [tr("Desde el principio"), tr("Olvidar el progreso"), clear] {
        assert!(!menu.nodes.iter().any(|(_, n)| n.label() == Some(unavailable)));
    }
    assert_eq!(list.draw(tap(Key::Enter, Modifiers::NONE)).0, Some(QueueAction::ChooseNext(4)));
    assert!(list.queue.set_next_file(4));
    let (_, tree, shapes) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &fresh_options).0);
    let (_, chosen) = node(&tree, &format!("{fresh} · {marker}"));
    assert_eq!(chosen.toggled(), Some(egui::accesskit::Toggled::False));
    let subtitle = format!("Other · {marker}");
    let bounds = chosen.bounds().unwrap();
    assert!(shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.job.text == subtitle && t.visual_bounding_rect().right() <= bounds.x1 as f32)));

    let other = format!("{FOLDER_B}/{TITLE} · {}", tf("Continuar desde {0}", &[&"1:02:03"]));
    list.search.text = "season b".into();
    list.search.dirty = true;
    let (_, tree, _) = list.draw(vec![]);
    list.draw(vec![request(&tree, &other, Action::Focus)]);
    assert_eq!(list.draw(tap(Key::F10, Modifiers::SHIFT)).0, None);
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(list.draw(vec![request(&menu, next, Action::Click)]).0, Some(QueueAction::ChooseNext(12)));
    assert!(list.queue.set_next_file(12));
    let (_, tree, _) = list.draw(vec![]);
    let marked = format!("{other} · {marker}");
    assert_eq!(tree.focus, node(&tree, &marked).0);
    assert_eq!(list.queue.items[list.queue.current].index, 64);
    list.search.clear();
    let (_, tree, _) = list.draw(vec![]);
    let _ = node(&tree, &fresh);
    let (_, marked_row) = node(&tree, &marked);
    let bounds = marked_row.bounds().unwrap();
    let point = pos2(bounds.x0 as f32 + 10., bounds.y0 as f32 + 14.);
    for pressed in [true, false] {
        assert_eq!(list.draw(vec![
            Event::PointerMoved(point),
            Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE },
        ]).0, None);
    }
    let (_, menu, _) = list.draw(vec![]);
    assert!(!menu.nodes.iter().any(|(_, n)| n.label() == Some(next)));
    assert_eq!(list.draw(vec![request(&menu, clear, Action::Click)]).0, Some(QueueAction::ClearNext(12)));
    assert!(list.queue.clear_next_file());
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &other).0);
    assert_eq!(list.queue.items[list.queue.next().unwrap()].index, 4);
}

#[test]
fn open_options_follow_the_torrent_file_when_an_earlier_row_is_removed() {
    let mut list = Playlist::new();
    list.draw(vec![]);
    let (_, tree, _) = list.draw(vec![]);
    let fresh = format!("Other/{TITLE}");
    list.draw(vec![request(&tree, &fresh, Action::ShowContextMenu)]);
    let (_, menu, _) = list.draw(vec![]);
    let next = tr("Reproducir a continuación");
    let target = node(&menu, next).0;
    assert!(list.queue.apply_selection(Some(&HashSet::from([64, 4]))));
    list.search.invalidate();
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(node(&menu, next).0, target);
    assert_eq!(list.draw(tap(Key::Enter, Modifiers::NONE)).0, Some(QueueAction::ChooseNext(4)));
    let (_, tree, _) = list.draw(vec![]);
    assert_eq!(tree.focus, node(&tree, &fresh).0);
}

#[test]
fn removing_a_bookmark_while_its_menu_is_open_keeps_the_focused_next_action() {
    let mut list = Playlist::new();
    list.draw(vec![]);
    let (_, tree, _) = list.draw(vec![]);
    let path = format!("{FOLDER_B}/{TITLE}");
    let more = tf("Opciones de {0}", &[&path]);
    let next = tr("Reproducir a continuación");
    list.draw(vec![request(&tree, &more, Action::Click)]);
    let (_, menu, _) = list.draw(vec![]);
    list.draw(vec![request(&menu, next, Action::Focus)]);
    let (_, menu, _) = list.draw(vec![]);
    let target = node(&menu, next).0;
    assert_eq!(menu.focus, target);
    list.history.remove(&12);
    let (_, menu, _) = list.draw(vec![]);
    assert_eq!(node(&menu, next).0, target);
    assert_eq!(menu.focus, target);
    assert_eq!(list.draw(tap(Key::Enter, Modifiers::NONE)).0, Some(QueueAction::ChooseNext(12)));
}
