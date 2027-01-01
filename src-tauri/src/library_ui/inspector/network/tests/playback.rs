use super::*;
use crate::swarm::ReadPiece;

fn frame(
    ctx: &Context, view: &mut NetworkDetail, detail: &Detail,
    width: f32, offset: u64, events: Vec<egui::Event>,
) -> (TreeUpdate, bool) {
    let mut back = false;
    let output = ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            back |= view.playback_peers(ui, detail, 4, offset);
        });
    });
    (output.platform_output.accesskit_update.unwrap(), back)
}

fn visible(tree: &TreeUpdate, label: &str) -> bool {
    tree.nodes.iter().any(|(_, n)| n.value() == Some(label) || n.label() == Some(label))
}

fn rows(tree: &TreeUpdate) -> Vec<&str> {
    tree.nodes.iter().filter_map(|(_, n)| n.label()).filter(|s| s.contains("127.0.0.1:")).collect()
}

#[test]
fn playback_peer_filter_follows_new_announcements_without_changing_the_normal_peer_list() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut view = NetworkDetail::default();
    let mut detail = sample();
    let tab = Tab::PeersAt { file: 4, offset: 77 };
    detail.files.push(FileRow {
        index: 4, path: "Films/Scene.mkv".into(), bytes: 2048, progress_bytes: Some(10),
        mime: "video/x-matroska".into(), playable: true, wanted: true, priority: Default::default(),
    });
    view.update(&detail, Tab::Peers);
    view.peer_sheet.query = "Cliente A".into();
    view.peer_sheet.sort = Some((Column::Sent, false));
    view.role_filter = Some(PeerRole::Seeder);
    view.useful_only = true;
    view.filter_peers();
    assert_eq!(view.peer_sheet.order, [0]);

    detail.loaded_tab = tab;
    let swarm = detail.swarm.as_mut().unwrap();
    swarm.read_piece = Some(ReadPiece::Missing(30));
    swarm.peers.push(Peer {
        connection_id: Some(3),
        address: "127.0.0.1:45102".into(), client: None, role: "leech",
        available_pieces: Some(1), total_pieces: 32, useful_pieces: Some(1),
        missing_selected_pieces: Some(8), announces_read_piece: None,
        downloaded_bytes: 0, uploaded_bytes: 0,
    });
    for (peer, report) in swarm.peers.iter_mut().zip([Some(true), None, Some(false)]) {
        peer.announces_read_piece = report;
    }
    view.update(&detail, tab);
    for width in [370., 960.] {
        let (tree, _) = frame(&ctx, &mut view, &detail, width, 77, vec![]);
        assert!(visible(&tree, &tf("Pieza {0}", &[&31])) && visible(&tree, "Scene.mkv"));
        assert!(visible(&tree, &tf("Ordenar por {0}", &[&tr("Esta pieza")])));
        let rendered = rows(&tree);
        assert_eq!(rendered.len(), 3);
        for (address, label) in [("45100", "Anunciada"), ("45101", "Sin datos"), ("45102", "No anunciada")] {
            assert!(rendered.iter().any(|s| s.contains(address) && s.contains(tr(label))));
        }
    }
    let (tree, _) = frame(&ctx, &mut view, &detail, 370., 77, vec![]);
    frame(&ctx, &mut view, &detail, 370., 77, vec![click(&tree, tr("Solo quienes la anuncian"))]);
    let (filtered, _) = frame(&ctx, &mut view, &detail, 370., 77, vec![]);
    assert_eq!(rows(&filtered).len(), 1);
    assert!(rows(&filtered)[0].contains("45100"));
    detail.swarm.as_mut().unwrap().peers[2].announces_read_piece = Some(true);
    view.update(&detail, tab);
    let (updated, _) = frame(&ctx, &mut view, &detail, 370., 77, vec![]);
    assert_eq!(rows(&updated).len(), 2);
    assert!(rows(&updated).iter().any(|s| s.contains("45102")));

    let (waiting, _) = frame(&ctx, &mut view, &detail, 370., 78, vec![]);
    assert!(visible(&waiting, tr("Consultando la pieza…")) && rows(&waiting).is_empty());
    let following = Tab::PeersAt { file: 4, offset: 78 };
    detail.loaded_tab = following;
    view.update(&detail, following);
    let (following_frame, _) = frame(&ctx, &mut view, &detail, 370., 78, vec![]);
    assert_eq!(rows(&following_frame).len(), 2, "the next offset in this file retains the announcement filter");
    view.update(&detail, Tab::PeersAt { file: 5, offset: 0 });
    detail.loaded_tab = tab;
    view.update(&detail, tab);
    let (fresh, _) = frame(&ctx, &mut view, &detail, 370., 77, vec![]);
    assert_eq!(rows(&fresh).len(), 3, "inspecting another file starts with all peers");
    detail.swarm.as_mut().unwrap().read_piece = Some(ReadPiece::Verified(30));
    view.update(&detail, tab);
    let (done, _) = frame(&ctx, &mut view, &detail, 370., 77, vec![]);
    assert!(visible(&done, tr("La pieza ya está verificada en este equipo.")) && rows(&done).is_empty());
    let back = click(&done, tr("Volver a la lista de pares"));
    assert!(frame(&ctx, &mut view, &detail, 370., 77, vec![back]).1);
    detail.files.clear();
    let (unavailable, _) = frame(&ctx, &mut view, &detail, 370., 77, vec![]);
    assert!(visible(&unavailable, tr("La información de esta pieza no está disponible.")));

    detail.loaded_tab = Tab::Peers;
    view.update(&detail, Tab::Peers);
    assert_eq!(view.peer_sheet.query, "Cliente A");
    assert_eq!(view.peer_sheet.sort, Some((Column::Sent, false)));
    assert!(view.role_filter == Some(PeerRole::Seeder) && view.useful_only);
    assert_eq!(view.peer_sheet.order, [0]);
}
