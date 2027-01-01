use super::*;
use egui::accesskit::{Action, ActionRequest, SortDirection, TreeUpdate};

mod tracker_errors;
mod follow;
mod playback;
mod transfer_instance;

pub(super) fn sample() -> Detail {
    let first = "https://account:my-credential@tracker.test:8443/passkey-711/announce?token=hidden";
    let other = "udp://second.test:6969/announce";
    Detail {
        source: Default::default(),
        id: 2,
        loaded_tab: Tab::Peers,
        hash: "a".repeat(40),
        files: vec![],
        failed_file_index: None,
        pieces: None,
        folder: FolderStatus {
            path: "demo".into(),
            pending_token: None,
            pending_path: None,
            pending_relink: None,
            move_error: None,
            recovery_folder: None,
        },
        trackers: TrackerList {
            urls: vec![first.into(), other.into()],
            private: false,
        },
        swarm: Some(Swarm {
            sampled_at: Some(Instant::now()),
            peers: vec![
                Peer {
                    connection_id: Some(1),
                    address: "127.0.0.1:45100".into(),
                    client: Some("Cliente A".into()),
                    role: "seed",
                    downloaded_bytes: 32,
                    uploaded_bytes: 1,
                    available_pieces: Some(32),
                    total_pieces: 32,
                    useful_pieces: Some(8),
                    missing_selected_pieces: Some(8),
                    announces_read_piece: None,
                },
                Peer {
                    connection_id: Some(2),
                    address: "127.0.0.1:45101".into(),
                    client: None,
                    role: "unknown",
                    downloaded_bytes: 4096,
                    uploaded_bytes: 44,
                    available_pieces: None,
                    total_pieces: 32,
                    useful_pieces: None,
                    missing_selected_pieces: Some(8),
                    announces_read_piece: None,
                },
            ],
            coverage: None,
            read_piece: None,
            trackers: vec![Announce {
                url: first.into(),
                failure: None,
                retry_in_seconds: None,
                manual_retry: None,
                retrying: false,
                seeders: Some(73),
                leechers: Some(0),
                age_seconds: 240,
                stale: false,
            }],
        }),
    }
}

fn click(tree: &TreeUpdate, label: &str) -> egui::Event {
    let (id, _) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(label))
        .unwrap();
    egui::Event::AccessKitActionRequest(ActionRequest {
        target: *id,
        action: Action::Click,
        data: None,
    })
}

#[test]
fn peer_type_and_text_stay_composed_while_connections_change() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut detail = sample();
    let mut view = NetworkDetail::default();
    let render = |view: &mut NetworkDetail, detail: &Detail, width, events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 340.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| view.peers(ui, detail, "downloading", &mut false));
        }).platform_output.accesskit_update.unwrap()
    };
    let control = |tree: &TreeUpdate, label: &str| {
        tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().0
    };
    view.update(&detail, Tab::Peers);
    for width in [335., 520., 980.] {
        render(&mut view, &detail, width, vec![]);
        let tree = render(&mut view, &detail, width, vec![]);
        let bounds: Vec<_> = ["Todos 2", "Seeders 1", "Leechers 0", "Sin identificar 1", "Con piezas útiles", "Buscar un par", "Actividad del par"]
            .iter().map(|label| {
                let node = &tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().1;
                if *label == "Con piezas útiles" {
                    assert_eq!(node.role(), egui::accesskit::Role::CheckBox);
                } else if *label == "Actividad del par" {
                    assert_eq!(node.value(), Some(tr("Toda la actividad")));
                } else if *label != "Buscar un par" {
                    assert_eq!(node.role(), egui::accesskit::Role::RadioButton);
                    assert_eq!(node.is_selected(), Some(*label == "Todos 2"));
                }
                node.bounds().unwrap()
            }).collect();
        for (i, a) in bounds.iter().enumerate() {
            assert!(a.x0 >= 0. && a.x1 <= width as f64 && a.y0 >= 0. && a.y1 <= 340., "{width} {a:?}");
            for b in &bounds[i+1..] {
                assert!(a.x1 <= b.x0 || b.x1 <= a.x0 || a.y1 <= b.y0 || b.y1 <= a.y0, "{width} {a:?} {b:?}");
            }
        }
    }
    let tree = render(&mut view, &detail, 520., vec![]);
    render(&mut view, &detail, 520., vec![click(&tree, "Seeders 1")]);
    let tree = render(&mut view, &detail, 520., vec![]);
    assert_eq!(view.peer_sheet.order, [0]);
    let input = control(&tree, "Buscar un par");
    render(&mut view, &detail, 520., vec![egui::Event::AccessKitActionRequest(ActionRequest {
        target: input, action: Action::Focus, data: None,
    })]);
    render(&mut view, &detail, 520., vec![egui::Event::Text("45101".into())]);
    let tree = render(&mut view, &detail, 520., vec![]);
    assert!(view.peer_sheet.order.is_empty());
    control(&tree, "Quitar filtros");
    // The same socket announces a full copy. Refreshing and changing the sort
    // must keep both filters, including the partial port number in the query.
    let second = &mut detail.swarm.as_mut().unwrap().peers[1];
    second.role = "seed";
    second.available_pieces = Some(32);
    view.update(&detail, Tab::Peers);
    let tree = render(&mut view, &detail, 520., vec![]);
    let sort = tf("Ordenar por {0}", &[&tr("Subida")]);
    render(&mut view, &detail, 520., vec![click(&tree, &sort)]);
    assert_eq!(view.peer_sheet.order, [1]);
    let tree = render(&mut view, &detail, 520., vec![]);
    render(&mut view, &detail, 520., vec![click(&tree, "Sin identificar 0")]);
    let tree = render(&mut view, &detail, 520., vec![]);
    render(&mut view, &detail, 520., vec![click(&tree, "Quitar filtros")]);
    assert_eq!(view.peer_sheet.order.len(), 2);
    assert!(view.peer_sheet.query.is_empty() && view.role_filter.is_none());
    let tree = render(&mut view, &detail, 520., vec![]);
    render(&mut view, &detail, 520., vec![click(&tree, "Leechers 0")]);
    detail.hash = "b".repeat(40);
    view.update(&detail, Tab::Peers);
    assert_eq!(view.peer_sheet.order.len(), 2);
    assert!(view.role_filter.is_none());
}

#[test]
fn useful_peers_follow_the_selection_and_keep_unknown_counts_below_zero() {
    let mut detail = sample();
    detail.swarm.as_mut().unwrap().peers.push(Peer {
        connection_id: Some(3),
        address: "127.0.0.1:45102".into(), client: None, role: "leech",
        available_pieces: Some(12), total_pieces: 32,
        useful_pieces: Some(0), missing_selected_pieces: Some(8),
        announces_read_piece: None,
        downloaded_bytes: 0, uploaded_bytes: 0,
    });
    let mut view = NetworkDetail::default();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |view: &mut NetworkDetail, detail: &Detail, width, events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 420.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| view.peers(ui, detail, "downloading", &mut false));
        }).platform_output.accesskit_update.unwrap()
    };
    view.update(&detail, Tab::Peers);
    render(&mut view, &detail, 990., vec![]);
    let tree = render(&mut view, &detail, 990., vec![]);
    let header = tf("Ordenar por {0}", &[&tr("Piezas útiles")]);
    for wanted in ["Piezas útiles 8 de 8 pendientes", "Piezas útiles 0 de 8 pendientes", "Piezas útiles Sin anunciar"] {
        assert!(tree.nodes.iter().any(|(_, n)| n.label().is_some_and(|s| s.contains(wanted))));
    }
    render(&mut view, &detail, 990., vec![click(&tree, &header)]);
    assert_eq!(view.peer_sheet.order, [0, 2, 1]);
    let tree = render(&mut view, &detail, 990., vec![]);
    render(&mut view, &detail, 990., vec![click(&tree, &header)]);
    assert_eq!(view.peer_sheet.order, [2, 0, 1]);
    let tree = render(&mut view, &detail, 360., vec![]);
    assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(&header)));
    render(&mut view, &detail, 360., vec![click(&tree, tr("Con piezas útiles"))]);
    assert!(view.useful_only);
    assert_eq!(view.peer_sheet.order, [0]);
    let tree = render(&mut view, &detail, 360., vec![]);
    render(&mut view, &detail, 360., vec![click(&tree, "Leechers 1")]);
    assert!(view.peer_sheet.order.is_empty());
    let swarm = detail.swarm.as_mut().unwrap();
    swarm.peers[2].useful_pieces = Some(3);
    view.update(&detail, Tab::Peers);
    assert_eq!(view.peer_sheet.order, [2]);
    let tree = render(&mut view, &detail, 360., vec![]);
    render(&mut view, &detail, 360., vec![click(&tree, "Todos 3")]);
    assert_eq!(view.peer_sheet.order, [2, 0]);

    // Completing the only wanted file leaves a known zero, while an unreported
    // remote bitfield stays unknown. The availability of the full torrent is independent.
    let swarm = detail.swarm.as_mut().unwrap();
    for p in &mut swarm.peers {
        p.missing_selected_pieces = Some(0);
        p.useful_pieces = p.available_pieces.map(|_| 0);
    }
    swarm.coverage = Some(crate::swarm::PeerCoverage { announced: 0, missing: 0 });
    view.update(&detail, Tab::Peers);
    assert!(view.peer_sheet.order.is_empty());
    let tree = render(&mut view, &detail, 360., vec![]);
    assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(tr("La selección ya está completa."))));
    render(&mut view, &detail, 360., vec![click(&tree, tr("Quitar filtros"))]);
    assert!(!view.useful_only && view.peer_sheet.order == [0, 2, 1]);
}

#[test]
fn sorting_tracker_reports_keeps_missing_counts_below_real_zeroes_in_both_layouts() {
    let mut detail = sample();
    let servers = [
        ("a", Some(2), Some(3)), ("b", None, Some(9)), ("c", Some(0), None),
        ("d", Some(2), None), ("e", None, None), ("f", Some(2), Some(0)),
    ];
    let mut reports = Vec::new();
    detail.trackers.urls.clear();
    for (i, (host, seeders, leechers)) in servers.into_iter().enumerate() {
        let url = format!("https://{host}.test/announce");
        detail.trackers.urls.push(url.clone());
        if seeders.is_some() || leechers.is_some() {
            reports.push(Announce {
                url, seeders, leechers, failure: None, retry_in_seconds: None, manual_retry: None, retrying: false,
                age_seconds: i as u64 + 1, stale: false,
            });
        }
    }
    detail.swarm.as_mut().unwrap().trackers = reports;
    for (width, column, first, second) in [
        (820., "Seeders", "adfcbe", "cadfbe"),
        (820., "Leechers", "bafcde", "fabcde"),
        (820., "Último anuncio", "abcdfe", "fdcbae"),
        (380., "Seeders / Leechers", "afdcbe", "cfadbe"),
    ] {
        let mut view = NetworkDetail::default();
        view.update(&detail, Tab::Trackers);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut render = |events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 460.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| { view.trackers(ui, &detail, &mut false); });
            }).platform_output.accesskit_update.unwrap()
        };
        render(vec![]);
        let mut tree = render(vec![]);
        for expected in [first, second] {
            render(vec![click(&tree, &tf("Ordenar por {0}", &[&tr(column)]))]);
            tree = render(vec![]);
            let mut rows = tree.nodes.iter().filter_map(|(_, n)| {
                let (_, rest) = n.label()?.split_once("https://")?;
                Some((n.bounds()?.y0, rest.chars().next()?))
            }).collect::<Vec<_>>();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            let visible: String = rows.iter().map(|&(_, host)| host).collect();
            assert_eq!(visible, expected, "{column} at {width} pt");
        }
    }
}

#[test]
fn filtered_tracker_opens_its_configured_position_without_exposing_the_announce_url() {
    let mut detail = sample();
    detail.trackers.urls.insert(0, "udp://other.test:8080".into());
    detail.trackers.urls.push("https://tracker.test:8443/second-private-path".into());
    // Configured trackers can be inspected before there is an announce report.
    detail.swarm = None;
    let mut view = NetworkDetail::default();
    view.update(&detail, Tab::Trackers);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut render = |events: Vec<egui::Event>| {
        let mut edit = None;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(820., 440.))),
            events,
            ..Default::default()
        };
        let tree = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(super::super::Action::EditTrackers(selected)) = view.trackers(ui, &detail, &mut false) {
                    edit = Some(selected);
                }
            });
        }).platform_output.accesskit_update.unwrap();
        (tree, edit)
    };
    render(vec![]);
    let (tree, _) = render(vec![]);
    let field = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Buscar un tracker"))).unwrap().0;
    render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
        target: field, action: Action::Focus, data: None,
    })]);
    render(vec![egui::Event::Text("tracker.test".into())]);
    let (filtered, _) = render(vec![]);
    assert!(!filtered.nodes.iter().any(|(_, n)| n.label().is_some_and(|s| s.contains("other.test"))));
    render(vec![click(&filtered, &tf("Ordenar por {0}", &[&tr("Tracker")]))]);
    let (sorted, _) = render(vec![]);
    let row = sorted.nodes.iter().find_map(|(_, n)| n.label().filter(|s| s.contains("tracker.test:8443 (2)"))).unwrap();
    render(vec![click(&sorted, row)]);
    let (menu, _) = render(vec![]);
    for (_, node) in &menu.nodes {
        for text in [node.label(), node.value(), node.description()].into_iter().flatten() {
            assert!(!text.contains("second-private-path") && !text.contains("my-credential"));
        }
    }
    let (_, edit) = render(vec![click(&menu, tr("Gestionar este tracker…"))]);
    assert_eq!(edit, Some(Some(3)));
}

#[test]
fn peer_and_tracker_snapshots_use_the_full_width_and_only_display_their_own_records() {
    let detail = sample();
    for (width, dark) in [(388., false), (388., true), (640., false), (980., false), (980., true)] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        let render = |view: &mut NetworkDetail, tab: Tab, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 255.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| match tab {
                        Tab::Peers => view.peers(ui, &detail, "downloading", &mut false),
                        Tab::Trackers => {
                            view.trackers(ui, &detail, &mut false);
                        }
                        Tab::Files | Tab::Pieces(_) | Tab::PeersAt { .. } => unreachable!(),
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let mut view = NetworkDetail::default();
        for tab in [Tab::Peers, Tab::Trackers] {
            view.update(&detail, tab);
            render(&mut view, tab, vec![]);
            let tree = render(&mut view, tab, vec![]);
            let mut headers: Vec<_> = tree
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    node.label()
                        .filter(|l| l.starts_with("Ordenar por "))
                        .and_then(|_| node.bounds())
                })
                .collect();
            headers.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let expected = if width < 500. {
                3
            } else if width < 700. {
                4
            } else if tab == Tab::Peers {
                7
            } else {
                5
            };
            assert_eq!(headers.len(), expected);
            assert!(
                headers.first().unwrap().x0 <= 16.
                    && headers.last().unwrap().x1 >= width as f64 - 28.,
                "{headers:?}"
            );
            assert!(headers.windows(2).all(|p| p[0].x1 <= p[1].x0 + 1.));
            let labels: Vec<_> = tree.nodes.iter().filter_map(|(_, n)| n.label()).collect();
            assert!(!labels.iter().any(|s| {
                ["account", "my-credential", "passkey-711", "token=hidden"]
                    .iter()
                    .any(|secret| s.contains(secret))
            }));
            if tab == Tab::Peers {
                assert!(labels.contains(&"Todos 2"));
                assert!(labels.iter().any(|s| s.contains("Cliente A")));
                assert!(!labels.iter().any(|s| s.contains("tracker.test")));
                for header in ["Ordenar por Bajada", "Ordenar por Subida"] {
                    assert!(labels.contains(&header));
                }
                let sort_direction = |tree: &TreeUpdate, header: &str| {
                    tree.nodes.iter().find(|(_, n)| n.label() == Some(header)).unwrap().1.sort_direction()
                };
                assert_eq!(sort_direction(&tree, "Ordenar por Bajada"), Some(SortDirection::Descending));
                assert!(labels.iter().any(|s| s.contains("32 de 32 piezas") && s.contains("Recibido") && s.contains("Enviado")));
                assert!(labels.iter().any(|s| s.contains("Disponibilidad Sin anunciar")));
                if width > 800. {
                    let sort = click(&tree, "Ordenar por Disponibilidad");
                    render(&mut view, tab, vec![sort]);
                    let sorted = render(&mut view, tab, vec![]);
                    let top = |tree: &TreeUpdate, addr: &str| {
                        tree
                            .nodes
                            .iter()
                            .find(|(_, n)| n.label().is_some_and(|s| s.contains(addr)))
                            .unwrap()
                            .1
                            .bounds()
                            .unwrap()
                            .y0
                    };
                    assert_eq!(sort_direction(&sorted, "Ordenar por Disponibilidad"), Some(SortDirection::Descending));
                    assert!(top(&sorted, "127.0.0.1:45100") < top(&sorted, "127.0.0.1:45101"));
                    render(&mut view, tab, vec![click(&sorted, "Ordenar por Disponibilidad")]);
                    let sorted = render(&mut view, tab, vec![]);
                    assert_eq!(sort_direction(&sorted, "Ordenar por Disponibilidad"), Some(SortDirection::Ascending));
                    assert!(top(&sorted, "127.0.0.1:45100") < top(&sorted, "127.0.0.1:45101"));
                    let row = sorted
                        .nodes
                        .iter()
                        .find_map(|(_, node)| {
                            node.label().filter(|s| s.contains("127.0.0.1:45100"))
                        })
                        .unwrap();
                    render(&mut view, tab, vec![click(&sorted, row)]);
                    let showing_menu = |tree: &TreeUpdate| {
                        tree.nodes
                            .iter()
                            .any(|(_, n)| n.label() == Some("Copiar dirección"))
                    };
                    assert!(showing_menu(&render(&mut view, tab, vec![])));
                    render(
                        &mut view,
                        tab,
                        vec![egui::Event::Key {
                            key: egui::Key::Escape,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: Default::default(),
                        }],
                    );
                    let closed = render(&mut view, tab, vec![]);
                    assert!(!showing_menu(&closed));
                    let (_, node) = closed
                        .nodes
                        .iter()
                        .find(|(_, n)| n.label() == Some(row))
                        .unwrap();
                    let bounds = node.bounds().unwrap();
                    let pos = egui::pos2(
                        (bounds.x0 + bounds.x1) as f32 * 0.5,
                        (bounds.y0 + bounds.y1) as f32 * 0.5,
                    );
                    for pressed in [true, false] {
                        render(
                            &mut view,
                            tab,
                            vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Secondary,
                                    pressed,
                                    modifiers: Default::default(),
                                },
                            ],
                        );
                    }
                    assert!(showing_menu(&render(&mut view, tab, vec![])));
                }
            } else {
                assert!(!labels.iter().any(|s| s.contains("127.0.0.1")));
                assert!(
                    labels
                        .iter()
                        .any(|s| s.contains("https://tracker.test:8443")
                            && s.contains("Seeders 73")
                            && s.contains("Leechers 0"))
                );
                assert!(labels.iter().any(|s| s.contains("udp://second.test:6969")
                    && s.contains("Sin anuncio recibido")
                    && s.contains("Seeders —")));
                let search = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some("Buscar un tracker"))
                    .unwrap()
                    .0;
                let focused = egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Focus,
                    target: search,
                    data: None,
                });
                render(&mut view, tab, vec![focused]);
                render(&mut view, tab, vec![egui::Event::Text("second".into())]);
                let filtered = render(&mut view, tab, vec![]);
                let names: Vec<_> = filtered
                    .nodes
                    .iter()
                    .filter_map(|(_, n)| n.label())
                    .collect();
                assert!(names.iter().any(|s| s.contains("udp://second.test")));
                assert!(!names.iter().any(|s| s.contains("https://tracker.test")));
            }
        }
    }
}

#[test]
fn rejected_announce_shows_status_and_retry_without_tracker_secrets() {
    let detail = sample();
    let mut report = detail.swarm.unwrap().trackers.remove(0);
    report.failure = Some(librqbit::TrackerFailure::Http(403));
    report.seeders = None;
    report.leechers = None;
    report.retry_in_seconds = Some(8);
    let endpoint = Endpoint::new(&report.url, Some(&report), false);
    let summary = endpoint.detail(TableView::Trackers);
    assert!(summary.iter().any(|(col, text)| *col == Column::Report
        && text.contains("403") && text.contains("8 s")));
    assert!(summary.iter().all(|(_, text)| !text.contains("my-credential") && !text.contains("passkey-711")));
    assert_eq!(endpoint.text(Column::Counts, &[]).0, "— / —");
    let inactive = Endpoint::new(&report.url, Some(&report), true);
    assert_eq!(inactive.status, tr("Inactivo en torrent privado"));
    assert_eq!(inactive.timing(), None);
}

#[test]
fn connection_activity_requires_two_valid_samples_of_the_same_connection() {
    let d = sample();
    let p = &d.swarm.as_ref().unwrap().peers[1];
    assert_eq!(Connection::new(p, None, None).rates, None);
    assert_eq!(
        Connection::new(p, Some((3072, 12)), Some(Duration::from_secs(2))).rates,
        Some((512, 16))
    );
    assert_eq!(
        Connection::new(p, Some((9999, 0)), Some(Duration::from_secs(1))).rates,
        None
    );
    assert_eq!(Connection::new(p, Some((4096, 44)), Some(Duration::from_secs(1))).rates, Some((0, 0)));
    assert_eq!(Connection::new(p, Some((0, 0)), Some(Duration::from_millis(100))).rates, None);
}

#[test]
fn a_sub_byte_rate_is_visible_and_sorts_above_idle_before_considering_the_other_direction() {
    let d = sample();
    let peer = &d.swarm.as_ref().unwrap().peers[1];
    let sample = |down, up| Connection::new(peer,
        Some((peer.downloaded_bytes - down, peer.uploaded_bytes - up)), Some(Duration::from_secs(5)));
    let slow_down = sample(1, 0);
    let slow_up = sample(0, 1);
    let busy_down = sample(10, 0);
    let busy_up = sample(0, 10);
    let idle = sample(0, 0);
    let unknown = Connection::new(peer, None, None);
    let less_than_one = format!("< {}/s", bytes(1));
    assert!(slow_down.compare(&busy_up, Column::Download).is_gt());
    assert!(slow_up.compare(&busy_down, Column::Upload).is_gt());
    assert!(busy_down.compare(&slow_down, Column::Download).is_gt());
    for (slow, col) in [(&slow_down, Column::Download), (&slow_up, Column::Upload)] {
        assert!(slow.compare(&idle, Column::Activity).is_gt());
        for metric in [col, Column::Activity] {
            assert_eq!(slow.text(metric, &[]).0, less_than_one);
            assert_eq!(idle.text(metric, &[]).0, format!("{}/s", bytes(0)));
            assert_eq!(unknown.text(metric, &[]).0, "—");
            assert!(!unknown.known(metric));
        }
    }
}

#[test]
fn delayed_ui_delivery_uses_peer_sample_time_and_reconnects_start_a_new_baseline() {
    let mut detail = sample();
    let mut view = NetworkDetail::default();
    let start = Instant::now();
    let mut observe = |second: Option<u64>, connection, received, sent| {
        let swarm = detail.swarm.as_mut().unwrap();
        swarm.sampled_at = second.map(|s| start + Duration::from_secs(s));
        let peer = &mut swarm.peers[0];
        peer.connection_id = connection;
        peer.downloaded_bytes = received;
        peer.uploaded_bytes = sent;
        view.update(&detail, Tab::Peers);
        (view.peers[0].rates, view.peers[0].activity)
    };
    // Apply both results immediately; their counters were sampled two seconds apart.
    let first = Some(123);
    let next = Some(124);
    let unknown = (None, None);
    assert_eq!(observe(Some(0), first, 100, 50), unknown);
    assert_eq!(observe(Some(2), first, 300, 60), (Some((100, 5)), Some((true, true))));
    // Same endpoint, same peer ID and increasing counters on a fresh transport.
    assert_eq!(observe(Some(3), next, 400, 100), unknown);
    assert_eq!(observe(Some(8), next, 401, 100), (Some((0, 0)), Some((true, false))));
    assert_eq!(observe(Some(9), next, 401, 100), (Some((0, 0)), Some((false, false))));
    assert_eq!(observe(Some(18), next, 900, 100), unknown);
    assert_eq!(observe(Some(19), next, 900, 99), unknown);
    assert_eq!(observe(Some(20), next, 900, 109), (Some((0, 10)), Some((false, true))));
    assert_eq!(observe(Some(21), None, 901, 110), unknown);
    assert_eq!(observe(Some(22), None, 902, 111), unknown);
    assert_eq!(observe(None, next, 910, 130), unknown);
    assert_eq!(observe(Some(24), next, 910, 130), unknown);
    assert_eq!(observe(Some(23), next, 910, 130), unknown);
}

#[test]
fn peer_rates_resume_from_fresh_counters_after_a_long_gap() {
    let mut detail = sample();
    let peer = &mut detail.swarm.as_mut().unwrap().peers[0];
    let previous = Some((0, 0));
    assert!(Connection::new(peer, previous, Some(Duration::from_secs(5))).rates.is_some());
    let resumed = Connection::new(peer, previous, Some(Duration::from_secs(3600)));
    assert!(resumed.rates.is_none());
    peer.downloaded_bytes += 48;
    peer.uploaded_bytes += 15;
    let next = Connection::new(peer, Some((resumed.received, resumed.sent)), Some(Duration::from_secs(1)));
    assert_eq!(next.rates, Some((48, 15)));
}

#[test]
fn peers_sort_by_direction_and_piece_fraction_and_distinguish_zero_from_unknown() {
    let mut detail = sample();
    let peers = &mut detail.swarm.as_mut().unwrap().peers;
    peers[0].address = "127.0.0.2:6000".into();
    peers[0].available_pieces = Some(1);
    peers[0].total_pieces = 4;
    peers[1].address = "127.0.0.10:6000".into();
    peers[1].available_pieces = Some(2);
    peers[1].total_pieces = 100;
    let delta = Some(Duration::from_secs(1));
    let a = Connection::new(&peers[0], Some((0, 1)), delta);
    let b = Connection::new(&peers[1], Some((4095, 0)), delta);
    assert!(a.compare(&b, Column::Download).is_gt());
    assert!(a.compare(&b, Column::Upload).is_lt());
    assert!(a.compare(&b, Column::Availability).is_gt());
    assert!(a.compare(&b, Column::Address).is_lt());
    let idle = Connection::new(&peers[1], Some((4096, 44)), delta);
    let seeding = Connection::new(&peers[1], Some((4096, 0)), delta);
    assert!(seeding.compare(&idle, Column::Download).is_gt());
    assert!(idle.known(Column::Download));
    assert!(!Connection::new(&peers[1], None, None).known(Column::Download));
    peers[1].available_pieces = Some(u32::MAX - 1);
    peers[1].total_pieces = u32::MAX;
    let almost = Connection::new(&peers[1], None, None);
    assert_eq!(almost.availability(), crate::i18n::percent(99));
    assert!(almost.availability_fraction().unwrap() < 1.);
    peers[1].available_pieces = Some(0);
    let zero = Connection::new(&peers[1], None, None);
    assert_eq!(zero.availability(), crate::i18n::percent(0));
    peers[1].available_pieces = None;
    let unknown = Connection::new(&peers[1], None, None);
    assert!(!unknown.known(Column::Availability));
    assert_eq!(unknown.availability(), tr("Sin anunciar"));
}
