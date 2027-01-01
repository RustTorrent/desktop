use super::*;
use crate::{engine::Engine, network_settings::NetworkSettings};
use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};

const HASH_A: &str = "1111111111111111111111111111111111111111";
const HASH_B: &str = "2222222222222222222222222222222222222222";
const FIRST: &str = "https://tracker.test/private-123/announce";
const SECOND: &str = "https://tracker.test/backup";

fn magnet(hash: &str) -> String {
    format!("magnet:?xt=urn:btih:{hash}&dn=sample&x.pe=127.0.0.1%3A1234")
}

fn click(tree: &TreeUpdate, label: &'static str) -> egui::Event {
    let (id, btn) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(label)))
        .unwrap();
    assert!(!btn.is_disabled(), "{label}");
    let rect = btn.bounds().unwrap();
    assert!(
        rect.x0 >= 0. && rect.x1 <= 370. && rect.y0 >= 0. && rect.y1 <= 320.,
        "{rect:?}"
    );
    egui::Event::AccessKitActionRequest(ActionRequest {
        target: *id,
        action: Action::Click,
        data: None,
    })
}

pub(super) fn button<'a>(tree: &'a TreeUpdate, key: &'static str) -> Option<&'a egui::accesskit::Node> {
    tree.nodes.iter().map(|(_, node)| node)
        .find(|node| node.role() == Role::Button && node.label() == Some(tr(key)))
}

#[test]
fn a_rejected_topic_never_starts_discovery_or_rewrites_trackers() {
    for url in [
        format!("magnet:?xt=urn:btmh:1220{}&dn=secret", "ab".repeat(32)),
        format!("{}&xt=urn:btih:{HASH_B}", magnet(HASH_A)),
        format!("magnet:?xt=urn:btih:\t{HASH_A}"),
    ] {
        let mut draft = Draft::new(url.clone());
        draft.trackers = FIRST.into();
        let error = draft.start().err().unwrap();
        assert_eq!(draft.input_error.as_ref(), Some(&error));
        assert!(!error.contains("secret") && !error.contains(HASH_A) && !error.contains(FIRST));
        assert!(!draft.searching());
        assert_eq!(draft.url, url);
        assert_eq!(draft.trackers, FIRST);
    }
}

#[test]
fn retryable_magnet_statuses_keep_cancel_and_edit_stationary_at_narrow_and_regular_width() {
    for width in [240., 520.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut draft = Draft::new(magnet(HASH_A));
        draft.start().unwrap();
        let render = |draft: &mut Draft, running: bool| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 240.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draft.show_search(ui, running);
                    let split = draft.split_actions(ui);
                    let _ = draft.footer(ui, draft.can_retry() && !running, true, split);
                });
            }).platform_output.accesskit_update.unwrap()
        };
        let active = render(&mut draft, true);
        assert!(button(&active, "Reintentar").is_none());
        let bounds = |tree: &TreeUpdate| ["Cancelar", "Editar fuentes…"].map(|key| button(tree, key).unwrap().bounds().unwrap());
        let original = bounds(&active);
        for (reason, message) in [
            (MagnetLookupFailure::TimedOut, "Se agotó el tiempo de espera de la lista de archivos."),
            (MagnetLookupFailure::SourcesExhausted, "Ningún par ha enviado la lista de archivos."),
        ] {
            draft.failed(reason);
            let failed = render(&mut draft, false);
            assert!(failed.nodes.iter().any(|(_, n)| [n.label(), n.value()].contains(&Some(tr(message)))));
            assert_eq!(bounds(&failed), original, "footer moved at {width} pt for {reason:?}");
            let retry = button(&failed, "Reintentar").unwrap();
            assert!(!retry.is_disabled());
            let rect = retry.bounds().unwrap();
            assert!(rect.x1 <= f64::from(width) && rect.x0 >= original[0].x1 && rect.y0 == original[0].y0);
        }
    }
}

#[tokio::test]
async fn control_enter_retries_the_current_magnet_once_and_ignores_an_older_failure() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.);
    let render = |library: &mut LibraryUi, events| {
        ctx.run(egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(370., 320.))),
            ..Default::default()
        }, |ctx| library.show_dialog(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let submit = || egui::Event::Key {
        key: Key::Enter, physical_key: Some(Key::Enter), pressed: true, repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    library.new_magnet(format!("magnet:?xt=urn:btih:{HASH_A}"));
    render(&mut library, vec![]);
    render(&mut library, vec![submit()]);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.busy {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    assert!(library.error.is_some(), "a magnet without any reachable source needs an edit");
    let invalid = render(&mut library, vec![]);
    assert!(button(&invalid, "Reintentar").is_none());
    let finished = library.next_job;
    render(&mut library, vec![submit()]);
    assert!(!library.busy && library.next_job == finished);
    library.cancel_dialog();

    let peer = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let original = format!("magnet:?xt=urn:btih:{HASH_B}&x.pe={}", peer.local_addr()?);
    library.new_magnet(original.clone());
    render(&mut library, vec![]);
    render(&mut library, vec![submit()]);
    let (first, _) = tokio::time::timeout(Duration::from_secs(5), peer.accept()).await??;
    let exhausted_job = library.job;
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), async {
        while library.busy {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    let failed = render(&mut library, vec![]);
    let retry = click(&failed, "Reintentar");
    // A screen-reader activation and the shortcut delivered in the same frame start one new lookup.
    render(&mut library, vec![retry, submit()]);
    let _second = tokio::time::timeout(Duration::from_secs(5), peer.accept()).await??;
    assert!(library.busy && library.job == exhausted_job + 1);
    assert!(library.sender.send((exhausted_job, Ok(Change::MagnetUnavailable(MagnetLookupFailure::TimedOut)))).is_ok());
    library.apply_events(&ctx, &desktop);
    let active = render(&mut library, vec![submit()]);
    assert!(library.busy && library.next_job == exhausted_job + 1);
    assert!(button(&active, "Reintentar").is_none());
    assert!(matches!(&library.dialog, Some(Dialog::Magnet { draft, .. })
        if draft.url == original && draft.searching() && !draft.can_retry()));
    library.cancel_dialog();
    desktop.engine.stop().await;
    Ok(())
}

#[test]
fn editing_keeps_the_source_order_and_clears_private_sources_for_a_different_hash() {
    let base = magnet(HASH_A);
    let mut draft = Draft::new(format!("{base}&tr={FIRST}"));
    draft.trackers = SECOND.into();
    draft.start().unwrap();
    draft.edit_sources();
    assert_eq!(draft.url, base);
    assert_eq!(draft.trackers, format!("{FIRST}\n{SECOND}"));
    draft.trackers = SECOND.into();
    let (retry, _) = draft.start().unwrap();
    let retry = url::Url::parse(&retry).unwrap();
    let trackers: Vec<_> = retry
        .query_pairs()
        .filter(|(k, _)| k == "tr")
        .map(|(_, v)| v.into_owned())
        .collect();
    assert_eq!(trackers, [SECOND]);
    draft.edit_sources();
    draft.url = "magnet:?xt=".into();
    draft.sync_sources();
    assert_eq!(draft.trackers, SECOND);
    draft.url = magnet(HASH_B);
    let original = format!("{base}&tr={FIRST}");
    let request = crate::shell_open::OpenItem::Magnet(original.clone());
    assert!(!draft.edits_link(&original, Some(&request)));
    let (next, _) = draft.start().unwrap();
    assert_eq!(next, magnet(HASH_B));
    assert!(draft.trackers.is_empty());
}

#[tokio::test]
async fn lookup_controls_keep_the_draft_ignore_a_late_result_and_cancel_cleanly()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let downloads = root.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), root.join("session"), false).await?,
        network: NetworkSettings::load(root)?,
        downloads,
        runtime: tokio::runtime::Handle::current(),
        state_dir: root.into(),
        resources: root.into(),
        restart: false.into(),
    });
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.);
    let mut library = LibraryUi::new();
    library.new_magnet(format!("{}&tr={FIRST}", magnet(HASH_A)));
    let Dialog::Magnet { draft, .. } = library.dialog.as_mut().unwrap() else {
        unreachable!()
    };
    draft.start().unwrap();
    let search = draft.search.as_mut().unwrap();
    search.sampled = Some((Instant::now(), true));
    search.reports.push(MagnetTrackerReport {
        origin: "https://tracker.test".into(),
        occurrence: Some(1),
        attempts: 1,
        failure: Some(librqbit::TrackerFailure::Http(403)),
        retry_in: Some(Duration::from_secs(8)),
    });
    let token = CancellationToken::new();
    library.cancel = Some(token.clone());
    library.busy = true;
    library.job = 8;
    library.next_job = 8;
    library.queue_items([crate::shell_open::OpenItem::Magnet(magnet(HASH_B))]);
    let render = |app: &mut LibraryUi, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(370., 320.))),
                events,
                ..Default::default()
            },
            |ctx| app.show_dialog(ctx, &desktop),
        )
        .platform_output
        .accesskit_update
        .unwrap()
    };
    render(&mut library, vec![]);
    let tree = render(&mut library, vec![]);
    let labels: Vec<_> = tree
        .nodes
        .iter()
        .flat_map(|(_, n)| [n.label(), n.value()])
        .flatten()
        .collect();
    assert!(labels.contains(&"https://tracker.test (1)"));
    assert!(labels.contains(&tf("Acceso denegado (HTTP {0})", &[&403]).as_str()));
    assert!(!labels.iter().any(|label| label.contains("private-123")));
    render(&mut library, vec![click(&tree, "Editar fuentes…")]);
    assert!(token.is_cancelled() && !library.busy);
    assert!(library.sender.send((8, Ok(Change::Close))).is_ok());
    library.apply_events(&ctx, &desktop);
    let tree = render(&mut library, vec![]);
    let Some(Dialog::Magnet { draft, .. }) = &library.dialog else {
        panic!("Late result closed the draft")
    };
    assert!(!draft.searching());
    assert_eq!(draft.url, magnet(HASH_A));
    assert_eq!(draft.trackers, FIRST);
    assert_eq!(library.queue.len(), 1);
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Trackers del magnet")))
    );
    render(
        &mut library,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(library.dialog.is_none());
    assert!(
        matches!(library.queue.front(), Some((crate::shell_open::OpenItem::Magnet(url), _)) if url == &magnet(HASH_B))
    );
    desktop.engine.stop().await;
    Ok(())
}
