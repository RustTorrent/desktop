use super::*;
use librqbit::TrackerFailure;
use crate::library_ui::inspector::Action as InspectorAction;

fn failed(url: &str, reason: TrackerFailure, retry_in_seconds: Option<u64>) -> Announce {
    Announce {
        url: url.into(), failure: Some(reason), retry_in_seconds, manual_retry: None, retrying: false, seeders: None,
        leechers: None, age_seconds: 12, stale: retry_in_seconds.is_none(),
    }
}

fn render(ctx: &Context, view: &mut NetworkDetail, detail: &Detail, width: f32, events: Vec<egui::Event>) -> TreeUpdate {
    render_action(ctx, view, detail, width, events).0
}

fn render_action(ctx: &Context, view: &mut NetworkDetail, detail: &Detail, width: f32, events: Vec<egui::Event>) -> (TreeUpdate, Option<InspectorAction>) {
    let mut action = None;
    let output = ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 420.))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| { action = view.trackers(ui, detail, &mut false); });
    });
    (output.platform_output.accesskit_update.unwrap(), action)
}

#[test]
fn retry_from_the_filtered_menu_targets_the_exact_failed_announce_and_disappears_while_pending() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut detail = sample();
    let url = "https://tracker.test:8443/another-secret?token=private-announce";
    let issued = Instant::now();
    detail.trackers.urls.push(url.into());
    let mut failure = failed(url, TrackerFailure::Connection, Some(35));
    failure.manual_retry = Some(issued);
    detail.swarm.as_mut().unwrap().trackers.push(failure);
    let mut view = NetworkDetail::default();
    view.update(&detail, Tab::Trackers);
    view.errors_only = true;
    view.filter_trackers();
    let open_menu = |tree: &TreeUpdate| {
        let (id, _) = tree.nodes.iter().find(|(_, n)| n.label().is_some_and(|s| s.contains("tracker.test:8443 (2)"))).unwrap();
        egui::Event::AccessKitActionRequest(ActionRequest { target: *id, action: Action::ShowContextMenu, data: None })
    };
    render(&ctx, &mut view, &detail, 390., vec![]);
    let tree = render(&ctx, &mut view, &detail, 390., vec![]);
    render(&ctx, &mut view, &detail, 390., vec![open_menu(&tree)]);
    let popup = render(&ctx, &mut view, &detail, 390., vec![]);
    let retry = tr("Reintentar anuncio");
    for (_, node) in &popup.nodes {
        for text in [node.label(), node.description(), node.value()].into_iter().flatten() {
            assert!(!text.contains("another-secret") && !text.contains("private-announce"));
        }
    }
    let (_, action) = render_action(&ctx, &mut view, &detail, 390., vec![click(&popup, retry)]);
    assert!(matches!(action, Some(InspectorAction::RetryTracker(ref endpoint, at)) if endpoint == url && at == issued));
    let report = detail.swarm.as_mut().unwrap().trackers.last_mut().unwrap();
    report.manual_retry = None;
    report.retrying = true;
    view.update(&detail, Tab::Trackers);
    let tree = render(&ctx, &mut view, &detail, 390., vec![]);
    assert!(tree.nodes.iter().any(|(_, n)| n.label().is_some_and(|s| s.contains(tr("Reintentando anuncio…")))));
    render(&ctx, &mut view, &detail, 390., vec![open_menu(&tree)]);
    let popup = render(&ctx, &mut view, &detail, 390., vec![]);
    assert!(popup.nodes.iter().any(|(_, n)| n.label() == Some(tr("Gestionar este tracker…"))));
    assert!(!popup.nodes.iter().any(|(_, n)| n.label() == Some(retry)));
}

#[test]
fn tracker_error_filter_follows_report_recovery_sort_and_search_without_including_standby() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut detail = sample();
    let denied = "https://tracker.test:8443/private-key-for-second-announce";
    let legacy = "ftp://legacy.test/announce";
    detail.trackers.urls.extend([denied.into(), legacy.into()]);
    let known_good = &detail.trackers.urls[0];
    let failed_udp = &detail.trackers.urls[1];
    detail.swarm.as_mut().unwrap().trackers.extend([
        failed(denied, TrackerFailure::Http(403), Some(3)),
        failed(failed_udp, TrackerFailure::Timeout, None),
        failed(legacy, TrackerFailure::Resolve, Some(60)),
    ]);
    let mut view = NetworkDetail::default();
    view.update(&detail, Tab::Trackers);
    let filter = format!("{} (2)", tr("Con errores"));
    render(&ctx, &mut view, &detail, 840., vec![]);
    let tree = render(&ctx, &mut view, &detail, 840., vec![]);
    render(&ctx, &mut view, &detail, 840., vec![click(&tree, &filter)]);
    assert_eq!(view.tracker_sheet.order, [1, 2]);
    assert_eq!(view.trackers[1].timing().as_deref(), Some(tr("Sin reintento programado")));
    let tree = render(&ctx, &mut view, &detail, 840., vec![]);
    render(&ctx, &mut view, &detail, 840., vec![click(&tree, &tf("Ordenar por {0}", &[&tr("Tracker")]))]);
    assert_eq!(view.tracker_sheet.order, [2, 1]);
    let tree = render(&ctx, &mut view, &detail, 840., vec![]);
    let search = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Buscar un tracker"))).unwrap().0;
    render(&ctx, &mut view, &detail, 840., vec![egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus, target: search, data: None,
    })]);
    render(&ctx, &mut view, &detail, 840., vec![egui::Event::Text("tracker.test".into())]);
    assert_eq!(view.tracker_sheet.order, [2]); // Other URL with this same origin is healthy.
    assert_eq!(view.trackers[2].occurrence, Some(2));
    assert!(!view.trackers[2].matches("private-key"));
    assert!(!view.trackers[0].matches("my-credential"));
    assert_eq!(view.trackers[0].key, egui::Id::new(known_good.as_str()));
    detail.trackers.private = true;
    view.update(&detail, Tab::Trackers);
    assert_eq!(view.tracker_errors, 0);
    assert!(view.tracker_sheet.order.is_empty());
    detail.trackers.private = false;
    let reports = &mut detail.swarm.as_mut().unwrap().trackers;
    for report in reports {
        report.failure = None;
        report.retry_in_seconds = None;
    }
    view.update(&detail, Tab::Trackers);
    let tree = render(&ctx, &mut view, &detail, 840., vec![]);
    assert!(view.errors_only);
    let empty = tr("Ningún tracker tiene un error en su último anuncio.");
    assert!(tree.nodes.iter().any(|(_, n)| n.label().or_else(|| n.value()) == Some(empty)));
    render(&ctx, &mut view, &detail, 840., vec![click(&tree, tr("Ver todos los trackers"))]);
    assert!(!view.errors_only && view.tracker_sheet.query.is_empty());
    assert_eq!(view.tracker_sheet.order.len(), 4);
    let tree = render(&ctx, &mut view, &detail, 840., vec![]);
    let zero = format!("{} (0)", tr("Con errores"));
    assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some(&zero)));
}

#[test]
fn tracker_count_and_edit_action_share_a_baseline_when_the_toolbar_wraps() {
    let mut detail = sample();
    detail.trackers.private = true;
    detail.swarm.as_mut().unwrap().trackers[0] = failed(&detail.trackers.urls[0], TrackerFailure::Http(403), Some(3));
    let mut view = NetworkDetail::default();
    view.update(&detail, Tab::Trackers);
    let count = tf("{0} trackers", &[&detail.trackers.urls.len()]);
    view.tracker_sheet.query = "no-such-host".into();
    view.filter_trackers();
    for scale in [1., 1.25, 1.5, 2.] {
        for width in [330., 850.] {
            let ctx = Context::default();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 250.))),
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| { view.trackers(ui, &detail, &mut false); });
            });
            let baseline = |label: &str| output.shapes.iter().find_map(|s| {
                let egui::Shape::Text(text) = &s.shape else { return None };
                if text.galley.text() != label { return None; }
                let line = &text.galley.rows[0];
                Some(((text.pos.y + line.pos.y + line.glyphs[0].pos.y) * scale).round())
            }).unwrap_or_else(|| panic!("Missing toolbar text {label:?} at {width} pt"));
            let edit = baseline(tr("Editar trackers…"));
            assert!((baseline(&count) - edit).abs() <= 1., "count at {width} pt, {scale}x");
            if width == 850. {
                let filter = format!("{} (1)", tr("Con errores"));
                assert!((baseline(&filter) - edit).abs() <= 1., "error filter at {scale}x");
                let message = baseline(tr("Ningún resultado para esta búsqueda."));
                let clear = baseline(tr("Quitar filtros"));
                assert!((message - clear).abs() <= 1., "empty search at {scale}x");
            }
        }
    }
}

#[test]
fn tracker_controls_fit_in_spanish_and_french() {
    // Locale is process-wide in the native client. Keep the French render isolated
    // from other tests which may be rendering a Spanish window at the same time.
    const FRENCH: &str = "RUSTTORRENT_TEST_TRACKER_TOOLBAR_FRENCH";
    let exact = format!("{}::tracker_controls_fit_in_spanish_and_french",
        module_path!().split_once("::").unwrap().1);
    if std::env::var_os(FRENCH).is_some() && std::env::args().any(|arg| arg == exact) {
        let profile = tempfile::tempdir().unwrap();
        crate::i18n::Preference::French.save(profile.path()).unwrap();
        assert_eq!(tr("Con errores"), "En erreur");
    } else {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", exact.as_str()]).env(FRENCH, "1").output().unwrap();
        let report = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && report.contains("1 passed;"), "French tracker toolbar: {report}");
    }
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut detail = sample();
    detail.trackers.private = true;
    detail.swarm.as_mut().unwrap().trackers[0] = failed(&detail.trackers.urls[0], TrackerFailure::Http(403), Some(3));
    let mut view = NetworkDetail::default();
    view.update(&detail, Tab::Trackers);
    let filter = format!("{} (1)", tr("Con errores"));
    for width in [330., 388., 450., 850.] {
        render(&ctx, &mut view, &detail, width, vec![]);
        let tree = render(&ctx, &mut view, &detail, width, vec![]);
        let controls = [&filter, tr("Editar trackers…"), tr("Buscar un tracker")].map(|label| {
            let node = &tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().1;
            if label == filter { assert_eq!(node.toggled(), Some(egui::accesskit::Toggled::False)); }
            node.bounds().unwrap()
        });
        for (i, a) in controls.iter().enumerate() {
            assert!(a.x0 >= 0. && a.x1 <= width as f64 && a.y1 - a.y0 >= f64::from(CONTROL_HEIGHT) - 1.);
            for b in &controls[i+1..] {
                assert!(a.x1 <= b.x0 || b.x1 <= a.x0 || a.y1 <= b.y0 || b.y1 <= a.y0);
            }
        }
        assert!(controls[2].x1 - controls[2].x0 >= 135., "search at {width} pt");
    }
}
