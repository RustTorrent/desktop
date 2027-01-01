use super::*;
use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};

fn file(index: usize, path: &str) -> FileRow {
    FileRow {
        index, path: path.into(), bytes: 65_536, progress_bytes: Some(0),
        wanted: true, priority: FilePriority::Normal, playable: false, mime: String::new(),
    }
}

fn change(file_index: usize, lost_bytes: u64, recovered_bytes: u64) -> RecheckFileChange {
    RecheckFileChange { file_index, lost_bytes, recovered_bytes }
}

fn action(tree: &TreeUpdate, label: &str, action: Action) -> egui::Event {
    let (target, _) = tree.nodes.iter().find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing control: {label}"));
    egui::Event::AccessKitActionRequest(ActionRequest { target: *target, action, data: None })
}

#[test]
fn changed_coverage_is_searchable_and_sortable_independently_of_live_file_progress() {
    let mut files = vec![file(3, "Mar/Clip.avi"), file(55, "Ría/Clip.avi"), file(9, "Original/Clip.avi")];
    let mut changes = vec![change(55, 8, 16), change(3, 32, 4)];
    for i in 1..=8 {
        files.push(file(100+i, &format!("Material/{i}.txt")));
        changes.push(change(100+i, 0, i as u64));
    }
    let mut content = Content::new(&changes, &files);
    let ids = |c: &Content| c.visible.iter().map(|&i| files[c.rows[i].0].index).collect::<Vec<_>>();
    content.update("*.avi", (Column::Lost, true), &changes, &files);
    assert_eq!(ids(&content), [3, 55]);
    content.update("*.avi", (Column::Recovered, true), &changes, &files);
    assert_eq!(ids(&content), [55, 3]);
    content.update("ria\\clip", (Column::Name, false), &changes, &files);
    assert_eq!(ids(&content), [55]);
    content.update("Original", (Column::Name, false), &changes, &files);
    assert!(content.visible.is_empty());
}

#[test]
fn report_exposes_exact_byte_counts_and_keyboard_can_reach_the_last_virtual_row() {
    let files: Vec<_> = (0..80).map(|i| file(10 + i * 3, &format!("Ría/{i:02}/Clip.avi"))).collect();
    let changes: Vec<_> = files.iter().map(|f| change(f.index, 8193, 8192)).collect();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut view = View::default();
    let draw = |view: &mut View, events| {
        let mut inspected = None;
        let frame = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(380., 360.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                view.toggle(ui, changes.len(), true);
                if view.open {
                    inspected = view.show(ui, &changes, &files).or(inspected);
                }
                ui.label("Inspector");
            });
        });
        (frame.platform_output.accesskit_update.unwrap(), inspected)
    };
    let toggle = tf("Archivos con cambios ({0})", &[&80]);
    let first = tf("Ver piezas de {0}", &[&files[0].path]);
    let last = tf("Ver piezas de {0}", &[&files[79].path]);
    draw(&mut view, vec![]);
    let (tree, _) = draw(&mut view, vec![]);
    assert!(view.content.is_none());
    let toggle_state = |t: &TreeUpdate| t.nodes.iter().find(|(_, n)| n.label() == Some(toggle.as_str())).unwrap().1.toggled();
    assert_eq!(toggle_state(&tree), Some(egui::accesskit::Toggled::False));
    draw(&mut view, vec![action(&tree, &toggle, Action::Click)]);
    let (tree, _) = draw(&mut view, vec![]);
    assert_eq!(toggle_state(&tree), Some(egui::accesskit::Toggled::True));
    let row = &tree.nodes.iter().find(|(_, n)| n.label() == Some(first.as_str())).unwrap().1;
    assert_eq!(row.role(), Role::Button);
    assert_eq!(row.description(), Some(tf("{0} bytes sin verificar · {1} bytes recuperados", &[&8193, &8192]).as_str()));
    assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some(last.as_str())));
    let count = tree.nodes.iter().filter(|(_, n)| n.description() == row.description()).count();
    assert!((2..10).contains(&count));
    let header_bounds = [Column::Name, Column::Lost, Column::Recovered].map(|col| {
        let title = tf("Ordenar por {0}", &[&col.title()]);
        tree.nodes.iter().find(|(_, n)| n.label() == Some(title.as_str())).unwrap().1.bounds().unwrap()
    });
    assert!(header_bounds[0].x1 <= header_bounds[1].x0 && header_bounds[1].x1 <= header_bounds[2].x0);
    assert!(header_bounds[2].x1 <= 380. && row.bounds().unwrap().y0 >= header_bounds[0].y1);
    draw(&mut view, vec![action(&tree, &first, Action::Focus)]);
    let key = |key| [true, false].map(|pressed| egui::Event::Key {
        key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE,
    }).into();
    draw(&mut view, key(Key::End));
    let (tree, _) = draw(&mut view, vec![]);
    assert_eq!(tree.nodes.iter().find(|(_, n)| n.label() == Some(last.as_str())).unwrap().0, tree.focus);
    assert_eq!(draw(&mut view, key(Key::Enter)).1, Some(files[79].index));
    assert!(!view.open);
}
