use super::*;
use crate::{engine::Engine, network_settings::NetworkSettings};
use std::{cell::RefCell, rc::Rc};

#[test]
fn detached_file_search_can_reveal_beside_a_separate_player_but_cannot_interrupt_it_for_an_update() {
    let mut library = LibraryUi::new();
    library.loaded = true;
    let mut finder = EditorSlot::default();
    finder.with_editor(&mut library, true, &[], |current| {
        assert!(!current.dialog_window.can_reveal_file());
        assert_eq!(current.install_block(false), Some(InstallBlock::Player));
    });
    library.detached_file = Some(Arc::new(crate::WatchFile {
        id: 1, index: 0, hash: "ab".repeat(20), name: "Coast.mkv".into(), audio_only: false,
    }));
    finder.with_editor(&mut library, false, &[], |current| {
        assert!(current.dialog_window.can_reveal_file());
        assert_eq!(current.install_block(false), Some(InstallBlock::Player));
    });
    library.new_magnet(String::new());
    finder.with_editor(&mut library, false, &[], |current| {
        assert!(!current.dialog_window.can_reveal_file());
    });
    assert!(library.detached_file.is_some());
}

#[test]
fn detached_settings_checks_the_player_manager_and_both_sides_of_the_editor_list_before_installing() {
    let mut library = LibraryUi::new();
    library.loaded = true;
    let mut settings = EditorSlot::default();
    let mut reason = |manager: &mut LibraryUi, playing, later: &[EditorSlot]| {
        let mut blocked = None;
        settings.with_editor(manager, playing, later, |current| {
            assert!(!current.busy);
            assert!(current.dialog.is_none()); // The draft is in the drawing callback.
            blocked = current.install_block(false);
            assert_eq!(current.install_block(true), Some(InstallBlock::Draft));
        });
        assert_eq!(settings.window.install_block, None);
        blocked
    };
    assert_eq!(reason(&mut library, false, &[]), None);
    assert_eq!(reason(&mut library, true, &[]), Some(InstallBlock::Player));
    library.busy = true;
    assert_eq!(reason(&mut library, false, &[]), Some(InstallBlock::Operation));
    assert!(library.busy);
    library.busy = false;
    library.new_magnet(String::new());
    assert_eq!(reason(&mut library, false, &[]), Some(InstallBlock::Editor));
    assert!(matches!(library.dialog.take(), Some(Dialog::Magnet { .. })));
    assert_eq!(reason(&mut library, false, &[EditorSlot::default()]), Some(InstallBlock::Editor));
    library.native_editors.push(EditorSlot::default());
    assert_eq!(reason(&mut library, false, &[]), Some(InstallBlock::Editor));
    library.native_editors.clear();
    assert_eq!(reason(&mut library, false, &[]), None);
}

#[test]
fn move_window_fits_the_list_and_summary_until_the_user_changes_geometry() {
    let summary = vec2(600., 280.);
    let list = vec2(600., 324.);
    let mut window = egui::ViewportInfo::default();
    assert_eq!(fit_move_page(summary, summary + vec2(0., 0.5), list, &window), Some(list));
    assert_eq!(fit_move_page(list, list, summary, &window), Some(summary));
    assert_eq!(fit_move_page(summary, summary + vec2(36., 12.), list, &window), None);
    assert_eq!(fit_move_page(list, list - vec2(0., 19.), summary, &window), None);
    window.monitor_size = Some(vec2(700., 370.));
    assert_eq!(fit_move_page(summary, summary, list, &window), Some(vec2(600., 305.)));
    window.maximized = Some(true);
    assert_eq!(fit_move_page(summary, summary, list, &window), None);
    window.maximized = Some(false);
    window.fullscreen = Some(true);
    assert_eq!(fit_move_page(summary, summary, list, &window), None);
}

fn tracker_editor(urls: Vec<String>) -> TrackerEditor {
    TrackerEditor::new(&TrackerList { urls, private: false }, None)
}

fn empty_target(id: usize, hash: &str) -> crate::engine::TransferTarget {
    crate::engine::TransferTarget { id, hash: hash.to_owned(), source: Default::default() }
}

#[test]
fn shell_reopens_the_exact_draft_and_preserves_the_order_of_other_tracker_offers() {
    use crate::shell_open::OpenItem;
    let link = "magnet:?xt=urn:btih:1111111111111111111111111111111111111111";
    let original = format!("{link}&tr=http://127.0.0.1/a");
    let request = OpenItem::Magnet(original.clone());
    let alternative = OpenItem::Magnet(format!("{link}&tr=http://127.0.0.1/b"));
    let file = OpenItem::File("film.torrent".into());
    let root = egui::ViewportId::ROOT;
    let child = egui::ViewportId::from_hash_of("detached-magnet");
    let mut library = LibraryUi::new();
    library.new_magnet(original);
    assert_eq!(library.queue_items([request.clone()]), root);
    assert_eq!(library.open_documents().next(), Some(&request));
    assert_eq!(library.waiting_import_count(), 0);
    let Some(Dialog::Magnet { draft, .. }) = &mut library.dialog else { unreachable!() };
    draft.edit_sources(); // The URL field no longer contains the original tracker.
    assert_eq!(library.queue_items([request.clone()]), root);
    assert!(library.queue.is_empty());
    library.dialog_window.detached = true;
    library.dialog_window.native = Some(child);
    let mut slot = EditorSlot::default();
    slot.exchange(&mut library);
    library.native_editors.push(slot);
    assert_eq!(library.queue_items([request.clone(), request.clone()]), child);
    assert!(library.queue.is_empty());
    let category = Some(String::from("Coast"));
    assert_eq!(library.queue_items_in([file.clone(), request.clone(), alternative.clone()], category.clone()), root);
    assert_eq!(library.queue_items([alternative.clone(), file.clone()]), root);
    let revision = library.open_queue_revision;
    assert_eq!(library.waiting_import_count(), 2);
    assert!(!library.remove_waiting_import(&request), "the detached editor is already reviewing this link");
    assert_eq!(library.open_queue_revision, revision);
    assert!(library.remove_waiting_import(&alternative));
    assert_eq!(library.open_queue_revision, revision.wrapping_add(1));
    assert!(!library.remove_waiting_import(&alternative));
    assert_eq!(library.waiting_import_count(), 1);
    assert_eq!(library.open_documents().next(), Some(&request));
    assert_eq!(library.queue_items([alternative.clone()]), root);
    assert_eq!(library.queue, [(file, category), (alternative, None)]);
    library.native_editors.clear();
    assert_eq!(library.queue_items([request.clone()]), root);
    assert_eq!(library.queue.back(), Some(&(request, None)));
}

#[test]
fn file_review_matches_the_complete_metadata_and_releases_its_path_on_close() -> anyhow::Result<()> {
    use crate::shell_open::OpenItem;
    let dir = tempfile::tempdir()?;
    let prepare = |tracker: &str| -> anyhow::Result<Import> {
        let bytes = format!("d8:announce{}:{}4:infod6:lengthi1e4:name8:clip.avi12:piece lengthi16384e6:pieces20:01234567890123456789ee", tracker.len(), tracker);
        Import::prepare(bytes.into_bytes(), vec![], Default::default(), dir.path()).map_err(anyhow::Error::msg)
    };
    let first = "http://127.0.0.1/a";
    let import = prepare(first)?;
    let alternative = prepare("http://127.0.0.1/b")?;
    assert_eq!(import.hash, alternative.hash);
    let accepted = Dialog::Import(import);
    assert!(accepted.same_editor(&Dialog::Import(prepare(first)?)));
    assert!(!accepted.same_editor(&Dialog::Import(alternative)));

    let path = OpenItem::File(dir.path().join("film.torrent"));
    let mut library = LibraryUi::new();
    library.dialog_window.request = Some(path.clone());
    library.busy = true;
    library.queue_items([path.clone()]);
    assert_eq!(library.waiting_import_count(), 0, "metadata read already in flight");
    assert!(!library.remove_waiting_import(&path));
    library.busy = false;
    library.dialog = Some(accepted);
    library.queue_items([path.clone()]);
    assert_eq!(library.waiting_import_count(), 0, "document already under review");
    assert!(!library.remove_waiting_import(&path));
    library.dialog = None;
    library.finish_dialog_window(&Context::default());
    library.queue_items([path.clone()]);
    assert_eq!(library.queue.front(), Some(&(path, None)));
    Ok(())
}

#[test]
fn readding_a_removed_torrent_does_not_reopen_its_stale_file_or_tracker_draft() {
    let editors = |id, hash: &str| [
        Dialog::Files { target: empty_target(id, hash), selection: Selection::from_files(&[]) },
        Dialog::Trackers { target: empty_target(id, hash), title: hash.into(), editor: tracker_editor(vec![]) },
    ];
    for (id, hash, same) in [(3, "original", true), (8, "original", false), (3, "replacement", false)] {
        for (open, requested) in editors(3, "original").into_iter().zip(editors(id, hash)) {
            assert_eq!(open.same_editor(&requested), same);
        }
    }
}

#[tokio::test]
async fn a_detached_tracker_draft_and_its_pending_reply_stay_with_the_original_instance() -> anyhow::Result<()> {
    use crate::engine::TransferTarget;
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let bytes = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let id = engine.import_prepared(bytes.to_vec(), None, vec![], true, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    let original = TransferTarget::from_handle(&handle);
    drop(handle);
    let form = |target: &TransferTarget, title: &str| Dialog::Trackers {
        target: target.clone(), title: title.into(), editor: tracker_editor(vec![]),
    };
    let before = form(&original, "original");
    let job = 41;
    library.native_editors.push(EditorSlot {
        dialog: Some(before), job, busy: true, ..Default::default()
    });
    let removed = engine.remove_group_confirmed(std::slice::from_ref(&original), None).await;
    assert_eq!(removed.removed, [(id, original.hash.clone())]);
    let reused = engine.import_prepared(bytes.to_vec(), None, vec![], true, None).await?.id;
    let handle = engine.handle(reused)?;
    handle.wait_until_initialized().await?;
    let current = TransferTarget::from_handle(&handle);
    drop(handle);
    assert_eq!((current.id, &current.hash), (original.id, &original.hash));
    let incoming = form(&current, "current");
    let file_editor = |target: &TransferTarget| Dialog::Files {
        target: target.clone(), selection: Selection::from_files(&[]),
    };
    assert!(!file_editor(&original).same_editor(&file_editor(&current)));
    let open = library.native_editors[0].dialog.as_ref().unwrap();
    assert!(open.same_editor(&form(&original, "same instance")));
    assert!(!open.same_editor(&incoming));
    library.dialog = Some(incoming);

    // An async reply from the detached editor must never present its old list
    // against the replacement, nor affect the workspace's current editor.
    assert!(library.sender.send((job, Ok(Change::Present(form(&original, "late reply"))))).is_ok());
    library.apply_events(&Context::default(), &desktop);
    assert!(library.error.is_none());
    assert!(library.native_editors[0].error.as_deref().is_some_and(|text| text.contains("ha cambiado")));
    assert!(matches!(library.native_editors[0].dialog.as_ref(), Some(Dialog::Trackers { title, .. }) if title == "original"));
    assert!(library.dialog.as_ref().unwrap().same_editor(&form(&current, "replacement")));
    let move_review = |target: &TransferTarget| Dialog::Move(MoveReview::new(
        target.clone(), "Episode".into(), temp.path().join("source"), temp.path().join("destination"),
    ));
    let old_move = move_review(&original);
    assert!(!old_move.same_editor(&move_review(&current)));
    let slot = &mut library.native_editors[0];
    slot.dialog = Some(old_move);
    slot.window.native = Some(egui::ViewportId::from_hash_of("old move review"));
    let _ = Context::default().run(Default::default(), |ctx| {
        assert!(!library.focus_move_review(ctx, &current));
        assert!(library.focus_move_review(ctx, &original));
    });
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn duplicate_window_matches_the_offer_and_restores_the_library_on_show() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let bytes = b"d4:infod6:lengthi1e4:name8:clip.avi12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let id = desktop.engine.import_prepared(bytes.to_vec(), None, vec![], true, None).await?.id;
    let hash = desktop.engine.handle(id)?.info_hash().as_string();
    let offer = |path| {
        let magnet = format!("magnet:?xt=urn:btih:{hash}&tr=http://127.0.0.1:1/{path}");
        desktop.engine.duplicate_magnet(&magnet).unwrap()
    };
    let existing = offer("first");
    let window = Dialog::duplicate(existing.clone());
    assert!(window.same_editor(&Dialog::duplicate(offer("first"))));
    assert!(!window.same_editor(&Dialog::duplicate(offer("other"))));

    let ctx = Context::default();
    let output = ctx.run(Default::default(), |ctx| {
        assert!(library.open_existing_transfer(ctx, &desktop, &existing, Tab::Files));
    });
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.windows(3).any(|window| matches!(window, [
        egui::ViewportCommand::Visible(true), egui::ViewportCommand::Minimized(false), egui::ViewportCommand::Focus
    ])));
    assert_eq!(library.selected, Some(id));
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_detached_import_reports_a_failed_space_wait_in_the_library() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let bytes = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee".to_vec();
    let import = Import::prepare(bytes.clone(), vec![], Default::default(), &desktop.state_dir)
        .map_err(anyhow::Error::msg)?;
    let torrent = desktop.engine.import_prepared(bytes, None, vec![], true, None).await?;
    let id = torrent.id;
    library.native_editors.push(EditorSlot {
        dialog: Some(Dialog::Import(import)), busy: true, job: 7, ..Default::default()
    });
    let reason = tr("La carpeta de descarga ya no está disponible.");
    library.sender.send((7, Ok(Change::Imported {
        torrent, play: None, destination: None, space_wait_error: Some(reason.to_owned()),
    }))).ok().unwrap();
    library.apply_events(&Context::default(), &desktop);
    assert!(library.native_editors.is_empty());
    assert_eq!(library.selected, Some(id));
    assert_eq!(library.error, Some(tf("Torrent añadido. No se pudo activar la espera de espacio. {0}", &[&reason])));
    assert!(desktop.engine.handle(id)?.is_paused());
    desktop.engine.stop().await;
    Ok(())
}

fn key(key: Key, modifiers: egui::Modifiers, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

fn activate(tree: &egui::accesskit::TreeUpdate, name: &str) -> egui::Event {
    let node = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name))
        .unwrap_or_else(|| panic!("Missing {name}"));
    egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: node.0,
        action: egui::accesskit::Action::Click,
        data: None,
    })
}

#[test]
fn closing_an_editor_only_returns_focus_to_a_widget_in_the_current_accessibility_tree() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut library = LibraryUi::new();
    for (origin_still_visible, focus_moved) in [(true, false), (false, false), (true, true), (false, true)] {
        let draw_origin = |ui: &mut Ui| ui.push_id("origin", |ui| ui.button("Open editor")).inner;
        let mut origin = None;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                origin = Some(draw_origin(ui).id);
                ui.button("Cancel").request_focus();
            });
        });
        library.dialog_window.return_focus = origin;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if origin_still_visible {
                    let _ = draw_origin(ui);
                }
            });
            // The previous pass still contains the opener even after a menu closes or a row disappears.
            assert!(ctx.read_response(origin.unwrap()).is_some());
            library.finish_dialog_window(ctx);
        });
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if origin_still_visible {
                    let _ = draw_origin(ui);
                }
                if focus_moved {
                    ui.button("Another transfer").request_focus();
                }
            });
            library.restore_dialog_focus(ctx);
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        let (focus, node) = tree.nodes.iter().find(|(id, _)| *id == tree.focus)
            .expect("the focused node must be present in the current tree");
        if focus_moved {
            assert_eq!(node.label(), Some("Another transfer"));
        } else if origin_still_visible {
            assert_eq!(node.label(), Some("Open editor"));
        } else {
            assert_eq!(*focus, tree.tree.unwrap().root);
        }
    }
}

#[tokio::test]
async fn tracker_draft_survives_both_viewports_and_child_x_only_closes_the_editor()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let downloads = root.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), root.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(root)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: root.to_owned(),
        resources: root.to_owned(),
        restart: false.into(),
    });
    let mut library = LibraryUi::new();
    library.dialog = Some(Dialog::Trackers {
        target: empty_target(2, &"a".repeat(40)),
        title: "clip.mkv".into(),
        editor: tracker_editor(vec!["https://solo.test/announce".into()]),
    });
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    let child_input = Rc::new(RefCell::new((Vec::<egui::Event>::new(), false)));
    let child_tree = Rc::new(RefCell::new(None));
    let incoming = child_input.clone();
    let result = child_tree.clone();
    Context::set_immediate_viewport_renderer(move |ctx, mut native| {
        assert_eq!(native.ids.this, viewport_id());
        assert!(matches!(
            native.builder.title.as_deref(),
            Some("Editar trackers · clip.mkv · RustTorrent" | "Ajustes · RustTorrent")
        ));
        let (events, close) = std::mem::take(&mut *incoming.borrow_mut());
        let mut raw = egui::RawInput {
            viewport_id: native.ids.this,
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(640., 420.))),
            ..Default::default()
        };
        let info = raw.viewports.entry(native.ids.this).or_default();
        info.parent = Some(egui::ViewportId::ROOT);
        if close {
            info.events.push(egui::ViewportEvent::Close);
        }
        let out = ctx.run(raw, |ctx| (native.viewport_ui_cb)(ctx));
        *result.borrow_mut() = out.platform_output.accesskit_update;
    });
    let render = |ui: &mut LibraryUi, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(720., 460.))),
                events,
                ..Default::default()
            },
            |ctx| ui.show_dialog(ctx, &desktop),
        )
        .platform_output
        .accesskit_update
    };
    for _ in 0..3 {
        render(&mut library, vec![]);
    }
    let tree = render(&mut library, vec![]).unwrap();
    let bounds = |name: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(name)).unwrap().1.bounds().unwrap();
    let row = bounds("https://solo.test");
    let footer = bounds(tr("Cancelar"));
    assert!(footer.y0 >= row.y1 && footer.y0 - row.y1 < 45. && footer.y1 <= 460., "{row:?} {footer:?}");
    render(&mut library, vec![activate(&tree, tr("Texto completo…"))]);
    render(&mut library, vec![]);
    let tree = render(
        &mut library,
        vec![key(Key::A, egui::Modifiers::COMMAND, true), key(Key::A, egui::Modifiers::COMMAND, false),
            egui::Event::Text("tracker pendiente".into())],
    )
    .unwrap();
    render(
        &mut library,
        vec![activate(&tree, "Separar diálogo en una ventana")],
    );
    assert!(library.dialog_window.detached);
    for _ in 0..3 {
        render(&mut library, vec![]);
    }
    child_input
        .borrow_mut()
        .0
        .push(egui::Event::Text(" en otra ventana".into()));
    render(&mut library, vec![]);
    let dock = activate(
        child_tree.borrow().as_ref().unwrap(),
        "Acoplar diálogo a la biblioteca",
    );
    child_input.borrow_mut().0.push(dock);
    render(&mut library, vec![]);
    assert!(!library.dialog_window.detached);
    assert!(matches!(&library.dialog, Some(Dialog::Trackers { .. })));
    for _ in 0..2 {
        render(&mut library, vec![]);
    }
    let tree = render(&mut library, vec![]).unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| node.label() == Some(tr("Lista completa de trackers"))
        && node.value() == Some("tracker pendiente en otra ventana")));
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Cerrar diálogo"))
    );
    render(
        &mut library,
        vec![activate(&tree, "Separar diálogo en una ventana")],
    );
    render(&mut library, vec![]);
    child_input.borrow_mut().1 = true;
    render(&mut library, vec![]);
    assert!(library.dialog.is_none());
    assert!(!library.dialog_window.detached);
    assert_eq!(ctx.viewport_id(), egui::ViewportId::ROOT);

    library.settings(&desktop);
    if let Some(Dialog::Settings(editor)) = &mut library.dialog {
        editor.draft.playback.short_seek_seconds = 30;
    }
    for _ in 0..2 {
        render(&mut library, vec![]);
    }
    let tree = render(&mut library, vec![egui::Event::Text("Salto".into())]).unwrap();
    render(
        &mut library,
        vec![activate(&tree, "Separar diálogo en una ventana")],
    );
    for _ in 0..2 {
        render(&mut library, vec![]);
    }
    assert!(
        matches!(&library.dialog, Some(Dialog::Settings(editor)) if editor.nav.query == "Salto" && editor.draft.playback.short_seek_seconds == 30)
    );
    let escape = || [true, false].map(|pressed| key(Key::Escape, egui::Modifiers::NONE, pressed));
    child_input.borrow_mut().0.extend(escape());
    render(&mut library, vec![]);
    assert!(
        matches!(&library.dialog, Some(Dialog::Settings(editor)) if editor.nav.query.is_empty() && editor.draft.playback.short_seek_seconds == 30)
    );
    child_input.borrow_mut().0.extend(escape());
    render(&mut library, vec![]);
    assert!(library.dialog.is_none());
    assert_eq!(
        crate::watch::ViewingOptions::snapshot(root)
            .0
            .short_seek_seconds,
        10
    );
    Ok(())
}

#[tokio::test]
async fn import_recovers_the_destination_after_a_one_row_search() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let downloads = root.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), root.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(root)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: root.to_owned(),
        resources: root.to_owned(),
        restart: false.into(),
    });
    let files: String = (0..40)
        .map(|i| format!("d6:lengthi1e4:pathl6:{i:02}.txtee"))
        .collect();
    let raw = format!("d4:infod5:filesl{files}e4:name5:Atlas12:piece lengthi16384e6:pieces20:01234567890123456789ee");
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = LibraryUi::new();
        let import = Import::prepare(raw.as_bytes().to_vec(), vec![], Default::default(), root)
            .map_err(anyhow::Error::msg)?;
        app.dialog = Some(Dialog::Import(import));
        let mut draw = |events| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1104., 681.))),
                events,
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            ctx.run(input, |ctx| app.show_dialog(ctx, &desktop))
        };
        draw(vec![]);
        draw(vec![]);
        draw(vec![key(Key::F, egui::Modifiers::COMMAND, true)]);
        draw(vec![egui::Event::Text("01.txt".into())]);
        draw(vec![]);
        let short = draw(vec![]);
        let bounds = |frame: &egui::FullOutput, label: &str| {
            frame.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
                .find_map(|(_, node)| (node.label() == Some(label)).then(|| node.bounds()).flatten())
                .unwrap_or_else(|| panic!("Missing {label} at {scale}"))
        };
        let cancel = tr("Cancelar");
        let open = draw(vec![key(Key::Escape, egui::Modifiers::NONE, true),
                             key(Key::Escape, egui::Modifiers::NONE, false)]);
        let full = draw(vec![]);
        assert!(bounds(&short, cancel).y0 < bounds(&full, cancel).y0);
        for frame in [&open, &full] {
            let path = bounds(frame, tr("Cambiar carpeta de destino"));
            let footer = bounds(frame, cancel);
            assert!(path.y1 + 10. < footer.y0 && footer.y1 < 681., "{scale}: {path:?} {footer:?}");
            // Accessibility bounds alone can include scrolled-out widgets.
            let clip = frame.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == tr("Guardar en") => Some(item.clip_rect),
                _ => None,
            }).expect("the destination must be painted");
            assert!(path.y1 <= f64::from(clip.bottom()) + 1., "{scale}: {path:?} {clip:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn file_editors_escape_closes_menu_then_clears_search_and_review_before_canceling()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let downloads = root.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), root.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(root)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: root.to_owned(),
        resources: root.to_owned(),
        restart: false.into(),
    });
    let raw = b"d4:infod5:filesld6:lengthi1e4:pathl4:Maps5:a.txteed6:lengthi1e4:pathl4:Maps5:b.txteee4:name5:Atlas12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let id = desktop.engine.add_bytes(raw.to_vec()).await?;
    let files = desktop.engine.files(id)?;
    for detached in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        ctx.set_embed_viewports(false);
        let child_input = Rc::new(RefCell::new(Vec::new()));
        let child_tree = Rc::new(RefCell::new(None));
        let pending = child_input.clone();
        let child_output = child_tree.clone();
        Context::set_immediate_viewport_renderer(move |ctx, mut native| {
            let mut input = egui::RawInput {
                viewport_id: native.ids.this,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(625., 425.))),
                events: pending.take(),
                ..Default::default()
            };
            input.viewports.entry(native.ids.this).or_default().parent =
                Some(egui::ViewportId::ROOT);
            let output = ctx.run(input, |ctx| (native.viewport_ui_cb)(ctx));
            child_output.replace(output.platform_output.accesskit_update);
        });
        let draw = |app: &mut LibraryUi, mut events| {
            if detached {
                child_input.replace(std::mem::take(&mut events));
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(950., 680.))),
                events,
                ..Default::default()
            };
            let frame = ctx.run(input, |ctx| app.show_dialog(ctx, &desktop));
            if detached {
                child_tree.take()
            } else {
                frame.platform_output.accesskit_update
            }
            .unwrap()
        };
        let import = Import::prepare(raw.to_vec(), vec![], Default::default(), root)
            .map_err(anyhow::Error::msg)?;
        let choose = Dialog::Files {
            target: desktop.engine.transfer_target(id, &import.hash),
            selection: Selection::from_files(&files),
        };
        for editor in [Dialog::Import(import), choose] {
            let mut app = LibraryUi::new();
            app.rows = desktop.engine.list();
            app.dialog = Some(editor);
            app.dialog_window.detached = detached;
            draw(&mut app, vec![]);
            let tree = draw(&mut app, vec![]);
            draw(&mut app, vec![activate(&tree, "Expandir Maps")]);
            draw(&mut app, vec![key(Key::F, egui::Modifiers::COMMAND, true)]);
            let tree = draw(&mut app, vec![egui::Event::Text("a.txt".into())]);
            draw(&mut app, vec![activate(&tree, "Seleccionar Maps/a.txt")]);
            let tree = draw(&mut app, vec![]);
            draw(&mut app, vec![activate(&tree, tr("Seleccionar"))]);
            let tree = draw(&mut app, vec![]);
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(tr("Marcar todos")))
            );
            let esc = |pressed| key(Key::Escape, egui::Modifiers::NONE, pressed);
            draw(&mut app, vec![esc(true), esc(false)]);
            let tree = draw(&mut app, vec![]);
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(tr("Seleccionar resultados de búsqueda")))
            );
            assert!(
                !tree
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(tr("Marcar todos")))
            );

            draw(&mut app, vec![activate(&tree, tr("Todos los archivos"))]);
            let tree = draw(&mut app, vec![]);
            draw(&mut app, vec![activate(&tree, tr("Omitidos"))]);
            let tree = draw(&mut app, vec![]);
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Archivos omitidos"))));
            draw(&mut app, vec![esc(true)]);
            // egui turns another key-down before release into a repeat.
            draw(&mut app, vec![esc(true), esc(false)]);
            let tree = draw(&mut app, vec![]);
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Archivos omitidos"))));
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some("Seleccionar Maps/a.txt")));
            assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some("Seleccionar Maps/b.txt")));
            assert!(tree.nodes.iter().any(|(node_id, n)| *node_id == tree.focus
                && n.label() == Some(tr("Buscar en los archivos"))));
            draw(&mut app, vec![esc(true), esc(false)]);
            let tree = draw(&mut app, vec![]);
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("Contraer Maps"))
            );
            let Some(Dialog::Import(Import { selection, .. }) | Dialog::Files { selection, .. }) =
                &app.dialog
            else {
                panic!("Escape discarded the file selection");
            };
            assert_eq!(selection.wanted.iter().copied().collect::<Vec<_>>(), [1]);
            assert_eq!(selection.selected_bytes(), 1);
            draw(&mut app, vec![esc(true), esc(false)]);
            assert!(app.dialog.is_none());
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn tray_bandwidth_settings_reveals_the_active_profile_and_reuses_the_draft()
-> anyhow::Result<()> {
    use chrono::Datelike;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let downloads = root.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), root.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(root)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: root.to_owned(),
        resources: root.to_owned(),
        restart: false.into(),
    });
    // The automatic profile is normal today, even if manual mode was alternative.
    let mut rates = crate::bandwidth::Bandwidth {
        alternative: true,
        download_kib: 27,
        ..Default::default()
    };
    rates.schedule.enabled = true;
    rates.schedule.days = 1 << ((chrono::Local::now().weekday().num_days_from_monday() + 3) % 7);
    desktop.engine.set_bandwidth(rates).await?;
    assert!(!desktop.engine.bandwidth_status().alternative);

    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    let child = Rc::new(RefCell::new(None));
    let out = child.clone();
    Context::set_immediate_viewport_renderer(move |ctx, mut native| {
        let id = native.ids.this;
        let mut raw = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(510., 320.))),
            ..Default::default()
        };
        raw.viewports.entry(id).or_default().parent = Some(egui::ViewportId::ROOT);
        let frame = ctx.run(raw, |ctx| (native.viewport_ui_cb)(ctx));
        out.replace(frame.platform_output.accesskit_update);
    });
    let draw = |library: &mut LibraryUi, events| {
        ctx.run(egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(915., 580.))),
            ..Default::default()
        }, |ctx| { library.show(ctx, &desktop); }).platform_output.accesskit_update.unwrap()
    };
    let check = |tree: &egui::accesskit::TreeUpdate, value| {
        let field = |key| tree.nodes.iter()
            .find(|(_, node)| node.label() == Some(tr(key)) && node.numeric_value().is_some())
            .unwrap_or_else(|| panic!("Missing {key}"));
        let (id, down) = field("Bajada");
        assert_eq!(tree.focus, *id);
        assert_eq!(down.numeric_value(), Some(value));
        let d = down.bounds().unwrap();
        let u = field("Subida").1.bounds().unwrap();
        let save = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Guardar")))
            .unwrap().1.bounds().unwrap();
        assert!(d.y0 > 0. && d.y0 == u.y0 && d.x1 < u.x0 && d.y1.max(u.y1) < save.y0);
    };
    let mut library = LibraryUi::new();
    library.open_bandwidth_settings(&ctx, &desktop);
    for _ in 0..3 { draw(&mut library, vec![]); }
    check(&draw(&mut library, vec![]), 27.);
    let Some(Dialog::Settings(editor)) = &mut library.dialog else { panic!() };
    assert!(editor.draft == editor.saved);
    assert_eq!(desktop.engine.bandwidth(), rates);
    editor.draft.limits.download_kib = 73;
    editor.draft.queue_limit = 7;
    let draft = editor.draft.clone();
    editor.nav.query = "dht".into();
    draw(&mut library, vec![]);

    // A profile switch outside Settings must not redirect the user's pending edit.
    let mut switched = rates;
    switched.schedule.enabled = false;
    desktop.engine.set_bandwidth(switched).await?;
    library.open_bandwidth_settings(&ctx, &desktop);
    draw(&mut library, vec![]);
    let tree = draw(&mut library, vec![]);
    check(&tree, 73.);
    draw(&mut library, vec![activate(&tree, "Separar diálogo en una ventana")]);
    draw(&mut library, vec![]);
    let id = library.native_editors[0].window.native.unwrap();
    let Some(Dialog::Settings(editor)) = &mut library.native_editors[0].dialog else { panic!() };
    assert!(editor.draft == draft);
    editor.nav.query = "dht".into();
    draw(&mut library, vec![]);
    library.open_bandwidth_settings(&ctx, &desktop);
    for _ in 0..3 { draw(&mut library, vec![]); }
    check(child.borrow().as_ref().unwrap(), 73.);
    assert!(library.dialog.is_none() && library.native_editors.len() == 1);
    assert_eq!(library.native_editors[0].window.native, Some(id));
    let Some(Dialog::Settings(editor)) = &library.native_editors[0].dialog else { panic!() };
    assert!(editor.nav.query.is_empty() && editor.draft == draft);
    assert_eq!(desktop.engine.bandwidth(), switched);
    Ok(())
}

#[tokio::test]
async fn two_native_editors_keep_the_library_interactive_and_own_their_replies()
-> anyhow::Result<()> {
    use std::collections::HashMap;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let downloads = root.join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), root.join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(root)?,
        runtime: tokio::runtime::Handle::current(),
        state_dir: root.to_owned(),
        resources: root.to_owned(),
        restart: false.into(),
    });
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    let children = Rc::new(RefCell::new(HashMap::new()));
    let close = Rc::new(RefCell::new(None));
    let out = children.clone();
    let close_next = close.clone();
    Context::set_immediate_viewport_renderer(move |ctx, mut native| {
        let id = native.ids.this;
        let size = native.builder.inner_size.unwrap();
        let mut raw = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let info = raw.viewports.entry(id).or_default();
        info.parent = Some(egui::ViewportId::ROOT);
        if *close_next.borrow() == Some(id) {
            info.events.push(egui::ViewportEvent::Close);
            close_next.replace(None);
        }
        let frame = ctx.run(raw, |ctx| (native.viewport_ui_cb)(ctx));
        out.borrow_mut().insert(
            id,
            (
                native.builder.title,
                size,
                frame.platform_output.accesskit_update.unwrap(),
            ),
        );
    });
    let draw = |library: &mut LibraryUi, events| {
        let raw = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(915., 580.))),
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            library.show(ctx, &desktop);
        })
        .platform_output
        .accesskit_update
        .unwrap()
    };
    let detach = |library: &mut LibraryUi| {
        draw(library, vec![]);
        let tree = draw(library, vec![]);
        draw(
            library,
            vec![activate(&tree, "Separar diálogo en una ventana")],
        );
        assert!(library.dialog.is_none() && library.library_active());
        draw(library, vec![])
    };
    let mut library = LibraryUi::new();
    library.settings(&desktop);
    if let Some(Dialog::Settings(editor)) = &mut library.dialog {
        editor.draft.playback.short_seek_seconds = 30;
    }
    let manager = detach(&mut library);
    assert!(
        manager
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Biblioteca")) && !n.is_hidden())
    );
    let settings = library.native_editors[0].window.native.unwrap();
    library.dialog = Some(Dialog::Trackers {
        target: empty_target(2, &"a".repeat(40)),
        title: "clip.mkv".into(),
        editor: tracker_editor(vec!["https://primero.test/announce".into()]),
    });
    detach(&mut library);
    let other = library.native_editors[1].window.native.unwrap();
    assert_ne!(settings, other);
    assert_eq!(children.borrow().len(), 2);
    let short_tracker_height = children.borrow()[&other].1.y;
    assert!(short_tracker_height < 280.);

    // Reopening preferences must raise the existing OS window and keep its edited values.
    library.settings(&desktop);
    draw(&mut library, vec![]);
    assert!(library.dialog.is_none() && library.native_editors.len() == 2);
    assert!(matches!(&library.native_editors[0].dialog,
        Some(Dialog::Settings(editor)) if editor.draft.playback.short_seek_seconds == 30));

    // Simulate overlapping completions from a native folder picker and the root workspace.
    let (release, wait) = tokio::sync::oneshot::channel();
    let mut picker = library.native_editors.remove(0);
    picker.exchange(&mut library);
    let chosen = root.join("new-destination");
    let answer = chosen.clone();
    library.run(&ctx, &desktop, async move {
        wait.await.unwrap();
        Ok(Change::Folder(Some(answer)))
    });
    picker.exchange(&mut library);
    library.native_editors.insert(0, picker);
    assert!(library.library_active());
    library.run(&ctx, &desktop, async { Err("workspace-only".to_owned()) });
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while library.busy || library.native_editors[0].busy {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    })
    .await?;
    assert_eq!(library.error.as_deref(), Some("workspace-only"));
    assert!(matches!(&library.native_editors[0].dialog,
        Some(Dialog::Settings(editor)) if editor.draft.folder == chosen && editor.draft.playback.short_seek_seconds == 30));
    let Some(Dialog::Trackers { editor, .. }) = &mut library.native_editors[1].dialog else {
        panic!("the independent tracker draft was closed");
    };
    assert_eq!(editor.save().unwrap().1, ["https://primero.test/announce"]);

    close.replace(Some(other));
    draw(&mut library, vec![]);
    assert_eq!(library.native_editors.len(), 1);
    assert_eq!(library.native_editors[0].window.native, Some(settings));
    assert!(library.library_active());

    compact_tracker_review_keeps_the_form_and_its_footer_visible(&ctx, &desktop);

    // Measure the actual native layout of each remaining editor, including a long tracker list.
    let raw = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee".to_vec();
    let import = Import::prepare(raw.clone(), vec![], Default::default(), root)
        .map_err(anyhow::Error::msg)?;
    let hash = import.hash.clone();
    let id = desktop.engine.add_bytes(raw).await?;
    let files = desktop.engine.files(id)?;
    library.rows = desktop.engine.list();
    for editor in [
        Dialog::Category(crate::library_ui::navigation::CategoryEditor::new(vec![])),
        Dialog::Import(import),
        Dialog::Files {
            target: desktop.engine.transfer_target(id, &hash),
            selection: Selection::from_files(&files),
        },
        Dialog::Trackers {
            target: crate::engine::TransferTarget::from_handle(&desktop.engine.checked_handle(id, &hash)?),
            title: "clip.mkv".into(),
            editor: tracker_editor((1..=90)
                .map(|n| format!("https://tracker.test/{n}/announce"))
                .collect()),
        },
        Dialog::Remove(crate::library_ui::removal::RemovalDialog::new(
            &ctx, &desktop, vec![((id, desktop.engine.handle(id)?.info_hash().as_string()), "clip.mkv".into())],
        )),
    ] {
        let caption = editor.caption();
        library.dialog = Some(editor);
        detach(&mut library);
        let child = library
            .native_editors
            .last()
            .unwrap()
            .window
            .native
            .unwrap();
        draw(&mut library, vec![]);
        let inspect = children.borrow();
        let (_, size, tree) = &inspect[&child];
        if caption == tr("Editar trackers") { assert!(size.y > short_tracker_height + 100.); }
        let cancel = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr("Cancelar")))
            .and_then(|(_, n)| n.bounds())
            .unwrap_or_else(|| panic!("Missing footer in {caption}"));
        let gap = size.y as f64 - cancel.y1;
        assert!((0. ..=30.).contains(&gap), "{caption}: {size:?} {cancel:?}");
        assert!(
            cancel.x0 >= 0. && cancel.x1 <= size.x as f64,
            "{caption}: {cancel:?}"
        );
        drop(inspect);
        close.replace(Some(child));
        draw(&mut library, vec![]);
        assert_eq!(library.native_editors.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_running_magnet_can_change_windows_while_each_lookup_keeps_its_own_job() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(dir.path()).await?;
    let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = peer.local_addr()?;
    let magnet = |n| format!("magnet:?xt=urn:btih:{n:040x}&x.pe={address}");
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    ctx.style_mut(|s| s.animation_time = 0.);
    let child_input = Rc::new(RefCell::new(Vec::new()));
    let child_output = Rc::new(RefCell::new(None));
    let input = child_input.clone();
    let output = child_output.clone();
    Context::set_immediate_viewport_renderer(move |ctx, mut child| {
        let id = child.ids.this;
        let mut raw = egui::RawInput {
            viewport_id: id,
            events: input.take(),
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, child.builder.inner_size.unwrap())),
            ..Default::default()
        };
        raw.viewports.entry(id).or_default().parent = Some(egui::ViewportId::ROOT);
        output.replace(ctx.run(raw, |ctx| (child.viewport_ui_cb)(ctx)).platform_output.accesskit_update);
    });
    let draw = |library: &mut LibraryUi, events| {
        let raw = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900., 580.))),
            ..Default::default()
        };
        ctx.run(raw, |ctx| library.show_editors(ctx, &desktop)).platform_output.accesskit_update.unwrap()
    };
    let press = |library: &mut LibraryUi, name: &str| {
        draw(library, vec![]);
        let tree = draw(library, vec![]);
        draw(library, vec![activate(&tree, name)]);
    };
    let press_child = |library: &mut LibraryUi, name: &str| {
        draw(library, vec![]);
        let action = activate(child_output.borrow().as_ref().unwrap(), name);
        child_input.replace(vec![action]);
        draw(library, vec![]);
    };

    // Each connected peer withholds its handshake, keeping both real metadata requests pending.
    library.new_magnet(magnet(10));
    press(&mut library, tr("Ver archivos"));
    let _first_socket = tokio::time::timeout(Duration::from_secs(5), peer.accept()).await??;
    let first_job = library.job;
    let first_cancel = library.cancel.clone().unwrap();
    press(&mut library, tr("Separar diálogo en una ventana"));
    assert!(library.library_active() && library.native_editors.len() == 1);
    assert!(library.native_editors[0].owns_job(first_job) && !first_cancel.is_cancelled());

    library.new_magnet(magnet(11));
    press(&mut library, tr("Ver archivos"));
    let _second_socket = tokio::time::timeout(Duration::from_secs(5), peer.accept()).await??;
    let second_job = library.job;
    let second_cancel = library.cancel.clone().unwrap();
    assert_ne!(first_job, second_job);
    press_child(&mut library, tr("Acoplar diálogo a la biblioteca"));
    assert!(library.native_editors[0].owns_job(first_job) && library.busy && library.job == second_job);
    press(&mut library, tr("Cancelar"));
    assert!(second_cancel.is_cancelled() && !first_cancel.is_cancelled());
    assert!(library.library_active());

    press_child(&mut library, tr("Acoplar diálogo a la biblioteca"));
    assert!(library.native_editors.is_empty() && library.busy && library.job == first_job);
    assert!(!first_cancel.is_cancelled());
    press(&mut library, tr("Editar fuentes…"));
    assert!(first_cancel.is_cancelled() && !library.busy);
    assert!(matches!(library.dialog.as_ref(), Some(Dialog::Magnet { draft, .. }) if !draft.searching()));
    desktop.engine.stop().await;
    Ok(())
}

fn compact_tracker_review_keeps_the_form_and_its_footer_visible(ctx: &Context, desktop: &Arc<Desktop>) {
    let mut library = LibraryUi::new();
    let original = "https://tracker.test/long-path-for-the-compact-window/announce?key=private-fixture-value";
    let mut editor = tracker_editor(vec![original.into()]);
    editor.begin_add();
    let mut dialog = Dialog::Trackers {
        target: empty_target(2, &"a".repeat(40)), title: "clip.mkv".into(), editor,
    };
    let viewport = egui::ViewportId::from_hash_of("minimum-tracker-review");
    let size = vec2(370., 232.);
    let mut draw = |events| {
        let mut raw = egui::RawInput {
            events, viewport_id: viewport, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default()
        };
        raw.viewports.entry(viewport).or_default().parent = Some(egui::ViewportId::ROOT);
        let mut action = Action::None;
        let out = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().frame(Frame::central_panel(ctx.style().as_ref()).inner_margin(15))
                .show(ctx, |ui| action = library.editor(ui, &mut dialog, desktop, false, true, true));
        });
        (out, action)
    };
    draw(vec![]);
    draw(vec![]);
    let text = [original, "https://new.test", "https://new.test", "invalid", "https://next.test"].join("\n");
    draw(vec![egui::Event::Paste(text.clone())]);
    let (out, _) = draw(vec![]);
    draw(vec![activate(out.platform_output.accesskit_update.as_ref().unwrap(), tr("Revisar cambios"))]);
    // The paste positions the cursor at the end; its native scroll may still be
    // in motion when Check changes immediately requests the first error.
    let mut frames = Vec::new();
    let mut out = draw(vec![]).0;
    for _ in 0..30 {
        let sample = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some((t.pos.y, shape.clip_rect.top())),
            _ => None,
        });
        frames.push(sample);
        out = draw(vec![]).0;
    }
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let rect = |key| tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(key)))
        .unwrap_or_else(|| panic!("Missing {key}")).1.bounds().unwrap();
    let dock = rect("Acoplar diálogo a la biblioteca");
    let cancel = rect("Cancelar");
    let save = rect("Guardar");
    let apply = rect("Aplicar a la lista");
    let back = rect("Volver a la lista");
    assert!(!tree.nodes.iter().any(|(_, n)| n.value() == Some(tr("Editar trackers"))));
    assert!(dock.x1 <= cancel.x0 && cancel.x1 < save.x0 && save.x1 <= f64::from(size.x) - 12.);
    assert!((cancel.y0 - dock.y0).abs() <= 1. && (save.y1 - dock.y1).abs() <= 1.);
    assert!(f64::from(size.y) - save.y1 >= 12. && back.y1 < save.y0 && apply.y1 == back.y1);
    let (t, clip) = out.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if t.galley.text() == text => Some((t, shape.clip_rect)),
        _ => None,
    }).expect("The selected multiline tracker input must have a painted galley");
    let rows: Vec<_> = t.galley.rows.iter().take(2).map(|row| row.rect().translate(t.pos.to_vec2())).collect();
    assert!(rows.len() == 2 && !t.galley.rows[0].ends_with_newline, "The fixture must wrap: {rows:?}");
    assert!(rows.iter().all(|row| row.top() >= clip.top() && row.bottom() <= clip.bottom())
        && clip.bottom() <= apply.y0 as f32 + 1.,
        "The selected tracker rows {rows:?} must fit the input clip {clip:?} above actions at {apply:?}: {frames:?}");
    assert!(draw(vec![activate(tree, tr("Acoplar diálogo a la biblioteca"))]).1 == Action::Move);
}
