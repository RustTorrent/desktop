use super::*;
use crate::{engine::Engine, network_settings::NetworkSettings};

#[path = "workspace_tests/search.rs"]
mod search;
#[path = "workspace_tests/reveal.rs"]
mod reveal;

fn tap(key: Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    [true, false].map(|pressed| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }).into()
}

fn activate(tree: &egui::accesskit::TreeUpdate, label: &str) -> egui::Event {
    let node = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(label))
        .unwrap();
    egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: node.0,
        action: egui::accesskit::Action::Click,
        data: None,
    })
}

#[tokio::test]
async fn view_writes_wait_for_settings_and_recover_after_a_failed_save() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events| {
        ctx.run(egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1120., 720.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    render(&mut library, vec![]);
    let tree = render(&mut library, vec![]);
    let header = || activate(&tree, tr("Nombre"));
    let initial = library.order;
    library.pending_view_save = Some(91);
    let busy = render(&mut library, vec![header()]);
    assert_eq!(library.order, initial);
    assert!(busy.nodes.iter().any(|(_, n)| n.label() == Some(tr("Vista")) && n.is_disabled()));
    assert!(busy.nodes.iter().any(|(_, n)| n.label() == Some(tr("Buscar transferencia")) && !n.is_disabled()));
    assert!(!temp.path().join("library-view.json").exists());
    library.sender.send((91, Err("rolled back".into()))).unwrap();
    library.apply_events(&ctx, &desktop);
    assert!(library.pending_view_save.is_none());

    // Make the destination unwritable, then retry the same click.
    let path = temp.path().join("library-view.json");
    std::fs::create_dir(&path)?;
    render(&mut library, vec![]);
    render(&mut library, vec![header()]);
    assert!(library.error.is_some());
    assert_eq!(library.order, initial);
    std::fs::remove_dir(&path)?;
    library.error = None;
    render(&mut library, vec![]);
    render(&mut library, vec![header()]);
    assert_eq!(library.order, initial.click(Sort::Name));
    assert_eq!(ViewPrefs::load(temp.path()).order, library.order);
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn verify_shortcut_requires_one_selected_focused_row_and_the_single_row_menu_exposes_it() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events, modifiers| {
        ctx.run(egui::RawInput {
            events, modifiers,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 640.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let none = egui::Modifiers::NONE;
    let ctrl = egui::Modifiers { ctrl: true, command: true, ..none };
    let id = library.rows[0].id;
    let hash = library.rows[0].info_hash.clone();
    let row = egui::Id::new(("transferencia", &hash));
    library.select(id);
    render(&mut library, vec![], none);
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("buscar-transferencia")));
    render(&mut library, tap(Key::R, ctrl), ctrl);
    assert!(library.verification.can_start(&library.rows[0]));
    ctx.memory_mut(|m| m.request_focus(row));
    render(&mut library, vec![], none);
    assert!(ctx.memory(|m| m.has_focus(row)), "table row did not receive focus");
    render(&mut library, tap(Key::F10, egui::Modifiers::SHIFT), egui::Modifiers::SHIFT);
    let tree = render(&mut library, vec![], none);
    let enter = ctx.format_shortcut(&egui::KeyboardShortcut::new(none, Key::Enter));
    assert!(tree.nodes.iter().any(|(_, node)| node.label() == Some(tr("Reproducir"))
        && node.keyboard_shortcut() == Some(enter.as_str())));
    assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Verificar datos locales")) && !n.is_disabled()),
        "menu labels: {:?}", tree.nodes.iter().filter_map(|(_, n)| n.label()).collect::<Vec<_>>());
    render(&mut library, tap(Key::Escape, none), none);
    render(&mut library, vec![], none);
    render(&mut library, tap(Key::A, ctrl), ctrl);
    assert_eq!(library.transfers.hashes.len(), 4);
    render(&mut library, tap(Key::R, ctrl), ctrl);
    assert!(library.verification.can_start(&library.rows[0]));
    library.select(id);
    render(&mut library, tap(Key::R, ctrl), ctrl);
    assert!(!library.verification.can_start(&library.rows[0]));
    assert!(!library.busy, "the other transfers stay interactive during verification");
    desktop.engine.stop().await;
    Ok(())
}

pub(super) async fn four_transfers(dir: &std::path::Path) -> anyhow::Result<(Arc<Desktop>, LibraryUi)> {
    let downloads = dir.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), dir.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(dir)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: dir.to_owned(),
        resources: dir.to_owned(),
        restart: false.into(),
    });
    desktop.engine.set_queue_limit(1).await?;
    let mut library = LibraryUi::new();
    for (id, name, state, queue_position) in [
        (1, "Bronce", "downloading", Some(1)),
        (2, "Cobre", "queued", Some(2)),
        (3, "Acero", "queued", Some(3)),
        (4, "Archivo", "paused", None),
    ] {
        library.rows.push(TorrentRow {
            id,
            name: name.into(),
            info_hash: format!("{id:040x}"),
            state,
            manual_transfer_state: None,
            needs_space_review: false,
            can_locate_folder: false,
            queue_position,
            progress_available: true,
            progress_bytes: 0,
            fetched_bytes: 0,
            verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
            total_bytes: 1024,
            download_bps: 0,
            upload_bps: 0,
            peers: 0,
            seeders: 0,
            leechers: 0,
            unknown_peers: 0,
            error: None,
            discovery_hint: None,
        });
    }
    library.nav.load(dir)?;
    library.nav.sync(dir, &library.rows)?;
    Ok((desktop, library))
}

#[tokio::test]
async fn disk_space_follows_held_transfers_and_excludes_unrelated_actions() -> anyhow::Result<()> {
    use categories::Scope;
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let scope = Scope::State(Filter::Space);
    library.rows[3].needs_space_review = true;
    library.nav.sync(temp.path(), &library.rows)?;
    library.select(library.rows[0].id);
    library.category_action(navigation::NavAction::Select(scope.clone()), &desktop);
    let held = &library.rows[3];
    assert_eq!(library.selected, Some(held.id));
    assert_eq!(library.group_targets(false), [(held.id, held.info_hash.clone())]);
    assert!(library.group_targets(true).is_empty());

    library.rows[3].needs_space_review = false;
    library.nav.sync(temp.path(), &library.rows)?;
    library.sync_transfer_selection();
    assert!(library.selected.is_none() && library.group_targets(false).is_empty());
    assert_eq!(library.nav.scope, scope);
    let ctx = Context::default();
    ctx.enable_accesskit();
    for size in [vec2(680., 470.), vec2(930., 540.), vec2(968., 626.), vec2(1120., 720.)] {
        let render = |library: &mut LibraryUi, events| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            events, ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop));
        library.nav.scope = scope.clone();
        let frame = render(&mut library, vec![]);
        if size.x >= 930. {
            assert!(frame.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
                if text.galley.text() == tr("Espacio en disco") && !text.galley.elided
                    && text.galley.rows.len() == 1 && text.pos.x < 100.)),
                "The complete disk filter label must fit beside the count at {size:?}");
        }
        let tree = frame.platform_output.accesskit_update.unwrap();
        assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Espacio en disco"))));
        render(&mut library, vec![activate(&tree, tr("Ver todas las transferencias"))]);
        assert_eq!(library.nav.scope, Scope::default());
        assert!(library.transfers.hashes.is_empty());
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn player_reveals_only_the_transfer_that_owns_its_file() -> anyhow::Result<()> {
    use crate::watch::InspectorTarget;
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let mut file = crate::WatchFile {
        id: library.rows[1].id,
        hash: library.rows[0].info_hash.clone(),
        name: "Scene.avi".into(),
        index: 0,
        audio_only: false,
    };
    library.search = "a different file".into();
    library.tab = Tab::Trackers;
    let peer_target = InspectorTarget::Peers { offset: Some(65_536) };
    let all_peers = InspectorTarget::Peers { offset: None };
    for target in [peer_target, all_peers, InspectorTarget::File, InspectorTarget::Recovery, InspectorTarget::Trackers] {
        assert!(!library.reveal_playback_transfer(&file, target));
    }
    assert_eq!(library.search, "a different file");
    assert!(matches!(library.tab, Tab::Trackers));

    file.hash = library.rows[1].info_hash.clone();
    assert!(library.reveal_playback_transfer(&file, InspectorTarget::File));
    assert!(library.search.is_empty());
    assert_eq!(library.selected, Some(file.id));
    assert!(matches!(library.tab, Tab::Files));
    library.select(library.rows[0].id);
    library.select(file.id);
    assert!(library.playback_file_to_reveal.is_none());

    // The player keeps the identity of its file even when the library selects another transfer.
    file.id = library.rows[3].id;
    file.hash = library.rows[3].info_hash.clone();
    assert_eq!(library.rows[3].state, "paused");
    file.index = 2;
    assert!(library.reveal_playback_transfer(&file, peer_target));
    assert_eq!(library.selected, Some(file.id));
    assert_eq!(library.transfers.primary.as_ref(), Some(&file.hash));
    assert!(matches!(library.tab, Tab::PeersAt { file: 2, offset: 65_536 }));
    assert!(library.reveal_playback_transfer(&file, all_peers));
    assert_eq!(library.selected, Some(file.id));
    assert!(matches!(library.tab, Tab::Peers));
    assert!(library.reveal_playback_transfer(&file, InspectorTarget::File));
    assert!(library.playback_file_to_reveal.is_some());
    assert!(library.reveal_playback_transfer(&file, InspectorTarget::Trackers));
    assert_eq!(library.selected, Some(file.id));
    assert!(matches!(library.tab, Tab::Trackers));
    assert!(library.playback_file_to_reveal.is_none());
    assert!(library.reveal_playback_transfer(&file, InspectorTarget::Peers { offset: Some(31) }));
    assert!(matches!(library.tab, Tab::PeersAt { file: 2, offset: 31 }));
    assert!(library.playback_file_to_reveal.is_none());
    let file = Arc::new(file);
    library.detached_file = Some(file.clone());
    assert!(library.reveal_playback_transfer(&file, InspectorTarget::Recovery));
    assert!(library.yield_player_pin() && matches!(library.tab, Tab::Files));
    assert_eq!(library.inspected_playback_index(), Some(file.index));
    library.return_to_player(&Context::default());
    assert!(!library.yield_player_pin());
    assert!(library.reveal_playback_transfer(&file, InspectorTarget::Recovery));
    library.select(library.rows[0].id);
    assert!(!library.yield_player_pin());
    assert!(matches!(library.tab, Tab::Files));
    desktop.engine.stop().await;
    Ok(())
}

const TWO_SEASONS: &[u8] = b"d4:infod5:filesld6:lengthi1e4:pathl2:T18:clip.mkveed6:lengthi1e4:pathl2:T28:clip.mkveee4:name5:Serie12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee";

#[tokio::test]
async fn pending_file_edits_and_replies_cannot_reach_a_reimported_transfer() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let import = || engine.import_prepared(TWO_SEASONS.to_vec(), None, vec![], true, None);
    let id = import().await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let original = crate::engine::TransferTarget::from_handle(&handle);
    let delayed = engine.set_target_files_wanted(&original, vec![1], false).await?;
    assert!(!delayed[1].wanted);
    let ctx = Context::default();
    library.rows = engine.list();
    library.select(id);
    // Hold a real snapshot in the message queue while the transfer is replaced.
    library.refresh(&ctx, &desktop);
    let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(message) = library.receiver.try_recv() { break message; }
            tokio::task::yield_now().await;
        }
    }).await?;
    assert!(matches!(&snapshot.1, Ok(Change::Snapshot { detail: Ok(Some(detail)), .. })
        if !detail.files[1].wanted && original.same_instance(&detail.transfer_target())));
    // These futures are created at the click, then scheduled after a remove and reimport.
    let late_omit = engine.set_target_files_wanted(&original, vec![1], false);
    let late_priority = engine.set_target_file_priorities(&original, vec![0], FilePriority::High);
    engine.remove(id).await?;
    assert_eq!(import().await?.id, id);
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let replacement = crate::engine::TransferTarget::from_handle(&handle);
    assert_eq!(replacement.hash, original.hash);
    assert!(late_omit.await.is_err());
    assert!(late_priority.await.is_err());

    library.sender.send(snapshot).unwrap();
    library.apply_events(&ctx, &desktop);
    assert!(library.detail.is_none() && library.last_read.is_none());
    library.refresh(&ctx, &desktop);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.reading {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    let reply = |target, files| Change::FilesUpdated { target, files, focus: None };
    library.sender.send((0, Ok(reply(original.clone(), delayed)))).unwrap();
    library.apply_events(&ctx, &desktop);
    let detail = library.detail.as_ref().unwrap();
    assert!(replacement.same_instance(&detail.transfer_target()));
    assert!(detail.files.iter().all(|file| file.wanted && file.priority == FilePriority::Normal));

    let files = engine.set_target_file_priorities(&replacement, vec![1], FilePriority::Low).await?;
    library.sender.send((0, Ok(reply(replacement, files)))).unwrap();
    library.apply_events(&ctx, &desktop);
    assert_eq!(library.detail.as_ref().unwrap().files[1].priority, FilePriority::Low);
    engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_media_choice_cannot_start_an_excluded_file_or_a_readded_transfer() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let id = engine.add_bytes(TWO_SEASONS.to_vec()).await?;
    let transfer = engine.handle(id)?;
    transfer.wait_until_initialized().await?;
    let hash = transfer.info_hash().as_string();
    let files = engine.files(id)?;
    let order = [0, 1];
    let queue = || crate::watch::Queue::from_files(id, &hash, &files, &order, Some(1)).unwrap();
    library.dialog = Some(Dialog::ChooseMedia(media_playback::Review::new(
        transfer.clone(), "Serie".into(), &files, &order, engine.selection_revision(), None,
    )));
    engine.set_files_wanted(id, &hash, vec![1], false).await?;
    library.finish_media_choice(&desktop, transfer.clone(), 1, queue());
    assert!(library.watch.is_none() && matches!(library.dialog, Some(Dialog::ChooseMedia(_))));
    assert_eq!(library.error.as_deref(), Some(tr("Incluye este archivo en la descarga para reproducirlo.")));

    engine.remove(id).await?;
    let new_id = engine.add_bytes(TWO_SEASONS.to_vec()).await?;
    assert!(!Arc::ptr_eq(&transfer, &engine.handle(new_id)?));
    library.finish_media_choice(&desktop, transfer, 1, queue());
    assert!(library.watch.is_none());
    assert_eq!(library.error.as_deref(), Some(tr("Esta transferencia ha cambiado.")));
    engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn playback_handoff_waits_for_the_right_detail_then_focuses_the_file_once() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let id = desktop.engine.add_bytes(TWO_SEASONS.to_vec()).await?;
    library.rows = desktop.engine.list();
    let file = crate::WatchFile {
        id,
        hash: library.rows[0].info_hash.clone(),
        name: "clip.mkv".into(),
        index: 1,
        audio_only: false,
    };
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1060., 760.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    assert!(library.reveal_playback_transfer(&file, crate::watch::InspectorTarget::File));
    render(&mut library);
    assert!(library.playback_file_to_reveal.is_some());
    library.refresh(&ctx, &desktop);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.reading {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;

    let detail = library.detail.as_mut().unwrap();
    let path = detail.files.iter().find(|f| f.index == file.index).unwrap().path.clone();
    assert!(path.contains("T2"));
    detail.loaded_tab = Tab::Peers;
    render(&mut library);
    assert!(library.playback_file_to_reveal.is_some());
    library.detail.as_mut().unwrap().loaded_tab = Tab::Files;
    library.detail.as_mut().unwrap().hash = "stale".into();
    render(&mut library);
    assert!(library.playback_file_to_reveal.is_some());
    library.detail.as_mut().unwrap().hash = file.hash.clone();
    render(&mut library);
    let tree = render(&mut library);
    assert!(tree.nodes.iter().any(|(id, node)| *id == tree.focus && node.label() == Some(&path)
        && node.description().is_some_and(|text| text.contains(tr("Fila seleccionada")))));
    assert!(library.playback_file_to_reveal.is_none());
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn row_context_menu_opens_transfer_limits_and_cancel_returns_focus_to_the_transfer() -> anyhow::Result<()> {
    use egui::{Event, Modifiers, PointerButton};
    use crate::bandwidth::TransferLimits;

    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let raw = b"d4:infod6:lengthi1e4:name5:Atlas12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee";
    let id = desktop.engine.add_bytes(raw.to_vec()).await?;
    library.rows = desktop.engine.list();
    let hash = library.rows[0].info_hash.clone();
    let row_id = egui::Id::new(("transferencia", &hash));
    let original = TransferLimits { download_kib: 16, upload_kib: 7 };
    let edit = desktop.engine.begin_transfer_limits(id, &hash)?;
    desktop.engine.save_transfer_limits(&edit, original).await?;

    let ctx = Context::default();
    ctx.enable_accesskit();
    let none = Modifiers::NONE;
    let mut now = 0.;
    let mut render = |library: &mut LibraryUi, events, modifiers| {
        now += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1060., 760.))),
            events, modifiers, time: Some(now), ..Default::default()
        };
        let tree = ctx.run(input, |ctx| {
            library.workspace(ctx, &desktop);
            library.show_editors(ctx, &desktop);
        }).platform_output.accesskit_update.unwrap();
        assert!(tree.nodes.iter().any(|(id, _)| *id == tree.focus), "focused node is absent");
        tree
    };
    render(&mut library, vec![], none);
    let tree = render(&mut library, vec![], none);
    render(&mut library, vec![activate(&tree, "Atlas")], none);
    for keyboard in [true, false] {
        render(&mut library, vec![], none);
        assert!(ctx.memory(|m| m.has_focus(row_id)));
        if keyboard {
            render(&mut library, tap(Key::F10, Modifiers::SHIFT), Modifiers::SHIFT);
        } else {
            let pos = ctx.read_response(row_id).unwrap().interact_rect.center();
            let right = |pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: none };
            render(&mut library, vec![Event::PointerMoved(pos), right(true)], none);
            render(&mut library, vec![right(false)], none);
        }
        let menu = render(&mut library, vec![], none);
        render(&mut library, vec![activate(&menu, tr("Límites de velocidad…"))], none);
        let editor = render(&mut library, vec![], none);
        assert!(matches!(library.dialog, Some(Dialog::SpeedLimits(_))));
        render(&mut library, vec![activate(&editor, tr("Quitar límites"))], none);
        let cleared = render(&mut library, vec![], none);
        for label in ["Bajada", "Subida"] {
            assert!(cleared.nodes.iter().any(|(_, node)| node.label() == Some(tr(label)) && node.value() == Some("0")));
        }
        let close = if keyboard { vec![activate(&cleared, tr("Cancelar"))] } else { tap(Key::Escape, none) };
        render(&mut library, close, none);
        let library_tree = render(&mut library, vec![], none);
        assert!(library.dialog.is_none());
        assert_eq!(library_tree.focus, row_id.value().into(), "keyboard={keyboard}, focused={:?}",
            library_tree.nodes.iter().find(|(id, _)| *id == library_tree.focus).map(|(_, node)| (node.role(), node.label())));
        assert_eq!(desktop.engine.transfer_limits(id, &hash)?, original);
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn queue_toolbar_filters_and_positions_fit_a_compact_window() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| library.workspace(ctx, &desktop))
            .platform_output
            .accesskit_update
            .unwrap()
    };
    render(&mut library, vec![]);
    let tree = render(&mut library, vec![]);
    render(&mut library, vec![activate(&tree, tr("En cola"))]);
    let tree = render(&mut library, vec![]);
    assert_eq!(library.nav.count(&library.nav.scope), 2);
    let row = |name| {
        tree.nodes
            .iter()
            .find(|(_, n)| n.label() == Some(name))
            .map(|(_, n)| n)
    };
    assert!(row("Bronce").is_none() && row("Archivo").is_none());
    let first = row("Cobre").unwrap();
    assert_eq!(
        first.description(),
        Some(format!("{} · {}", tr("En cola"), tf("Puesto {0} de {1}", &[&2, &3])).as_str())
    );
    assert!(first.bounds().unwrap().y1 <= row("Acero").unwrap().bounds().unwrap().y0);
    let columns = [tr("Nombre"), tr("Puesto"), tr("Estado"), tr("Progreso")]
        .map(|column| row(column).unwrap().bounds().unwrap());
    assert!(columns.windows(2).all(|pair| pair[0].x1 <= pair[1].x0));
    render(&mut library, vec![activate(&tree, "Cobre")]);
    let selected = render(&mut library, vec![]);
    let toolbar = [
        "Descargar ahora",
        "Orden de descarga",
        "Quitar",
        "Notificaciones",
        "Guía rápida (F1)",
        "Ajustes",
    ]
    .map(|key| {
        selected
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(tr(key)))
            .unwrap()
            .1
            .bounds()
            .unwrap()
    });
    assert!(toolbar.windows(2).all(|pair| pair[0].x1 <= pair[1].x0));
    assert!(
        toolbar
            .iter()
            .all(|r| r.x1 <= 680. && r.height() == toolbar[0].height())
    );
    render(
        &mut library,
        vec![activate(&selected, tr("Orden de descarga"))],
    );
    let menu = render(&mut library, vec![]);
    let first = menu
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(tr("Mover al principio")))
        .unwrap();
    assert!(!first.1.is_disabled());
    desktop.engine.set_queue_limit(0).await?;
    let hidden = render(&mut library, vec![]);
    assert_eq!(library.nav.scope, categories::Scope::default());
    assert!(
        !hidden
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Puesto")))
    );
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn transfer_menu_copies_only_the_visible_selection_in_table_order() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    for name in ["Bronce", "Cobre", "Acero", "Archivo"] {
        let data = format!("d4:infod6:lengthi1e4:name{}:{}12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee", name.len(), name);
        engine.import_prepared(data.into_bytes(), None, vec![], true, None).await?;
    }
    library.rows = engine.list();
    library.rows.sort_by_key(|r| r.id);
    library.rows[0].name = "B\r\nonce".into();
    library.nav.edit(temp.path(), &library.rows, categories::Edit::Alias {
        id: library.rows[2].id, hash: library.rows[2].info_hash.clone(), name: "Acero local".into(),
    })?;
    let rows: Vec<_> = library.rows.iter().rev().collect();
    for index in [0, 2, 3] {
        library.transfers.hashes.insert(library.rows[index].info_hash.clone());
    }
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |events| {
        let mut menu = transfer_menu::OpenMenu::capture(
            egui::Id::new("group"), engine, rows[1], &rows[1..], Some(&library.transfers),
        );
        let mut copied = None;
        let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                menu.copy_buttons(ui, true, None);
            });
            if let Some(field) = menu.copy.take() {
                copied = Some(menu.copy_selected(ctx, engine, &rows[1..], &library.nav, field).unwrap());
            }
        }).platform_output;
        (output, copied)
    };
    let menu = render(vec![]).0.accesskit_update.unwrap();
    for (label, expected, notice) in [
        (tr("Copiar nombres"), "Acero local\nB  once".into(), CopyNotice::Names(2)),
        (tr("Copiar hashes"), format!("{}\n{}", rows[1].info_hash, rows[3].info_hash), CopyNotice::Hashes(2)),
    ] {
        let (output, copied) = render(vec![activate(&menu, label)]);
        let texts: Vec<_> = output.commands.into_iter().filter_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        }).collect();
        assert_eq!(texts, [expected]);
        assert_eq!(copied, Some(notice));
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn advanced_commands_reject_a_stale_transfer_even_if_its_slot_and_hash_match() -> anyhow::Result<()> {
    use transfer_menu::Command;
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let raw = b"d4:infod6:lengthi1e4:name5:Atlas12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee";
    let ctx = Context::default();
    let id = desktop.engine.add_bytes(raw.to_vec()).await?;
    desktop.engine.handle(id)?.wait_until_initialized().await?;
    library.rows = desktop.engine.list();
    library.select(id);
    library.refresh(&ctx, &desktop);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.reading {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    let current = library.detail.as_ref().unwrap().transfer_target();
    for command in [Command::Files, Command::AddTrackers, Command::EditTrackers] {
        library.advanced_command(&ctx, &desktop, command);
        let target = match library.dialog.take().unwrap() {
            Dialog::Files { target, .. } if command == Command::Files => target,
            Dialog::Trackers { target, .. } if command != Command::Files => target,
            _ => panic!("wrong editor for {command:?}"),
        };
        assert!(current.same_instance(&target));
    }
    desktop.engine.remove(id).await?;
    assert_eq!(desktop.engine.add_bytes(raw.to_vec()).await?, id);
    for command in [Command::Files, Command::EditTrackers, Command::Move, Command::Folder] {
        library.advanced_command(&ctx, &desktop, command);
        assert!(library.dialog.is_none() && !library.busy && library.error.take().is_some());
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn pointer_selects_groups_and_right_click_preserves_them() -> anyhow::Result<()> {
    use egui::{Event, Modifiers, PointerButton};
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut now = 0.;
    let mut render = |library: &mut LibraryUi, events: Vec<Event>, modifiers| {
        now += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100., 760.))),
            events, modifiers, time: Some(now), ..Default::default()
        };
        ctx.run(input, |ctx| library.workspace(ctx, &desktop))
            .platform_output.accesskit_update.unwrap()
    };
    let id = |index: usize| egui::Id::new(("transferencia", format!("{index:040x}")));
    let center = |index| ctx.read_response(id(index)).expect("visible transfer row").interact_rect.center();
    let pointer = |pos, button, pressed, modifiers| Event::PointerButton { pos, button, pressed, modifiers };
    let none = Modifiers::NONE;
    let ctrl = Modifiers { ctrl: true, command: true, ..none };
    let primary = PointerButton::Primary;
    let secondary = PointerButton::Secondary;
    render(&mut library, vec![], none);
    render(&mut library, vec![], none);
    let first = center(4);
    render(&mut library, vec![Event::PointerMoved(first), pointer(first, primary, true, none)], none);
    render(&mut library, vec![pointer(first, primary, false, none)], none);
    render(&mut library, vec![], none);
    assert_eq!(library.selected, Some(4));
    let clicked_row_has_focus = ctx.memory(|m| m.has_focus(id(4)));

    let accessible_click = |index| Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: id(index).value().into(),
        action: egui::accesskit::Action::Click,
        data: None,
    });
    render(&mut library, vec![accessible_click(2)], ctrl);
    render(&mut library, vec![], none);
    assert_eq!(library.group_actions(), (2, true, true));
    render(&mut library, vec![accessible_click(2)], ctrl);
    render(&mut library, vec![], none);
    assert_eq!(library.group_actions(), (1, false, true));
    ctx.memory_mut(|m| m.request_focus(id(4)));
    render(&mut library, vec![], none);

    let second = center(2);
    // An accessibility client can move focus on button-down, before the click is complete.
    ctx.memory_mut(|m| m.request_focus(id(2)));
    render(&mut library, vec![Event::PointerMoved(second), pointer(second, primary, true, ctrl)], ctrl);
    assert_eq!(library.selected, Some(4));
    // Ctrl can be released before the end of the same frame as the button-up.
    render(&mut library, vec![pointer(second, primary, false, ctrl)], none);
    render(&mut library, vec![], none);
    assert_eq!(library.group_actions(), (2, true, true));
    assert_eq!(library.selected, Some(2));

    let first = center(4);
    render(&mut library, vec![Event::PointerMoved(first), pointer(first, secondary, true, none)], none);
    render(&mut library, vec![pointer(first, secondary, false, none)], none);
    let menu = render(&mut library, vec![], none);
    assert_eq!(library.group_actions(), (2, true, true));
    assert_eq!(library.selected, Some(4));
    let labels = |key| menu.nodes.iter().filter(|(_, n)| n.label() == Some(tr(key))).count();
    assert!(labels("Pausar selección") >= 2 && labels("Reanudar selección") >= 2);
    assert_eq!(labels("Límites de velocidad…"), 1);
    assert_eq!(labels("Quitar transferencia…"), 0);
    assert_eq!(labels("Copiar nombres"), 1);
    assert_eq!(labels("Copiar hashes"), 1);
    assert_eq!(labels("Copiar enlaces magnet"), 1);
    assert_eq!(labels("Copiar enlace magnet"), 0);
    assert!(!menu.nodes.iter().any(|(_, n)| n.label().is_some_and(|s| s.starts_with(tr("Opciones avanzadas")))));
    // A mouse-opened menu can leave keyboard focus on its underlying row.
    render(&mut library, tap(Key::A, ctrl), ctrl);
    assert_eq!(library.transfers.hashes.len(), 2, "the open menu must keep its original selection");
    render(&mut library, tap(Key::Delete, none), none);
    assert!(!library.busy && library.dialog.is_none(), "Delete reached the transfers behind the menu");
    assert!(egui::Popup::is_any_open(&ctx));
    render(&mut library, tap(Key::Escape, none), none);
    render(&mut library, vec![], none);
    let second = center(2);
    render(&mut library, vec![Event::PointerMoved(second), pointer(second, primary, true, ctrl)], ctrl);
    render(&mut library, vec![pointer(second, primary, false, ctrl)], ctrl);
    render(&mut library, vec![], none);
    assert_eq!(library.group_actions(), (1, false, true));
    assert_eq!(library.selected, Some(4));
    assert!(clicked_row_has_focus, "a pointer click must focus the row for subsequent keyboard shortcuts");
    assert!(ctx.memory(|m| m.has_focus(id(2))), "Ctrl+click keeps focus on the toggled row");
    render(&mut library, tap(Key::A, ctrl), ctrl);
    assert_eq!(library.group_actions(), (4, true, true));

    render(&mut library, vec![Event::PointerMoved(pos2(38., 34.))], none);
    let row = ctx.read_response(id(2)).unwrap();
    let popup_id = egui::Popup::default_response_id(&row);
    render(&mut library, tap(Key::F10, Modifiers::SHIFT), Modifiers::SHIFT);
    let menu = render(&mut library, vec![], none);
    let focused_label = |tree: &egui::accesskit::TreeUpdate| {
        tree.nodes.iter().find(|(id, _)| *id == tree.focus)
            .and_then(|(_, node)| node.label()).map(str::to_owned)
    };
    assert_eq!(focused_label(&menu).as_deref(), Some(tr("Pausar selección")));
    let popup = ctx.read_response(popup_id).expect("keyboard context menu").rect;
    assert!((popup.left() - row.rect.left()).abs() <= 1. && (popup.top() - row.rect.bottom()).abs() <= 1.,
        "Keyboard menu {popup:?} must anchor to the row {:?}", row.rect);
    for expected in ["Reanudar selección", "Límites de velocidad…", "Categoría"] {
        render(&mut library, tap(Key::Tab, none), none);
        let menu = render(&mut library, vec![], none);
        let label = focused_label(&menu).expect("focused menu item");
        assert_eq!(label.trim_end_matches(" ⏵"), tr(expected));
    }
    render(&mut library, tap(Key::Enter, none), none);
    let submenu = render(&mut library, vec![], none);
    assert!(submenu.nodes.iter().any(|(_, node)| node.label() == Some(tr("Nueva categoría…"))));
    assert_eq!(focused_label(&submenu).as_deref(), Some(tr("Sin categoría")));
    render(&mut library, tap(Key::Tab, none), none);
    let submenu = render(&mut library, vec![], none);
    assert_eq!(focused_label(&submenu).as_deref(), Some(tr("Nueva categoría…")),
        "Tab reached {:?}", submenu.nodes.iter().find(|(id, _)| *id == submenu.focus));
    render(&mut library, tap(Key::Escape, none), none);
    render(&mut library, vec![], none);
    assert!(!egui::Popup::is_id_open(&ctx, popup_id));
    assert!(ctx.memory(|m| m.has_focus(id(2))));
    assert_eq!(library.group_actions(), (4, true, true));
    // If a filter removes three targets while the pointer is over an action,
    // the menu must close rather than turn into a different single-row menu.
    render(&mut library, tap(Key::F10, Modifiers::SHIFT), Modifiers::SHIFT);
    render(&mut library, vec![], none);
    assert!(egui::Popup::is_id_open(&ctx, popup_id));
    library.search = "Cobre".into();
    library.sync_transfer_selection();
    render(&mut library, vec![], none);
    render(&mut library, vec![], none);
    assert_eq!(library.transfers.hashes.len(), 1);
    assert!(!egui::Popup::is_id_open(&ctx, popup_id));
    assert!(library.dialog.is_none());
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn keyboard_creates_a_category_for_exactly_the_two_selected_transfers() -> anyhow::Result<()> {
    use egui::{Event, Modifiers, accesskit::TreeUpdate};

    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let hash = |id: usize| format!("{id:040x}");
    library.nav.edit(temp.path(), &library.rows, categories::Edit::Create {
        name: "Anterior".into(),
        assign: vec![hash(1)],
        folder: None,
    })?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let none = Modifiers::NONE;
    let ctrl = Modifiers { ctrl: true, command: true, ..none };
    let mut now = 0.;
    let mut render = |library: &mut LibraryUi, events, modifiers| {
        now += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100., 760.))),
            events, modifiers, time: Some(now), ..Default::default()
        };
        ctx.run(input, |ctx| {
            library.workspace(ctx, &desktop);
            library.show_editors(ctx, &desktop);
        }).platform_output.accesskit_update.unwrap()
    };
    let focused = |tree: &TreeUpdate, label: &str| {
        tree.nodes.iter().find(|(id, _)| *id == tree.focus)
            .and_then(|(_, node)| node.label())
            .is_some_and(|name| name.trim_end_matches(" ⏵") == label)
    };
    render(&mut library, vec![], none);
    let tree = render(&mut library, vec![], none);
    render(&mut library, vec![activate(&tree, "Archivo")], none);
    let tree = render(&mut library, vec![], none);
    render(&mut library, vec![activate(&tree, "Cobre")], ctrl);
    render(&mut library, vec![], none);
    assert_eq!(library.group_actions(), (2, true, true));

    render(&mut library, tap(Key::F10, Modifiers::SHIFT), Modifiers::SHIFT);
    let mut tree = render(&mut library, vec![], none);
    for command in ["Categoría", "Nueva categoría…"] {
        for _ in 0..8 {
            if focused(&tree, tr(command)) { break; }
            render(&mut library, tap(Key::Tab, none), none);
            tree = render(&mut library, vec![], none);
        }
        assert!(focused(&tree, tr(command)), "Tab should focus {command}");
        render(&mut library, tap(Key::Enter, none), none);
        tree = render(&mut library, vec![], none);
    }
    assert!(matches!(library.dialog, Some(Dialog::Category(_))));
    assert!(focused(&tree, tr("Nombre de la categoría")));
    let typed = render(&mut library, vec![Event::Text("Viajes".into())], none);
    assert!(typed.nodes.iter().any(|(_, node)| {
        node.label() == Some(tr("Nombre de la categoría")) && node.value() == Some("Viajes")
    }));
    render(&mut library, tap(Key::Enter, none), none);
    render(&mut library, vec![], none);
    assert!(library.dialog.is_none(), "Enter should save and close the category editor");

    let mut reopened = categories::Navigation::default();
    reopened.load(temp.path())?;
    assert_eq!(reopened.names().collect::<Vec<_>>(), ["Anterior", "Viajes"]);
    assert_eq!(reopened.category(&hash(1)), Some("Anterior"));
    assert_eq!(reopened.category(&hash(2)), Some("Viajes"));
    assert_eq!(reopened.category(&hash(3)), None);
    assert_eq!(reopened.category(&hash(4)), Some("Viajes"));
    reopened.sync(temp.path(), &library.rows)?;
    assert_eq!(reopened.count(&categories::Scope::Category("Viajes".into())), 2);
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn split_keeps_its_height_and_modal_owns_shortcuts_and_accessibility() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let downloads = dir.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), dir.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(dir)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: dir.to_owned(),
        resources: dir.to_owned(),
        restart: false.into(),
    });
    for (width, height) in [(680., 470.), (1120., 720.), (1920., 1080.)] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        library.select(3);
        library.rows.push(TorrentRow {
            id: 3,
            info_hash: "3".repeat(40),
            name: "Sesiones".into(),
            state: "paused",
            manual_transfer_state: None,
            needs_space_review: false,
            can_locate_folder: false,
            queue_position: None,
            progress_available: true,
            progress_bytes: 0,
            fetched_bytes: 0,
            verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
            total_bytes: 2048,
            download_bps: 0,
            upload_bps: 0,
            peers: 0,
            seeders: 0,
            leechers: 0,
            unknown_peers: 0,
            error: None,
            discovery_hint: None,
        });
        let render = |library: &mut LibraryUi, events| {
            library.last_read = Some(Instant::now());
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                let _ = library.show(ctx, &desktop);
            })
            .platform_output
            .accesskit_update
            .unwrap()
        };
        for _ in 0..3 {
            let tree = render(&mut library, vec![]);
            let bounds = |label: &str| {
                tree.nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .and_then(|(_, n)| n.bounds())
                    .unwrap()
            };
            let search = bounds("Buscar transferencia");
            let view = bounds("Vista");
            let filters = bounds("Completadas");
            assert!(view.x1 <= search.x0 && search.x1 <= width as f64);
            assert!(filters.y0 >= view.y1 || filters.x1 <= view.x0);
            let panel = egui::containers::panel::PanelState::load(
                &ctx,
                egui::Id::new("detalle-transferencia"),
            )
            .unwrap()
            .rect;
            assert!(panel.height() > (height - 75.) * 0.53, "{panel:?}");
            assert!(panel.top() > 165., "{panel:?}");
            let first = bounds("Sesiones");
            assert!(first.y1 <= f64::from(panel.top()), "Transfer clipped by the split: {first:?}, {panel:?}");
        }
        // Check real navigation geometry: a rail drawn in the parent row
        // layout can put all the destinations on top of the content.
        render(
            &mut library,
            tap(Key::Comma, egui::Modifiers::COMMAND),
        );
        let settings = render(&mut library, vec![]);
        let picker = "Sección de ajustes";
        if settings
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(picker))
        {
            let selector = settings
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(picker))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            let search = settings
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some("Buscar un ajuste"))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            // The compact library keeps both controls on the title row.
            assert!(selector.x1 < search.x0 && search.width() >= 140., "{selector:?} {search:?}");
            assert_eq!(selector.height(), CONTROL_HEIGHT as f64);
            assert!(
                (selector.y0 - search.y0).abs() <= 1. && (selector.y1 - search.y1).abs() <= 1.,
                "Misaligned Settings controls: {selector:?} {search:?}"
            );
        } else {
            let nav_bounds = [
                "Apariencia",
                "Descargas",
                "Conexión",
                "Actualizaciones",
                "Diagnóstico",
            ]
            .map(|name| {
                settings
                    .nodes
                    .iter()
                    .find(|(_, n)| {
                        n.label() == Some(name) && n.supports_action(egui::accesskit::Action::Click)
                    })
                    .and_then(|(_, n)| n.bounds())
                    .expect("visible section button")
            });
            for pair in nav_bounds.windows(2) {
                assert!(if width >= 800. {
                    pair[0].y1 <= pair[1].y0
                } else {
                    pair[0].x1 <= pair[1].x0
                });
            }
        }
        render(&mut library, tap(Key::F, egui::Modifiers::COMMAND));
        let tree = render(&mut library, vec![egui::Event::Text("conexion dht".into())]);
        assert!(tree.nodes.iter().any(|(_, n)| {
            n.label()
                .is_some_and(|s| s.contains("DHT") && s.contains("Conexión"))
        }));
        render(&mut library, tap(Key::Enter, egui::Modifiers::NONE));
        let page = render(&mut library, vec![]);
        assert!(
            page.nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Aceptar conexiones entrantes y usar DHT"))
        );
        let page = if page.nodes.iter().any(|(_, n)| n.label() == Some(picker)) {
            render(&mut library, vec![activate(&page, picker)]);
            render(&mut library, vec![])
        } else {
            page
        };
        render(&mut library, vec![activate(&page, "Descargas")]);
        let page = render(&mut library, vec![]);
        render(
            &mut library,
            vec![activate(&page, "Añadir en pausa de forma predeterminada")],
        );
        render(&mut library, tap(Key::Escape, egui::Modifiers::NONE));
        assert!(!ViewPrefs::load(dir).add_paused);
        if width == 1120. {
            let tree = render(&mut library, vec![]);
            render(&mut library, vec![activate(&tree, "Vista")]);
            let menu = render(&mut library, vec![]);
            render(&mut library, vec![activate(&menu, "Compacta")]);
            assert!(ViewPrefs::load(dir).compact);
            let tree = render(&mut library, vec![]);
            render(&mut library, vec![activate(&tree, "Vista")]);
            let menu = render(&mut library, vec![]);
            render(
                &mut library,
                vec![activate(&menu, "Mostrar seeders y leechers")],
            );
            let tree = render(&mut library, vec![]);
            assert!(!ViewPrefs::load(dir).peer_columns);
            assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some("Seeders")));

            render(&mut library, vec![activate(&tree, "Ajustes")]);
            let settings = render(&mut library, vec![]);
            render(&mut library, vec![activate(&settings, "Oscuro")]);
            render(&mut library, vec![]);
            assert!(ctx.style().visuals.dark_mode);
            render(&mut library, tap(Key::Escape, egui::Modifiers::NONE));
            let tree = render(&mut library, vec![]);
            assert!(!ctx.style().visuals.dark_mode);
            assert_eq!(ViewPrefs::load(dir).theme, ThemeChoice::System);

            render(&mut library, vec![activate(&tree, "Ajustes")]);
            let settings = render(&mut library, vec![]);
            render(&mut library, vec![activate(&settings, "Oscuro")]);
            let settings = render(&mut library, vec![]);
            render(&mut library, vec![activate(&settings, "Guardar")]);
            tokio::time::timeout(Duration::from_secs(3), async {
                while library.dialog.is_some() {
                    tokio::task::yield_now().await;
                    render(&mut library, vec![]);
                }
            })
            .await?;
            assert_eq!(ViewPrefs::load(dir).theme, ThemeChoice::Dark);
            assert!(ctx.style().visuals.dark_mode);
        }
        let tree = render(
            &mut library,
            [tap(Key::L, egui::Modifiers::COMMAND), tap(Key::Space, egui::Modifiers::NONE)].concat(),
        );
        assert!(matches!(library.dialog, Some(Dialog::Magnet { .. })));
        assert!(
            !library.busy,
            "Space reached the transfer when the dialog opened"
        );
        let accessible_library = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Biblioteca"))
            .unwrap();
        assert!(accessible_library.1.is_hidden());
        render(&mut library, tap(Key::Enter, egui::Modifiers::NONE));
        assert!(library.play_after_selection.is_none());
    }
    Ok(())
}
