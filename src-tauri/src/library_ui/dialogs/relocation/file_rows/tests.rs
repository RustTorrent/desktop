use super::*;
use egui::accesskit::{Action, ActionRequest, Role};

fn inventory() -> Inventory {
    let shared_tail = "Cartografía revisada en alta resolución";
    let names = [
        format!("Publicaciones/Archivo norte/{shared_tail}/Mapas/Costa.txt"),
        format!("Publicaciones/Archivo sur/{shared_tail}/Mapas/Costa.txt"),
        String::from("Costa.txt"),
        String::from("Otros/Notas.txt"),
    ];
    let files = names.into_iter().zip([1024, 2048, 4096, 8192]).map(|(name, size)| {
        (name.split('/').collect::<PathBuf>(), size)
    }).collect::<Vec<_>>().into();
    Inventory::new(MovePreview {
        locations: Default::default(), source: "Source".into(), destination: "Target".into(),
        files, bytes: 15360, cross_volume: false, available: None,
    })
}

#[test]
fn repeated_names_keep_the_distinguishing_parent_in_filtered_and_flat_views() {
    let inventory = inventory();
    assert!(inventory.folder_cue(0).unwrap().contains("Archivo norte"));
    assert!(inventory.folder_cue(1).unwrap().contains("Archivo sur"));
    assert_eq!(inventory.folder_cue(2), Some(tr("Raíz del torrent")));
    assert!(inventory.folder_cue(3).is_none());
    let matches = inventory.entries(None, "costa", InventoryOrder::Largest);
    assert_eq!(matches, [Entry::File(2), Entry::File(1), Entry::File(0)]);
    for (file, folder) in [(0, "Archivo norte"), (1, "Archivo sur")] {
        let label = inventory.fit_folder_cue(file, |s| s.chars().count() <= 14).unwrap();
        assert_eq!(label, folder);
    }
}

#[test]
fn folder_cues_show_the_actual_final_folder_and_only_mark_real_omitted_levels() {
    for (inside, north, south) in [
        ("Mapas/", "Norte/Mapas", "Sur/Mapas"),
        ("Cartografía/Mapas/", "Norte/…/Mapas", "Sur/…/Mapas"),
        ("", "Norte", "Sur"),
    ] {
        let files = ["Norte", "Sur"].map(|region| {
            (format!("{region}/{inside}Costa.txt").split('/').collect::<PathBuf>(), 512)
        });
        let inventory = Inventory::new(MovePreview {
            locations: Default::default(), source: "Source".into(), destination: "Target".into(),
            files: files.into(), bytes: 1024, cross_volume: false, available: None,
        });
        for (n, expected, anchor) in [(0, north, "Norte"), (1, south, "Sur")] {
            assert_eq!(inventory.folder_cue(n), Some(expected));
            assert_eq!(inventory.fit_folder_cue(n, |s| s.chars().count() <= 5).unwrap(), anchor);
        }
    }
}

#[test]
fn compact_file_rows_paint_name_and_size_on_one_baseline_and_expose_one_exact_file_command() {
    let inventory = inventory();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |scope, events| {
        let mut activated = None;
        let frame = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(278., 210.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let row_height = height(ui, &inventory);
                for file in 0..3 {
                    if show(ui, &inventory, file, scope, row_height, true).clicked() { activated = Some(file); }
                }
            });
        });
        (frame, activated)
    };
    for scope in [None, Some(0)] {
        let (frame, _) = render(scope, vec![]);
        let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
        let mut action = None;
        for file in 0..3 {
            let (path, len) = &inventory.preview.files[file];
            let full = path.to_str().unwrap();
            let size = bytes(*len);
            let mut commands = tree.nodes.iter().filter(|(_, n)| n.label() == Some(full) || n.value() == Some(full));
            let (id, node) = commands.next().expect("file command");
            assert!(commands.next().is_none());
            assert_eq!(node.role(), Role::Button);
            assert_eq!(node.description(), Some(tf("Mostrar en su carpeta · {0}", &[&size]).as_str()));
            let row = node.bounds().unwrap();
            let texts: Vec<_> = frame.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if f64::from(text.pos.y) >= row.y0 && f64::from(text.pos.y) < row.y1 => Some(text),
                _ => None,
            }).collect();
            let title = texts.iter().find(|text| text.galley.text() == "Costa.txt").unwrap();
            let value = texts.iter().find(|text| text.galley.text() == size).unwrap();
            let qualifier = ["Archivo norte", "Archivo sur", tr("Raíz del torrent")][file];
            let subtitle = texts.iter().find(|text| text.galley.text().contains(qualifier)).unwrap();
            assert!((title.pos.y - value.pos.y).abs() <= 1.);
            assert!(title.visual_bounding_rect().right() + 10. <= value.visual_bounding_rect().left());
            assert!((title.pos.x - subtitle.pos.x).abs() <= 1.);
            assert!(title.visual_bounding_rect().bottom() <= subtitle.visual_bounding_rect().top());
            assert!(f64::from(subtitle.visual_bounding_rect().bottom()) <= row.y1);
            if file == 1 { action = Some(*id); }
        }
        let click = egui::Event::AccessKitActionRequest(ActionRequest {
            target: action.unwrap(), action: Action::Click, data: None,
        });
        assert_eq!(render(scope, vec![click]).1, Some(1));
    }
}

#[test]
fn a_file_already_shown_in_its_folder_exposes_only_its_path_and_size() {
    let inventory = inventory();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let response = show(ui, &inventory, 2, None, CONTROL_HEIGHT, false);
            assert!(!response.sense.senses_click() && response.sense.is_focusable());
        });
    });
    let tree = output.platform_output.accesskit_update.unwrap();
    let name = "Costa.txt";
    let node = tree.nodes.iter().find_map(|(_, n)| {
        (n.value() == Some(name) || n.label() == Some(name)).then_some(n)
    }).unwrap();
    assert_eq!(node.role(), Role::Label);
    assert_eq!(node.description(), Some(bytes(4096).as_str()));
    assert!(!node.supports_action(Action::Click));
}
