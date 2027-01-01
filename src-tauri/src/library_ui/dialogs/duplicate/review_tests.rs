use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId, TreeUpdate};

const URLS: [&str; 7] = [
    "http://twin.test/first/announce?pass=fixture-one",
    "http://solo.test/announce",
    "http://twin.test/second/announce?pass=fixture-two",
    "https://twin.test/third/announce",
    "http://spare.test/announce",
    "udp://twin.test:80/fourth/announce",
    "http://last.test/archive/key",
];

async fn review_fixture(dir: &std::path::Path, stored: usize) -> anyhow::Result<(Arc<Desktop>, Review, Vec<String>)> {
    let (desktop, _) = crate::library_ui::workspace_tests::four_transfers(dir).await?;
    let bytes = b"d4:infod6:lengthi1e4:name8:clip.avi12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let id = desktop.engine.import_prepared(bytes.to_vec(), None, vec![], true, None).await?.id;
    let old: Vec<_> = (0..stored).map(|i| format!("http://127.0.0.1:1/old/{i}")).collect();
    desktop.engine.set_tracker_list(id, vec![], old.clone()).await?;
    let hash = desktop.engine.handle(id)?.info_hash().as_string();
    let mut magnet = url::Url::parse(&format!("magnet:?xt=urn:btih:{hash}"))?;
    for url in URLS { magnet.query_pairs_mut().append_pair("tr", url); }
    let Dialog::Duplicate(review) = Dialog::duplicate(desktop.engine.duplicate_magnet(magnet.as_str()).unwrap()) else { unreachable!() };
    Ok((desktop, review, old))
}

#[tokio::test]
async fn changing_capacity_preserves_pending_choices_and_never_checks_a_reappearing_tracker() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut review, old) = review_fixture(temp.path(), 252).await?;
    let engine = &desktop.engine;
    let id = review.transfer.id;
    assert_eq!(review.selected, [true, true, true, true, false, false, false]);
    review.query = "TWIN".into();
    review.filter();
    assert_eq!(review.visible, [0, 2, 3, 5]);
    review.set_visible(false);
    assert_eq!(review.selected, [false, true, false, false, false, false, false]);
    review.set_visible(true);
    assert_eq!(review.selected, [true, true, true, true, false, false, false]);
    let mut crowded = old.clone();
    crowded.extend(["http://outside.test/one".into(), "http://outside.test/two".into(), URLS[2].into()]);
    engine.set_tracker_list(id, old.clone(), crowded.clone()).await?;
    assert!(review.refresh(engine));
    assert_eq!(review.transfer.available_slots, 1);
    assert_eq!(review.visible, [0, 3, 5]);
    assert_eq!(review.selected, [true, true, false, true, false, false, false]);
    assert!(!review.can_add());

    engine.set_tracker_list(id, crowded, old.clone()).await?;
    assert!(review.refresh(engine));
    assert_eq!(review.visible, [0, 2, 3, 5]);
    assert_eq!(review.selected, [true, true, false, true, false, false, false]);
    assert!(review.can_add());
    let selected: Vec<_> = review.selected.iter().enumerate().filter_map(|(i, &on)| on.then_some(i)).collect();
    assert_eq!(engine.merge_duplicate_trackers(&review.transfer, &selected).await?, 3);
    assert!(review.refresh(engine));
    assert_eq!(review.visible, [2, 5]);
    assert_eq!(review.checked(), 0);
    assert_eq!(&engine.tracker_list(id)?.urls[old.len()..], [URLS[0], URLS[1], URLS[3]]);
    desktop.engine.stop().await;
    Ok(())
}

fn control<'a>(tree: &'a TreeUpdate, label: &str) -> &'a (NodeId, Node) {
    tree.nodes.iter().find(|(_, node)| node.label().or_else(|| node.value()) == Some(label))
        .unwrap_or_else(|| panic!("Missing {label}"))
}

fn click(tree: &TreeUpdate, label: &str) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest { target: control(tree, label).0, action: Action::Click, data: None })
}

#[tokio::test]
async fn filtering_safe_origins_keeps_other_choices_and_clears_on_escape_in_a_compact_review() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut review, _) = review_fixture(temp.path(), 0).await?;
    let full_height = review.window_height();
    assert!(full_height <= 410.);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |review: &mut Review, events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(340., 368.))),
            events, ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| review.controls(ui, &[], true, 270.)); })
            .platform_output.accesskit_update.unwrap()
    };
    let search = tr("Buscar un tracker");
    let menu = tr("Seleccionar");
    render(&mut review, vec![]);
    let initial = render(&mut review, vec![]);
    let bounds = control(&initial, search).1.bounds().unwrap();
    let select = control(&initial, menu).1.bounds().unwrap();
    assert!(bounds.x1 <= select.x0 && bounds.x1 - bounds.x0 > 140. && select.x1 <= 340.);
    for (_, node) in &initial.nodes {
        for text in [node.label(), node.description(), node.value()].into_iter().flatten() {
            assert!(!text.contains("fixture-") && !text.contains("/announce"));
        }
    }
    let id = Review::search_id(&ctx);
    ctx.memory_mut(|m| m.request_focus(id));
    render(&mut review, vec![egui::Event::Text("TWIN (2/2)".into())]);
    let filtered = render(&mut review, vec![]);
    assert_eq!(review.visible, [2]);
    assert!(review.window_height() < full_height);
    control(&filtered, "http://twin.test (2/2)");
    control(&filtered, tr("1 coincidencia"));
    render(&mut review, vec![click(&filtered, menu)]);
    let opened = render(&mut review, vec![]);
    render(&mut review, vec![click(&opened, tr("Desmarcar los trackers visibles"))]);
    assert_eq!(review.selected, [true, true, false, true, true, true, true]);
    assert!(review.escape_search(&ctx));
    assert_eq!(review.visible.len(), 7);
    assert!(!review.escape_search(&ctx));
    render(&mut review, vec![egui::Event::Text("fixture-two".into())]);
    let empty = render(&mut review, vec![]);
    control(&empty, tr("Ningún tracker coincide"));
    assert!(review.visible.is_empty());
    assert_eq!(review.checked(), 6);

    assert!(review.escape_search(&ctx));
    let tree = render(&mut review, vec![]);
    let name = "http://twin.test (2/2)";
    let target = control(&tree, name).0;
    let focus = egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Focus, data: None });
    let focused = render(&mut review, vec![focus]);
    assert_eq!(focused.focus, target);
    let engine = &desktop.engine;
    let id = review.transfer.id;
    let first = vec![URLS[0].to_string()];
    engine.set_tracker_list(id, vec![], first.clone()).await?;
    assert!(review.refresh(engine));
    let updated = render(&mut review, vec![]);
    assert_eq!(control(&updated, name).0, target, "the surviving row has the same accessible identity");
    assert_eq!(updated.focus, target);
    engine.set_tracker_list(id, first, vec![URLS[0].into(), URLS[2].into()]).await?;
    assert!(review.refresh(engine));
    let updated = render(&mut review, vec![]);
    assert_eq!(updated.focus, control(&updated, search).0, "the removed row returns focus to the filter");
    desktop.engine.stop().await;
    Ok(())
}
