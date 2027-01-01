use super::*;
use egui::{
    Event, Modifiers,
    accesskit::{Action, ActionRequest, TreeUpdate},
};

type InventorySender = tokio::sync::mpsc::UnboundedSender<(usize, Result<RemovalPreview, String>)>;

fn pending(desktop: &Desktop, ids: &[usize]) -> (Dialog, InventorySender) {
    let (sender, inventory) = Inventory::channel(ids.len());
    let targets = ids
        .iter()
        .map(|&id| SelectedTransfer {
            target: desktop.engine.transfer_target(id, &format!("{id:040x}")),
            name: format!("Archivo {id}"),
            folder: Some(PathBuf::from(format!("folder-{id}"))),
        })
        .collect();
    (
        Dialog::Remove(RemovalDialog {
            confirmation: Arc::new(Confirmation {
                targets,
                invalidated: false.into(),
            }),
            inventory,
            delete_files: false,
        }),
        sender,
    )
}

fn render(
    library: &mut LibraryUi,
    desktop: &Arc<Desktop>,
    ctx: &Context,
    events: Vec<Event>,
) -> TreeUpdate {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(720., 460.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| library.show_editors(ctx, desktop))
        .platform_output
        .accesskit_update
        .unwrap()
}

fn control<'a>(tree: &'a TreeUpdate, label: &str) -> &'a egui::accesskit::Node {
    tree.nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
        .map(|(_, node)| node)
        .unwrap_or_else(|| panic!("Missing {label}"))
}

fn activate(tree: &TreeUpdate, label: &str) -> Event {
    let (target, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) && !node.is_disabled())
        .unwrap_or_else(|| panic!("Missing enabled {label}"));
    Event::AccessKitActionRequest(ActionRequest {
        target: *target,
        action: Action::Click,
        data: None,
    })
}

fn preview(id: usize, count: usize) -> Result<RemovalPreview, String> {
    Ok(RemovalPreview::for_display(
        format!("{id:040x}"),
        PathBuf::from(format!("folder-{id}")),
        count, 16_384 * count as u64,
    ))
}

#[tokio::test]
async fn removal_distinguishes_equal_originals_and_freezes_the_reviewed_names() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    for (index, alias) in ["Costa norte", "Costa sur"].iter().enumerate() {
        let row = &mut library.rows[index];
        row.name = "Estudio".into();
        let edit = categories::Edit::Alias {
            id: row.id, hash: row.info_hash.clone(), name: (*alias).into(),
        };
        library.nav.edit(temp.path(), &library.rows, edit)?;
    }
    library.select(2);
    library.remove(&ctx, &desktop);
    let Some(Dialog::Remove(single)) = library.dialog.take() else { panic!("Missing review") };
    assert_eq!(single.single_name(), Some("Costa sur · Estudio"));
    assert!(!single.delete_files);
    library.transfers.hashes.insert(library.rows[0].info_hash.clone());
    library.remove(&ctx, &desktop);
    let Some(Dialog::Remove(group)) = library.dialog.take() else { panic!("Missing group") };
    let row = &library.rows[0];
    library.nav.edit(temp.path(), &library.rows, categories::Edit::Alias {
        id: row.id, hash: row.info_hash.clone(), name: row.name.clone(),
    })?;
    assert_eq!(library.nav.review_name(row), "Estudio");
    let targets = &group.confirmation.targets;
    assert_eq!(targets.len(), 2);
    for (id, name) in [(1, "Costa norte · Estudio"), (2, "Costa sur · Estudio")] {
        let item = targets.iter().find(|item| item.target.id == id).unwrap();
        assert_eq!(item.name, name);
        assert_eq!(item.target.hash, library.rows[id - 1].info_hash);
    }
    assert!(!group.delete_files);
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn changing_removal_policy_preserves_help_inventory_and_footer_geometry() -> anyhow::Result<()> {
    const LANGUAGE: &str = "RUSTTORRENT_TEST_REMOVAL_GEOMETRY_LANGUAGE";
    let exact = format!("{}::changing_removal_policy_preserves_help_inventory_and_footer_geometry",
        module_path!().split_once("::").unwrap().1);
    let dir = tempfile::tempdir()?;
    // The app language is process-wide. Render translated windows in their own
    // test process so a concurrent test never sees the wrong language.
    if let Ok(language) = std::env::var(LANGUAGE)
        && std::env::args().any(|arg| arg == exact)
    {
        let preference = match language.as_str() {
            "en" => crate::i18n::Preference::English,
            "fr" => crate::i18n::Preference::French,
            _ => anyhow::bail!("Unexpected geometry test language {language}"),
        };
        preference.save(dir.path())?;
    } else {
        for language in ["en", "fr"] {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", &exact]).env(LANGUAGE, language).output()?;
            let report = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && report.contains("1 passed;"),
                "Removal geometry in {language}: {report}{}", String::from_utf8_lossy(&output.stderr));
        }
    }
    let (desktop, mut library) = workspace_tests::four_transfers(dir.path()).await?;
    let keep = tr("Quitar de la biblioteca y conservar archivos");
    let delete = tr("Eliminar también los archivos del disco");
    let keep_help = tr("Los archivos permanecerán en su carpeta actual.");
    let delete_help = tr("Los archivos se eliminarán de forma permanente.");
    for ids in [&[2][..], &[2, 1][..]] {
        for (width, scale) in [(720., 1.), (360., 1.), (360., 1.25)] {
            let (dialog, replies) = pending(&desktop, ids);
            for (index, &id) in ids.iter().enumerate() {
                assert!(replies.send((index, preview(id, 1))).is_ok());
            }
            library.dialog = Some(dialog);
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut time = 0.;
            let mut draw = |events| {
                time += 0.1;
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 520.))),
                    time: Some(time), events, ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                ctx.run(input, |ctx| library.show_editors(ctx, &desktop))
                    .platform_output.accesskit_update.unwrap()
            };
            let totals = disk_usage(ids.len(), ids.len() as u64 * 16_384);
            let geometry = |tree: &TreeUpdate, deleting| {
                let (help, action, other_help) = if deleting {
                    (delete_help, tr("Eliminar archivos"), keep_help)
                } else { (keep_help, tr("Quitar"), delete_help) };
                let bounds = |label: &str| control(tree, label).bounds().unwrap();
                assert_eq!(control(tree, keep).description(), Some(keep_help));
                assert_eq!(control(tree, delete).description(), Some(delete_help));
                let help = bounds(help);
                let inventory = bounds(&totals);
                let cancel = bounds(tr("Cancelar"));
                let submit = bounds(action);
                assert!(!tree.nodes.iter().any(|(_, node)| node.label() == Some(other_help) || node.value() == Some(other_help)));
                assert!(bounds(delete).y1 <= help.y0 && help.y1 <= inventory.y0 + 1.);
                assert!(inventory.y1 < cancel.y0 && cancel.x1 <= submit.x0);
                let mut fixed = vec![bounds(keep), bounds(delete), inventory, cancel, submit];
                for &id in ids {
                    let folder = bounds(&format!("folder-{id}"));
                    assert!(folder.y0 >= inventory.y1 && folder.y1 < cancel.y0);
                    fixed.push(folder);
                }
                // The two sentences have different ink widths and may wrap.
                // Their leading edge and first line should stay in the same place.
                (help.x0, help.y0, fixed)
            };
            draw(vec![]);
            draw(vec![]);
            let mut tree = draw(vec![]);
            let reference = geometry(&tree, false);
            for deleting in [true, false] {
                draw(vec![activate(&tree, if deleting { delete } else { keep })]);
                tree = draw(vec![]);
                let (x, y, bounds) = geometry(&tree, deleting);
                assert!((x - reference.0).abs() <= 1. && (y - reference.1).abs() <= 1.);
                for (before, after) in reference.2.iter().zip(bounds) {
                    assert!([(before.x0, after.x0), (before.x1, after.x1),
                        (before.y0, after.y0), (before.y1, after.y1)].iter()
                        .all(|(a, b)| (a - b).abs() <= 1.),
                        "{ids:?} width={width} scale={scale} deleting={deleting}: {before:?} became {after:?}");
                }
            }
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn pending_inventory_keeps_cancel_and_keep_available_and_stale_replies_isolated()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let (first, old) = pending(&desktop, &[1, 2]);
    library.dialog = Some(first);
    let initial = render(&mut library, &desktop, &ctx, vec![]);
    control(&initial, &tf("Ubicaciones revisadas: {0} de {1}", &[&0, &2]));
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    let delete = tr("Eliminar también los archivos del disco");
    assert!(control(&tree, delete).is_disabled());
    assert!(!control(&tree, tr("Quitar")).is_disabled());
    assert!(
        tree.nodes
            .iter()
            .any(|(id, node)| *id == tree.focus && node.label() == Some(tr("Cancelar")))
    );
    assert!(old.send((1, Err("No se pudo calcular el inventario de archivos.".into()))).is_ok());
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    control(&tree, &tf("Ubicaciones revisadas: {0} de {1}", &[&1, &2]));
    control(&tree, "folder-2");
    control(&tree, &crate::i18n::message("No se pudo calcular el inventario de archivos."));
    assert!(control(&tree, delete).is_disabled());
    assert!(!control(&tree, tr("Quitar")).is_disabled());
    render(
        &mut library,
        &desktop,
        &ctx,
        vec![activate(&tree, tr("Cancelar"))],
    );
    assert!(library.dialog.is_none() && library.removing.is_empty());

    let (next, fresh) = pending(&desktop, &[3, 4]);
    library.dialog = Some(next);
    assert!(old.send((0, preview(1, 1))).is_err());
    render(&mut library, &desktop, &ctx, vec![]);
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    assert!(control(&tree, delete).is_disabled());
    control(&tree, "Archivo 3");
    control(&tree, "folder-3");
    control(&tree, "folder-4");
    let second_y = control(&tree, "Archivo 4").bounds().unwrap().y0;
    assert!(fresh.send((1, preview(4, 1))).is_ok());
    let partial = render(&mut library, &desktop, &ctx, vec![]);
    control(&partial, &tf("Ubicaciones revisadas: {0} de {1}", &[&1, &2]));
    control(&partial, &disk_usage(1, 16_384));
    assert!(control(&partial, delete).is_disabled());
    assert!(!control(&partial, tr("Quitar")).is_disabled());
    assert_eq!(control(&partial, "Archivo 4").bounds().unwrap().y0, second_y);
    let folder = temp
        .path()
        .join("carpeta-profunda-".repeat(15))
        .join(format!("{:040x}", 3));
    let full_path = folder.display().to_string();
    let detailed =
        RemovalPreview::for_display(format!("{:040x}", 3), folder, 1, 16_384);
    assert!(fresh.send((0, Ok(detailed))).is_ok());
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    assert!(!control(&tree, delete).is_disabled());
    control(&tree, &disk_usage(2, 32768));
    control(&tree, &full_path);
    control(&tree, "folder-4");
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(720., 460.))),
            events: vec![activate(&tree, &full_path)],
            ..Default::default()
        },
        |ctx| library.show_editors(ctx, &desktop),
    );
    assert!(output.platform_output.commands.iter().any(|command| {
        matches!(command, egui::OutputCommand::CopyText(text) if text == &full_path)
    }));
    assert!(matches!(&library.dialog, Some(Dialog::Remove(dialog)) if !dialog.delete_files));
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn grouped_names_and_sizes_share_a_baseline_and_show_each_parent_folder() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, _) = workspace_tests::four_transfers(temp.path()).await?;
    let (Dialog::Remove(mut dialog), replies) = pending(&desktop, &[3, 1]) else { unreachable!() };
    let root = temp.path().join("deep-folder-".repeat(12));
    for (index, parent) in ["North", "South"].into_iter().enumerate() {
        let hash = dialog.confirmation.targets[index].target.hash.clone();
        let folder = root.join(parent).join("Archive").join(&hash);
        let preview = RemovalPreview::for_display(hash, folder, 1, 1024 * (1 + index as u64));
        assert!(replies.send((index, Ok(preview))).is_ok());
    }
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(365., 415.))),
            ..Default::default()
        };
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let height = ui.available_height();
                dialog.controls(ui, height);
            });
        });
        let labels: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text),
            _ => None,
        }).collect();
        let baseline = |needle: &str| {
            let text = labels.iter().find(|text| text.galley.text() == needle).expect(needle);
            let row = &text.galley.rows[0];
            ((text.pos.y + row.pos.y + row.glyphs[0].pos.y) * scale).round()
        };
        for (name, size, parent) in [("Archivo 3", 1024, "North"), ("Archivo 1", 2048, "South")] {
            assert!((baseline(name) - baseline(&disk_usage(1, size))).abs() <= 1., "{name} at scale {scale}");
            assert!(labels.iter().any(|text| {
                let path = text.galley.text();
                path.contains(parent) && path.contains("Archive") && path.contains('…')
            }), "Missing visible parent {parent} at scale {scale}");
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn large_inventory_scrolls_with_both_footer_buttons_visible_in_compact_window()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let ids: Vec<_> = (1..=30).collect();
    let (dialog, sender) = pending(&desktop, &ids);
    for (index, id) in ids.iter().enumerate() {
        assert!(sender.send((index, preview(*id, 1))).is_ok());
    }
    library.dialog = Some(dialog);
    render(&mut library, &desktop, &ctx, vec![]);
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    let first = control(&tree, "Archivo 1").bounds().unwrap();
    for label in [tr("Cancelar"), tr("Quitar")] {
        let bounds = control(&tree, label).bounds().unwrap();
        assert!(
            bounds.y0 > first.y1 && bounds.y1 <= 460. && bounds.x0 >= 0. && bounds.x1 <= 720.,
            "{label}: {bounds:?}"
        );
    }
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Archivo 30")
                || node.value() == Some("Archivo 30"))
    );
    let pointer = egui::pos2((first.x0 + 12.) as f32, (first.y0 + 5.) as f32);
    for _ in 0..12 {
        render(
            &mut library,
            &desktop,
            &ctx,
            vec![
                Event::PointerMoved(pointer),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -240.),
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    control(&tree, "Archivo 30");
    assert!(!control(&tree, tr("Quitar")).is_disabled());
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn immediate_keep_uses_captured_members_and_reimport_cannot_revive_an_overlapping_confirmation()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let torrent = |name: &str| {
        format!(
            "d4:infod6:lengthi5e4:name{}:{}12:piece lengthi16384e6:pieces20:01234567890123456789ee",
            name.len(),
            name
        )
        .into_bytes()
    };
    let add = |name: &str| {
        desktop
            .engine
            .import_prepared(torrent(name), None, vec![], true, None)
    };
    // The session assigns max(existing ID) + 1. Removing the last two slots
    // ensures a subsequent import of alpha reuses both its old ID and hash.
    let charlie = add("charlie.mkv").await?.id;
    let delta = add("delta.mkv").await?.id;
    let alpha = add("alpha.mkv").await?.id;
    let bravo = add("bravo.mkv").await?.id;
    let ids = [alpha, bravo, charlie, delta];
    library.rows = desktop.engine.list();
    let hash = |id| desktop.engine.handle(id).unwrap().info_hash().as_string();
    let selected = [hash(ids[0]), hash(ids[1])];
    let retained_file = desktop.engine.folder_status(ids[0])?.path.join("alpha.mkv");
    std::fs::create_dir_all(retained_file.parent().unwrap())?;
    std::fs::write(&retained_file, b"alpha")?;

    let open = |library: &mut LibraryUi, members: &[usize]| {
        library.select(members[0]);
        library
            .transfers
            .hashes
            .extend(members.iter().map(|id| hash(*id)));
        library.remove(&ctx, &desktop);
        match library.dialog.take() {
            Some(Dialog::Remove(dialog)) => dialog,
            _ => panic!("expected one confirmation for the selection"),
        }
    };
    ctx.set_embed_viewports(false);
    Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
        let id = viewport.ids.this;
        let mut raw = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                viewport.builder.inner_size.unwrap(),
            )),
            ..Default::default()
        };
        raw.viewports.entry(id).or_default().parent = Some(egui::ViewportId::ROOT);
        let _ = ctx.run(raw, |ctx| (viewport.viewport_ui_cb)(ctx));
    });
    let detach = |library: &mut LibraryUi, dialog: RemovalDialog| {
        library.dialog = Some(Dialog::Remove(dialog));
        render(library, &desktop, &ctx, vec![]);
        let tree = render(library, &desktop, &ctx, vec![]);
        render(
            library,
            &desktop,
            &ctx,
            vec![activate(&tree, tr("Separar diálogo en una ventana"))],
        );
        assert!(library.dialog.is_none() && !library.native_editors.is_empty());
    };
    let stale = open(&mut library, &[ids[0], ids[2]]);
    let stale_guard = stale.confirmation.clone();
    detach(&mut library, stale);
    // A viewport can be outside native_editors while its callback runs.
    // Delay its next frame until after the removed transfer has been reimported.
    let delayed_viewport = library.native_editors.pop().unwrap();
    let untouched = open(&mut library, &[ids[3]]);
    let untouched_guard = untouched.confirmation.clone();
    detach(&mut library, untouched);
    let confirm = open(&mut library, &ids[..2]);
    library.select(ids[2]);
    library.detached_file = Some(Arc::new(crate::WatchFile {
        id: ids[1],
        index: 0,
        hash: selected[1].clone(),
        name: "bravo.mkv".into(),
        audio_only: false,
    }));
    library.dialog = Some(Dialog::Remove(confirm));
    render(&mut library, &desktop, &ctx, vec![]);
    let tree = render(&mut library, &desktop, &ctx, vec![]);
    assert!(library.detached_file.is_some());
    render(
        &mut library,
        &desktop,
        &ctx,
        vec![activate(&tree, tr("Quitar"))],
    );
    assert!(library.dialog.is_none() && !library.busy && library.detached_file.is_some(),
        "Starting the operation must not close a player whose transfer is still alive");
    assert_eq!(library.removing, BTreeSet::from(selected.clone()));
    assert_eq!(library.selected, Some(ids[2]));
    assert!(
        stale_guard
            .invalidated
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    assert!(
        !untouched_guard
            .invalidated
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        while !library.removing.is_empty() {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    })
    .await?;
    assert!(library.error.is_none(), "{:?}", library.error);
    assert_eq!(std::fs::read(retained_file)?, b"alpha");
    assert_eq!(desktop.engine.list().len(), 2);
    let replacement = desktop
        .engine
        .import_prepared(torrent("alpha.mkv"), None, vec![], true, None)
        .await?;
    assert_eq!(replacement.id, ids[0]);
    assert_eq!(hash(replacement.id), selected[0]);
    library.native_editors.push(delayed_viewport);
    render(&mut library, &desktop, &ctx, vec![]);
    assert!(library.dialog.is_none() && desktop.engine.handle(replacement.id).is_ok());
    assert_eq!(
        library.native_editors.len(),
        1,
        "Only the disjoint editor should remain"
    );
    desktop.engine.stop().await;
    Ok(())
}
