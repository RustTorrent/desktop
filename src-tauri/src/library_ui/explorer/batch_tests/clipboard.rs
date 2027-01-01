use super::*;

fn check(action: Option<Action>, expected: &str, feedback: CopyNotice) {
    let Some(Action::CopyEntries(text, notice)) = action else { panic!("Missing file list") };
    assert_eq!(text, expected);
    assert_eq!(notice, feedback);
}

#[test]
fn a_group_copies_sibling_folders_once_in_table_order_and_never_uses_a_single_file() {
    let mut ui = Inspector::new();
    let plain = Modifiers::NONE;
    let left = PointerButton::Primary;
    let right = PointerButton::Secondary;
    ui.click("04-clip.mp4", left, plain);
    ui.click("Extras", left, CTRL);
    ui.click("02-noise.mp4", left, CTRL);
    ui.click("04-clip.mp4", right, plain);
    // The playback buttons on the rows underneath the popup remain visible.
    let column = ui.nodes.iter().find(|n| n.label() == Some(tr("Copiar rutas relativas")))
        .unwrap().bounds().unwrap();
    for label in ["Reproducir", "Mostrar en el Explorador", "Ver piezas del archivo",
        "Recuperar desde un archivo…", "Abrir carpeta en el sistema", "Copiar ruta relativa", "Copiar nombre"] {
        assert!(!ui.nodes.iter().any(|n| n.label() == Some(tr(label))
            && n.bounds().is_some_and(|b| (b.x0 - column.x0).abs() <= 1.)), "{label}");
    }
    let expected = "Extras\n02-noise.mp4\n04-clip.mp4";
    check(ui.click(tr("Copiar rutas relativas"), left, plain), expected, CopyNotice::RelativePaths(3));
    assert_eq!(ui.view.selected.len(), 3);
    check(ui.frame(vec![Event::Copy], CTRL), expected, CopyNotice::RelativePaths(3));
    ui.click(tr("Selección de archivos"), left, plain);
    check(ui.click(tr("Copiar nombres"), left, plain), expected, CopyNotice::Names(3));
    ui.click("05-noise.mp4", right, plain);
    check(ui.click(tr("Copiar nombre"), left, plain), "05-noise.mp4", CopyNotice::Names(1));
    assert_eq!(ui.view.selected.len(), 1);
    assert_eq!(ui.view.folder, 0);
}

#[test]
fn a_filtered_list_copies_every_selected_path_in_the_current_sort_order() {
    let mut ui = Inspector::with_files(vec![
        tests::file(21, "Río/Mapa.csv", 2, Some(0), false),
        tests::file(3, "Esquema.txt", 5, Some(5), true),
        tests::file(8, "Costa/Mapa.csv", 90, Some(20), true),
    ]);
    let plain = Modifiers::NONE;
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("Mapa".to_owned())], plain);
    assert!(ui.frame(vec![Event::Copy], CTRL).is_none());
    ui.key(Key::ArrowDown, plain);
    ui.key(Key::A, CTRL);
    let sort = tf("Ordenar por {0}", &[&SortColumn::Size.label()]);
    ui.click(&sort, PointerButton::Primary, plain);
    ui.focus_row(Entry::File(0));
    check(ui.key(Key::C, CTRL), "Costa/Mapa.csv\nRío/Mapa.csv", CopyNotice::RelativePaths(2));
    ui.click(&sort, PointerButton::Primary, plain);
    ui.focus_row(Entry::File(2));
    ui.key(Key::F10, Modifiers::SHIFT);
    let paths = tr("Copiar rutas relativas");
    let command = ui.nodes.iter().find(|n| n.label() == Some(paths)).unwrap();
    assert_eq!(command.keyboard_shortcut(), Some("Ctrl+C"));
    check(ui.click(paths, PointerButton::Primary, plain), "Río/Mapa.csv\nCosta/Mapa.csv", CopyNotice::RelativePaths(2));
    ui.click("Río/Mapa.csv", PointerButton::Secondary, plain);
    check(ui.click(tr("Copiar nombres"), PointerButton::Primary, plain), "Mapa.csv\nMapa.csv", CopyNotice::Names(2));
    ui.click("Río/Mapa.csv", PointerButton::Primary, plain);
    check(ui.key(Key::C, CTRL), "Río/Mapa.csv", CopyNotice::RelativePaths(1));
}

#[test]
fn selecting_all_copies_offscreen_rows_and_never_outputs_a_partial_list() {
    let mut ui = Inspector::with_files((1..=80).rev().map(|i| {
        tests::file(i, &format!("File {i}.txt"), 10, Some(0), true)
    }).collect());
    ui.focus_row(Entry::File(79));
    ui.key(Key::A, CTRL);
    let all = (1..=80).map(|i| format!("File {i}.txt")).collect::<Vec<_>>().join("\n");
    check(ui.frame(vec![Event::Copy], CTRL), &all, CopyNotice::RelativePaths(80));
    let target = FileTarget::Group(&ui.view.selected);
    let tree = ui.view.tree.as_ref().unwrap();
    assert!(target.copy(tree, &[Entry::File(79)], menu::Field::Path).is_none());
    ui.view.selected.deselect(None);
    assert!(ui.frame(vec![Event::Copy], CTRL).is_none());
}
