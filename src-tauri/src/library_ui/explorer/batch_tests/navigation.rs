use super::*;

const CLICK: PointerButton = PointerButton::Primary;
const PLAIN: Modifiers = Modifiers::NONE;

fn browse() -> Inspector {
    let mut files = vec![
        tests::file(4, "Trabajo/Notas A.txt", 64, Some(0), true),
        tests::file(9, "Trabajo/Notas B.txt", 96, Some(0), true),
    ];
    for n in 1..=24 {
        for season in 1..=2 {
            let index = 100 * season + n;
            files.push(tests::file(index, &format!("T{season}/Clip {n:02}.mp4"), index as u64, Some(0), true));
        }
    }
    let mut ui = Inspector::with_files(files);
    ui.click("Trabajo", CLICK, PLAIN);
    sort(&mut ui, SortColumn::Size);
    ui.click("Trabajo/Notas B.txt", CLICK, PLAIN);
    ui.click("Trabajo/Notas A.txt", CLICK, CTRL);
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("Clip".into())], PLAIN);
    sort(&mut ui, SortColumn::Name);
    ui.key(Key::F, CTRL);
    ui.key(Key::ArrowDown, PLAIN);
    assert_targets(ui.high(), &[101]);
    ui.key(Key::End, CTRL);
    ui.key(Key::Space, CTRL);
    assert_targets(ui.high(), &[101, 224]);
    ui
}

fn sort(ui: &mut Inspector, column: SortColumn) {
    ui.click(&tf("Ordenar por {0}", &[&column.label()]), CLICK, PLAIN);
}

fn visit(ui: &mut Inspector, keyboard: bool) {
    if keyboard {
        ui.key(Key::F10, Modifiers::SHIFT);
    } else {
        ui.click("T2/Clip 24.mp4", PointerButton::Secondary, PLAIN);
    }
    ui.click(tr("Ir a la carpeta"), CLICK, PLAIN);
    ui.center(tr("Volver a los resultados"));
    assert!(ui.view.query.is_empty());
    assert_targets(ui.high(), &[224]);
}

#[test]
fn returning_from_a_result_restores_both_file_views_and_their_independent_selections() {
    let mut ui = browse();
    let top = ui.scroll_y;
    assert!(top > 400.);
    for keyboard in [false, true] {
        visit(&mut ui, keyboard);
        sort(&mut ui, SortColumn::Size);
        if keyboard {
            ui.key(Key::ArrowLeft, Modifiers::ALT);
        } else {
            ui.click(tr("Volver a los resultados"), CLICK, PLAIN);
        }
        assert_eq!(ui.view.query, "Clip");
        assert_eq!((ui.view.order.column, ui.view.order.descending), (SortColumn::Name, false));
        assert!((ui.scroll_y - top).abs() <= 1., "saved offset {top}, restored {}", ui.scroll_y);
        let entry = Entry::File(ui.detail.files.iter().position(|f| f.index == 224).unwrap());
        let focused = ui.detail.file_row_id(entry);
        assert!(ui.ctx.memory(|m| m.has_focus(focused)));
        assert_targets(ui.high(), &[101, 224]);
    }

    // Selection operations after returning still extend from the original range anchor.
    ui.key(Key::ArrowUp, Modifiers::SHIFT);
    assert_targets(ui.high(), &[124, 224]);
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("Clip 13".into())], PLAIN);
    assert_eq!(ui.view.query, "Clip 13");
    assert_eq!(ui.view.results.len(), 2);
    assert_eq!(ui.view.selected.len(), 0);
    ui.key(Key::Escape, PLAIN);
    assert_eq!(ui.view.folder, ui.view.tree.as_ref().unwrap().parent(Entry::File(0)));
    assert_eq!((ui.view.order.column, ui.view.order.descending), (SortColumn::Size, true));
    assert!(ui.view.selected.contains(Entry::File(0)) && ui.view.selected.contains(Entry::File(1)));
    assert_eq!(ui.view.selected.len(), 2);
    assert!(ui.center("Trabajo/Notas B.txt").y < ui.center("Trabajo/Notas A.txt").y);
}

#[test]
fn down_from_file_search_waits_for_a_matching_result_and_the_end_of_composition() {
    use egui::ImeEvent;
    let mut ui = Inspector::new();
    let search = egui::Id::new(("buscar-en-torrent", &ui.detail.hash));
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("missing".into())], PLAIN);
    ui.key(Key::ArrowDown, PLAIN);
    assert!(ui.view.results.is_empty());
    assert!(ui.ctx.memory(|m| m.has_focus(search)));
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Ime(ImeEvent::Enabled), Event::Ime(ImeEvent::Preedit("clip".into()))], PLAIN);
    ui.key(Key::ArrowDown, PLAIN);
    assert!(ui.ctx.memory(|m| m.has_focus(search)));
    assert_eq!(ui.view.selected.len(), 0);
    ui.frame(vec![Event::Ime(ImeEvent::Commit("clip".into())), Event::Ime(ImeEvent::Disabled)], PLAIN);
    assert_eq!(ui.view.results.len(), 3);
    ui.key(Key::ArrowDown, PLAIN);
    assert_targets(ui.high(), &[1]);
    ui.key(Key::ArrowRight, PLAIN);
    ui.center(tr("Volver a los resultados"));
    ui.key(Key::ArrowLeft, Modifiers::ALT);
    assert_eq!(ui.view.query, "clip");
    assert_targets(ui.high(), &[1]);
}

#[test]
fn a_delivered_file_shortcut_uses_its_logical_row_owner_before_window_activation() {
    let mut ui = Inspector::with_files(vec![
        tests::file(2, "A/Clip.mkv", 100, Some(0), true),
        tests::file(7, "B/Clip.mkv", 80, Some(0), true),
    ]);
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("Clip".into())], PLAIN);
    ui.native_focus = false;
    ui.key(Key::ArrowRight, PLAIN);
    ui.key(Key::F10, Modifiers::SHIFT);
    let search = egui::Id::new(("buscar-en-torrent", &ui.detail.hash));
    assert!(ui.ctx.memory(|m| m.has_focus(search)));
    assert_eq!(ui.view.query, "Clip");
    assert!(!egui::Popup::is_any_open(&ui.ctx));

    let target = Entry::File(1);
    ui.focus_row(target);
    ui.key(Key::ArrowRight, PLAIN);
    ui.center(tr("Volver a los resultados"));
    assert_eq!(ui.view.folder, ui.view.tree.as_ref().unwrap().parent(target));
    ui.key(Key::ArrowLeft, Modifiers::ALT);
    assert_eq!(ui.view.query, "Clip");
    assert!(ui.ctx.memory(|m| m.has_focus(ui.detail.file_row_id(target))));
    ui.key(Key::F10, Modifiers::SHIFT);
    ui.center(tr("Ir a la carpeta"));
    assert!(egui::Popup::is_any_open(&ui.ctx));
    assert_eq!(ui.view.selected.single(), Some(target));
}

#[test]
fn starting_a_new_search_in_the_visited_folder_or_changing_transfers_discards_the_return() {
    let mut ui = browse();
    visit(&mut ui, true);
    let visited = ui.view.folder;
    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("Notas".into())], PLAIN);
    assert_eq!(ui.view.results.len(), 2);
    ui.key(Key::Escape, PLAIN);
    ui.key(Key::ArrowLeft, Modifiers::ALT);
    assert!(ui.view.query.is_empty());
    assert_eq!(ui.view.folder, visited);
    assert!(!ui.nodes.iter().any(|n| n.label() == Some(tr("Volver a los resultados"))));

    ui.key(Key::F, CTRL);
    ui.frame(vec![Event::Text("Clip 24".into())], PLAIN);
    ui.click("T2/Clip 24.mp4", CLICK, PLAIN);
    visit(&mut ui, false);
    ui.detail.hash = "otro-torrent".into();
    ui.view.update(&ui.detail);
    ui.frame(vec![], PLAIN);
    ui.key(Key::ArrowLeft, Modifiers::ALT);
    assert!(ui.view.query.is_empty());
    assert_eq!((ui.view.folder, ui.view.selected.len()), (0, 0));
    assert!(!ui.nodes.iter().any(|n| n.label() == Some(tr("Volver a los resultados"))));
}

#[tokio::test]
async fn reimporting_the_same_torrent_invalidates_the_visited_result_and_late_reveals() -> anyhow::Result<()> {
    use crate::engine::Engine;
    let root = tempfile::tempdir()?;
    let engine = Engine::new(root.path().join("files"), root.path().join("session"), false).await?;
    let torrent = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let add = || engine.import_prepared(torrent.to_vec(), None, vec![], true, None);
    let id = add().await?.id;
    let detail = || -> anyhow::Result<Detail> {
        let handle = engine.handle(id)?;
        let mut detail = tests::detail();
        detail.id = id;
        detail.hash = handle.info_hash().as_string();
        detail.source = std::sync::Arc::downgrade(&handle);
        detail.files = engine.files(id)?;
        Ok(detail)
    };
    engine.handle(id)?.wait_until_initialized().await?;
    let original = detail()?;
    let ctx = egui::Context::default();
    let mut view = Explorer::default();
    view.update(&original);
    view.query = "clip".into();
    view.change_query(false, &original, false);
    view.selected.replace(Entry::File(0));
    view.remember_results(Entry::File(0));
    view.open_folder(&original, 0, Some(Entry::File(0)), true);
    tests::frame(&ctx, &original, &mut view, vec![]);
    assert!(ctx.memory(|m| m.has_focus(original.file_row_id(Entry::File(0)))));
    let removed = engine.remove_group_confirmed(&[original.transfer_target()], None).await;
    assert!(removed.errors.is_empty());
    assert_eq!(add().await?.id, id);
    engine.handle(id)?.wait_until_initialized().await?;
    let replacement = detail()?;
    assert_eq!(original.hash, replacement.hash);
    assert!(!view.reveal_file(&replacement, 0));
    assert!(view.result_visit.is_some());
    view.update(&replacement);
    tests::frame(&ctx, &replacement, &mut view, vec![]);
    assert!(view.result_visit.is_none() && view.folder_before_search.is_none());
    assert_eq!(view.selected.len(), 0);
    assert!(!view.reveal_file(&original, 0));
    assert!(view.reveal_file(&replacement, 0));
    engine.stop().await;
    Ok(())
}
