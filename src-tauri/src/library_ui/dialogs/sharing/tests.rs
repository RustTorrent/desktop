use super::*;
use egui::accesskit::{Action, ActionRequest, NodeId};

const TRACKER: &str = "http://127.0.0.1:1/announce?passkey=local-test";

fn metainfo(private: bool) -> Vec<u8> {
    let title = if private { "Private.txt" } else { "Public.txt" };
    let flag = if private { "7:privatei1e" } else { "" };
    format!(
        "d8:announce{}:{}4:infod6:lengthi1e4:name{}:{}12:piece lengthi16384e6:pieces20:01234567890123456789{}ee",
        TRACKER.len(), TRACKER, title.len(), title, flag
    ).into_bytes()
}

fn control(frame: &egui::PlatformOutput, key: &'static str) -> (NodeId, bool) {
    let (id, node) = frame.accesskit_update.as_ref().unwrap().nodes.iter()
        .find(|(_, n)| n.label() == Some(tr(key))).unwrap_or_else(|| panic!("Missing {key}"));
    (*id, !node.is_disabled())
}

fn click(target: NodeId) -> Vec<egui::Event> {
    vec![egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })]
}

fn copied(frame: &egui::PlatformOutput) -> Option<String> {
    frame.commands.iter().find_map(|cmd| match cmd {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

async fn check_magnet(engine: &crate::engine::Engine, link: String, id: usize, hash: &str, trackers: &[&str]) -> anyhow::Result<()> {
    let magnet = librqbit::Magnet::parse(&link)?;
    assert_eq!(magnet.as_id20().unwrap().as_string(), hash);
    assert_eq!(magnet.trackers, trackers);
    assert!(matches!(engine.discover_magnet(link, CancellationToken::new()).await?,
        Some(crate::engine::MagnetLookup::Existing(found)) if found.id == id));
    Ok(())
}

#[tokio::test]
async fn private_tracker_recovery_keeps_the_reviewed_instance_when_selection_changes() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let id = desktop.engine.import_prepared(metainfo(true), None, vec![], true, None).await?.id;
    let other = desktop.engine.import_prepared(metainfo(false), None, vec![], true, None).await?.id;
    desktop.engine.set_tracker_list(id, vec![TRACKER.into()], vec![]).await?;
    library.rows = desktop.engine.list();
    library.select(id);
    library.share_selected(&desktop);
    let Some(Dialog::Share(review)) = &library.dialog else { panic!("missing share editor") };
    let reviewed = review.target.clone();
    library.select(other);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut render = |events| ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
        events, ..Default::default()
    }, |ctx| library.show_dialog(ctx, &desktop)).platform_output;
    for _ in 0..2 { render(vec![]); }
    let frame = render(vec![]);
    let (add, enabled) = control(&frame, "Añadir trackers…");
    assert!(enabled && control(&frame, "Cerrar").1);
    let tree = frame.accesskit_update.as_ref().unwrap();
    assert!(tree.nodes.iter().all(|(_, n)| !["Copiar enlace magnet", "Guardar .torrent…"].iter()
        .any(|key| n.label() == Some(tr(key)))));
    assert!(copied(&render(click(add))).is_none());
    let Some(Dialog::Trackers { target, title, .. }) = &library.dialog else { panic!("missing tracker editor") };
    assert!(reviewed.same_instance(target));
    assert_eq!(title, "Private.txt");
    assert_eq!(library.selected, Some(other));
    assert!(crate::engine::Engine::trackers_for(&*target.resolve(&desktop.engine)?)?.urls.is_empty());
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn tracker_help_and_source_changes_align_with_the_checkbox_caption() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    for private in [false, true] {
        let id = desktop.engine.import_prepared(metainfo(private), None, vec![], true, None).await?.id;
        library.rows = desktop.engine.list();
        library.select(id);
        library.share_selected(&desktop);
        let Some(Dialog::Share(mut review)) = library.dialog.take() else { panic!("missing share editor") };
        review.message = Some(SOURCES_CHANGED);
        let hint = tr(if private {
            "Este torrent privado necesita sus trackers. Las direcciones pueden contener una clave de acceso personal."
        } else {
            "Las direcciones completas de los trackers pueden contener una clave de acceso personal."
        });
        for width in [390., 520., 680.] {
            for scale in [1., 1.25, 1.5, 2.] {
                let ctx = Context::default();
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 350.))),
                    ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let frame = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(Frame::NONE.inner_margin(15)).show(ctx, |ui| {
                        review.controls(ui, true, false);
                    });
                });
                let left = |label: &str| frame.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        assert!(!text.galley.elided && shape.clip_rect.contains_rect(text.visual_bounding_rect()));
                        Some((text.pos.x * scale).round())
                    }
                    _ => None,
                }).unwrap_or_else(|| panic!("missing painted label: {label}"));
                let caption = left(tr("Incluir direcciones de trackers"));
                for label in [hint, tr(SOURCES_CHANGED)] {
                    assert!((left(label) - caption).abs() <= 1., "{width} at {scale}x: {label}");
                }
            }
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn share_receipts_and_consent_leave_all_three_actions_in_place() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let id = desktop.engine.import_prepared(metainfo(true), None, vec![], true, None).await?.id;
    library.rows = desktop.engine.list();
    library.select(id);
    library.share_selected(&desktop);
    for size in [vec2(400., 350.), vec2(681., 471.), vec2(1120., 720.)] {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            ctx.set_pixels_per_point(scale);
            let mut previous = None;
            for (consent, receipt) in [(false, None), (true, None), (true, Some("Enlace magnet copiado")),
                (true, Some("Archivo .torrent guardado")), (false, None)] {
                let Some(Dialog::Share(review)) = &mut library.dialog else { panic!("missing share editor") };
                review.include_trackers = consent;
                review.message = receipt;
                let mut render = || ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default()
                }, |ctx| library.show_dialog(ctx, &desktop)).platform_output;
                for _ in 0..2 { render(); }
                let frame = render();
                let tree = frame.accesskit_update.as_ref().unwrap();
                let bounds = ["Cerrar", "Guardar .torrent…", "Copiar enlace magnet"].map(|key| {
                    let (id, enabled) = control(&frame, key);
                    assert_eq!(enabled, key == "Cerrar" || consent);
                    tree.nodes.iter().find(|(node, _)| *node == id).unwrap().1.bounds().unwrap()
                });
                assert_eq!(*previous.get_or_insert(bounds), bounds, "{size:?} at {scale}x, {receipt:?}");
                let [close, save, copy] = bounds;
                assert!(close.x1 < copy.x0 && close.y0 == copy.y0);
                assert!(save.y1 < copy.y0 || (close.x1 < save.x0 && save.x1 < copy.x0));
            }
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn clipboard_requires_tracker_consent_and_never_exposes_passkeys_in_the_editor() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events| {
        let frame = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400., 350.))),
            events, ..Default::default()
        }, |ctx| library.show_dialog(ctx, &desktop)).platform_output;
        for (_, n) in &frame.accesskit_update.as_ref().unwrap().nodes {
            for text in [n.label(), n.description(), n.value()].into_iter().flatten() {
                assert!(!text.contains("local-test") && !text.contains("127.0.0.1") && !text.contains("magnet:?"));
            }
        }
        frame
    };

    for private in [false, true] {
        let id = desktop.engine.import_prepared(metainfo(private), None, vec![], true, None).await?.id;
        library.rows = desktop.engine.list();
        let hash = library.rows.iter().find(|row| row.id == id).unwrap().info_hash.clone();
        library.select(id);
        library.share_selected(&desktop);
        for _ in 0..2 { render(&mut library, vec![]); }
        let preview = render(&mut library, vec![]);
        let (copy, can_copy) = control(&preview, "Copiar enlace magnet");
        let (consent, _) = control(&preview, "Incluir direcciones de trackers");
        assert_eq!(can_copy, !private);
        assert_eq!(control(&preview, "Guardar .torrent…").1, !private);
        let first = copied(&render(&mut library, click(copy)));
        if private {
            assert!(first.is_none());
        } else {
            check_magnet(&desktop.engine, first.expect("public torrent can share its identity alone"), id, &hash, &[]).await?;
        }
        render(&mut library, click(consent));
        let confirmed = render(&mut library, vec![]);
        let (copy, can_copy) = control(&confirmed, "Copiar enlace magnet");
        assert!(can_copy && control(&confirmed, "Guardar .torrent…").1);
        let link = copied(&render(&mut library, click(copy))).expect("confirmed copy");
        check_magnet(&desktop.engine, link, id, &hash, &[TRACKER]).await?;

        desktop.engine.set_tracker_list(id, vec![TRACKER.into()], vec!["http://127.0.0.1:2/new".into()]).await?;
        assert!(copied(&render(&mut library, click(copy))).is_none(), "changed tracker list requires review");
        let Some(Dialog::Share(share)) = &library.dialog else { panic!("share dialog closed"); };
        assert!(!share.include_trackers);
        assert_eq!(share.message, Some("Los trackers han cambiado. Revisa si quieres incluirlos."));
        if private {
            desktop.engine.set_tracker_list(id, vec!["http://127.0.0.1:2/new".into()], vec![]).await?;
            library.refresh_share_editors(&desktop);
            let Some(Dialog::Share(review)) = &library.dialog else { unreachable!() };
            assert_eq!(review.snapshot.tracker_count(), 0);
            let mut slot = crate::library_ui::dialogs::window::EditorSlot::default();
            slot.exchange(&mut library);
            library.native_editors.push(slot);
            desktop.engine.set_tracker_list(id, vec![], vec![TRACKER.into()]).await?;
            library.refresh_share_editors(&desktop);
            library.native_editors.pop().unwrap().exchange(&mut library);
            let restored = render(&mut library, vec![]);
            assert!(control(&restored, "Incluir direcciones de trackers").1);
            assert!(!control(&restored, "Copiar enlace magnet").1);
        }
        library.dialog = None;
        render(&mut library, vec![]);
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn sharing_shows_both_names_but_exports_only_the_original() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let id = desktop.engine.import_prepared(metainfo(false), None, vec![], true, None).await?.id;
    library.rows = desktop.engine.list();
    library.select(id);
    let hash = library.rows[0].info_hash.clone();
    let original = desktop.engine.share_transfer(id, &hash)?;
    library.nav.edit(temp.path(), &library.rows, categories::Edit::Alias {
        id, hash, name: "Costa norte".into(),
    })?;
    library.share_selected(&desktop);
    let Some(Dialog::Share(review)) = &library.dialog else { panic!("missing share editor") };
    assert_eq!(review.review_name, "Costa norte · Public.txt");
    assert_eq!(review.snapshot.torrent_bytes(false)?, original.torrent_bytes(false)?);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut render = |events| ctx.run(egui::RawInput { events, ..Default::default() },
        |ctx| library.show_dialog(ctx, &desktop)).platform_output;
    render(vec![]);
    let frame = render(vec![]);
    assert!(frame.accesskit_update.as_ref().unwrap().nodes.iter().any(|(_, node)| {
        [node.label(), node.value()].contains(&Some("Costa norte · Public.txt"))
    }));
    let (copy, enabled) = control(&frame, "Copiar enlace magnet");
    assert!(enabled);
    assert_eq!(copied(&render(click(copy))), Some(original.magnet(false)?));
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_detached_share_revokes_consent_when_the_same_torrent_reuses_its_slot() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let id = desktop.engine.import_prepared(metainfo(true), None, vec![], true, None).await?.id;
    library.rows = desktop.engine.list();
    library.select(id);
    library.share_selected(&desktop);
    let Some(Dialog::Share(review)) = &mut library.dialog else { panic!("missing share editor") };
    review.include_trackers = true;
    assert!(review.can_share());
    let mut slot = crate::library_ui::dialogs::window::EditorSlot::default();
    slot.exchange(&mut library);
    library.native_editors.push(slot);
    desktop.engine.remove(id).await?;
    let replacement = desktop.engine.import_prepared(metainfo(true), None, vec![], true, None).await?;
    assert_eq!(replacement.id, id);
    library.rows = desktop.engine.list();
    library.refresh_share_editors(&desktop);
    library.native_editors.pop().unwrap().exchange(&mut library);
    let Some(Dialog::Share(review)) = &library.dialog else { panic!("missing detached review") };
    assert!(review.snapshot.same_sources(&desktop.engine.share_transfer(id, &review.target.hash)?));
    assert!(!review.include_trackers);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut render = |events| ctx.run(egui::RawInput { events, ..Default::default() },
        |ctx| library.show_dialog(ctx, &desktop)).platform_output;
    render(vec![]);
    let frame = render(vec![]);
    let (copy, enabled) = control(&frame, "Copiar enlace magnet");
    assert!(!enabled && !control(&frame, "Guardar .torrent…").1);
    assert!(copied(&render(click(copy))).is_none());
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_share_picker_cannot_export_a_replacement_with_the_same_hash() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let id = desktop.engine.import_prepared(metainfo(true), None, vec![], true, None).await?.id;
    library.rows = desktop.engine.list();
    library.select(id);
    library.share_selected(&desktop);
    let Some(Dialog::Share(review)) = &mut library.dialog else { panic!("missing share editor") };
    review.include_trackers = true;
    assert!(review.refresh(&desktop).map_err(anyhow::Error::msg)?);
    let review = review.clone();
    let ctx = Context::default();
    let path = temp.path().join("existing.torrent");
    std::fs::write(&path, b"previous contents")?;
    let (choice, pending) = tokio::sync::oneshot::channel();
    library.save_shared(&ctx, &desktop, review, async move { pending.await.ok() });
    desktop.engine.remove(id).await?;
    let replacement = desktop.engine.import_prepared(metainfo(true), None, vec![], true, None).await?;
    assert_eq!(replacement.id, id);
    choice.send(path.clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while library.busy {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    assert_eq!(std::fs::read(path)?, b"previous contents");
    assert_eq!(library.error.as_deref(), Some(tr("La transferencia ya no está en la biblioteca.")));
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_detached_share_keeps_errors_local_and_ignores_the_picker_after_close() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let id = desktop.engine.import_prepared(metainfo(false), None, vec![], true, None).await?.id;
    library.rows = desktop.engine.list();
    library.select(id);
    library.share_selected(&desktop);
    let Some(Dialog::Share(review)) = &library.dialog else { panic!("missing share editor") };
    let review = review.clone();
    let ctx = Context::default();
    let protected = desktop.state_dir.join("session").join("forbidden.torrent");
    library.save_shared(&ctx, &desktop, review.clone(), std::future::ready(Some(protected.clone())));
    let mut slot = crate::library_ui::dialogs::window::EditorSlot::default();
    slot.exchange(&mut library);
    library.native_editors.push(slot);
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            library.apply_events(&ctx, &desktop);
            if !library.native_editors[0].owns_job(library.next_job) { break }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await?;
    assert!(library.error.is_none() && library.dialog.is_none() && !protected.exists());
    let mut slot = library.native_editors.pop().unwrap();
    slot.exchange(&mut library);
    let reason = "Elige una carpeta fuera de los datos de la biblioteca.";
    assert_eq!(library.error.as_deref(), Some(reason));
    assert!(matches!(library.dialog, Some(Dialog::Share(_))));
    ctx.enable_accesskit();
    let drawn = ctx.run(egui::RawInput::default(), |ctx| library.show_dialog(ctx, &desktop));
    assert!(drawn.platform_output.accesskit_update.unwrap().nodes.iter()
        .any(|(_, n)| n.value() == Some(tr(reason)) || n.label() == Some(tr(reason))));

    let path = temp.path().join("late.torrent");
    let (choice, pending) = tokio::sync::oneshot::channel();
    library.save_shared(&ctx, &desktop, review, async move { pending.await.ok() });
    // The native close button and Escape both cancel the owning editor's job.
    library.cancel_dialog();
    slot.exchange(&mut library);
    assert!(!slot.is_open());
    let _ = choice.send(path.clone());
    tokio::task::yield_now().await;
    library.apply_events(&ctx, &desktop);
    assert!(library.dialog.is_none() && library.native_editors.is_empty() && !path.exists());
    desktop.engine.stop().await;
    Ok(())
}
