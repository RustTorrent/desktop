use super::*;
use egui::accesskit::TreeUpdate;

fn named(tree: &TreeUpdate, name: &str) -> Option<egui::accesskit::Rect> {
    tree.nodes.iter().find(|(_, n)| n.label() == Some(name)).and_then(|(_, n)| n.bounds())
}

fn render(
    ctx: &Context, desktop: &Arc<Desktop>, library: &mut LibraryUi, size: egui::Vec2,
    scale: f32, events: Vec<egui::Event>,
) -> TreeUpdate {
    let mut input = egui::RawInput {
        events,
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
        ..Default::default()
    };
    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
    let tree = ctx.run(input, |ctx| library.workspace(ctx, desktop)).platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(id, _)| *id == tree.focus),
        "focus must stay on a node published in this frame, including the frame before scrolling");
    tree
}

#[tokio::test]
async fn page_and_boundary_keys_publish_the_destination_before_moving_focus() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    library.rows = (1..=41).map(|id| TorrentRow {
        id, info_hash: format!("{id:040x}"), name: format!("Atlas {id:02}"),
        state: "paused", manual_transfer_state: None, needs_space_review: false,
        can_locate_folder: false, queue_position: None, progress_available: true,
        progress_bytes: 0, fetched_bytes: 0, verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(), total_bytes: 2048,
        download_bps: 0, upload_bps: 0, peers: 0, seeders: 0, leechers: 0, unknown_peers: 0,
        error: None, discovery_hint: None,
    }).collect();
    library.nav.sync(temp.path(), &library.rows)?;
    for size in [vec2(680., 470.), vec2(1120., 720.)] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let frame = |library: &mut LibraryUi, events| render(&ctx, &desktop, library, size, 1., events);
        library.reveal_transfer(&format!("{:040x}", 21));
        frame(&mut library, vec![]);
        frame(&mut library, vec![]);
        for (key, expected) in [(Key::PageUp, None), (Key::PageDown, Some(21)), (Key::End, Some(41)), (Key::Home, Some(1))] {
            frame(&mut library, tap(key, egui::Modifiers::NONE));
            let tree = frame(&mut library, vec![]);
            let id = library.selected.expect("selected after navigation");
            if let Some(wanted) = expected {
                assert_eq!(id, wanted, "{key:?} at {size:?}");
            } else {
                assert!(id < 20);
            }
            let focus = tree.nodes.iter().find(|(node, _)| *node == tree.focus).unwrap();
            assert_eq!(focus.1.label(), Some(format!("Atlas {id:02}").as_str()));
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn recovery_returns_the_whole_inspector_to_files_without_losing_the_problem() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let row = &mut library.rows[0];
    row.state = "error";
    row.error = Some(crate::engine::SAVED_FOLDER_UNAVAILABLE.into());
    row.can_locate_folder = true;
    let hash = row.info_hash.clone();
    let detail = Detail {
        id: row.id, hash: hash.clone(), source: Default::default(),
        loaded_tab: Tab::Files, failed_file_index: None, pieces: None, swarm: None,
        trackers: TrackerList { urls: vec![], private: true },
        folder: FolderStatus {
            path: temp.path().join("absent").join(&hash), pending_token: None, pending_path: None,
            pending_relink: None, move_error: None, recovery_folder: None,
        },
        files: vec![FileRow {
            index: 0, path: "Peninsula.txt".into(), bytes: 1024, progress_bytes: None,
            wanted: true, priority: FilePriority::Normal, mime: "text/plain".into(), playable: false,
        }],
    };
    library.reveal_transfer(&hash);
    library.explorer.update(&detail);
    library.detail = Some(detail);
    let restore = tr("Recuperación");
    let files = tr("Archivos");
    let search = tr("Buscar en el torrent");
    let locate = tr("Localizar carpeta…");
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        library.recovery_view = Default::default();
        let compact = vec2(680., 470.);
        let frame = |library: &mut LibraryUi, size, events| render(&ctx, &desktop, library, size, scale, events);
        frame(&mut library, compact, vec![]);
        let initial = frame(&mut library, compact, vec![]);
        assert!(named(&initial, restore).is_some() && named(&initial, search).is_none());
        assert!(named(&initial, locate).unwrap().y1 < 452.);
        let technical = tr("Detalles técnicos");
        frame(&mut library, compact, vec![activate(&initial, technical)]);
        let details = frame(&mut library, compact, vec![]);
        assert_eq!(named(&initial, locate), named(&details, locate));
        assert_eq!(named(&initial, technical), named(&details, technical));
        frame(&mut library, compact, vec![activate(&details, technical)]);
        frame(&mut library, compact, vec![activate(&initial, files)]);
        let content = frame(&mut library, compact, vec![]);
        assert!(named(&content, locate).is_none());
        assert!(named(&content, search).unwrap().y1 < 452.);
        assert!(named(&content, restore).is_some());
        frame(&mut library, compact, vec![activate(&content, restore)]);
        let returned = frame(&mut library, compact, vec![]);
        assert_eq!(named(&returned, locate), named(&initial, locate));
        assert!(named(&returned, search).is_none());
        let wide = vec2(1120., 720.);
        // Widening a window preserves the user's short splitter. A new
        // window starts with the taller default inspector for that size.
        let resized = frame(&mut library, wide, vec![]);
        assert!(named(&resized, restore).is_some() && named(&resized, locate).is_some());
        let fresh = Context::default();
        fresh.enable_accesskit();
        render(&fresh, &desktop, &mut library, wide, scale, vec![]);
        let expanded = render(&fresh, &desktop, &mut library, wide, scale, vec![]);
        assert!(named(&expanded, restore).is_none());
        assert!(named(&expanded, locate).unwrap().y1 <= named(&expanded, search).unwrap().y0);
    }
    library.rows[0].error = None;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let recovered = render(&ctx, &desktop, &mut library, vec2(680., 470.), 1., vec![]);
    assert!(named(&recovered, restore).is_none() && named(&recovered, search).is_some());
    desktop.engine.stop().await;
    Ok(())
}
