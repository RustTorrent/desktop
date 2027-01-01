use super::*;
use egui::accesskit::{Action, ActionRequest};

fn peer() -> Connection {
    let detail = super::super::tests::sample();
    Connection::new(&detail.swarm.as_ref().unwrap().peers[0], Some((20, 0)), Some(Duration::from_secs(1)))
}

#[test]
fn follow_requires_a_transport_and_updates_only_the_same_endpoint_and_connection() {
    let mut original = peer();
    original.connection_id = None;
    assert!(FollowedPeer::new(&original).is_none());
    original.connection_id = Some(1);
    let mut follow = FollowedPeer::new(&original).unwrap();
    let row = follow.row_id();
    original.received = 95;
    original.sent = 9;
    original.announces_read_piece = Some(true);
    let mut other = peer();
    other.address = "[::1]:51413".into();
    follow.refresh(&[other.clone(), original.clone()]);
    assert_eq!((follow.peer.received, follow.peer.sent), (95, 9));
    assert_eq!(follow.peer.announces_read_piece, Some(true));
    assert!(!follow.ended);

    // Same address with a new socket, same id at a different endpoint, and an
    // unidentifiable socket must all leave the final observation untouched.
    let mut reconnected = peer();
    reconnected.connection_id = Some(2);
    reconnected.received = 4096;
    let mut unknown = reconnected.clone();
    unknown.connection_id = None;
    follow.refresh(&[other, unknown, reconnected]);
    assert!(follow.ended);
    assert_eq!(follow.row_id(), row);
    assert!(follow.peer.rate(Column::Download).is_none());
    assert!(follow.peer.rate(Column::Upload).is_none());
    assert!(follow.peer.announces_read_piece.is_none());
    assert_eq!(follow.peer.useful, Some((8, 8)));
    assert_eq!((follow.peer.received, follow.peer.sent), (95, 9));
    original.received = 1024;
    follow.refresh(&[original]);
    assert!(follow.ended);
    assert_eq!(follow.peer.received, 95);
}

#[test]
fn compact_card_preserves_ipv6_copy_back_focus_and_playback_context() {
    let mut connection = peer();
    connection.address = "[2001:db8:ffff:ffff:ffff:ffff:ffff:ffff]:65535".into();
    connection.socket = connection.address.parse().ok();
    connection.announces_read_piece = Some(true);
    let mut follow = FollowedPeer::new(&connection).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |follow: &FollowedPeer, view, opening, events| {
        let mut exit = false;
        let result = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(334., 330.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                exit = follow.show(ui, view, opening);
            });
        });
        (result, exit)
    };
    let peers = TableView::Peers { useful_only: false };
    let _ = render(&follow, peers, true, vec![]);
    let (result, _) = render(&follow, TableView::Playback, false, vec![]);
    let tree = result.platform_output.accesskit_update.as_ref().unwrap();
    let find = |text: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(text) || n.value() == Some(text));
    let (back, back_node) = find(tr("Volver a los pares")).unwrap();
    let (copy, copy_node) = find(tr("Copiar dirección")).unwrap();
    assert_eq!(tree.focus, *back);
    let back_bounds = back_node.bounds().unwrap();
    let copy_bounds = copy_node.bounds().unwrap();
    let title = find(&connection.address).unwrap().1.bounds().unwrap();
    assert!(back_bounds.x1 <= title.x0 && title.x1 <= copy_bounds.x0);
    assert!(copy_bounds.x1 <= 334.);
    assert!((copy_bounds.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1.);
    assert!((copy_bounds.height() - back_bounds.height()).abs() <= 1.);
    let copy_text = result.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == tr("Copiar dirección") => {
            Some(text.galley.rect.translate(text.pos.to_vec2()))
        }
        _ => None,
    }).expect("painted copy caption");
    assert!(f64::from(copy_text.left()) - copy_bounds.x0 >= 11. &&
        copy_bounds.x1 - f64::from(copy_text.right()) >= 11., "copy caption needs 12 points on both sides");
    for label in ["Cliente", "Tipo", "Esta pieza", "Anunciada", "Disponibilidad", "Piezas útiles", "Bajada", "Subida", "Recibido", "Enviado"] {
        assert!(find(tr(label)).is_some(), "{label}");
    }
    let copy_event = egui::Event::AccessKitActionRequest(ActionRequest {
        target: *copy, action: Action::Click, data: None,
    });
    let (copied, exit) = render(&follow, TableView::Playback, false, vec![copy_event]);
    assert!(!exit);
    assert!(copied.platform_output.commands.iter().any(|command| {
        matches!(command, egui::OutputCommand::CopyText(text) if text == &connection.address)
    }));
    follow.refresh(&[]);
    let (ended, _) = render(&follow, peers, false, vec![]);
    let tree = ended.platform_output.accesskit_update.unwrap();
    let visible = |key| tree.nodes.iter().any(|(_, n)| n.label() == Some(tr(key)) || n.value() == Some(tr(key)));
    assert!(visible("Conexión finalizada") && visible("Últimos datos observados antes de la desconexión."));
    assert!(!visible("Esta pieza"));
    let escape = egui::Event::Key {
        key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
    };
    assert!(render(&follow, peers, false, vec![escape]).1);
}
