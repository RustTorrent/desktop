use super::*;

#[tokio::test]
async fn magnet_paste_is_local_and_rejection_preserves_the_search_and_selection() -> anyhow::Result<()> {
    use egui::accesskit::{Action, ActionData, ActionRequest, NodeId};
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let id = egui::Id::new("buscar-transferencia");
    let render = |library: &mut LibraryUi, events| {
        ctx.run(egui::RawInput {
            events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let first = library.rows[0].info_hash.clone();
    let second = library.rows[1].info_hash.clone();
    let link = format!("magnet:?xt=urn:btih:{first}&tr=https://private.test/token&dn=test-title");
    let setter = |text: &str| egui::Event::AccessKitActionRequest(ActionRequest {
        target: NodeId(id.value()), action: Action::SetValue, data: Some(ActionData::Value(text.into())),
    });
    library.search = "Atlas".into();
    render(&mut library, vec![]);
    let find = || tap(Key::F3, egui::Modifiers::NONE);
    render(&mut library, find());
    let batch = format!("{link}\r\n{second}\r\n{link}");
    let tree = render(&mut library, vec![egui::Event::Paste(batch.clone())]);
    let expected = format!("{first} {second}");
    assert_eq!(library.search, expected);
    assert_eq!(library.rows.iter().filter(|row| library.transfer_visible(row)).count(), 2);
    assert!(!format!("{tree:?}").contains("private.test"));
    render(&mut library, find());
    let invalid = format!("{link}&xt=urn:btih:{second}");
    for event in [egui::Event::Paste(invalid.clone()), setter(&invalid)] {
        let tree = render(&mut library, vec![event]);
        assert_eq!(library.search, expected);
        let selection = egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap();
        assert_eq!(selection.slice_str(&library.search), expected);
        assert!(!format!("{tree:?}").contains("private.test"));
    }
    render(&mut library, vec![setter(&link), egui::Event::Text(" a".into())]);
    assert_eq!(library.search, format!("{first} a"));
    render(&mut library, vec![egui::Event::Text("b".into()), setter(&batch)]);
    assert_eq!(library.search, expected);
    render(&mut library, vec![setter("")]);
    assert!(library.search.is_empty());
    assert!(library.dialog.is_none() && library.queue.is_empty());
    desktop.engine.stop().await;
    Ok(())
}

fn focused(tree: &egui::accesskit::TreeUpdate) -> Option<&str> {
    tree.nodes.iter().find(|(id, _)| *id == tree.focus).and_then(|(_, node)| node.label())
}

#[tokio::test]
async fn search_status_counts_this_frame_and_widens_without_selecting_hidden_rows() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let none = egui::Modifiers::NONE;
    let render = |library: &mut LibraryUi, events| {
        ctx.run(egui::RawInput {
            events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let check = |tree: &egui::accesskit::TreeUpdate, count: usize| {
        let status = tf("Mostrando {0} de {1}", &[&count, &4]);
        assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(status.as_str()) || n.label() == Some(status.as_str())), "{status}");
    };
    library.nav.scope = categories::Scope::State(Filter::Queued);
    render(&mut library, vec![]);
    check(&render(&mut library, tap(Key::F3, none)), 2);
    let empty = render(&mut library, vec![egui::Event::Text("bronce".into())]);
    check(&empty, 0);
    let down = render(&mut library, tap(Key::ArrowDown, none));
    assert_eq!(focused(&down), Some(tr("Buscar transferencia")));
    assert!(library.selected.is_none());
    let all = tf("Buscar en toda la biblioteca ({0})", &[&1]);
    render(&mut library, vec![activate(&down, &all)]);
    assert_eq!(library.search, "bronce");
    assert_eq!(library.nav.scope, categories::Scope::default());
    check(&render(&mut library, tap(Key::F3, none)), 1);
    let mut composing = vec![egui::Event::Ime(egui::ImeEvent::Preedit("Bro".into()))];
    composing.extend(tap(Key::ArrowDown, none));
    render(&mut library, composing);
    assert!(library.selected.is_none());
    render(&mut library, vec![egui::Event::Ime(egui::ImeEvent::Commit("Bronce".into()))]);
    render(&mut library, tap(Key::ArrowDown, none));
    assert_eq!(library.selected, Some(library.rows[0].id));
    assert_eq!(library.transfers.hashes.len(), 1);
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn search_counts_recoverable_names_but_skips_pending_removals() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let row = library.rows.remove(0);
    library.nav.missing.push(crate::engine::MissingMetainfo {
        id: row.id, hash: row.info_hash.clone(), name: Some("Mapa de bahía".into()),
    });
    library.search = "bahia".into();
    library.nav.scope = categories::Scope::State(Filter::Queued);
    let render = |library: &mut LibraryUi| {
        let ctx = Context::default();
        ctx.enable_accesskit();
        ctx.run(egui::RawInput::default(), |ctx| library.workspace(ctx, &desktop))
            .platform_output.accesskit_update.unwrap()
    };
    let elsewhere = tf("Buscar en toda la biblioteca ({0})", &[&1]);
    assert!(render(&mut library).nodes.iter().any(|(_, n)| n.label() == Some(elsewhere.as_str())));
    library.nav.scope = categories::Scope::default();
    let count = tf("Mostrando {0} de {1}", &[&1, &4]);
    let matches = render(&mut library);
    assert!(matches.nodes.iter().any(|(_, n)| n.value() == Some(count.as_str()) || n.label() == Some(count.as_str())));
    library.removing.insert(row.info_hash);
    let empty = render(&mut library);
    assert!(empty.nodes.iter().any(|(_, n)| n.label() == Some(tr("Ver todas las transferencias"))));
    assert!(empty.nodes.iter().all(|(_, n)| n.label() != Some(tr("Localizar .torrent…"))));
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn find_uses_the_focused_pane_and_falls_back_to_transfers_during_a_detail_change() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let series = engine.add_bytes(TWO_SEASONS.to_vec()).await?;
    let atlas = engine.add_bytes(b"d4:infod6:lengthi1e4:name5:Atlas12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee".to_vec()).await?;
    library.rows = engine.list();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events, modifiers| {
        ctx.run(egui::RawInput {
            events, modifiers, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1040., 720.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let none = egui::Modifiers::NONE;
    let ctrl = egui::Modifiers { ctrl: true, command: true, ..none };
    let transfer_search = tr("Buscar transferencia");
    let file_search = tr("Buscar en el torrent");
    let global_id = egui::Id::new("buscar-transferencia");
    library.error = Some("A non-modal notification".into());
    render(&mut library, vec![], none);
    assert_eq!(focused(&render(&mut library, tap(Key::F, ctrl), ctrl)), Some(transfer_search));
    assert_eq!(focused(&render(&mut library, tap(Key::F3, none), none)), Some(transfer_search));
    library.error = None;

    library.select(series);
    library.refresh(&ctx, &desktop);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.reading {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    let hash = library.detail.as_ref().unwrap().hash.clone();
    let transfer_id = egui::Id::new(("transferencia", &hash));
    let local_id = egui::Id::new(("buscar-en-torrent", &hash));
    let tree = render(&mut library, vec![], none);
    let tab = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Archivos"))).unwrap().1.bounds().unwrap();
    // Hover over Files while the transfer row owns keyboard focus.
    ctx.memory_mut(|m| m.request_focus(transfer_id));
    render(&mut library, vec![egui::Event::PointerMoved(pos2(tab.x0 as f32 + 4., tab.y0 as f32 + 4.))], none);
    assert!(ctx.memory(|m| m.has_focus(transfer_id)));
    assert_eq!(focused(&render(&mut library, tap(Key::F, ctrl), ctrl)), Some(transfer_search));
    render(&mut library, vec![egui::Event::Text("serie".into())], none);
    assert_eq!(library.search, "serie");

    // Transfer the logical focus by keyboard, leaving the pointer over the library.
    ctx.memory_mut(|m| m.request_focus(local_id));
    render(&mut library, vec![egui::Event::PointerMoved(pos2(20., 20.))], none);
    assert_eq!(focused(&render(&mut library, tap(Key::F, ctrl), ctrl)), Some(file_search));
    render(&mut library, vec![egui::Event::Text("clip".into())], none);
    render(&mut library, tap(Key::F, ctrl), ctrl);
    let range = egui::TextEdit::load_state(&ctx, local_id).unwrap().cursor.char_range().unwrap();
    assert_eq!(range.as_sorted_char_range(), 0..4);
    assert_eq!(focused(&render(&mut library, tap(Key::F3, none), none)), Some(transfer_search));
    let range = egui::TextEdit::load_state(&ctx, global_id).unwrap().cursor.char_range().unwrap();
    assert_eq!(range.slice_str(&library.search), "serie");
    render(&mut library, vec![egui::Event::Text("s".into())], none);
    assert_eq!(library.search, "s");

    // The active tab has first choice only when it actually displays a search field.
    for (tab, button, field) in [
        (Tab::Trackers, "Editar trackers…", "Buscar un tracker"),
        (Tab::Peers, "Pares", "Buscar un par"),
    ] {
        library.tab = tab;
        let detail = library.detail.as_mut().unwrap();
        detail.loaded_tab = tab;
        detail.trackers.urls = vec!["https://tracker.invalid/announce".into()];
        detail.swarm = Some(crate::swarm::Swarm {
            peers: vec![crate::swarm::Peer {
                connection_id: Some(1), address: "127.0.0.1:45100".into(), client: Some("Test peer".into()),
                role: "seed", available_pieces: Some(1), total_pieces: 1, useful_pieces: None,
                missing_selected_pieces: None, announces_read_piece: None, downloaded_bytes: 0, uploaded_bytes: 0,
            }],
            ..Default::default()
        });
        library.network_detail.update(detail, tab);
        library.rows.iter_mut().find(|r| r.id == series).unwrap().state = "downloading";
        let tree = render(&mut library, vec![], none);
        let (target, _) = tree.nodes.iter().find(|(_, node)| node.label() == Some(tr(button))
            && node.supports_action(egui::accesskit::Action::Focus)).unwrap();
        let focus = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: *target, action: egui::accesskit::Action::Focus, data: None,
        });
        render(&mut library, vec![focus], none);
        assert_eq!(focused(&render(&mut library, tap(Key::F, ctrl), ctrl)), Some(tr(field)));
    }
    let peers = render(&mut library, vec![], none);
    let peer = peers.nodes.iter().filter_map(|(_, n)| n.label())
        .find(|label| label.starts_with(tr("Dirección")) && label.contains("127.0.0.1:45100")).unwrap();
    render(&mut library, vec![activate(&peers, peer)], none);
    let menu = render(&mut library, vec![], none);
    assert!(egui::Popup::is_any_open(&ctx));
    render(&mut library, tap(Key::F3, none), none);
    assert!(!ctx.memory(|m| m.has_focus(global_id)), "F3 escaped the peer menu");
    render(&mut library, vec![activate(&menu, tr("Seguir conexión"))], none);
    render(&mut library, vec![], none);
    assert_eq!(focused(&render(&mut library, vec![], none)), Some(tr("Volver a los pares")));
    assert_eq!(focused(&render(&mut library, tap(Key::F, ctrl), ctrl)), Some(transfer_search));
    let card = render(&mut library, vec![], none);
    render(&mut library, vec![activate(&card, tr("Volver a los pares"))], none);
    library.rows.iter_mut().find(|r| r.id == series).unwrap().state = "paused";
    let detail = library.detail.as_mut().unwrap();
    detail.swarm.as_mut().unwrap().peers.clear();
    library.network_detail.update(detail, Tab::Peers);
    // With no connected peers the paused view hides its now-empty filter toolbar.
    let tree = render(&mut library, tap(Key::F, ctrl), ctrl);
    assert_eq!(focused(&tree), Some(transfer_search));
    assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Buscar un par"))));

    // Simulate a late reply for the last row while Atlas is still loading.
    let stale = library.detail.take().unwrap();
    library.inspect_transfer(Some(atlas));
    library.detail = Some(stale);
    ctx.memory_mut(|m| m.request_focus(local_id));
    let tree = render(&mut library, tap(Key::F, ctrl), ctrl);
    assert_eq!(focused(&tree), Some(transfer_search));
    assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some(file_search)));
    engine.stop().await;
    Ok(())
}
