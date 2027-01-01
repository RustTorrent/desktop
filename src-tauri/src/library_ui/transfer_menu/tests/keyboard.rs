use super::*;
use egui::{Event, Modifiers, accesskit::TreeUpdate};

fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
}

fn tap(keycode: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false].map(|pressed| key(keycode, pressed, modifiers)).into()
}

#[test]
fn opening_the_folder_is_a_fresh_shortcut_on_the_focused_row() {
    let ctx = Context::default();
    let row = egui::Id::new("transfer-folder");
    let search = egui::Id::new("filter");
    let frame = |events, modifiers| {
        let mut action = None;
        let _ = ctx.run(egui::RawInput { events, modifiers, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut String::new()).id(search));
                let (_, rect) = ui.allocate_space(vec2(240., 32.));
                let response = ui.interact(rect, row, egui::Sense::click());
                action = row_action(&response, None);
            });
        });
        action
    };
    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    let enter = || key(Key::Enter, true, ctrl);
    frame(vec![], Modifiers::NONE);
    ctx.memory_mut(|m| m.request_focus(row));
    frame(vec![], Modifiers::NONE);
    assert_eq!(frame(vec![enter()], ctrl), Some(RowAction::Advanced(Command::Folder)));
    assert!(!matches!(frame(vec![enter()], ctrl), Some(RowAction::Advanced(_) | RowAction::Play)));
    frame(vec![key(Key::Enter, false, ctrl)], ctrl);
    ctx.memory_mut(|m| m.request_focus(search));
    frame(vec![], Modifiers::NONE);
    assert_eq!(frame(vec![enter()], ctrl), None);
}

#[test]
fn a_single_transfer_can_outgrow_the_remembered_group_menu_width() {
    let ctx = Context::default();
    for height in [470., 720.] {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., height))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                layout(ui);
                // Simulate a keyboard reopen after the narrower group menu.
                // Use the longest shipped folder caption regardless of locale.
                ui.set_width(250.);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                let target = ui.spacing().interact_size.y;
                let folder = command(ui, Icon::Folder, true,
                    "Ouvrir le dossier de téléchargement", Some("Ctrl+Entrée"));
                assert!(folder.rect.width() > 250.);
                assert_eq!(folder.rect.height(), target);
                let files = command(ui, Icon::Files, true, "Choisir les fichiers…", None);
                assert_eq!(files.rect.height(), target);
                assert!(files.rect.top() >= folder.rect.bottom());
            });
        });
    }
}

#[tokio::test]
async fn direct_file_commands_keep_their_slots_and_target_while_details_load() -> anyhow::Result<()> {
    use egui::accesskit::{Action, ActionRequest};
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let torrent = engine.import_prepared(metadata("Atlas.txt", false), None, vec![], true, None).await?;
    engine.handle(torrent.id)?.wait_until_initialized().await?;
    library.rows = engine.list();
    library.select(torrent.id);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &LibraryUi, events| {
        let row = library.rows.iter().find(|r| r.id == torrent.id).unwrap();
        let mut menu = OpenMenu::capture(egui::Id::new("single"), engine, row, &[row], None);
        let mut chosen = None;
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                layout(ui);
                chosen = library.single_menu(ui, engine, row, None, false, &mut None, &mut menu);
            });
        });
        assert!(output.platform_output.commands.iter().all(|c| !matches!(c, OutputCommand::CopyText(_))));
        (output.platform_output.accesskit_update.unwrap(), chosen)
    };
    let labels = [tr("Abrir carpeta de descarga"), tr("Elegir archivos…")];
    let (pending, _) = render(&library, vec![]);
    library.refresh(&ctx, &desktop);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.reading {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    let detail = library.detail.as_ref().unwrap();
    let path = detail.folder.path.to_string_lossy();
    let (tree, _) = render(&library, vec![]);
    for (label, command) in labels.into_iter().zip([Command::Folder, Command::Files]) {
        let (_, loading) = pending.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap();
        let (id, ready) = tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap();
        assert!(loading.is_disabled() && !ready.is_disabled());
        assert_eq!(loading.bounds(), ready.bounds());
        if command == Command::Folder {
            assert!(loading.description().is_none());
            assert_eq!(ready.description(), Some(path.as_ref()));
            assert_eq!(ready.keyboard_shortcut(), Some("Ctrl+Enter"));
        }
        let activate = egui::Event::AccessKitActionRequest(ActionRequest {
            target: *id, action: Action::Click, data: None,
        });
        // Observe the requested command before the OS integration runs.
        assert_eq!(render(&library, vec![activate]).1, Some(RowAction::Advanced(command)));
    }
    engine.stop().await;
    Ok(())
}

fn focused(tree: &TreeUpdate) -> Option<&str> {
    tree.nodes.iter().find(|(id, _)| *id == tree.focus)
        .and_then(|(_, node)| node.label())
        .map(|label| label.trim_end_matches(" ⏵"))
}

#[tokio::test]
async fn a_new_wait_retires_the_open_command_and_its_toolbar_target() -> anyhow::Result<()> {
    exercise_wait_rearm(false).await
}

#[tokio::test]
async fn group_pause_cancels_only_the_monitor_shown_when_the_command_was_pressed() -> anyhow::Result<()> {
    exercise_wait_rearm(true).await
}

#[tokio::test]
async fn download_now_follows_the_slot_owner_in_the_toolbar_and_row_menu() -> anyhow::Result<()> {
    use egui::accesskit::{Action, ActionRequest, Role};
    let sizes = [vec2(680., 470.), vec2(1120., 720.)];
    for (size, menu) in sizes.into_iter().flat_map(|size| [(size, false), (size, true)]) {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = four_transfers(temp.path()).await?;
        let engine = &desktop.engine;
        engine.set_queue_limit(2).await?;
        // Changing the private flag gives the two identically named torrents different hashes.
        let mut targets = Vec::new();
        for (name, private) in [("Atlas.txt", false), ("Atlas.txt", true), ("Tide.txt", false)] {
            let added = engine.import_prepared(metadata(name, private), None, vec![], false, None).await?;
            let handle = engine.handle(added.id)?;
            handle.wait_until_initialized().await?;
            targets.push(TransferTarget::from_handle(&handle));
        }
        let [first, second, waiting] = targets.as_slice() else { unreachable!() };
        library.rows = engine.list();
        for (target, alias) in [(first, "North"), (second, "South")] {
            library.nav.edit(temp.path(), &library.rows, categories::Edit::Alias {
                id: target.id, hash: target.hash.clone(), name: alias.into(),
            })?;
        }
        library.select(waiting.id);
        let row = transfer_viewport::row_id(library.rows.iter().find(|r| r.id == waiting.id).unwrap());
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |library: &mut LibraryUi, events, modifiers| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                events, modifiers, ..Default::default()
            }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
        };
        let button = |tree: &TreeUpdate, alias: &str| {
            let column = menu.then(|| tree.nodes.iter()
                .find(|(_, n)| n.label() == Some(tr("Quitar transferencia…")))
                .expect("missing transfer menu").1.bounds().unwrap().x0);
            let (id, node) = tree.nodes.iter().find(|(_, node)| {
                node.role() == Role::Button && node.label() == Some(tr("Descargar ahora"))
                    && node.bounds().is_some_and(|r| column.map_or(r.y1 <= 48., |x| (r.x0 - x).abs() <= 1.))
            }).expect("missing Download now");
            assert!(!node.is_disabled());
            assert_eq!(node.description(), Some(tf("Volverá a la cola «{0}»", &[&alias]).as_str()));
            (*id, node.bounds().unwrap())
        };
        let click = |target| vec![Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
        let none = Modifiers::NONE;
        render(&mut library, vec![], none);
        if menu {
            ctx.memory_mut(|m| m.request_focus(row));
            render(&mut library, vec![], none);
            render(&mut library, tap(Key::F10, Modifiers::SHIFT), Modifiers::SHIFT);
        }
        let (old, bounds) = button(&render(&mut library, vec![], none), "South");
        // Change the last active slot while the list still has its old snapshot.
        engine.move_queue_selection(std::slice::from_ref(first), QueueMove::Last).await?;
        let (fresh, after) = button(&render(&mut library, click(old), none), "North");
        assert_ne!(old, fresh);
        assert_eq!(bounds, after);
        assert!(!library.busy && engine.is_queued(&waiting.hash));
        assert!(!first.resolve(engine)?.is_paused() && !second.resolve(engine)?.is_paused());
        render(&mut library, click(fresh), none);
        tokio::time::timeout(Duration::from_secs(5), async {
            while library.busy {
                tokio::task::yield_now().await;
                library.apply_events(&ctx, &desktop);
            }
        }).await?;
        assert!(library.error.is_none(), "{:?}", library.error);
        assert!(engine.is_queued(&first.hash) && first.resolve(engine)?.is_paused());
        assert!(!waiting.resolve(engine)?.is_paused() && !second.resolve(engine)?.is_paused());
        engine.stop().await;
    }
    Ok(())
}

async fn exercise_wait_rearm(grouped: bool) -> anyhow::Result<()> {
    use crate::engine::{ImportAttempt, import_space::ImportApproval};
    use egui::accesskit::{Action, ActionRequest, Role};
    let temp = tempfile::tempdir()?;
    let (desktop, _) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let data = metadata("Tide.txt", false);
    let preview = crate::imports::preview(&data).map_err(anyhow::Error::msg)?;
    let approval = ImportApproval {
        demand: Arc::new(preview.layout.demand(&[0].into())),
        layout: Arc::new(preview.layout), allow_reuse: false, paused_for_space: true,
    };
    let ImportAttempt::Added(added) = engine.import_reviewed(
        data, None, vec![], true, None, Default::default(), Some(approval)
    ).await? else { panic!("expected a paused transfer") };
    let handle = engine.handle(added.id)?;
    handle.wait_until_initialized().await?;
    let hash = handle.info_hash().as_string();
    let manual = if grouped {
        let other = engine.import_prepared(metadata("Shore.txt", false), None, vec![], true, None).await?;
        let paused = engine.handle(other.id)?;
        paused.wait_until_initialized().await?;
        Some(paused)
    } else { None };
    let mut library = LibraryUi::new();
    library.rows = engine.list();
    library.select(added.id);
    if let Some(paused) = &manual {
        library.transfers.hashes.insert(paused.info_hash().as_string());
        assert_eq!(library.group_actions(), (2, false, true));
    }
    let row = transfer_viewport::row_id(library.rows.iter().find(|r| r.id == added.id).unwrap());
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events, modifiers| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            events, modifiers, ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let caption = if grouped { tr("Pausar selección") } else { tr("Cancelar espera") };
    let toolbar = |tree: &TreeUpdate| {
        tree.nodes.iter().find(|(_, node)| node.role() == Role::Button
            && node.label() == Some(caption) && node.bounds().is_some_and(|b| b.y1 <= 48.))
            .expect("missing toolbar command").0
    };
    let none = Modifiers::NONE;
    let first = engine.space_waits.register_resume(added.id, &hash)?.unwrap();
    let button = toolbar(&render(&mut library, vec![], none));
    if let Some(paused) = &manual {
        assert_eq!(library.group_actions(), (2, true, true));
        assert_eq!(library.group_targets(true), [(added.id, hash.clone())]);
        assert_eq!(library.group_targets(false), [(paused.id(), paused.info_hash().as_string())]);
    }
    ctx.memory_mut(|m| m.request_focus(row));
    render(&mut library, vec![], none);
    render(&mut library, tap(Key::F10, Modifiers::SHIFT), Modifiers::SHIFT);
    assert_eq!(focused(&render(&mut library, vec![], none)), Some(caption));
    engine.space_waits.cancel(added.id, &hash);
    let second = engine.space_waits.register_resume(added.id, &hash)?.unwrap();
    assert!(first.cancel.is_cancelled());
    let latest = render(&mut library, tap(Key::Enter, none), none);
    assert!(!egui::Popup::is_any_open(&ctx));
    let current = toolbar(&latest);
    assert_ne!(button, current);
    let click = |target| vec![Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
    render(&mut library, click(button), none);
    assert!(!library.busy && !second.cancel.is_cancelled());
    render(&mut library, click(current), none);
    tokio::time::timeout(Duration::from_secs(5), second.cancel.cancelled()).await?;
    assert!(handle.is_paused() && handle.needs_space_review());
    if let Some(paused) = manual {
        assert!(paused.is_paused());
        render(&mut library, vec![], none);
        assert_eq!(library.group_actions(), (2, false, true));
    }
    engine.stop().await;
    Ok(())
}

async fn exercise_submenu(
    title: &'static str,
    ready: bool,
    [first, second, last]: [&'static str; 3],
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, _) = four_transfers(temp.path()).await?;
    let torrent = desktop.engine.import_prepared(metadata("Atlas.txt", false), None, vec![], true, None).await?;
    let none = Modifiers::NONE;
    let shift = Modifiers::SHIFT;
    for (activation, size) in [(Key::Enter, vec2(680., 470.)), (Key::Space, vec2(1120., 720.))] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        library.rows = desktop.engine.list();
        library.select(torrent.id);
        // Activating the first Inspect command by mistake would switch this tab.
        library.tab = Tab::Trackers;
        if ready {
            library.refresh(&ctx, &desktop);
            tokio::time::timeout(Duration::from_secs(5), async {
                while library.reading {
                    tokio::task::yield_now().await;
                    library.apply_events(&ctx, &desktop);
                }
            }).await?;
            assert!(library.detail.is_some());
        }
        let row = transfer_viewport::row_id(&library.rows[0]);
        let render = |library: &mut LibraryUi, events, modifiers| {
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                events, modifiers, ..Default::default()
            }, |ctx| library.workspace(ctx, &desktop)).platform_output;
            // Observe egui output on the key frame as well as the repaint. With
            // details pending, Advanced initially focuses Copy name.
            assert!(!output.commands.iter().any(|c| matches!(c, OutputCommand::CopyText(_))),
                "{title}: {activation:?} wrote to the clipboard");
            assert_eq!(library.tab, Tab::Trackers);
            assert_eq!(library.selected, Some(torrent.id));
            assert!(!library.busy && library.dialog.is_none() && library.error.is_none());
            output.accesskit_update.unwrap()
        };
        render(&mut library, vec![], none);
        ctx.memory_mut(|m| m.request_focus(row));
        render(&mut library, vec![], none);
        render(&mut library, tap(Key::F10, shift), shift);
        let mut tree = render(&mut library, vec![], none);
        for _ in 0..12 {
            if focused(&tree) == Some(tr(title)) { break; }
            render(&mut library, tap(Key::Tab, none), none);
            tree = render(&mut library, vec![], none);
        }
        assert_eq!(focused(&tree), Some(tr(title)));
        // egui derives repeat from successive key-down events without a release.
        for pressed in [true, true, true, false] {
            render(&mut library, vec![key(activation, pressed, none)], none);
            let tree = render(&mut library, vec![], none);
            assert_eq!(focused(&tree), Some(tr(first)), "{title}: held {activation:?}");
            assert!(egui::Popup::is_any_open(&ctx));
        }
        for (keycode, modifiers, expected) in [
            (Key::Tab, shift, last),
            (Key::Tab, none, first),
            (Key::Tab, none, second),
            (Key::End, none, last),
            (Key::Home, none, first),
        ] {
            render(&mut library, tap(keycode, modifiers), modifiers);
            let tree = render(&mut library, vec![], none);
            assert_eq!(focused(&tree), Some(tr(expected)), "{title}: {keycode:?} {modifiers:?}");
            assert!(egui::Popup::is_any_open(&ctx));
        }
        render(&mut library, tap(Key::Escape, none), none);
        render(&mut library, vec![], none);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(ctx.memory(|m| m.has_focus(row)));
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn inspect_ignores_held_activation_and_wraps_until_escape() -> anyhow::Result<()> {
    exercise_submenu("Ver detalles", false, ["Archivos", "Pares", "Piezas"]).await
}

#[tokio::test]
async fn advanced_skips_pending_commands_without_copying_on_repeat() -> anyhow::Result<()> {
    exercise_submenu("Opciones avanzadas", false, [
        "Copiar nombre", "Copiar info hash", "Cambiar nombre en la biblioteca…",
    ]).await
}

#[tokio::test]
async fn advanced_ignores_held_activation_without_moving_the_download() -> anyhow::Result<()> {
    exercise_submenu("Opciones avanzadas", true, [
        "Mover descarga…", "Recuperar desde otra carpeta…", "Cambiar nombre en la biblioteca…",
    ]).await
}

#[tokio::test]
async fn folder_shortcut_and_file_copy_are_bound_to_the_download_instance() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let bytes = metadata("Carpeta [01].txt", true);
    let id = engine.add_bytes(bytes.clone()).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    library.rows = engine.list();
    library.select(id);
    let ctx = Context::default();
    assert!(library.detail.is_none());
    let pending = library.folder_before_details(engine).unwrap();
    let folder = inspector::FolderLocation::Download(String::new());
    assert_eq!(folder.resolve(engine, &pending)?.as_ref(), engine.folder_status(id)?.path);
    library.transfers.hashes.insert("other".into());
    assert!(library.folder_before_details(engine).is_none());
    library.select(id);
    library.refresh(&ctx, &desktop);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.reading {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    assert!(library.detail.is_some() && library.folder_before_details(engine).is_none());
    let copy = |library: &mut LibraryUi, location: bool| {
        let out = ctx.run(Default::default(), |ctx| {
            if location {
                library.advanced_command(ctx, &desktop, Command::CopyLocation);
            } else {
                let action = inspector::Action::CopyEntries("Datos/Mapa.csv".into(), CopyNotice::RelativePaths(1));
                library.inspector_action(ctx, &desktop, action, false, &[], None);
            }
        });
        out.platform_output.commands.into_iter().filter_map(|cmd| match cmd {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        }).collect::<Vec<_>>()
    };
    assert_eq!(copy(&mut library, false), ["Datos/Mapa.csv"]);
    assert_eq!(library.copy_notice.unwrap().0, CopyNotice::RelativePaths(1));
    let path = engine.folder_status(id)?.path.display().to_string();
    assert_eq!(copy(&mut library, true), [path]);
    assert_eq!(library.copy_notice.unwrap().0.label(), tr("Ubicación copiada"));
    engine.remove(id).await?;
    assert_eq!(engine.add_bytes(bytes).await?, id);
    engine.handle(id)?.wait_until_initialized().await?;
    assert!(folder.resolve(engine, &pending).is_err());
    for location in [true, false] {
        library.copy_notice = Some(CopyNotice::Names(1).timed(&ctx));
        assert!(copy(&mut library, location).is_empty());
        assert!(library.copy_notice.is_none() && library.error.take().is_some());
    }
    engine.stop().await;
    Ok(())
}
