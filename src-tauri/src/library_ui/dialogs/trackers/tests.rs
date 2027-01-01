use super::*;
use egui::accesskit::{Action, ActionRequest, TreeUpdate};

fn run(ctx: &Context, edit: &mut TrackerEditor, events: Vec<egui::Event>) -> TreeUpdate {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(470., 345.))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                edit.controls(ui, false, 262.);
            });
        },
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

fn action(tree: &TreeUpdate, label: &str, action: Action) -> egui::Event {
    let (id, _) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(label) && n.supports_action(action))
        .unwrap_or_else(|| panic!("Missing {label} / {action:?}"));
    egui::Event::AccessKitActionRequest(ActionRequest {
        target: *id,
        action,
        data: None,
    })
}

fn click(ctx: &Context, edit: &mut TrackerEditor, label: &str) {
    let tree = run(ctx, edit, vec![]);
    run(ctx, edit, vec![action(&tree, label, Action::Click)]);
}

fn keys(key: Key, shift: bool) -> Vec<egui::Event> {
    [true, false].map(|pressed| egui::Event::Key {
        key, physical_key: Some(key), pressed, repeat: false,
        modifiers: egui::Modifiers { shift, ..egui::Modifiers::COMMAND },
    }).into()
}

#[test]
fn tracker_history_keeps_filtered_selection_and_both_buttons_in_place() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let list = TrackerList {
        urls: (0..50).map(|i| format!("https://node-{i}.test/announce?key=private")).collect(),
        private: true,
    };
    let mut editor = TrackerEditor::new(&list, Some(36));
    editor.search = "node-36.".into();
    let undo = tr("Deshacer cambio de trackers");
    let redo = tr("Rehacer cambio de trackers");
    let buttons = |tree: &TreeUpdate| {
        [undo, redo].map(|caption| {
            let (_, node) = tree.nodes.iter().find(|(_, node)| node.label() == Some(caption)).unwrap();
            let rect = node.bounds().unwrap();
            assert!((rect.width() - CONTROL_HEIGHT as f64).abs() <= 1.);
            assert!((rect.height() - CONTROL_HEIGHT as f64).abs() <= 1.);
            assert!(node.keyboard_shortcut().is_some());
            rect
        })
    };
    let initial = buttons(&run(&ctx, &mut editor, vec![]));
    click(&ctx, &mut editor, tr("Usar como principal"));
    assert_eq!(editor.draft.entries()[0].id, 36);
    click(&ctx, &mut editor, tr("Quitar"));
    assert!(!editor.draft.entries().iter().any(|e| e.id == 36));
    click(&ctx, &mut editor, undo);
    let tree = run(&ctx, &mut editor, vec![]);
    assert_eq!(buttons(&tree), initial);
    assert_eq!(editor.selected, Some(36));
    assert_eq!(editor.draft.entries()[0].id, 36);
    assert_eq!(editor.search, "node-36.");
    assert!(tree.nodes.iter().any(|(id, n)| *id == tree.focus && n.label() == Some("https://node-36.test")));
    run(&ctx, &mut editor, keys(Key::Z, false));
    assert!(!editor.draft.changed());
    assert_eq!(editor.draft.lines(), list.urls);
    run(&ctx, &mut editor, keys(Key::Z, true));
    assert_eq!(editor.draft.entries()[0].id, 36);
    click(&ctx, &mut editor, redo);
    assert_eq!(editor.draft.entries().len(), 49);
    assert!(editor.selected.is_none());
    assert!(!editor.draft.can_redo());
    let tree = run(&ctx, &mut editor, vec![]);
    assert_eq!(buttons(&tree), initial);
    assert!(tree.nodes.iter().all(|(_, n)| [n.label(), n.value(), n.description()]
        .into_iter().flatten().all(|v| !v.contains("key=private"))));
}

#[test]
fn text_undo_and_held_keys_cannot_roll_back_a_tracker_list() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let list = TrackerList {
        urls: ["one", "two", "three"].map(|host| format!("https://{host}.test/announce")).into(),
        private: false,
    };
    let mut editor = TrackerEditor::new(&list, Some(0));
    run(&ctx, &mut editor, vec![]);
    click(&ctx, &mut editor, tr("Quitar"));
    let tree = run(&ctx, &mut editor, vec![]);
    run(&ctx, &mut editor, vec![action(&tree, tr("Buscar un tracker"), Action::Focus)]);
    run(&ctx, &mut editor, vec![egui::Event::Text("two".into())]);
    run(&ctx, &mut editor, keys(Key::Z, false));
    assert!(editor.search.is_empty());
    assert_eq!(editor.draft.lines(), list.urls[1..]);
    let tree = run(&ctx, &mut editor, vec![]);
    run(&ctx, &mut editor, vec![action(&tree, "https://two.test", Action::Focus)]);
    click(&ctx, &mut editor, tr("Quitar"));
    assert_eq!(editor.draft.lines(), list.urls[2..]);
    // egui derives repeat from the sequence of real key presses.
    let held = keys(Key::Z, false);
    run(&ctx, &mut editor, vec![held[0].clone()]);
    assert_eq!(editor.draft.lines(), list.urls[1..]);
    run(&ctx, &mut editor, held);
    assert_eq!(editor.draft.lines(), list.urls[1..]);
    run(&ctx, &mut editor, keys(Key::Z, false));
    assert_eq!(editor.draft.lines(), list.urls);
    run(&ctx, &mut editor, keys(Key::Y, false));
    assert_eq!(editor.draft.lines(), list.urls[1..]);
}

#[test]
fn a_held_remove_cannot_follow_undo_and_enter_only_restores_the_list() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let list = TrackerList {
        urls: ["a", "b", "c"].map(|s| format!("https://{s}.test/private")).into(),
        private: true,
    };
    let mut editor = TrackerEditor::new(&list, Some(1));
    run(&ctx, &mut editor, vec![]);
    click(&ctx, &mut editor, tr("Quitar"));
    let tree = run(&ctx, &mut editor, vec![]);
    let rect = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Quitar")))
        .unwrap().1.bounds().unwrap();
    let pos = pos2((rect.x0 + rect.width() / 2.) as f32, (rect.y0 + rect.height() / 2.) as f32);
    let press = |pressed| egui::Event::PointerButton {
        pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
    };
    run(&ctx, &mut editor, vec![egui::Event::PointerMoved(pos), press(true)]);
    run(&ctx, &mut editor, keys(Key::Z, false));
    run(&ctx, &mut editor, vec![press(false)]);
    assert_eq!(editor.draft.lines(), list.urls);
    run(&ctx, &mut editor, keys(Key::Y, false));
    assert_eq!(editor.draft.entries().len(), 2);
    let tree = run(&ctx, &mut editor, vec![]);
    run(&ctx, &mut editor, vec![action(&tree, tr("Deshacer cambio de trackers"), Action::Focus)]);
    run(&ctx, &mut editor, vec![egui::Event::Key {
        key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
    }]);
    assert_eq!(editor.draft.lines(), list.urls);
    assert!(editor.form.is_none());
}

#[test]
fn tracker_search_history_stays_with_one_editor() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let list = TrackerList { urls: Vec::new(), private: true };
    for value in ["old-query", "new-query"] {
        let mut editor = TrackerEditor::new(&list, None);
        let tree = run(&ctx, &mut editor, vec![]);
        run(&ctx, &mut editor, vec![action(&tree, tr("Buscar un tracker"), Action::Focus)]);
        run(&ctx, &mut editor, vec![egui::Event::Paste(value.into())]);
        assert_eq!(editor.search, value);
        for _ in 0..3 {
            run(&ctx, &mut editor, keys(Key::Z, false));
            assert!(editor.search.is_empty());
        }
    }
}

#[test]
fn detaching_a_form_keeps_both_transfers_search_histories_independent() {
    // The attached editor reuses the same egui scope for every transfer.
    // Advance virtual time so egui records each search prefix as an undo point.
    fn frame(ctx: &Context, editor: &mut TrackerEditor, detached: bool, events: Vec<egui::Event>) -> TreeUpdate {
        let time = ctx.input(|i| i.time) + 1.1;
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(470., 345.))),
            time: Some(time), events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if detached {
                    ui.push_id("detached", |ui| editor.controls(ui, false, 262.));
                } else {
                    editor.controls(ui, false, 262.);
                }
            });
        }).platform_output.accesskit_update.unwrap()
    }

    fn focus(ctx: &Context, editor: &mut TrackerEditor, detached: bool) {
        let tree = frame(ctx, editor, detached, vec![]);
        let event = action(&tree, tr("Buscar un tracker"), Action::Focus);
        frame(ctx, editor, detached, vec![event]);
    }

    fn search(ctx: &Context, prefix: &str) -> TrackerEditor {
        let list = TrackerList {
            urls: vec![format!("https://{prefix}.test/private")],
            private: true,
        };
        let mut editor = TrackerEditor::new(&list, None);
        focus(ctx, &mut editor, false);
        for text in [prefix, ".test"] {
            frame(ctx, &mut editor, false, vec![egui::Event::Text(text.into())]);
            frame(ctx, &mut editor, false, vec![]);
        }
        assert_eq!(editor.search, format!("{prefix}.test"));
        editor
    }

    for close_in_form in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut a = search(&ctx, "atlas");
        a.begin(Edit::All);
        frame(&ctx, &mut a, false, vec![]);
        frame(&ctx, &mut a, true, vec![]);
        let mut b = search(&ctx, "coast");
        if !close_in_form {
            assert!(a.escape());
            focus(&ctx, &mut a, true);
            assert_eq!(a.search, "atlas.test");
            frame(&ctx, &mut a, true, keys(Key::Z, false));
            assert_eq!(a.search, "atlas");
            frame(&ctx, &mut a, true, keys(Key::Y, false));
            assert_eq!(a.search, "atlas.test");
        }
        drop(a);
        focus(&ctx, &mut b, false);
        assert_eq!(b.search, "coast.test");
        frame(&ctx, &mut b, false, keys(Key::Z, false));
        assert_eq!(b.search, "coast");
        frame(&ctx, &mut b, false, keys(Key::Y, false));
        assert_eq!(b.search, "coast.test");
    }
}

#[test]
fn a_filtered_private_tracker_can_become_primary_without_reordering_its_neighbors() {
    let urls = (0..64).map(|i| format!("https://node-{i}.test/private")).collect::<Vec<_>>();
    let list = TrackerList { urls: urls.clone(), private: true };
    let ctx = Context::default();
    ctx.enable_accesskit();
    let label = tr("Usar como principal");
    let mut editor = TrackerEditor::new(&list, Some(57));
    editor.search = "node-57.".into();
    run(&ctx, &mut editor, vec![]);
    click(&ctx, &mut editor, label);
    let tree = run(&ctx, &mut editor, vec![]);
    assert_eq!(editor.selected, Some(57));
    assert_eq!(editor.search, "node-57.");
    assert!(tree.nodes.iter().any(|(id, n)| *id == tree.focus && n.label() == Some("https://node-57.test")));
    assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(label) && n.is_disabled()));
    let (old, new) = editor.save().unwrap();
    assert_eq!(old, urls);
    let mut expected = urls;
    let selected = expected.remove(57);
    expected.insert(0, selected);
    assert_eq!(new, expected);

    let mut public = TrackerEditor::new(&TrackerList { urls: new, private: false }, Some(2));
    let tree = run(&ctx, &mut public, vec![]);
    assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some(label)));
}

#[test]
fn undo_history_belongs_to_one_explicit_form_even_when_the_next_torrent_reuses_its_field() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let open = |url: &str| {
        let mut edit = TrackerEditor::new(
            &TrackerList {
                urls: vec![url.into()],
                private: true,
            },
            Some(0),
        );
        edit.begin(Edit::All);
        for _ in 0..3 {
            run(&ctx, &mut edit, vec![]);
        }
        edit
    };
    let undo = |edit: &mut TrackerEditor| {
        let modifiers = egui::Modifiers::COMMAND;
        let events = [true, false].map(|pressed| egui::Event::Key {
            key: Key::Z,
            physical_key: Some(Key::Z),
            repeat: false,
            pressed,
            modifiers,
        });
        run(&ctx, edit, events.into());
    };
    let first = "https://private.test/first-passkey";
    let mut edit = open(first);
    run(&ctx, &mut edit, vec![egui::Event::Text("-edited".into())]);
    assert_eq!(edit.form.as_ref().unwrap().text, format!("{first}-edited"));
    undo(&mut edit);
    assert_eq!(edit.form.as_ref().unwrap().text, first);
    drop(edit);

    let second = "https://private.test/second-passkey";
    let mut edit = open(second);
    undo(&mut edit);
    assert_eq!(edit.form.as_ref().unwrap().text, second);
    run(&ctx, &mut edit, vec![egui::Event::Text("-edited".into())]);
    undo(&mut edit);
    assert_eq!(edit.form.as_ref().unwrap().text, second);
}

#[test]
fn deep_selected_row_is_visible_and_only_explicit_edits_expose_urls() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let urls = (0..220)
        .map(|i| format!("https://node-{i}.test/secret-{i}?passkey=classified"))
        .collect();
    let mut edit = TrackerEditor::new(
        &TrackerList {
            urls,
            private: true,
        },
        Some(181),
    );
    for _ in 0..3 {
        run(&ctx, &mut edit, vec![]);
    }
    let tree = run(&ctx, &mut edit, vec![]);
    let rows: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, n)| n.label().is_some_and(|v| v.starts_with("https://")))
        .collect();
    assert!(rows.len() < 20, "Only the viewport should be rendered");
    let (selected, node) = rows
        .iter()
        .find(|(_, n)| n.label() == Some("https://node-181.test"))
        .expect("Requested row should be visible");
    assert_eq!(tree.focus, *selected);
    assert_eq!(
        node.description(),
        Some(tf("Puesto {0} de {1}", &[&182, &220]).as_str())
    );
    for (_, node) in &tree.nodes {
        for s in [node.label(), node.value(), node.description()]
            .into_iter()
            .flatten()
        {
            assert!(!s.contains("classified") && !s.contains("/secret-"));
        }
    }
    for (key, index) in [(Key::ArrowUp, 180), (Key::End, 219), (Key::Home, 0)] {
        let keys = [true, false].map(|pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        run(&ctx, &mut edit, keys.into());
        let after = run(&ctx, &mut edit, vec![]);
        let url = format!("https://node-{index}.test");
        assert!(
            after
                .nodes
                .iter()
                .any(|(id, node)| *id == after.focus && node.label() == Some(url.as_str()))
        );
        assert!(
            edit.selected
                .and_then(|id| edit.draft.url(id))
                .unwrap()
                .starts_with(&url)
        );
        run(&ctx, &mut edit, vec![]);
    }
    let search = tr("Buscar un tracker");
    let search_node = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(search))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    for label in [
        "Texto completo…",
        "Añadir trackers",
        "Editar dirección",
        "Quitar",
        "Subir un puesto",
        "Bajar un puesto",
    ] {
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr(label)))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        assert!(
            (bounds.y1 - bounds.y0 - (search_node.y1 - search_node.y0)).abs() < 1.1,
            "{label}"
        );
    }
    run(&ctx, &mut edit, vec![action(&tree, search, Action::Focus)]);
    run(
        &ctx,
        &mut edit,
        vec![egui::Event::Text("classified".into())],
    );
    let tree = run(&ctx, &mut edit, vec![]);
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.value() == Some(tr("Ningún tracker coincide")))
    );
    assert!(edit.selected.is_none());
    click(&ctx, &mut edit, tr("Texto completo…"));
    let tree = run(&ctx, &mut edit, vec![]);
    assert!(tree.nodes.iter().any(|(_, n)| {
        n.value()
            .is_some_and(|v| v.contains("/secret-181?passkey=classified"))
    }));
    click(&ctx, &mut edit, tr("Volver a la lista"));
    assert!(edit.form.is_none());
    assert!(!edit.draft.changed());
}

#[test]
fn filter_reorders_only_the_target_and_keeps_an_explicit_form_on_reopen() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let urls = [
        "https://a.group.test/secret",
        "https://hidden.test/secret",
        "https://b.group.test/secret",
    ]
    .map(str::to_owned)
    .to_vec();
    let trackers = TrackerList {
        urls: urls.clone(),
        private: true,
    };
    let mut edit = TrackerEditor::new(&trackers, Some(2));
    edit.search = "GROUP".into();
    for _ in 0..2 {
        run(&ctx, &mut edit, vec![]);
    }
    click(&ctx, &mut edit, tr("Subir un puesto"));
    assert_eq!(
        edit.draft.lines(),
        vec![urls[2].clone(), urls[0].clone(), urls[1].clone()]
    );
    let tree = run(&ctx, &mut edit, vec![]);
    let moved = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("https://b.group.test"))
        .unwrap();
    assert!(moved.1.description().unwrap().contains(tr("Principal")));
    click(&ctx, &mut edit, tr("Editar dirección"));
    let tree = run(&ctx, &mut edit, vec![]);
    assert!(tree.nodes.iter().any(
        |(_, n)| n.label() == Some(tr("Dirección del tracker")) && n.value() == Some(&urls[2])
    ));
    edit.form.as_mut().unwrap().text = "https://edited.other.test/new-key".into();
    let hidden = TrackerEditor::new(&trackers, Some(1));
    edit.reveal_from(&hidden);
    assert_eq!(
        edit.form.as_ref().unwrap().text,
        "https://edited.other.test/new-key"
    );
    click(&ctx, &mut edit, tr("Aplicar a la lista"));
    assert!(edit.search.is_empty());
    edit.search = "hidden".into();
    edit.reveal_from(&TrackerEditor::new(&trackers, Some(2)));
    assert_eq!(
        edit.selected.and_then(|id| edit.draft.url(id)),
        Some("https://edited.other.test/new-key")
    );
    assert!(edit.search.is_empty());
    edit.reveal_from(&hidden);
    click(&ctx, &mut edit, tr("Quitar"));
    let mut add = TrackerEditor::new(&trackers, None);
    add.begin_add();
    edit.reveal_from(&add);
    run(&ctx, &mut edit, vec![]);
    run(
        &ctx,
        &mut edit,
        vec![egui::Event::Paste(
            "https://new.test/one\nhttps://new.test/two".into(),
        )],
    );
    let (original, updated) = edit.save().unwrap();
    assert_eq!(original, urls);
    assert_eq!(
        updated,
        vec![
            "https://edited.other.test/new-key",
            &urls[0],
            "https://new.test/one",
            "https://new.test/two"
        ]
    );
}
