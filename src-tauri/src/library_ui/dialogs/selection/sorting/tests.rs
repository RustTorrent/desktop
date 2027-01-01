use super::*;
use egui::accesskit::{Action, ActionRequest, SortDirection, TreeUpdate};

fn sample(importing: bool) -> Selection {
    let files = [
        (29, "B/Episodio 12.mkv", 20),
        (3, "A/Episodio 10.mkv", 30),
        (19, "B/Episodio 2.mkv", 30),
        (7, "Corto.mkv", 40),
        (47, "A/Episodio 1.mkv", 10),
    ].map(|(index, path, bytes)| PreviewFile { index, path: path.into(), bytes }).to_vec();
    Selection::build(files, importing, BTreeMap::new(), |files, _| {
        files.iter().map(|file| file.index).collect()
    })
}

fn paths(selection: &Selection) -> Vec<(&str, usize)> {
    selection.visible.iter().map(|&(entry, depth)| (selection.tree.path(entry), depth)).collect()
}

#[test]
fn size_orders_siblings_and_search_results_without_changing_playback_or_selection() {
    let mut picker = sample(true);
    let a = picker.tree.parent(Entry::File(1));
    picker.toggle_folder(a);
    picker.set_priority(Entry::File(1), FilePriority::High);
    let playlist: Vec<_> = picker.wanted_media().map(|f| f.index).collect();
    picker.sort_by(Column::Size);
    assert_eq!(paths(&picker), [("B",0), ("A",0), ("A/Episodio 10.mkv",1), ("A/Episodio 1.mkv",1), ("Corto.mkv",0)]);
    assert_eq!(picker.selected_bytes(), 130);
    picker.query = ".mkv".into();
    picker.rebuild();
    assert_eq!(paths(&picker), [("Corto.mkv",0), ("A/Episodio 10.mkv",0), ("B/Episodio 2.mkv",0), ("B/Episodio 12.mkv",0), ("A/Episodio 1.mkv",0)]);
    picker.sort_by(Column::Size);
    assert_eq!(paths(&picker), [("A/Episodio 1.mkv",0), ("B/Episodio 12.mkv",0), ("A/Episodio 10.mkv",0), ("B/Episodio 2.mkv",0), ("Corto.mkv",0)]);
    picker.sort_by(Column::Name);
    assert_eq!(paths(&picker), [("Corto.mkv",0), ("A/Episodio 1.mkv",0), ("B/Episodio 2.mkv",0), ("A/Episodio 10.mkv",0), ("B/Episodio 12.mkv",0)]);
    picker.query.clear();
    picker.rebuild();
    assert_eq!(paths(&picker), [("A",0), ("A/Episodio 1.mkv",1), ("A/Episodio 10.mkv",1), ("B",0), ("Corto.mkv",0)]);
    assert_eq!(picker.wanted_revision(), 0);
    assert_eq!(picker.wanted_media().map(|f| f.index).collect::<Vec<_>>(), playlist);
    assert_eq!(picker.priorities, BTreeMap::from([(3, FilePriority::High)]));
}

#[test]
fn checking_one_of_many_matches_updates_bytes_revision_and_search_scope() {
    let files = (0..20_000).map(|i| PreviewFile {
        index: 2*i + 1, path: format!("Parte {i}.mkv"), bytes: (i+1) as u64,
    }).chain([PreviewFile { index: 0, path: "Notas.txt".into(), bytes: 17 }]).collect();
    let mut picker = Selection::for_import(files, InitialContent::All);
    picker.query = "parte".into();
    picker.rebuild();
    picker.sort_by(Column::Size);
    assert_eq!(picker.visible_rows(), 20_000);
    assert_eq!(picker.matched_checked, 20_000);
    assert_eq!(picker.matched_bytes, 200_010_000);
    assert_eq!(picker.visible[0], (Entry::File(19_999), 0));
    let original = picker.selected_bytes();
    for _ in 0..2 { picker.set_entry(picker.visible[0].0, false); }
    assert_eq!(picker.matched_checked, 19_999);
    assert_eq!(picker.matched_bytes, 199_990_000);
    assert_eq!(picker.selected_bytes(), original - 20_000);
    assert_eq!(picker.wanted_revision(), 1);
    picker.set_file(20_000, false);
    assert_eq!(picker.matched_checked, 19_999);
    assert_eq!(picker.matched_bytes, 199_990_000);
    picker.set_scope(Choice::Initial);
    assert_eq!(picker.matched_checked, 20_000);
    assert_eq!(picker.matched_bytes, 200_010_000);
    assert!(!picker.wanted.contains(&0));
    assert_eq!(picker.selected_bytes(), original - 17);
    assert_eq!(picker.wanted_revision(), 3);
}

#[test]
fn both_pickers_paint_and_announce_the_filtered_subtotal_beside_the_name_sort() {
    for importing in [true, false] {
        for (width, scale) in [(420., 1.), (460., 1.25), (490., 1.5), (760., 2.)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            ctx.set_pixels_per_point(scale);
            let mut picker = sample(importing);
            picker.query = "episodio".into();
            picker.rebuild();
            let draw = |picker: &mut Selection| ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 200.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    picker.header(ui);
                    picker.show_count(ui, false);
                });
            });
            draw(&mut picker);
            for (on, subtotal, overall) in [(4, 90, 130), (3, 60, 100), (0, 0, 40)] {
                if on == 3 { picker.set_file(1, false); }
                if on == 0 { picker.set_scope(Choice::Check(false)); }
                let output = draw(&mut picker);
                let tree = output.platform_output.accesskit_update.unwrap();
                let check = tree.nodes.iter().find(|(_, node)| node.label() == Some(tr("Seleccionar resultados de búsqueda")))
                    .expect("group selection checkbox");
                let count = tf("Selección en esta vista ({0} de {1})", &[&on, &4]);
                let description = format!("{count} · {}", bytes(subtotal));
                assert_eq!(check.1.description(), Some(description.as_str()));

                let find = |label: &str| output.shapes.iter().find_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else { return None };
                    (text.galley.text() == label).then(|| Rect::from_min_size(text.pos, text.galley.size()))
                });
                let full = format!("{} · {}", tf("Incluidos · {0}/{1}", &[&on, &4]), bytes(subtotal));
                let short = format!("{on}/4 · {}", bytes(subtotal));
                let summary = find(&full).or_else(|| find(&short)).expect("filtered count and bytes");
                if width == 760. { assert!(find(&full).is_some()); }
                let title = find(tr("Nombre")).unwrap();
                let priority = find(tr("Prioridad")).unwrap();
                assert!(summary.left() >= title.right() + 16. && summary.right() <= priority.left() - 8.);
                assert!((summary.center().y - title.center().y).abs() <= 1.);
                assert!(find(&bytes(overall)).is_some_and(|footer| footer.top() > summary.bottom()));
                picker.sort_by(Column::Size);
            }
        }
    }
}

#[test]
fn both_native_file_pickers_announce_sort_and_accept_keyboard_activation() {
    for importing in [true, false] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut picker = sample(importing);
        let mut render = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(620., 510.))),
                events, ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| picker.show(ui, false));
            }).platform_output.accesskit_update.unwrap()
        };
        let find = |tree: &TreeUpdate, title: &'static str| {
            let label = tf("Ordenar por {0}", &[&tr(title)]);
            tree.nodes.iter().find_map(|(id, node)|
                (node.label() == Some(&label)).then(|| (*id, node.sort_direction()))
            ).unwrap()
        };
        render(vec![]);
        let first = render(vec![]);
        assert_eq!(find(&first, "Nombre").1, Some(SortDirection::Ascending));
        let size = find(&first, "Tamaño").0;
        render(vec![egui::Event::AccessKitActionRequest(ActionRequest { target: size, action: Action::Focus, data: None })]);
        let keys = [true, false].map(|pressed| egui::Event::Key {
            key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
        });
        render(Vec::from(keys));
        let descending = render(vec![]);
        assert_eq!(find(&descending, "Tamaño").1, Some(SortDirection::Descending));
        render(vec![egui::Event::AccessKitActionRequest(ActionRequest { target: size, action: Action::Click, data: None })]);
        let ascending = render(vec![]);
        assert_eq!(find(&ascending, "Tamaño").1, Some(SortDirection::Ascending));
        assert_eq!(find(&ascending, "Nombre").1, None);
    }
}
