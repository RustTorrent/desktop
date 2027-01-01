use super::*;
use egui::accesskit::{ActionRequest, Node, NodeId, TreeUpdate};
use egui::{Event, Modifiers, PointerButton};

const TARGET: &str = "Temporada 2/Piloto.mkv";
const COMMAND: &str = "Añadir y reproducir este archivo";

fn picker() -> Selection {
    let files = [
        (37, TARGET, 200), (5, "Temporada 1/Piloto.mkv", 90),
        (81, "Tema.flac", 30), (11, "Notas.txt", 10), (17, "Vacío.mkv", 0),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes }).into();
    let mut picker = Selection::for_import(files, InitialContent::All);
    picker.set_priority(Entry::File(2), FilePriority::High);
    picker.set_review_filter(ReviewFilter::Included);
    picker.sort_by(Column::Size);
    picker
}

fn draw(ctx: &Context, picker: &mut Selection, events: Vec<Event>, can_play: bool) -> (TreeUpdate, Option<usize>) {
    draw_at(ctx, picker, events, can_play, vec2(640., 760.), true)
}

fn draw_at(ctx: &Context, picker: &mut Selection, events: Vec<Event>, can_play: bool, size: egui::Vec2, focused: bool) -> (TreeUpdate, Option<usize>) {
    let mut choice = None;
    let frame = ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
        events, focused, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            choice = picker.show_import_table(ui, false, size.y - 65., can_play).1;
        });
    });
    (frame.platform_output.accesskit_update.unwrap(), choice)
}

#[test]
fn the_menu_fits_at_the_right_edge_and_identifies_the_episode_parent() {
    let root = "Colección de grabaciones y actuaciones en vivo/documentos adicionales/edición restaurada";
    let path = |disc| format!("{root}/Disco {disc}/Episodio.avi");
    let files = (1..=24).map(|disc| PreviewFile {
        index: disc * 3 + 5, bytes: 100, path: path(disc),
    }).collect();
    let mut picker = Selection::for_import(files, InitialContent::All);
    picker.query = "disco 23".into();
    picker.rebuild();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let size = vec2(390., 440.);
    draw_at(&ctx, &mut picker, vec![], true, size, true);
    let (tree, _) = draw_at(&ctx, &mut picker, vec![], true, size, true);
    let name = tf("Seleccionar {0}", &[&path(23)]);
    let bounds = node(&tree, &name).1.bounds().unwrap();
    let pos = pos2(bounds.x1 as f32 - 5., (bounds.y0 + bounds.y1) as f32 / 2.);
    let click = |pressed| Event::PointerButton {
        pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE,
    };
    draw_at(&ctx, &mut picker, vec![Event::PointerMoved(pos), click(true)], true, size, true);
    draw_at(&ctx, &mut picker, vec![click(false)], true, size, true);
    draw_at(&ctx, &mut picker, vec![], true, size, true);
    let (opened, selected) = draw_at(&ctx, &mut picker, vec![], true, size, true);
    assert_eq!(selected, None);
    let (_, command) = node(&opened, tr(COMMAND));
    assert_eq!(command.description(), Some(path(23).as_str()));
    let popup = ctx.memory(|m| {
        let layer = m.areas().top_layer_id(egui::Order::Foreground).unwrap();
        m.area_rect(layer.id).unwrap()
    });
    assert!(Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(popup));
    let command = command.bounds().unwrap();
    let in_popup = |bounds: egui::accesskit::Rect| {
        bounds.x0 >= f64::from(popup.left()) && bounds.x1 <= f64::from(popup.right())
            && bounds.y0 >= f64::from(popup.top()) && bounds.y1 <= f64::from(popup.bottom())
    };
    assert!(in_popup(command));
    // egui exposes the painted text of a static label as its AccessKit value.
    let captions = opened.nodes.iter().filter_map(|(_, n)| {
        let bounds = n.bounds()?;
        (n.role() == egui::accesskit::Role::Label && in_popup(bounds) && bounds.y1 <= command.y0)
            .then_some((n.value()?, bounds))
    });
    let (_, folder) = captions.clone().find(|(s, _)| s.rsplit(['/', '\\']).next() == Some("Disco 23"))
        .expect("The distinguishing folder must be visible in the popup");
    let (_, file) = captions.into_iter().find(|(s, _)| *s == "Episodio.avi")
        .expect("The selected filename must be visible in the popup");
    assert!(folder.y1 <= file.y0 + 1.);
}

#[test]
fn a_delivered_menu_key_uses_the_checkbox_focused_by_accessibility_before_viewport_activation() {
    let mut picker = picker();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut render = |events| draw_at(&ctx, &mut picker, events, true, vec2(640., 760.), false);
    render(vec![]);
    let (tree, _) = render(vec![]);
    let row = node(&tree, &tf("Seleccionar {0}", &[&TARGET])).0;
    render(vec![request(row, Action::Focus)]);
    assert_eq!(render(vec![]).0.focus, row);
    assert!(!ctx.input(|input| input.focused));
    assert_eq!(render(key(Key::F10, Modifiers::SHIFT)).1, None);
    let (opened, _) = render(vec![]);
    let (id, command) = node(&opened, tr(COMMAND));
    assert_eq!(command.description(), Some(TARGET));
    assert_eq!(opened.focus, *id);
}

fn node<'a>(tree: &'a TreeUpdate, label: &str) -> &'a (NodeId, Node) {
    tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing {label}"))
}

fn request(row: NodeId, action: Action) -> Event {
    Event::AccessKitActionRequest(ActionRequest { target: row, action, data: None })
}

fn key(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key {
        key, modifiers, physical_key: Some(key), pressed, repeat: false,
    }).into()
}

#[test]
fn an_explicit_row_command_plays_the_exact_checked_file_once_without_changing_the_draft() {
    for source in ["keyboard", "accessibility", "pointer"] {
        let mut picker = picker();
        let before = (picker.wanted.clone(), picker.priorities.clone());
        let ctx = Context::default();
        ctx.enable_accesskit();
        draw(&ctx, &mut picker, vec![], true);
        let (tree, _) = draw(&ctx, &mut picker, vec![], true);
        let check = tf("Seleccionar {0}", &[&TARGET]);
        let (row_id, row) = node(&tree, &check);
        assert!(row.supports_action(Action::ShowContextMenu));
        let events = match source {
            "keyboard" => {
                draw(&ctx, &mut picker, vec![request(*row_id, Action::Focus)], true);
                key(Key::F10, Modifiers::SHIFT)
            }
            "accessibility" => vec![request(*row_id, Action::ShowContextMenu)],
            _ => {
                let rect = row.bounds().unwrap();
                let pos = pos2(rect.x0 as f32 + 50., (rect.y0 + rect.y1) as f32 / 2.);
                let click = |pressed| Event::PointerButton {
                    pos, pressed, button: PointerButton::Secondary, modifiers: Modifiers::NONE,
                };
                draw(&ctx, &mut picker, vec![Event::PointerMoved(pos), click(true)], true);
                vec![click(false)]
            }
        };
        assert_eq!(draw(&ctx, &mut picker, events, true).1, None);
        let (opened, _) = draw(&ctx, &mut picker, vec![], true);
        let (command_id, command) = node(&opened, tr(COMMAND));
        assert_eq!(command.description(), Some(TARGET));
        let activate = if source == "keyboard" {
            assert_eq!(opened.focus, *command_id);
            key(Key::Enter, Modifiers::NONE)
        } else {
            vec![request(*command_id, Action::Click)]
        };
        assert_eq!(draw(&ctx, &mut picker, activate, true).1, Some(37), "{source}");
        assert_eq!(draw(&ctx, &mut picker, vec![], true).1, None);
        assert_eq!((picker.wanted, picker.priorities), before);
    }
}

#[test]
fn the_select_menu_offers_a_single_movie_with_its_sidecar_before_import() {
    let mut picker = Selection::for_import([
        (15, "Piloto.mkv", 200), (39, "Piloto.es.srt", 10), (4, "Portal.url", 320),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes }).into(), InitialContent::All);
    let ctx = Context::default();
    ctx.enable_accesskit();
    draw(&ctx, &mut picker, vec![], true);
    let (tree, _) = draw(&ctx, &mut picker, vec![], true);
    let open = node(&tree, tr("Seleccionar")).0;
    draw(&ctx, &mut picker, vec![request(open, Action::Click)], true);
    let (menu, _) = draw(&ctx, &mut picker, vec![], true);
    let select = node(&menu, tr("Seleccionar solo este vídeo y 1 subtítulo")).0;
    let (_, play) = draw(&ctx, &mut picker, vec![request(select, Action::Click)], true);
    assert_eq!(play, None);
    assert_eq!(picker.wanted, [15, 39].into_iter().collect());
    assert_eq!(picker.selected_bytes(), 210);
    assert!(!egui::Popup::is_any_open(&ctx));
    picker.query = "Portal".into();
    picker.rebuild();
    assert!(picker.single_video_with_subtitles().is_none());
}

#[test]
fn choosing_one_episode_replaces_the_entire_draft_even_from_a_filtered_skipped_row() {
    let video = "Temporada 2/Piloto.mkv";
    for importing in [true, false] {
        let files = [
            (37, video, 200), (81, "Temporada 1/Piloto.mkv", 90),
            (12, "Temporada 2/Piloto.es.srt", 10), (5, "Temporada 2/Piloto.en.vtt", 20),
            (28, "Temporada 1/Piloto.es.srt", 10), (99, "Sitio.url", 10),
        ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes }).into();
        let mut picker = Selection::for_import(files, InitialContent::All);
        picker.importing = importing;
        picker.set_file(0, false);
        picker.set_file(2, false);
        picker.set_priority(Entry::File(5), FilePriority::High);
        picker.set_review_filter(ReviewFilter::Skipped);
        picker.query = "piloto.mkv".into();
        picker.rebuild();
        let ctx = Context::default();
        ctx.enable_accesskit();
        draw(&ctx, &mut picker, vec![], true);
        let (tree, _) = draw(&ctx, &mut picker, vec![], true);
        assert!(picker.video_subtitles.is_none());
        let row = node(&tree, &tf("Seleccionar {0}", &[&video])).0;
        draw(&ctx, &mut picker, vec![request(row, Action::ShowContextMenu)], true);
        let (menu, _) = draw(&ctx, &mut picker, vec![], true);
        let label = tf("Seleccionar solo este vídeo y {0} subtítulos", &[&2]);
        let (command, item) = node(&menu, &label);
        assert_eq!(item.description(), Some(video));
        assert_eq!(menu.focus, *command);
        assert!(!menu.nodes.iter().any(|(_, n)| n.label() == Some(tr(COMMAND))));
        let (_, play) = draw(&ctx, &mut picker, key(Key::Enter, Modifiers::NONE), true);
        assert_eq!(play, None);
        assert_eq!(picker.wanted, [5, 12, 37].into_iter().collect());
        assert_eq!(picker.selected_bytes(), 230);
        assert_eq!(picker.wanted_media().map(|f| f.index).collect::<Vec<_>>(), [37]);
        assert_eq!(picker.folders[0].checked, 3);
        assert_eq!(picker.folders[0].selected_bytes, 230);
        assert_eq!(picker.changed_files(), (vec![], vec![81, 28, 99]));
        assert_eq!(picker.priorities.get(&99), Some(&FilePriority::High));
        assert_eq!(picker.query, "piloto.mkv");
        assert_eq!(picker.visible, [(Entry::File(1), 0)]);
        draw(&ctx, &mut picker, vec![], true);
        assert!(!egui::Popup::is_any_open(&ctx));
    }
}

#[test]
fn escape_or_a_blocked_import_clears_the_menu_and_leaves_the_row_unchanged() {
    let mut picker = picker();
    let ctx = Context::default();
    ctx.enable_accesskit();
    draw(&ctx, &mut picker, vec![], true);
    let (tree, _) = draw(&ctx, &mut picker, vec![], true);
    let checkbox = |path: &str| tf("Seleccionar {0}", &[&path]);
    for path in ["Notas.txt", "Vacío.mkv"] {
        assert!(!node(&tree, &checkbox(path)).1.supports_action(Action::ShowContextMenu));
    }
    let (id, media) = node(&tree, &checkbox("Tema.flac"));
    assert!(media.supports_action(Action::ShowContextMenu));
    draw(&ctx, &mut picker, vec![request(*id, Action::ShowContextMenu)], true);
    draw(&ctx, &mut picker, vec![], true);
    assert_eq!(draw(&ctx, &mut picker, key(Key::Escape, Modifiers::NONE), true).1, None);
    let (closed, _) = draw(&ctx, &mut picker, vec![], true);
    assert_eq!(closed.focus, *id);
    assert!(!egui::Popup::is_any_open(&ctx));
    draw(&ctx, &mut picker, key(Key::F10, Modifiers::SHIFT), true);
    let (open, _) = draw(&ctx, &mut picker, vec![], true);
    let button_id = node(&open, tr(COMMAND)).0;
    let (_, choice) = draw(&ctx, &mut picker, vec![request(button_id, Action::Click)], false);
    assert_eq!(choice, None);
    assert!(!egui::Popup::is_any_open(&ctx));
    let (blocked, _) = draw(&ctx, &mut picker, vec![], false);
    assert!(!node(&blocked, &checkbox("Tema.flac")).1.supports_action(Action::ShowContextMenu));
    picker.set_file(2, false);
    picker.set_review_filter(ReviewFilter::Skipped);
    let (skipped, _) = draw(&ctx, &mut picker, vec![], true);
    assert!(!node(&skipped, &checkbox("Tema.flac")).1.supports_action(Action::ShowContextMenu));
    picker.set_file(2, true);
    picker.set_review_filter(ReviewFilter::Included);
    picker.importing = false;
    let (editor, _) = draw(&ctx, &mut picker, vec![], true);
    assert!(!node(&editor, &checkbox("Tema.flac")).1.supports_action(Action::ShowContextMenu));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_enter_adds_the_dialog_draft_without_toggling_the_focused_file_or_playing() -> anyhow::Result<()> {
    use crate::{engine::Engine, network_settings::NetworkSettings};
    let temp = tempfile::tempdir()?;
    let state = temp.path();
    let downloads = state.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), state.join("session"), false).await?,
        network: NetworkSettings::load(state)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: state.to_owned(),
        resources: state.to_owned(),
        downloads,
        restart: false.into(),
    });
    let raw = b"d4:infod5:filesld6:lengthi1e4:pathl5:a.avieed6:lengthi1e4:pathl5:b.avieed6:lengthi1e4:pathl5:c.txteee4:name4:Reel12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let mut import = Import::prepare(raw.to_vec(), vec![], Default::default(), state).map_err(anyhow::Error::msg)?;
    import.selection.set_file(2, false);
    import.selection.set_priority(Entry::File(1), FilePriority::High);
    let mut library = LibraryUi::new();
    library.dialog = Some(Dialog::Import(import));
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |app: &mut LibraryUi, events: Vec<Event>| {
        let modifiers = events.iter().find_map(|event| match event {
            Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        }).unwrap_or_default();
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(950., 680.))),
            events, modifiers, ..Default::default()
        }, |ctx| app.show_dialog(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let label = tf("Seleccionar {0}", &[&"b.avi"]);
    let row = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let tree = render(&mut library, vec![]);
            // Selecting a video is available while its destination is being checked.
            // Wait for the import to be ready before exercising its play command.
            let ready = tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Añadir")) && !n.is_disabled());
            if ready && let Some((id, _)) = tree.nodes.iter().find(|(_, node)|
                node.label() == Some(&label) && node.supports_action(Action::ShowContextMenu)) {
                break *id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await?;
    render(&mut library, vec![request(row, Action::Focus)]);
    render(&mut library, key(Key::F10, Modifiers::SHIFT));
    let open = render(&mut library, vec![]);
    assert_eq!(open.focus, node(&open, tr(COMMAND)).0);
    let command = Modifiers::COMMAND | Modifiers::CTRL;
    render(&mut library, key(Key::Enter, command));
    assert!(!library.busy && desktop.engine.list().is_empty());
    let open = render(&mut library, vec![]);
    assert_eq!(open.focus, node(&open, tr(COMMAND)).0);
    render(&mut library, key(Key::Escape, Modifiers::NONE));
    assert_eq!(render(&mut library, vec![]).focus, row);
    render(&mut library, key(Key::Enter, command));
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.dialog.is_some() {
            library.apply_events(&ctx, &desktop);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await?;
    assert!(library.play_after_selection.is_none());
    let transfers = desktop.engine.list();
    assert_eq!(transfers.len(), 1);
    let files = desktop.engine.files(transfers[0].id)?;
    assert_eq!(files.iter().map(|f| f.wanted).collect::<Vec<_>>(), [true, true, false]);
    assert_eq!(files[1].priority, FilePriority::High);
    desktop.engine.stop().await;
    Ok(())
}
