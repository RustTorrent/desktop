use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId, TreeUpdate};

fn control<'a>(tree: &'a TreeUpdate, label: &str) -> &'a (NodeId, Node) {
    tree.nodes.iter().find(|(_, node)| node.label().or_else(|| node.value()) == Some(label))
        .unwrap_or_else(|| panic!("Missing {label}"))
}

fn activate(tree: &TreeUpdate, label: &str, action: Action) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest { target: control(tree, label).0, action, data: None })
}

#[test]
fn folder_controls_report_live_selection_counts_and_bytes_even_in_a_narrow_picker() {
    for (importing, width) in [(true, 460.), (false, 760.)] {
        let files = [
            (4, "Season/Extras/Notes.txt", 10), (8, "Season/Extras/Audio.flac", 30),
            (11, "Season/Episode.mkv", 400), (18, "Other.mkv", 500),
        ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes }).to_vec();
        let mut picker = Selection::build(files, importing, BTreeMap::new(), |_, _| {
            BTreeSet::from([4, 11, 18])
        });
        let ctx = Context::default();
        ctx.enable_accesskit();
        let draw = |picker: &mut Selection| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 530.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| picker.show(ui, false));
        }).platform_output.accesskit_update.unwrap();
        let season = picker.tree.parent(Entry::File(2));
        picker.toggle_folder(season);
        draw(&mut picker);
        for (change, included, selected_size) in [(None, 2, 410), (Some(false), 1, 10), (Some(true), 2, 410)] {
            if let Some(check) = change {
                picker.set_file(2, check);
            }
            let tree = draw(&mut picker);
            for (path, verb, count, total, size, full) in [
                ("Season", tr("Contraer"), included, 3, selected_size, 440),
                ("Season/Extras", tr("Expandir"), 1, 2, 10, 40),
            ] {
                let expected = tf("{0} de {1} archivos seleccionados · {2} de {3}",
                    &[&count, &total, &bytes(size), &bytes(full)]);
                let check = tf("Seleccionar {0}", &[&path]);
                let (id, node) = control(&tree, &check);
                assert_eq!(node.description(), Some(expected.as_str()));
                assert_eq!(node.toggled(), Some(egui::accesskit::Toggled::Mixed));
                let (expand_id, expand) = control(&tree, &format!("{verb} {path}"));
                assert_ne!(id, expand_id);
                assert_eq!(expand.description(), Some(expected.as_str()));
            }
        }
    }
}

#[test]
fn revealing_a_bookmark_scrolls_to_its_exact_checkbox_and_keeps_the_editors_draft() {
    let mut files: Vec<_> = (0..80).map(|i| PreviewFile {
        index: i + 100, path: format!("Series/Invierno/Episodio {i}.mkv"), bytes: 100,
    }).collect();
    for (index, path) in [(8, "Series/Verano/Piloto.mkv"), (5, "Series/Invierno/Piloto.mkv")] {
        files.push(PreviewFile { index, path: path.into(), bytes: 100 });
    }
    let make_picker = || Selection::new(files.clone(), BTreeSet::from([8]));
    let mut incoming = make_picker();
    assert!(!incoming.reveal_file(80)); // A row position is not a metainfo index.
    assert!(incoming.reveal_file(5));
    let mut picker = make_picker();
    picker.set_file(0, true);
    picker.set_priority(Entry::File(80), FilePriority::Low);
    picker.query = "Verano".into();
    picker.set_review_filter(ReviewFilter::Included);
    picker.reveal_from(&incoming);
    assert_eq!(picker.changed_files(), (vec![100], vec![]));
    assert_eq!(picker.changed_priorities(), BTreeMap::from([(8, FilePriority::Low)]));

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut draw = |events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(480., 530.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| picker.show(ui, false));
        }).platform_output.accesskit_update.unwrap()
    };
    draw(vec![]);
    let tree = draw(vec![]);
    let target = tf("Seleccionar {0}", &[&"Series/Invierno/Piloto.mkv"]);
    assert_eq!(tree.focus, control(&tree, &target).0);
    let space = [true, false].map(|pressed| egui::Event::Key {
        key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
    });
    draw(Vec::from(space));
    assert_eq!(picker.changed_files(), (vec![100, 5], vec![]));
    assert_eq!(picker.changed_priorities(), BTreeMap::from([(8, FilePriority::Low)]));
}

#[test]
fn file_review_fits_a_narrow_picker_and_follows_the_next_visible_checkbox() {
    for importing in [true, false] {
        let files = ["Folder/A.txt", "Folder/B.txt", "Folder/C.txt"]
            .into_iter().enumerate()
            .map(|(index, path)| PreviewFile { index, path: path.to_owned(), bytes: 16 })
            .collect();
        let mut picker = Selection::build(files, importing, BTreeMap::new(), |files, _| {
            files.iter().map(|file| file.index).collect()
        });
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut draw = |events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(460., 510.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| picker.show(ui, false));
            }).platform_output.accesskit_update.unwrap()
        };
        draw(vec![]);
        let initial = draw(vec![]);
        let summary = tf("{0} de {1} archivos seleccionados", &[&3, &3]);
        let all = tr("Todos los archivos");
        let count_bounds = control(&initial, &summary).1.bounds().unwrap();
        let filter_bounds = control(&initial, all).1.bounds().unwrap();
        let select_bounds = control(&initial, tr("Seleccionar")).1.bounds().unwrap();
        let filter_height = filter_bounds.y1 - filter_bounds.y0;
        assert!(filter_height >= f64::from(CONTROL_HEIGHT));
        assert_eq!(filter_height, select_bounds.y1 - select_bounds.y0);
        assert!(count_bounds.x1 < filter_bounds.x0 && filter_bounds.x1 <= 460.);
        assert!(count_bounds.y0 < filter_bounds.y1 && filter_bounds.y0 < count_bounds.y1);
        let search = control(&initial, tr("Buscar en los archivos")).1.bounds().unwrap();
        assert!(search.x1 - search.x0 > 200.);

        draw(vec![activate(&initial, all, Action::Click)]);
        let menu = draw(vec![]);
        draw(vec![activate(&menu, tr("Incluidos"), Action::Click)]);
        let tree = draw(vec![]);
        let row = |path: &str| tf("Seleccionar {0}", &[&path]);
        draw(vec![activate(&tree, &row("Folder/B.txt"), Action::Focus)]);
        for next in [row("Folder/C.txt"), row("Folder/A.txt"), tr("Archivos incluidos").to_owned()] {
            let enter = [true, false].map(|pressed| egui::Event::Key {
                key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
            });
            draw(Vec::from(enter));
            let tree = draw(vec![]);
            assert_eq!(tree.focus, control(&tree, &next).0, "{next}");
        }
        let empty = draw(vec![]);
        draw(vec![activate(&empty, tr("Ver todos los archivos"), Action::Click)]);
        let restored = draw(vec![]);
        assert_eq!(restored.focus, control(&restored, all).0);
    }
}
