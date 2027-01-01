use super::*;

#[test]
fn returning_from_a_files_folder_restores_the_filtered_row_and_viewport() {
    let files = (0..220).map(|i| (PathBuf::from(format!("Disc{i}/Maps/Coast.txt")), 32))
        .chain([("Disc95/Maps/Notes.txt".into(), 2)]).collect::<Vec<_>>();
    let inventory = Inventory::new(MovePreview {
        files: files.into(), locations: Default::default(), source: "Source".into(), destination: "Dest".into(),
        bytes: 7042, cross_volume: false, available: None,
    });
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut list = FileList {
        open: true, order: InventoryOrder::Smallest, query: "coast".into(),
        focus_entry: Some(Entry::File(95)), ..Default::default()
    };
    let bottom = std::cell::Cell::new(300.);
    let draw = |list: &mut FileList, events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360., 340.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| list.show(ui, &inventory, egui::Id::new("search"), bottom.get()));
        }).platform_output.accesskit_update.unwrap()
    };
    let click = |target| vec![egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
    let id = |tree: &TreeUpdate, name: &str| tree.nodes.iter().find(|(_, n)|
        n.label() == Some(name) || n.value() == Some(name)).unwrap_or_else(|| panic!("Missing {name}")).0;
    draw(&mut list, vec![]);
    let before = draw(&mut list, vec![]);
    let source_row = id(&before, "Disc95/Maps/Coast.txt");
    assert_eq!(before.focus, source_row);
    assert!(list.row_stride > CONTROL_HEIGHT);
    assert!(list.window_height(&inventory) >= 200. + 10. * list.row_stride);
    let offset = list.scroll_y;
    assert!(offset > 1000.);
    draw(&mut list, click(source_row));
    let inside = draw(&mut list, vec![]);
    assert_eq!(inside.focus, id(&inside, "Coast.txt"));
    id(&inside, "Notes.txt");
    assert_eq!(list.query, "");
    list.order = InventoryOrder::Largest;
    list.rows = None;
    let folder = draw(&mut list, vec![]);
    draw(&mut list, click(id(&folder, tr("Volver a los resultados"))));
    let after = draw(&mut list, vec![]);
    assert_eq!(after.focus, source_row);
    assert_eq!(list.query, "coast");
    assert!(list.order == InventoryOrder::Smallest && list.folder.is_none());
    assert!((list.scroll_y - offset).abs() < 1., "returned to {} after leaving {offset}", list.scroll_y);
    let row_height = after.nodes.iter().find(|(id, _)| *id == source_row).unwrap().1.bounds().unwrap().height();
    bottom.set(187.);
    draw(&mut list, vec![]);
    let resized = draw(&mut list, vec![]);
    assert_eq!(resized.focus, source_row);
    let bounds = resized.nodes.iter().find(|(id, _)| *id == source_row).unwrap().1.bounds().unwrap();
    assert!((bounds.height() - row_height).abs() <= 1. && bounds.y1 <= f64::from(bottom.get()) + 1.);
    assert!(list.scroll_y > offset + 100.);
    list.query = "disc95 coast".into();
    list.rows = None;
    draw(&mut list, vec![]);
    assert_eq!(list.rows.as_ref().unwrap().len(), 1);
    assert_eq!(list.window_height(&inventory), 280.);
}

#[test]
fn nested_folder_lookups_restore_each_search_and_the_original_flat_list() {
    let inventory = Inventory::new(MovePreview {
        files: [("One/Maps/Coast.txt".into(), 32), ("One/Maps/Sub/Coast.txt".into(), 48),
                ("Two/Maps/Coast.txt".into(), 64)].into(),
        locations: Default::default(), source: "Source".into(), destination: "Dest".into(),
        bytes: 144, cross_volume: false, available: None,
    });
    let mut list = FileList { open: true, ..Default::default() };
    list.reveal(&inventory, 0);
    let first_folder = list.folder;
    assert_eq!(list.back_label(&inventory), tr("Volver a los archivos"));
    list.query = "*.txt".into();
    list.reveal(&inventory, 1);
    assert_eq!(list.back_label(&inventory), tr("Volver a los resultados"));
    list.back(&inventory);
    assert_eq!((list.folder, list.query.as_str(), list.focus_entry), (first_folder, "*.txt", Some(Entry::File(1))));
    list.back(&inventory);
    assert_eq!((list.folder, list.query.as_str(), list.focus_entry), (None, "", Some(Entry::File(0))));
    list.back(&inventory);
    assert!(!list.open);
}

#[tokio::test]
async fn resizing_the_detached_move_dialog_keeps_the_second_result_visible_and_keyboard_active() -> anyhow::Result<()> {
    use egui::accesskit::{Node, NodeId};
    use std::cell::Cell;

    fn control<'a>(tree: &'a TreeUpdate, text: &str) -> (NodeId, &'a Node) {
        tree.nodes.iter().find(|(_, n)| n.label() == Some(text) || n.value() == Some(text))
            .map(|(id, n)| (*id, n)).unwrap_or_else(|| panic!("Missing {text}"))
    }
    fn click(id: NodeId) -> Vec<egui::Event> {
        vec![egui::Event::AccessKitActionRequest(ActionRequest { target: id, action: Action::Click, data: None })]
    }
    fn key(key: Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        [true, false].map(|pressed| egui::Event::Key {
            key, physical_key: Some(key), pressed, repeat: false, modifiers,
        }).into()
    }

    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let mut review = MoveReview::new(transfer(&desktop).await?, "Atlas".into(), "Source".into(), "Target".into());
    let south = "Sur/Mapas/Costa.txt";
    review.inspection = Inspection::Ready(Inventory::new(MovePreview {
        files: [("Norte/Mapas/Costa.txt".into(), 2048), (south.into(), 1024),
            ("Sur/Mapas/Canal sur.txt".into(), 8), ("Notas.txt".into(), 128)].into(),
        locations: Default::default(), source: "Source".into(), destination: "Target".into(),
        bytes: 3208, cross_volume: false, available: None,
    }));
    library.dialog = Some(Dialog::Move(review));
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    let child_size = Rc::new(Cell::new(vec2(360., 325.)));
    let child_events = Rc::new(RefCell::new(Vec::new()));
    let child_frame = Rc::new(RefCell::new(None));
    let size = child_size.clone();
    let events = child_events.clone();
    let frame = child_frame.clone();
    Context::set_immediate_viewport_renderer(move |ctx, mut child| {
        let rect = Rect::from_min_size(egui::Pos2::ZERO, size.get());
        let mut input = egui::RawInput {
            screen_rect: Some(rect), viewport_id: child.ids.this, events: events.take(), ..Default::default()
        };
        let viewport = input.viewports.entry(child.ids.this).or_default();
        viewport.parent = Some(egui::ViewportId::ROOT);
        viewport.inner_rect = Some(rect);
        frame.replace(ctx.run(input, |ctx| (child.viewport_ui_cb)(ctx)).platform_output.accesskit_update);
    });
    let mut detached = false;
    let mut draw = |mut events| {
        if detached { child_events.replace(std::mem::take(&mut events)); }
        let root = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(720., 450.))), events, ..Default::default()
        }, |ctx| library.show_dialog(ctx, &desktop));
        if let Some(tree) = child_frame.take() {
            detached = true;
            tree
        } else {
            assert!(!detached, "the native child closed during the edit");
            root.platform_output.accesskit_update.unwrap()
        }
    };
    draw(vec![]);
    let attached = draw(vec![]);
    draw(click(control(&attached, tr("Separar diálogo en una ventana")).0));
    draw(vec![]);
    draw(vec![]);
    draw(key(Key::F, egui::Modifiers::COMMAND));
    draw(vec![]);
    draw(vec![egui::Event::Text("costa.txt".into())]);
    let results = draw(vec![]);
    draw(click(control(&results, tr("Ordenar archivos")).0));
    let menu = draw(vec![]);
    draw(click(control(&menu, tr("Mayor tamaño primero")).0));
    let sorted = draw(vec![]);
    let north = control(&sorted, "Norte/Mapas/Costa.txt").1.bounds().unwrap();
    assert!(control(&sorted, south).1.bounds().unwrap().y0 >= north.y1 - 1.);
    draw(click(control(&sorted, south).0));
    let inside = draw(vec![]);
    control(&inside, "Canal sur.txt");
    draw(click(control(&inside, tr("Volver a los resultados")).0));
    draw(vec![]);
    let tall = draw(vec![]);
    let (source, row) = control(&tall, south);
    assert_eq!(tall.focus, source);
    let full_height = row.bounds().unwrap().height();
    assert!(full_height >= 38.);
    for h in [222., 325., 222.] {
        child_size.set(vec2(360., h));
        draw(vec![]);
        let resized = draw(vec![]);
        let (current, row) = control(&resized, south);
        assert_eq!(resized.focus, current, "focus should follow the file when its layout changes at {h}");
        let bounds = row.bounds().unwrap();
        let footer = control(&resized, tr("Programar traslado")).1.bounds().unwrap();
        let back = control(&resized, tr("Volver al resumen")).1.bounds().unwrap();
        let search = control(&resized, tr("Buscar en los archivos")).1.bounds().unwrap();
        assert_eq!(back.y1 <= search.y0, h < 260., "both native header layouts must run");
        assert!((bounds.height() - full_height).abs() <= 1. && bounds.y0 >= search.y1 &&
            bounds.y1 <= footer.y0 && footer.y1 <= f64::from(h),
            "focused row {bounds:?}, expected height {full_height}, footer {footer:?}, window {h}");
    }
    draw(key(Key::Enter, egui::Modifiers::NONE));
    let location = draw(vec![]);
    control(&location, "Canal sur.txt");
    assert_eq!(location.focus, control(&location, "Costa.txt").0);
    Ok(())
}

fn inventory_key(key: Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    [true, false].map(|pressed| egui::Event::Key {
        key, physical_key: Some(key), pressed, repeat: false, modifiers,
    }).into()
}

fn keyboard_frame(ctx: &Context, library: &mut LibraryUi, desktop: &Arc<Desktop>, events: Vec<egui::Event>) -> TreeUpdate {
    let render = |library: &mut LibraryUi, events| ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000., 680.))), events, ..Default::default()
    }, |ctx| library.show_dialog(ctx, desktop)).platform_output.accesskit_update.unwrap();
    render(library, events);
    render(library, vec![]);
    render(library, vec![])
}

fn focused_inventory_control(tree: &TreeUpdate) -> &egui::accesskit::Node {
    &tree.nodes.iter().find(|(id, _)| *id == tree.focus).expect("focused inventory control").1
}

async fn open_keyboard_inventory(desktop: &Arc<Desktop>, library: &mut LibraryUi, files: Vec<(PathBuf, u64)>)
    -> anyhow::Result<(Context, usize)>
{
    let target = transfer(desktop).await?;
    let id = target.id;
    let mut review = MoveReview::new(target, "Atlas".into(), "Source".into(), "Target".into());
    review.inspection = Inspection::Ready(Inventory::new(MovePreview {
        bytes: files.iter().map(|(_, bytes)| bytes).sum(), files: files.into(), locations: Default::default(),
        source: "Source".into(), destination: "Target".into(), cross_volume: false, available: None,
    }));
    library.dialog = Some(Dialog::Move(review));
    let ctx = Context::default();
    ctx.enable_accesskit();
    keyboard_frame(&ctx, library, desktop, vec![]);
    let tree = keyboard_frame(&ctx, library, desktop, inventory_key(Key::F, egui::Modifiers::COMMAND));
    assert_eq!(focused_inventory_control(&tree).label(), Some(tr("Buscar en los archivos")));
    Ok((ctx, id))
}

#[tokio::test]
async fn keyboard_search_pages_and_arrows_follow_the_filtered_files_across_a_virtual_inventory() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let path = |i| format!("Atlas/{i:03}/Costa.txt");
    let mut files = vec![("000 sin coincidencia.flac".into(), 1)];
    files.extend((0..240).map(|i| (PathBuf::from(path(i)), 1024 + i as u64)));
    files.push(("Atlas/239/Canal sur.txt".into(), 2048));
    let (ctx, id) = open_keyboard_inventory(&desktop, &mut library, files).await?;
    let mut draw = |events| keyboard_frame(&ctx, &mut library, &desktop, events);
    let down = || inventory_key(Key::ArrowDown, egui::Modifiers::NONE);
    let mut typed = vec![egui::Event::Text("Costa.txt".into())];
    typed.extend(down());
    let first = draw(typed);
    let row_height = focused_inventory_control(&first).bounds().unwrap().height();
    let top = focused_inventory_control(&first).bounds().unwrap().y0;
    assert!(row_height >= 38.);
    let check_row = |tree: &TreeUpdate, i| {
        let row = focused_inventory_control(tree);
        assert_eq!(row.label(), Some(path(i).as_str()));
        let bounds = row.bounds().unwrap();
        let (_, footer) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Programar traslado"))).unwrap();
        assert!((bounds.height() - row_height).abs() <= 1. && bounds.y0 >= top - 1. &&
            bounds.y1 <= footer.bounds().unwrap().y0, "row {i} clipped: {bounds:?}");
    };
    check_row(&first, 0);
    let first_index = first.focus;
    let search = draw(inventory_key(Key::ArrowUp, egui::Modifiers::NONE));
    assert_eq!(focused_inventory_control(&search).label(), Some(tr("Buscar en los archivos")));
    assert_eq!(focused_inventory_control(&search).value(), Some("Costa.txt"));
    check_row(&draw(down()), 0);
    check_row(&draw(down()), 1);
    check_row(&draw(inventory_key(Key::ArrowUp, egui::Modifiers::NONE)), 0);

    let paged = draw(inventory_key(Key::PageDown, egui::Modifiers::NONE));
    let label = focused_inventory_control(&paged).label().unwrap();
    let page: usize = label.strip_prefix("Atlas/").unwrap().split('/').next().unwrap().parse()?;
    let complete_rows = |tree: &TreeUpdate| tree.nodes.iter().filter(|(_, n)| {
        n.label().is_some_and(|s| s.starts_with("Atlas/")) &&
            n.bounds().is_some_and(|r| r.height() >= row_height - 1.)
    }).count();
    let visible_rows = complete_rows(&first);
    let end_geometry = |tree: &TreeUpdate| {
        check_row(tree, 239);
        let (_, footer) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Programar traslado"))).unwrap();
        let gap = footer.bounds().unwrap().y0 - focused_inventory_control(tree).bounds().unwrap().y1;
        assert!(gap >= 0. && gap < row_height, "unused space between the last result and the footer: {gap}");
        (complete_rows(tree), gap)
    };
    assert!(page >= 2 && page.abs_diff(visible_rows) <= 1, "page {page}, fully visible rows {visible_rows}");
    check_row(&paged, page);
    check_row(&draw(inventory_key(Key::PageUp, egui::Modifiers::NONE)), 0);
    let end = draw(inventory_key(Key::End, egui::Modifiers::NONE));
    check_row(&end, 239);
    let end_index = end.focus;
    assert!(end.nodes.iter().all(|(id, _)| *id != first_index), "the unpainted first row should be virtualized");
    check_row(&draw(down()), 239);
    check_row(&draw(inventory_key(Key::ArrowUp, egui::Modifiers::NONE)), 238);
    check_row(&draw(inventory_key(Key::Home, egui::Modifiers::NONE)), 0);
    check_row(&draw(inventory_key(Key::End, egui::Modifiers::NONE)), 239);
    let before_reveal = end_geometry(&draw(vec![]));
    let folder = draw(inventory_key(Key::Enter, egui::Modifiers::NONE));
    let leaf = focused_inventory_control(&folder);
    assert!(leaf.value() == Some("Costa.txt") || leaf.label() == Some("Costa.txt"));
    assert!(folder.nodes.iter().any(|(_, n)| n.label() == Some("Canal sur.txt") || n.value() == Some("Canal sur.txt")));
    let returned = draw(inventory_key(Key::ArrowLeft, egui::Modifiers::ALT));
    check_row(&returned, 239);
    assert_eq!(returned.focus, end_index);
    let after_return = end_geometry(&draw(vec![]));
    assert_eq!(before_reveal.0, after_return.0, "return changed the number of complete rows");
    assert!((after_return.1 - before_reveal.1).abs() <= 1.,
        "return moved the last result relative to the footer: {before_reveal:?} -> {after_return:?}");
    assert!(desktop.engine.folder_status(id)?.pending_token.is_none());
    Ok(())
}

#[tokio::test]
async fn root_inventory_keyboard_reads_sizes_without_activating_files_or_scheduling_a_move() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let files = (0..180).map(|i| (PathBuf::from(format!("Mapa {i:03}.txt")), 1024 + i)).collect();
    let (ctx, id) = open_keyboard_inventory(&desktop, &mut library, files).await?;
    let mut draw = |events| keyboard_frame(&ctx, &mut library, &desktop, events);
    let down = || inventory_key(Key::ArrowDown, egui::Modifiers::NONE);
    let first = draw(down());
    let label = focused_inventory_control(&first);
    assert_eq!(label.role(), Role::Label);
    assert!(label.value() == Some("Mapa 000.txt") || label.label() == Some("Mapa 000.txt"));
    assert_eq!(label.description(), Some(bytes(1024).as_str()));
    assert!(!label.supports_action(Action::Click));
    let last = draw(inventory_key(Key::End, egui::Modifiers::NONE));
    let label = focused_inventory_control(&last);
    assert!(label.value() == Some("Mapa 179.txt") || label.label() == Some("Mapa 179.txt"));
    assert_eq!(label.description(), Some(bytes(1203).as_str()));
    let idle = draw(inventory_key(Key::Enter, egui::Modifiers::NONE));
    assert_eq!(idle.focus, last.focus);
    assert!(idle.nodes.iter().any(|(_, n)| n.label() == Some(tr("Volver al resumen"))));
    assert!(desktop.engine.folder_status(id)?.pending_token.is_none());
    draw(inventory_key(Key::Home, egui::Modifiers::NONE));
    let search = draw(inventory_key(Key::ArrowUp, egui::Modifiers::NONE));
    assert_eq!(focused_inventory_control(&search).label(), Some(tr("Buscar en los archivos")));
    let mut events = vec![egui::Event::Text("sin resultados".into())];
    events.extend(down());
    let empty = draw(events);
    assert_eq!(empty.focus, search.focus);
    assert!(empty.nodes.iter().any(|(_, n)| n.value() == Some(tr("Ningún archivo coincide.")) ||
        n.label() == Some(tr("Ningún archivo coincide."))));
    assert_eq!(draw(down()).focus, search.focus);
    assert!(matches!(&library.dialog, Some(Dialog::Move(review)) if review.list.locations.is_empty()));
    Ok(())
}

#[tokio::test]
async fn move_search_respects_ime_and_caret_keys_and_the_open_sort_menu() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let files = vec![("Norte/Costa.txt".into(), 1024), ("Sur/Costa.txt".into(), 2048),
        ("Sur/Canal.txt".into(), 4096)];
    let (ctx, id) = open_keyboard_inventory(&desktop, &mut library, files).await?;
    let mut draw = |events| keyboard_frame(&ctx, &mut library, &desktop, events);
    let down = || inventory_key(Key::ArrowDown, egui::Modifiers::NONE);
    let find = || inventory_key(Key::F, egui::Modifiers::COMMAND);
    let search = tr("Buscar en los archivos");
    draw(vec![egui::Event::Ime(egui::ImeEvent::Enabled), egui::Event::Ime(egui::ImeEvent::Preedit("Cost".into()))]);
    assert_eq!(focused_inventory_control(&draw(down())).label(), Some(search));
    let mut commit = vec![egui::Event::Ime(egui::ImeEvent::Commit("Costa".into()))];
    commit.extend(down());
    let committed = draw(commit);
    assert_eq!(focused_inventory_control(&committed).label(), Some(search));
    assert_eq!(focused_inventory_control(&committed).description(),
        Some(tr("Busca por nombre, carpeta o extensión. Pulsa ↓ para recorrer los resultados.")));
    assert_eq!(focused_inventory_control(&committed).value(), Some("Costa"));
    draw(vec![egui::Event::Ime(egui::ImeEvent::Disabled)]);
    assert_eq!(focused_inventory_control(&draw(down())).label(), Some("Norte/Costa.txt"));
    draw(find());
    let replaced = draw(vec![egui::Event::Text("Canal".into())]);
    assert_eq!(focused_inventory_control(&replaced).value(), Some("Canal"));
    assert!(replaced.nodes.iter().any(|(_, n)| n.label() == Some("Sur/Canal.txt")));
    draw(inventory_key(Key::ArrowLeft, egui::Modifiers::NONE));
    let edited = draw(vec![egui::Event::Text("X".into())]);
    assert_eq!(focused_inventory_control(&edited).value(), Some("CanaXl"));
    draw(find());
    let restored = draw(vec![egui::Event::Text("Costa".into())]);
    let (sort, _) = restored.nodes.iter().find(|(_, n)| n.label() == Some(tr("Ordenar archivos"))).unwrap();
    draw(vec![egui::Event::AccessKitActionRequest(ActionRequest { target: *sort, action: Action::Click, data: None })]);
    let menu = draw(down());
    assert!(egui::Popup::is_any_open(&ctx));
    assert!(menu.nodes.iter().any(|(_, n)| n.label() == Some(tr("Mayor tamaño primero"))));
    let closed = draw(inventory_key(Key::Escape, egui::Modifiers::NONE));
    assert!(!egui::Popup::is_any_open(&ctx));
    assert!(closed.nodes.iter().any(|(_, n)| n.label() == Some(search) && n.value() == Some("Costa")));
    assert!(closed.nodes.iter().any(|(_, n)| n.label() == Some("Sur/Costa.txt")));
    assert!(desktop.engine.folder_status(id)?.pending_token.is_none());
    Ok(())
}

#[test]
fn delivered_page_keys_follow_internal_focus_after_viewport_deactivation_in_both_file_lists() {
    use crate::library_ui::dialogs::media_choice::MediaChoice;
    use egui::accesskit::NodeId;

    let paths: Vec<_> = (0..48).map(|n| format!("Films/Scene {n:02}.mkv")).collect();
    let inventory = Inventory::new(MovePreview {
        files: paths.iter().map(|path| (PathBuf::from(path), 1024)).collect::<Vec<_>>().into(), bytes: 48 * 1024,
        locations: Default::default(), source: "Source".into(), destination: "Target".into(), cross_volume: false, available: None,
    });
    for playback in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut list = FileList { open: true, ..Default::default() };
        let mut picker = MediaChoice::new(paths.iter().enumerate().map(|(index, path)| {
            PreviewFile { index, path: path.clone(), bytes: 1024 }
        }).collect());
        let caption = |n: usize| {
            if playback { tf("Reproducir {0}", &[&paths[n]]) } else { paths[n].clone() }
        };
        let draw_control = "Control de otra superficie";
        let mut draw = |focused, events| {
            let mut received_outside = false;
            let output = ctx.run(egui::RawInput {
                focused, events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(410., 360.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let other = ui.button(draw_control);
                    if playback {
                        assert!(picker.controls(ui, 244., false).is_none());
                    } else {
                        list.show(ui, &inventory, egui::Id::new("search-files"), 290.);
                    }
                    if ui.memory(|m| m.has_focus(other.id)) {
                        received_outside |= ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::PageDown));
                    }
                });
            });
            (output.platform_output.accesskit_update.unwrap(), received_outside)
        };
        let get_id = |tree: &TreeUpdate, label: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().0;
        let focus = |id: NodeId| vec![egui::Event::AccessKitActionRequest(ActionRequest { target: id, action: Action::Focus, data: None })];
        draw(true, vec![]);
        let (tree, _) = draw(true, vec![]);
        let first = get_id(&tree, &caption(0));
        draw(true, focus(first));
        assert_eq!(draw(true, vec![]).0.focus, first);
        assert_eq!(draw(false, vec![]).0.focus, first, "deactivation alone should not advance the list");
        draw(false, inventory_key(Key::PageDown, egui::Modifiers::NONE));
        assert!(!ctx.input(|i| i.focused));
        draw(false, vec![]);
        let (page, _) = draw(false, vec![]);
        let label = focused_inventory_control(&page).label().unwrap();
        let next = (0..paths.len()).find(|&n| caption(n) == label).unwrap();
        assert!((2..paths.len() - 1).contains(&next), "expected a page of rows, got {next} (playback={playback})");
        assert_eq!(draw(false, vec![]).0.focus, page.focus, "an empty pass should not repeat a delivered key");
        draw(false, inventory_key(Key::PageUp, egui::Modifiers::NONE));
        draw(false, vec![]);
        let (returned, _) = draw(false, vec![]);
        assert_eq!(returned.focus, first);
        let outside = get_id(&returned, draw_control);
        draw(false, focus(outside));
        assert_eq!(draw(false, vec![]).0.focus, outside);
        let (still_outside, handled) = draw(false, inventory_key(Key::PageDown, egui::Modifiers::NONE));
        assert!(handled, "a list consumed a key belonging to another control (playback={playback})");
        assert_eq!(still_outside.focus, outside);
        assert_eq!(draw(false, vec![]).0.focus, outside);
    }
}
