use super::*;
use crate::engine::Engine;

fn tracker_search(ctx: &Context, view: &mut NetworkDetail, detail: &Detail, events: Vec<egui::Event>) -> TreeUpdate {
    ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 360.))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.push_id(detail.network_panel_id("trackers"), |ui| view.trackers(ui, detail, &mut false));
        });
    }).platform_output.accesskit_update.unwrap()
}

#[tokio::test]
async fn peer_and_tracker_views_belong_to_one_import_even_when_the_hash_and_id_repeat() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let engine = Engine::new(root.path().join("files"), root.path().join("session"), false).await?;
    let metainfo = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let add = || engine.import_prepared(metainfo.to_vec(), None, vec![], true, None);
    let id = add().await?.id;
    let snapshot = || -> anyhow::Result<Detail> {
        let handle = engine.handle(id)?;
        let mut detail = sample();
        detail.id = id;
        detail.hash = handle.info_hash().as_string();
        detail.source = std::sync::Arc::downgrade(&handle);
        Ok(detail)
    };
    engine.handle(id)?.wait_until_initialized().await?;
    let original = snapshot()?;
    let mut view = NetworkDetail::default();
    let ctx = Context::default();
    ctx.enable_accesskit();
    view.update(&original, Tab::Trackers);
    let search = |tree: &TreeUpdate| tree.nodes.iter()
        .find(|(_, n)| n.label() == Some(tr("Buscar un tracker"))).map(|(id, _)| *id).unwrap();
    let old_input = search(&tracker_search(&ctx, &mut view, &original, vec![]));
    let focus = egui::Event::AccessKitActionRequest(ActionRequest { target: old_input, action: Action::Focus, data: None });
    assert_eq!(tracker_search(&ctx, &mut view, &snapshot()?, vec![focus.clone()]).focus, old_input);
    view.tracker_sheet.query = "second.test".into();
    view.errors_only = true;
    view.update(&original, Tab::Peers);
    view.peer_sheet.query = "cliente".into();
    view.useful_only = true;
    view.traffic.choice = Traffic::Sending;
    view.follow(0, &ctx);
    view.update(&snapshot()?, Tab::Peers);
    assert!(view.is_following() && view.has_peer_filters());
    assert_eq!(view.peer_sheet.query, "cliente");
    assert!(view.errors_only && view.tracker_sheet.query == "second.test");
    assert!(view.peer_sheet.order.is_empty());

    let removed = engine.remove_group_confirmed(&[original.transfer_target()], None).await;
    assert!(removed.errors.is_empty());
    assert_eq!(add().await?.id, id);
    engine.handle(id)?.wait_until_initialized().await?;
    let replacement = snapshot()?;
    assert_eq!(original.hash, replacement.hash);
    assert!(!view.matches_transfer(&replacement));
    assert_ne!(original.network_panel_id("pares"), replacement.network_panel_id("pares"));
    assert_ne!(original.network_panel_id(("pares-reproduccion", 0_usize)), replacement.network_panel_id(("pares-reproduccion", 0_usize)));
    view.update(&replacement, Tab::Peers);
    assert!(!view.is_following() && !view.has_peer_filters());
    assert_eq!(view.peer_sheet.order.len(), 2);
    assert!(view.peers.iter().all(|peer| peer.rates.is_none()));
    view.update(&replacement, Tab::Trackers);
    assert!(!view.errors_only && view.tracker_sheet.query.is_empty());
    assert_eq!(view.tracker_sheet.order.len(), 2);
    assert!(!view.matches_transfer(&original));
    let replaced = tracker_search(&ctx, &mut view, &replacement, vec![focus]);
    let new_input = search(&replaced);
    assert_ne!(new_input, old_input, "a delayed reader request for the old address field must not focus its namesake");
    assert_ne!(replaced.focus, new_input);
    engine.stop().await;
    Ok(())
}
