use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, accesskit::Node};

#[path = "batch_tests/clipboard.rs"]
mod clipboard;
#[path = "batch_tests/navigation.rs"]
mod navigation;

const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

#[test]
fn a_retained_move_folder_stays_actionable_after_the_pending_request_is_cancelled() {
    let mut window = Inspector::new();
    let label = tr("Abrir carpeta de recuperación");
    assert!(!window.nodes.iter().any(|n| n.label() == Some(label)));
    let retained = std::env::temp_dir().join("move-recovery");
    window.detail.folder.recovery_folder = Some(retained.clone());
    window.frame(vec![], Modifiers::NONE);
    let button = window.nodes.iter().find(|n| n.label() == Some(label)).unwrap();
    assert_eq!(button.description(), retained.to_str());
    assert!(matches!(window.click(label, PointerButton::Primary, Modifiers::NONE),
        Some(Action::MoveRecoveryFolder(path)) if path == retained));
}

struct Inspector {
    ctx: Context,
    detail: Detail,
    view: Explorer,
    nodes: Vec<Node>,
    width: f32,
    scroll_y: f32,
    elapsed: f64,
    native_focus: bool,
}

impl Inspector {
    fn new() -> Self {
        // The engine omits padding files. Original indices, positions in Detail::files
        // and the alphabetical order rendered by the manifest are all different.
        let files = [
            (16, "05-noise.mp4"), (1, "01-clip.mp4"), (8, "03-clip.mp4"),
            (3, "02-noise.mp4"), (20, "Extras/bonus.mp4"), (11, "04-clip.mp4"),
        ].into_iter().map(|(index, path)| tests::file(index, path, 40, Some(0), index != 11)).collect();
        Self::with_files(files)
    }

    fn with_files(files: Vec<FileRow>) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut detail = tests::detail();
        detail.files = files;
        let mut view = Explorer::default();
        view.update(&detail);
        let mut window = Self { ctx, detail, view, nodes: Vec::new(), width: 840., scroll_y: 0., elapsed: 0., native_focus: true };
        window.frame(vec![], Modifiers::NONE);
        window
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> Option<Action> {
        self.elapsed += 0.1;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 560.))),
            time: Some(self.elapsed),
            focused: self.native_focus,
            events, modifiers, ..Default::default()
        };
        let mut action = None;
        let out = self.ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut find = !egui::Popup::is_any_open(ui.ctx()) && command_key(ui, Key::F);
                action = self.view.show(ui, &self.detail, false, true, Some(true), &mut find);
                let id = ui.make_persistent_id(egui::Id::new(("contenido-torrent", &self.detail.hash)));
                self.scroll_y = egui::containers::scroll_area::State::load(ctx, id).unwrap().offset.y;
            });
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        assert!(tree.nodes.iter().any(|(id, _)| *id == tree.focus),
            "focused file must exist in the same Windows accessibility tree");
        self.nodes = tree.nodes.into_iter()
            .map(|(_, node)| node).collect();
        action
    }

    fn center(&self, name: &str) -> Pos2 {
        let bounds = self.nodes.iter().filter(|n| n.label() == Some(name))
            .filter_map(Node::bounds)
            // Both the table header and the open context submenu are called
            // "Download priority". The submenu is below the header in this window.
            .max_by(|a, b| a.y0.total_cmp(&b.y0))
            .unwrap_or_else(|| panic!("Missing control {name}"));
        pos2(((bounds.x0 + bounds.x1) / 2.) as f32, ((bounds.y0 + bounds.y1) / 2.) as f32)
    }

    fn click(&mut self, name: &str, button: PointerButton, modifiers: Modifiers) -> Option<Action> {
        self.click_ending_with(name, button, modifiers, modifiers)
    }

    fn click_ending_with(&mut self, name: &str, button: PointerButton, modifiers: Modifiers, ending: Modifiers) -> Option<Action> {
        let pos = self.center(name);
        let pointer = |pressed| Event::PointerButton { pos, button, pressed, modifiers };
        assert!(self.frame(vec![Event::PointerMoved(pos), pointer(true)], modifiers).is_none());
        let action = self.frame(vec![pointer(false)], ending);
        self.frame(vec![], Modifiers::NONE);
        action
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Option<Action> {
        let event = |pressed| Event::Key {
            key, physical_key: Some(key), pressed, repeat: false, modifiers,
        };
        let action = self.frame(vec![event(true)], modifiers);
        assert!(self.frame(vec![event(false)], Modifiers::NONE).is_none());
        action
    }

    fn high(&mut self) -> Option<Action> {
        self.key(Key::Num3, Modifiers::ALT)
    }

    fn context_high(&mut self, row: &str) -> Option<Action> {
        self.click(row, PointerButton::Secondary, Modifiers::NONE);
        self.click(tr("Prioridad de descarga"), PointerButton::Primary, Modifiers::NONE);
        self.click(tr("Alta"), PointerButton::Primary, Modifiers::NONE)
    }

    fn select_from_header(&mut self, command: &'static str) {
        self.click(tr("Selección de archivos"), PointerButton::Primary, Modifiers::NONE);
        assert!(self.click(tr(command), PointerButton::Primary, Modifiers::NONE).is_none());
    }

    fn focus_row(&mut self, entry: Entry) {
        let id = self.detail.file_row_id(entry);
        self.frame(vec![Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: id.value().into(), action: egui::accesskit::Action::Focus, data: None,
        })], Modifiers::NONE);
        self.frame(vec![], Modifiers::NONE);
        assert!(self.ctx.memory(|m| m.has_focus(id)));
    }

    fn disabled(&self, name: &'static str) -> bool {
        self.nodes.iter().find(|node| node.label() == Some(tr(name))).unwrap().is_disabled()
    }
}

fn assert_targets(action: Option<Action>, expected: &[usize]) {
    let Some(Action::FilePriority(mut indices, FilePriority::High)) = action else {
        panic!("Expected a high-priority action for {expected:?}");
    };
    indices.sort_unstable();
    assert_eq!(indices, expected);
}

#[test]
fn file_recovery_targets_one_included_member_by_its_manifest_index() {
    let mut window = Inspector::new();
    let command = "Recuperar desde un archivo…";
    let primary = PointerButton::Primary;
    let secondary = PointerButton::Secondary;
    window.click("03-clip.mp4", secondary, Modifiers::NONE);
    assert!(matches!(
        window.click(tr(command), primary, Modifiers::NONE),
        Some(Action::RecoverFromFile(8))
    ));

    window.click("04-clip.mp4", secondary, Modifiers::NONE);
    assert!(window.disabled(command));
    window.key(Key::Escape, Modifiers::NONE);
    window.click("01-clip.mp4", primary, Modifiers::NONE);
    window.click("03-clip.mp4", primary, CTRL);
    window.click("03-clip.mp4", secondary, Modifiers::NONE);
    assert!(!window.nodes.iter().any(|node| node.label() == Some(tr(command))));
}

#[test]
fn choose_files_targets_only_a_single_selected_file_using_its_original_index() {
    let mut ui = Inspector::with_files(vec![
        tests::file(16, "T02/Piloto.mkv", 32, Some(0), true),
        tests::file(5, "T01/Piloto.mkv", 32, Some(0), false),
    ]);
    let choose = |ui: &mut Inspector| {
        match ui.click(tr("Elegir archivos…"), PointerButton::Primary, Modifiers::NONE) {
            Some(Action::EditFiles(index)) => index,
            _ => panic!("Choose files did not open the editor"),
        }
    };
    assert_eq!(choose(&mut ui), None);
    let season = ui.view.tree.as_ref().unwrap().parent(Entry::File(0));
    ui.focus_row(Entry::Folder(season));
    assert_eq!(choose(&mut ui), None);
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("piloto".into())], Modifiers::NONE);
    ui.click("T01/Piloto.mkv", PointerButton::Primary, Modifiers::NONE);
    assert_eq!(choose(&mut ui), Some(5));
    ui.click("T02/Piloto.mkv", PointerButton::Primary, CTRL);
    assert_eq!(choose(&mut ui), None);
}

fn check_wanted_action(ui: &mut Inspector, action: Option<Action>, expected: &[usize], wanted: bool) {
    let Some(Action::FilesWanted(indices, value)) = action else {
        panic!("Expected a file inclusion change for {expected:?}");
    };
    assert_eq!(indices, expected);
    assert_eq!(value, wanted);
    for file in &mut ui.detail.files {
        if indices.contains(&file.index) {
            file.wanted = wanted;
        }
    }
    ui.view.update(&ui.detail);
    ui.frame(vec![], Modifiers::NONE);
}

#[test]
fn the_name_menu_leaves_file_labels_visible_on_wide_and_narrow_panels() {
    for width in [820., 440.] {
        let mut ui = Inspector::with_files(vec![
            tests::file(1, "Costa.txt", 32, Some(0), true),
            tests::file(4, "Estuario.txt", 32, Some(0), true),
            tests::file(8, "Reserva.txt", 32, Some(0), false),
        ]);
        ui.width = width;
        ui.frame(vec![], Modifiers::NONE);
        ui.click("Costa.txt", PointerButton::Primary, Modifiers::NONE);
        ui.click("Reserva.txt", PointerButton::Primary, CTRL);
        ui.click(tr("Selección de archivos"), PointerButton::Primary, Modifiers::NONE);
        let bounds = |label| ui.nodes.iter().find(|n| n.label() == Some(label)).unwrap().bounds().unwrap();
        let header = bounds(tr("Selección de archivos"));
        let first = bounds(tr("Seleccionar todo"));
        let last = bounds(tr("Omitir de la descarga"));
        assert!(first.x0 >= header.x1 && first.y0 >= header.y1, "{width}px: {header:?}, {first:?}");
        assert!(last.x1 <= f64::from(width) && last.y1 <= 560., "{width}px: {last:?}");
        let action = ui.click(tr("Omitir de la descarga"), PointerButton::Primary, Modifiers::NONE);
        check_wanted_action(&mut ui, action, &[1, 8], false);
    }
}

#[test]
fn sorting_keeps_selected_file_ids_and_shift_uses_the_new_order() {
    let mut ui = Inspector::with_files(vec![
        tests::file(18, "Part 10.bin", 80, Some(40), true),
        tests::file(31, "Part 2.bin", 100, Some(20), true),
        tests::file(5, "Extra.bin", 120, Some(0), false),
        tests::file(8, "Booklet.bin", 20, None, true),
        tests::file(59, "Tracks/Info.txt", 50, Some(50), true),
    ]);
    let pointer = PointerButton::Primary;
    let plain = Modifiers::NONE;
    ui.click("Part 2.bin", pointer, plain);
    ui.click("Booklet.bin", pointer, CTRL);
    let order = |ui: &Inspector| {
        let mut labels = ["Tracks", "Booklet.bin", "Extra.bin", "Part 2.bin", "Part 10.bin"];
        labels.sort_by(|a, b| ui.center(a).y.total_cmp(&ui.center(b).y));
        labels
    };
    let by = |column: SortColumn| tf("Ordenar por {0}", &[&column.label()]);
    let pos = ui.center(&by(SortColumn::Size));
    for pressed in [true, false] {
        ui.frame(vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, button: pointer, pressed, modifiers: plain,
        }], plain);
    }
    // Inspect the release frame itself, before any repaint could mask a stale header.
    let direction = |column| ui.nodes.iter().find(|n| n.label() == Some(by(column).as_str())).unwrap().sort_direction();
    assert_eq!(direction(SortColumn::Size), Some(egui::accesskit::SortDirection::Descending));
    assert_eq!(direction(SortColumn::Name), None);
    assert_eq!(order(&ui), ["Tracks", "Extra.bin", "Part 2.bin", "Part 10.bin", "Booklet.bin"]);
    assert_eq!(ui.view.selected.len(), 2);
    assert!(ui.view.selected.contains(Entry::File(1)) && ui.view.selected.contains(Entry::File(3)));
    ui.click("Part 2.bin", pointer, Modifiers::SHIFT);
    assert_targets(ui.high(), &[8, 18, 31]);
    ui.click(&by(SortColumn::Download), pointer, plain);
    assert_eq!(order(&ui), ["Tracks", "Part 10.bin", "Part 2.bin", "Booklet.bin", "Extra.bin"]);
    ui.click(&by(SortColumn::Download), pointer, plain);
    assert_eq!(order(&ui), ["Tracks", "Part 2.bin", "Part 10.bin", "Booklet.bin", "Extra.bin"]);
    ui.click(&by(SortColumn::Name), pointer, plain);
    assert_eq!(order(&ui), ["Tracks", "Booklet.bin", "Extra.bin", "Part 2.bin", "Part 10.bin"]);
}

#[test]
fn compact_sort_headers_keep_the_selection_count_legible_in_english_and_spanish() {
    let ctx = Context::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            for width in [420., 500., 840.] {
                let header = Rect::from_min_size(Pos2::ZERO, vec2(width, CONTROL_HEIGHT));
                let columns = Columns::new(width);
                let [_, _, size, progress, _] = columns.split(header);
                for (name, length, downloaded, selection) in [
                    ("Nombre", "Tamaño", "Descarga", "27 elementos seleccionados"),
                    ("Name", "Size", "Download", "27 items selected"),
                ] {
                    let (sort, menu, compact) = columns.name_header(ui, header, selection, 27);
                    assert!(sort.right() <= menu.left() && menu.right() <= size.left());
                    let measure = |s: &str| ui.painter().layout_no_wrap(
                        s.to_owned(), FontId::proportional(12.), Color32::WHITE,
                    ).size().x;
                    for (label, bounds) in [(name, sort), (length, size), (downloaded, progress)] {
                        assert!(bounds.width() >= measure(label) + 24., "{label}: {bounds:?}");
                        assert_eq!(bounds.height(), CONTROL_HEIGHT);
                    }
                    assert!(menu.width() >= measure(if compact { "27" } else { selection }) + 27.);
                    if width == 420. { assert!(compact); }
                    if width == 840. { assert!(!compact); }
                }
            }
        });
    });
}

#[test]
fn include_and_skip_apply_to_the_mixed_folder_and_file_group_from_both_menus() {
    let mut ui = Inspector::new();
    let header = tr("Selección de archivos");
    let include = tr("Incluir en la descarga");
    let skip = tr("Omitir de la descarga");
    let plain = Modifiers::NONE;
    ui.click("04-clip.mp4", PointerButton::Primary, plain);
    ui.click("Extras", PointerButton::Primary, CTRL);
    ui.click(header, PointerButton::Primary, plain);
    assert!(!ui.disabled("Incluir en la descarga") && !ui.disabled("Omitir de la descarga"));
    let action = ui.click(include, PointerButton::Primary, plain);
    check_wanted_action(&mut ui, action, &[11, 20], true);
    assert_eq!(ui.view.selected.len(), 2);
    assert_eq!(ui.view.folder, 0);

    ui.click("04-clip.mp4", PointerButton::Secondary, plain);
    assert!(ui.disabled("Incluir en la descarga") && !ui.disabled("Omitir de la descarga"));
    let action = ui.click(skip, PointerButton::Primary, plain);
    check_wanted_action(&mut ui, action, &[11, 20], false);
    assert_eq!(ui.view.selected.len(), 2);
    let row = ui.detail.file_row_id(Entry::File(5));
    assert!(ui.ctx.memory(|m| m.has_focus(row)));

    ui.click("05-noise.mp4", PointerButton::Secondary, plain);
    let action = ui.click(skip, PointerButton::Primary, plain);
    check_wanted_action(&mut ui, action, &[16], false);
    assert_eq!(ui.view.selected.single(), Some(Entry::File(0)));
}

#[test]
fn the_filtered_group_survives_an_inclusion_update_and_the_last_wanted_file_is_protected() {
    let mut ui = Inspector::new();
    let primary = PointerButton::Primary;
    let plain = Modifiers::NONE;
    let header = tr("Selección de archivos");
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("clip".into())], plain);
    ui.select_from_header("Seleccionar todo");
    ui.click(header, primary, plain);
    let action = ui.click(tr("Omitir de la descarga"), primary, plain);
    check_wanted_action(&mut ui, action, &[1, 8, 11], false);
    assert_eq!(ui.view.query, "clip");
    assert_eq!(ui.view.selected.len(), 3);
    ui.click(header, primary, plain);
    assert!(ui.disabled("Omitir de la descarga") && !ui.disabled("Incluir en la descarga"));
    ui.click(tr("Quitar selección"), primary, plain);
    ui.click(header, primary, plain);
    assert!(ui.disabled("Omitir de la descarga") && ui.disabled("Incluir en la descarga"));

    let mut last = Inspector::with_files(vec![
        tests::file(2, "Extras/notes.txt", 40, Some(0), false),
        tests::file(9, "Extras/clip.mp4", 40, Some(0), true),
    ]);
    last.click("Extras", PointerButton::Secondary, plain);
    assert!(!last.disabled("Incluir en la descarga") && last.disabled("Omitir de la descarga"));
    let button = last.nodes.iter().find(|node| node.label() == Some(tr("Omitir de la descarga"))).unwrap();
    assert_eq!(button.description(), Some(tr("Debe quedar al menos un archivo incluido en la descarga.")));
}

#[test]
fn bulk_clear_and_invert_to_empty_disable_priority_even_when_accessibility_focus_returns() {
    let mut ui = Inspector::new();
    assert!(!ui.disabled("Prioridad de descarga"));
    ui.click(tr("Selección de archivos"), PointerButton::Primary, Modifiers::NONE);
    assert!(ui.disabled("Quitar selección"));
    ui.click(tr("Seleccionar todo"), PointerButton::Primary, Modifiers::NONE);
    assert_eq!(ui.view.selected.len(), 6);
    ui.select_from_header("Invertir selección");
    assert!(ui.disabled("Prioridad de descarga"));
    ui.focus_row(Entry::File(1));
    assert_eq!(ui.view.selected.len(), 0);
    assert!(ui.high().is_none());

    ui.click("Extras", PointerButton::Primary, Modifiers::NONE);
    assert!(!ui.disabled("Prioridad de descarga"));
    ui.select_from_header("Seleccionar todo");
    let included: Vec<_> = ui.detail.files.iter().map(|f| f.wanted).collect();
    ui.focus_row(Entry::File(4));
    assert_targets(ui.high(), &[20]);
    ui.select_from_header("Quitar selección");
    ui.focus_row(Entry::File(4));
    assert!(ui.disabled("Prioridad de descarga"));
    assert_eq!(ui.view.selected.len(), 0);
    assert!(ui.high().is_none());
    assert_eq!(included, ui.detail.files.iter().map(|f| f.wanted).collect::<Vec<_>>());
}

#[test]
fn header_inverts_only_the_disjoint_filtered_rows_and_keeps_scope_when_the_reader_moves_focus() {
    let mut ui = Inspector::new();
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("clip".into())], Modifiers::NONE);
    ui.click("01-clip.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.click("04-clip.mp4", PointerButton::Primary, CTRL);
    ui.select_from_header("Invertir selección");
    assert_eq!(ui.view.selected.single(), Some(Entry::File(2)));
    ui.focus_row(Entry::File(1)); // Focus the unselected first result.
    assert_targets(ui.high(), &[8]);
    ui.select_from_header("Invertir selección");
    ui.focus_row(Entry::File(2));
    assert_targets(ui.high(), &[1, 11]);
    assert!(!ui.detail.files[5].wanted); // The skipped file is still excluded.
}

#[test]
fn ctrl_click_shift_range_and_plain_click_apply_only_to_the_chosen_rows() {
    let mut ui = Inspector::new();
    ui.click("01-clip.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.click("04-clip.mp4", PointerButton::Primary, CTRL);
    // Saving a priority includes the skipped clip without requesting that it be downloaded.
    assert_targets(ui.high(), &[1, 11]);

    ui.click("04-clip.mp4", PointerButton::Primary, CTRL);
    assert_targets(ui.high(), &[1]);
    ui.click("01-clip.mp4", PointerButton::Primary, CTRL);
    assert!(ui.high().is_none(), "deselecting the last row must not reprioritize the whole folder");
    ui.click("02-noise.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.click("04-clip.mp4", PointerButton::Primary, Modifiers::SHIFT);
    assert_targets(ui.high(), &[3, 8, 11]);
    ui.click("05-noise.mp4", PointerButton::Primary, Modifiers::NONE);
    assert_targets(ui.high(), &[16]);

    ui.click("Extras", PointerButton::Primary, CTRL);
    assert_eq!(ui.view.folder, 0);
    assert_targets(ui.high(), &[16, 20]);
    ui.click("Extras", PointerButton::Primary, Modifiers::NONE);
    assert_ne!(ui.view.folder, 0);
}

#[test]
fn a_filtered_range_and_folder_toggle_use_the_modifiers_at_pointer_release() {
    let mut ui = Inspector::new();
    let primary = PointerButton::Primary;
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("clip".into())], Modifiers::NONE);
    ui.click("01-clip.mp4", primary, Modifiers::NONE);
    ui.click_ending_with("04-clip.mp4", primary, Modifiers::SHIFT, Modifiers::NONE);
    assert_targets(ui.high(), &[1, 8, 11]); // The nonmatching file between the clips stays out.
    ui.click_ending_with("03-clip.mp4", primary, Modifiers::NONE, CTRL);
    assert_targets(ui.high(), &[8]);

    let mut ui = Inspector::new();
    ui.click("05-noise.mp4", primary, Modifiers::NONE);
    ui.click_ending_with("Extras", primary, CTRL, Modifiers::NONE);
    assert_eq!(ui.view.folder, 0);
    assert_targets(ui.high(), &[16, 20]);

    let folder = ui.view.tree.as_ref().unwrap().parent(Entry::File(4));
    let row = ui.detail.file_row_id(Entry::Folder(folder));
    let invoke = || Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: row.value().into(), action: egui::accesskit::Action::Click, data: None,
    });
    ui.frame(vec![invoke()], CTRL);
    assert_eq!(ui.view.folder, 0);
    assert_targets(ui.high(), &[16]);
    ui.frame(vec![invoke()], Modifiers::NONE);
    assert_eq!(ui.view.folder, folder, "an ordinary UI Automation Invoke enters the folder");
}

#[test]
fn a_modified_keyboard_activation_selects_the_range_without_playing_the_focused_file() {
    for key in [Key::Space, Key::Enter] {
        let mut ui = Inspector::new();
        ui.detail.files.iter_mut().find(|f| f.index == 11).unwrap().wanted = true;
        ui.view.update(&ui.detail);
        ui.key(Key::F, CTRL);
        ui.frame(vec![Event::Text("clip".into())], Modifiers::NONE);
        ui.click("01-clip.mp4", PointerButton::Primary, Modifiers::NONE);
        ui.key(Key::End, CTRL);
        let press = |key, modifiers| Event::Key {
            key, physical_key: Some(key), pressed: true, repeat: false, modifiers,
        };
        assert!(ui.frame(vec![press(key, Modifiers::SHIFT)], Modifiers::NONE).is_none());
        assert_targets(ui.high(), &[1, 8, 11]);
        assert!(ui.frame(vec![press(Key::Space, CTRL)], Modifiers::NONE).is_none());
        assert_targets(ui.high(), &[1, 8]);
        assert!(matches!(ui.key(Key::Enter, Modifiers::NONE), Some(Action::Play(11))));
    }
}

#[test]
fn a_reader_focusing_before_a_modified_invoke_preserves_the_group_and_range_anchor() {
    for modifiers in [CTRL, Modifiers::SHIFT] {
        let mut ui = Inspector::new();
        ui.key(Key::F, CTRL);
        ui.frame(vec![Event::Text("clip".into())], Modifiers::NONE);
        ui.click("01-clip.mp4", PointerButton::Primary, Modifiers::NONE);
        let entry = Entry::File(5); // 04-clip, below 03-clip in the filtered list.
        let id = ui.detail.file_row_id(entry);
        let request = |action| Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: id.value().into(), action, data: None,
        });
        ui.frame(vec![request(egui::accesskit::Action::Focus)], modifiers);
        ui.frame(vec![], modifiers);
        assert!(ui.ctx.memory(|m| m.has_focus(id)));
        assert_eq!(ui.view.selected.single(), Some(Entry::File(1)));
        ui.frame(vec![request(egui::accesskit::Action::Click)], modifiers);
        let expected: &[usize] = if modifiers.shift { &[1, 8, 11] } else { &[1, 11] };
        assert_targets(ui.high(), expected);
    }
}

#[test]
fn context_priority_preserves_a_selected_group_and_replaces_it_for_an_outsider() {
    let mut ui = Inspector::new();
    ui.click("01-clip.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.click("03-clip.mp4", PointerButton::Primary, CTRL);
    assert_targets(ui.context_high("01-clip.mp4"), &[1, 8]);
    assert_targets(ui.context_high("05-noise.mp4"), &[16]);
}

#[test]
fn disjoint_ranges_and_keyboard_extension_keep_the_visible_order_across_virtualized_rows() {
    let index = |number: usize| -> usize { 700 + number * 3 };
    let files = (1..=240).rev().map(|n| {
        tests::file(index(n), &format!("Episode {n:03}.mp4"), 64, Some(0), true)
    }).collect();
    let mut ui = Inspector::with_files(files);
    ui.click("Episode 002.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.click("Episode 004.mp4", PointerButton::Primary, CTRL);
    let additive_range = Modifiers { shift: true, ..CTRL };
    ui.click("Episode 007.mp4", PointerButton::Primary, additive_range);
    assert_targets(ui.high(), &[index(2), index(4), index(5), index(6), index(7)]);

    // The last row is many pages beyond the virtualized viewport. Its manifest
    // position is zero because the fixture lists the youngest episode first.
    ui.click("Episode 004.mp4", PointerButton::Primary, Modifiers::NONE);
    assert!(!ui.nodes.iter().any(|n| n.label() == Some("Episode 240.mp4")));
    ui.key(Key::End, Modifiers::SHIFT);
    ui.frame(vec![], Modifiers::NONE);
    let last = ui.detail.file_row_id(Entry::File(0));
    assert!(ui.ctx.memory(|m| m.has_focus(last)));
    assert!(ui.nodes.iter().any(|n| n.label() == Some("Episode 240.mp4")));
    assert_targets(ui.high(), &(4..=240).map(index).collect::<Vec<_>>());

    let clicked = Entry::File(1);
    let id = ui.detail.file_row_id(clicked);
    let click_position = ui.center("Episode 239.mp4");
    assert!(ui.ctx.screen_rect().contains(click_position));
    ui.click("Episode 239.mp4", PointerButton::Primary, Modifiers::CTRL);
    assert!(!ui.view.selected.contains(clicked));
    assert_eq!(ui.view.selected.len(), 236);
    assert!(ui.ctx.memory(|m| m.has_focus(id)));
    let expected = (4..=240).filter(|&n| n != 239).map(index).collect::<Vec<_>>();
    assert_targets(ui.high(), &expected);

    let before = ui.scroll_y;
    ui.click("Episode 240.mp4", PointerButton::Secondary, Modifiers::NONE);
    let action = ui.click(tr("Omitir de la descarga"), PointerButton::Primary, Modifiers::NONE);
    check_wanted_action(&mut ui, action, &expected, false);
    assert!((ui.scroll_y - before).abs() < 1.);
    assert_eq!(ui.view.selected.len(), expected.len());
    assert!(ui.ctx.memory(|m| m.has_focus(last)));
}

#[test]
fn a_touch_drag_scrolls_the_list_then_the_mouse_can_select_and_scroll_again() {
    let files = (1..=240).map(|i| tests::file(i * 3, &format!("Episode {i:03}.mp4"), 64, Some(0), true)).collect();
    let mut ui = Inspector::with_files(files);
    // The first pass measured the list. The next one registers its touch drag area.
    ui.frame(vec![], Modifiers::NONE);
    let touch = |pos, phase| Event::Touch {
        device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos, force: None,
    };
    let button = |pos, pressed| Event::PointerButton {
        pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
    };
    let start = pos2(280., 450.);
    ui.frame(vec![touch(start, egui::TouchPhase::Start), Event::PointerMoved(start), button(start, true)], Modifiers::NONE);
    let mut pos = start;
    for _ in 0..5 {
        pos.y -= 48.;
        ui.frame(vec![touch(pos, egui::TouchPhase::Move), Event::PointerMoved(pos)], Modifiers::NONE);
    }
    ui.frame(vec![touch(pos, egui::TouchPhase::End), button(pos, false), Event::PointerGone], Modifiers::NONE);
    // Let kinetic scrolling come to rest before the next physical input device is used.
    for _ in 0..30 {
        ui.frame(vec![], Modifiers::NONE);
    }
    let after_touch = ui.scroll_y;
    assert!(after_touch > 32., "Dragging a finger must move the content by at least one row");
    let label = ui.nodes.iter().find_map(|node| {
        let label = node.label()?;
        let bounds = node.bounds()?;
        (label.starts_with("Episode ") && bounds.y0 >= 180. && bounds.y1 <= 330.).then(|| label.to_owned())
    }).unwrap();
    let original = label[8..11].parse::<usize>().unwrap() * 3;
    ui.click(&label, PointerButton::Primary, Modifiers::NONE);
    assert_targets(ui.high(), &[original]);
    ui.frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point, delta: vec2(0., -160.), modifiers: Modifiers::NONE,
    }], Modifiers::NONE);
    for _ in 0..8 {
        ui.frame(vec![], Modifiers::NONE);
    }
    assert!(ui.scroll_y > after_touch + 32., "The wheel must still scroll after a touch gesture");
}

#[test]
fn select_all_is_scoped_to_the_current_results_and_leaves_the_search_editor_in_control() {
    let mut ui = Inspector::new();
    ui.click("03-clip.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.key(Key::A, CTRL);
    assert_targets(ui.high(), &[1, 3, 8, 11, 16, 20]);

    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("clip".into())], Modifiers::NONE);
    assert_eq!(ui.view.results.len(), 3);
    assert!(ui.high().is_none());
    ui.key(Key::A, CTRL);
    ui.frame(vec![Event::Text("noise".into())], Modifiers::NONE);
    assert_eq!(ui.view.query, "noise");
    assert_eq!(ui.view.results.len(), 2);

    ui.click("02-noise.mp4", PointerButton::Primary, Modifiers::NONE);
    ui.key(Key::A, CTRL);
    assert_targets(ui.high(), &[3, 16]);

    ui.key(Key::F, CTRL);
    ui.key(Key::A, CTRL);
    ui.frame(vec![Event::Text("no such episode".into())], Modifiers::NONE);
    assert!(ui.view.results.is_empty());
    assert!(ui.high().is_none());
}

#[test]
fn file_menu_filters_the_whole_torrent_by_suffix_and_returns_to_the_original_folder() {
    let mut ui = Inspector::with_files(vec![
        tests::file(24, "T01/Piloto.MKV", 90, Some(0), true),
        tests::file(11, "T02/Piloto.mkv", 30, Some(0), false),
        tests::file(3, "T02/Piloto.mkv.srt", 5, Some(0), true),
        tests::file(7, "Notas.mkv/Piloto.txt", 10, Some(0), true),
        tests::file(81, "T01/README", 5, Some(0), true),
    ]);
    ui.width = 440.;
    ui.frame(vec![], Modifiers::NONE);
    let plain = Modifiers::NONE;
    let search = tf("Buscar archivos {0}", &[&"*.mkv"]);
    ui.click("T01", PointerButton::Primary, plain);
    ui.click(&tf("Ordenar por {0}", &[&SortColumn::Size.label()]), PointerButton::Primary, plain);
    ui.click("T01/README", PointerButton::Secondary, plain);
    ui.center(tr("Copiar ruta relativa"));
    assert!(!ui.nodes.iter().filter_map(Node::label).any(|label| label.contains("*.")));
    ui.key(Key::Escape, plain);
    let entry = Entry::File(0);
    ui.focus_row(entry);
    let row = ui.detail.file_row_id(entry);
    assert!(ui.nodes.iter().find(|n| n.label() == Some("T01/Piloto.MKV")).unwrap()
        .supports_action(egui::accesskit::Action::ShowContextMenu));
    ui.key(Key::F10, Modifiers::SHIFT);
    ui.center(&search);
    ui.key(Key::Escape, plain);
    assert!(ui.ctx.memory(|m| m.has_focus(row)));
    ui.frame(vec![Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: row.value().into(), action: egui::accesskit::Action::ShowContextMenu, data: None,
    })], plain);
    ui.frame(vec![], plain);
    ui.key(Key::Tab, plain); // From Play to the extension search.
    assert!(ui.key(Key::Enter, plain).is_none());
    let search_id = egui::Id::new(("buscar-en-torrent", &ui.detail.hash));
    assert!(ui.ctx.memory(|m| m.has_focus(search_id)));
    assert_eq!(ui.view.query, "*.mkv");
    assert_eq!(ui.view.selected.len(), 0);
    assert!(ui.high().is_none());
    assert_eq!(ui.view.order.column, SortColumn::Size);
    assert_eq!(ui.view.results.len(), 2);
    let scope = tr("Torrent completo");
    ui.center(&format!("{scope} · {}", tf("{0} coincidencias", &[&2])));
    assert!(!ui.nodes.iter().filter_map(Node::label).any(|label| label == tr("Subir un nivel") || label == "T01"));
    assert!(ui.center("T01/Piloto.MKV").y < ui.center("T02/Piloto.mkv").y);
    ui.frame(vec![Event::Text(" T02".into())], plain);
    assert_eq!(ui.view.query, "*.mkv T02");
    assert_eq!(ui.view.results, [Entry::File(1)]);
    ui.center(&format!("{scope} · {}", tr("1 coincidencia")));
    ui.click("T02/Piloto.mkv", PointerButton::Primary, plain);
    ui.key(Key::A, CTRL);
    assert_targets(ui.high(), &[11]);
    ui.key(Key::ArrowUp, Modifiers::ALT);
    assert!(ui.ctx.memory(|m| m.has_focus(search_id)));
    assert!(ui.view.query.is_empty());
    assert_eq!(ui.view.folder, ui.view.tree.as_ref().unwrap().parent(entry));
    ui.center("T01");
    ui.center(tr("Subir un nivel"));
    ui.frame(vec![Event::Text("unfindable".into())], plain);
    ui.center(&format!("{scope} · {}", tf("{0} coincidencias", &[&0])));
    ui.key(Key::Escape, plain);
    assert!(ui.view.query.is_empty());
    assert_eq!(ui.view.folder, ui.view.tree.as_ref().unwrap().parent(entry));
    ui.center("T01");
    ui.center("T01/README");
}

#[test]
fn selection_menu_offers_extension_search_only_for_one_file_and_clears_the_old_selection() {
    let mut ui = Inspector::with_files(vec![
        tests::file(13, "Piloto.MKV", 90, Some(0), true),
        tests::file(22, "Final.mkv", 60, Some(0), true),
        tests::file(5, "Temporada.mkv/Notas.txt", 10, Some(0), true),
        tests::file(7, "README", 4, Some(0), true),
    ]);
    let plain = Modifiers::NONE;
    let click = PointerButton::Primary;
    let menu = tr("Selección de archivos");
    let no_suffix_command = |ui: &mut Inspector| {
        ui.click(menu, click, plain);
        ui.center(tr("Invertir selección"));
        assert!(!ui.nodes.iter().filter_map(Node::label).any(|label| label.contains("*.")));
        ui.key(Key::Escape, plain);
    };
    no_suffix_command(&mut ui);
    ui.click("Temporada.mkv", click, CTRL); // Select the folder without entering it.
    no_suffix_command(&mut ui);
    ui.click("README", click, plain);
    no_suffix_command(&mut ui);
    ui.click("Piloto.MKV", click, plain);
    ui.click("Final.mkv", click, CTRL);
    no_suffix_command(&mut ui);
    ui.click("Final.mkv", click, plain);
    ui.click(menu, click, plain);
    let command = tf("Buscar archivos {0}", &[&"*.mkv"]);
    assert!(ui.click(&command, click, plain).is_none());
    assert_eq!(ui.view.query, "*.mkv");
    assert_eq!(ui.view.results.len(), 2);
    assert_eq!(ui.view.selected.len(), 0);
    assert!(ui.ctx.memory(|m| m.has_focus(egui::Id::new(("buscar-en-torrent", &ui.detail.hash)))));
    assert!(ui.high().is_none());
}
