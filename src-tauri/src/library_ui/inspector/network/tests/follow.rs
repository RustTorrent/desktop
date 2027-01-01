use super::*;
use crate::swarm::ReadPiece;
use egui::accesskit::NodeId;

const ADDRESS: &str = "127.0.0.1:45100";

fn frame(ctx: &Context, view: &mut NetworkDetail, detail: &Detail, events: Vec<egui::Event>) -> TreeUpdate {
    let output = ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(690., 430.))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| match detail.loaded_tab {
            Tab::Peers => view.peers(ui, detail, "downloading", &mut false),
            Tab::PeersAt { file, offset } => {
                assert!(!view.playback_peers(ui, detail, file, offset), "the card must return to the playback peers");
            }
            _ => unreachable!(),
        });
    });
    output.platform_output.accesskit_update.unwrap()
}

fn row<'a>(tree: &'a TreeUpdate, address: &str) -> Option<(NodeId, &'a str)> {
    let prefix = format!("{} {address},", tr("Dirección"));
    tree.nodes.iter().find_map(|(id, node)| {
        let label = node.label()?;
        label.starts_with(&prefix).then_some((*id, label))
    })
}

fn named(tree: &TreeUpdate, text: &str) -> Option<NodeId> {
    tree.nodes.iter().find_map(|(id, node)| {
        (node.value() == Some(text) || node.label() == Some(text)).then_some(*id)
    })
}

fn open(ctx: &Context, view: &mut NetworkDetail, detail: &Detail) -> NodeId {
    frame(ctx, view, detail, vec![]);
    let list = frame(ctx, view, detail, vec![]);
    let (row_id, caption) = row(&list, ADDRESS).expect("peer row");
    frame(ctx, view, detail, vec![click(&list, caption)]);
    let menu = frame(ctx, view, detail, vec![]);
    assert!(named(&menu, tr("Copiar dirección")).is_some());
    frame(ctx, view, detail, vec![click(&menu, tr("Seguir conexión"))]);
    let _ = frame(ctx, view, detail, vec![]);
    let card = frame(ctx, view, detail, vec![]);
    assert!(named(&card, ADDRESS).is_some(), "open peer address");
    assert_eq!(Some(card.focus), named(&card, tr("Volver a los pares")));
    assert!(row(&card, ADDRESS).is_none());
    row_id
}

fn escape(ctx: &Context, view: &mut NetworkDetail, detail: &Detail) -> TreeUpdate {
    let key = egui::Event::Key {
        key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
    };
    frame(ctx, view, detail, vec![key]);
    frame(ctx, view, detail, vec![]);
    frame(ctx, view, detail, vec![])
}

#[test]
fn follow_from_the_peer_menu_survives_sort_and_returns_focus_to_the_original_row() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut view = NetworkDetail::default();
    let mut detail = sample();
    view.update(&detail, Tab::Peers);
    let original = open(&ctx, &mut view, &detail);
    let swarm = detail.swarm.as_mut().unwrap();
    swarm.sampled_at = Some(swarm.sampled_at.unwrap() + Duration::from_secs(1));
    swarm.peers[0].downloaded_bytes += 512;
    swarm.peers[1].downloaded_bytes += 4096;
    view.update(&detail, Tab::Peers);
    let card = frame(&ctx, &mut view, &detail, vec![]);
    assert!(named(&card, &format!("{}/s", bytes(512))).is_some());
    assert!(named(&card, &format!("{}/s", bytes(4096))).is_none());
    let list = escape(&ctx, &mut view, &detail);
    let row_y = |id| list.nodes.iter().find(|(node_id, _)| *node_id == id).unwrap().1.bounds().unwrap().y0;
    let other = row(&list, "127.0.0.1:45101").unwrap().0;
    assert!(row_y(other) < row_y(original), "peer order changed with the measured rates");
    assert_eq!(list.focus, original);
}

#[test]
fn returning_to_a_peer_sorted_to_the_end_scrolls_the_virtual_list_to_its_focused_row() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut view = NetworkDetail::default();
    let mut detail = sample();
    let swarm = detail.swarm.as_mut().unwrap();
    for offset in 2..100u16 {
        swarm.peers.push(Peer {
            connection_id: Some(u64::from(offset) + 1), address: format!("127.0.0.1:{}", 45100 + offset),
            client: None, role: "leech", downloaded_bytes: 256, uploaded_bytes: 0,
            available_pieces: Some(1), total_pieces: 32, useful_pieces: None,
            missing_selected_pieces: Some(8), announces_read_piece: None,
        });
    }
    view.update(&detail, Tab::Peers);
    let original = open(&ctx, &mut view, &detail);
    let swarm = detail.swarm.as_mut().unwrap();
    swarm.sampled_at = Some(swarm.sampled_at.unwrap() + Duration::from_secs(1));
    for peer in swarm.peers.iter_mut().skip(1) {
        peer.downloaded_bytes += 512;
    }
    view.update(&detail, Tab::Peers);
    assert_eq!(view.peer_sheet.order.last(), Some(&0));
    let list = escape(&ctx, &mut view, &detail);
    assert_eq!(list.focus, original);
    let bounds = |id| list.nodes.iter().find(|(node_id, _)| *node_id == id).unwrap().1.bounds().unwrap();
    let header = named(&list, &tf("Ordenar por {0}", &[&tr("Dirección")])).unwrap();
    let visible_row = bounds(original);
    assert!(visible_row.y0 >= bounds(header).y1 - 1. && visible_row.y1 <= 430.,
        "focused peer should be fully visible below the sticky column headers: {visible_row:?}");
    assert!(row(&list, "127.0.0.1:45101").is_none(), "first sorted row should have scrolled off screen");
}

#[test]
fn hidden_or_replaced_peer_returns_to_the_address_header_without_losing_the_role_filter() {
    for reconnected in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut view = NetworkDetail::default();
        let mut detail = sample();
        view.update(&detail, Tab::Peers);
        frame(&ctx, &mut view, &detail, vec![]);
        let list = frame(&ctx, &mut view, &detail, vec![]);
        frame(&ctx, &mut view, &detail, vec![click(&list, &format!("{} 1", tr("Seeders")))]);
        open(&ctx, &mut view, &detail);
        let swarm = detail.swarm.as_mut().unwrap();
        swarm.sampled_at = Some(swarm.sampled_at.unwrap() + Duration::from_secs(1));
        let current = &mut swarm.peers[0];
        if reconnected {
            current.connection_id = Some(89);
            current.client = Some("Replacement client".into());
        } else {
            current.role = "leech";
        }
        view.update(&detail, Tab::Peers);
        let card = frame(&ctx, &mut view, &detail, vec![]);
        assert_eq!(named(&card, tr("Conexión finalizada")).is_some(), reconnected);
        assert!(named(&card, "Replacement client").is_none());
        assert!(named(&card, "Cliente A").is_some());
        let list = escape(&ctx, &mut view, &detail);
        assert_eq!(Some(list.focus), named(&list, &tf("Ordenar por {0}", &[&tr("Dirección")])));
        assert!(view.role_filter == Some(PeerRole::Seeder));
        assert_eq!(row(&list, ADDRESS).is_some(), reconnected);
    }
}

#[test]
fn playback_card_follows_announcements_for_the_next_piece_and_returns_to_the_same_file() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut view = NetworkDetail::default();
    let mut detail = sample();
    let tab = Tab::PeersAt { file: 4, offset: 77 };
    detail.loaded_tab = tab;
    detail.files.push(FileRow {
        index: 4, path: "Films/Scene.mkv".into(), bytes: 2048, progress_bytes: Some(10),
        mime: "video/x-matroska".into(), playable: true, wanted: true, priority: Default::default(),
    });
    let swarm = detail.swarm.as_mut().unwrap();
    swarm.read_piece = Some(ReadPiece::Missing(30));
    swarm.peers[0].announces_read_piece = Some(true);
    view.update(&detail, tab);
    let original = open(&ctx, &mut view, &detail);
    let card = frame(&ctx, &mut view, &detail, vec![]);
    assert!(named(&card, tr("Esta pieza")).is_some() && named(&card, tr("Anunciada")).is_some());

    let next = Tab::PeersAt { file: 4, offset: 88 };
    detail.loaded_tab = next;
    let swarm = detail.swarm.as_mut().unwrap();
    swarm.sampled_at = Some(swarm.sampled_at.unwrap() + Duration::from_secs(1));
    swarm.read_piece = Some(ReadPiece::Missing(31));
    swarm.peers[0].announces_read_piece = Some(false);
    view.update(&detail, next);
    let card = frame(&ctx, &mut view, &detail, vec![]);
    assert!(named(&card, tr("No anunciada")).is_some() && named(&card, tr("Anunciada")).is_none());
    let list = escape(&ctx, &mut view, &detail);
    assert!(named(&list, "Scene.mkv").is_some() && named(&list, &tf("Pieza {0}", &[&32])).is_some());
    assert_eq!(list.focus, original);
    assert!(row(&list, ADDRESS).unwrap().1.contains(tr("No anunciada")));
}
