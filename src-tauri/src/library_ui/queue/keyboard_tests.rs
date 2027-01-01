use super::*;
use egui::{Event, Modifiers, accesskit::TreeUpdate};

fn tap(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key {
        key, physical_key: Some(key), modifiers, pressed, repeat: false,
    }).into()
}

fn focused(tree: &TreeUpdate) -> Option<&str> {
    tree.nodes.iter().find(|(id, _)| *id == tree.focus)
        .and_then(|(_, node)| node.label())
        .map(|label| label.trim_end_matches(" ⏵"))
}

#[tokio::test]
async fn toolbar_opened_by_accessibility_keeps_focus_and_closes_on_selection_change() -> anyhow::Result<()> {
    use egui::accesskit::{Action, ActionRequest};
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    for (width, height, row_height) in [(680., 470., 29.), (1120., 720., 32.)] {
        library.select(2);
        let render = |library: &mut LibraryUi, events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height))),
                events, ..Default::default()
            }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
        };
        render(&mut library, vec![]);
        let tree = render(&mut library, vec![]);
        let (id, anchor) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Orden de descarga"))).unwrap();
        assert!(anchor.supports_action(Action::Click));
        assert_eq!(anchor.is_expanded(), None, "Windows must expose Invoke for the toolbar button");
        let bounds = anchor.bounds().unwrap();
        assert_eq!(bounds.height(), CONTROL_HEIGHT as f64);
        if width > 1000. { assert!(bounds.width() > 100.); }
        let click = |target| Event::AccessKitActionRequest(ActionRequest { action: Action::Click, target, data: None });
        render(&mut library, vec![click(*id)]);
        let open = render(&mut library, vec![]);
        assert_eq!(focused(&open), Some(tr("Mover al principio")));
        let mut bottom = bounds.y1;
        for (_, label, _, _) in MOVES {
            let rect = open.nodes.iter().find(|(_, n)| n.label() == Some(tr(label))).unwrap().1.bounds().unwrap();
            assert!(rect.y0 >= bottom && rect.y1 <= height as f64);
            assert!((rect.height() - row_height).abs() <= 1.);
            bottom = rect.y1;
        }
        library.select(3);
        render(&mut library, vec![click(open.focus)]);
        let closed = render(&mut library, vec![]);
        assert!(!closed.nodes.iter().any(|(_, n)| n.label() == Some(tr("Mover al final"))));
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(library.order_menu.is_none() && !library.busy);
        assert_eq!(library.selected, Some(3));
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn single_and_mixed_queue_submenus_keep_focus_until_escape() -> anyhow::Result<()> {
    for (size, grouped) in [(vec2(680., 470.), true), (vec2(1120., 720.), false)] {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
        library.select(1);
        if grouped {
            // Two consecutive positions at the head of the queue and one paused transfer.
            for index in [1, 3] {
                library.transfers.hashes.insert(library.rows[index].info_hash.clone());
            }
        }
        let initial = library.transfers.hashes.clone();
        let row = transfer_viewport::row_id(&library.rows[0]);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |library: &mut LibraryUi, events, modifiers| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                events, modifiers, ..Default::default()
            }, |ctx| library.workspace(ctx, &desktop)).platform_output.accesskit_update.unwrap()
        };
        let none = Modifiers::NONE;
        let shift = Modifiers::SHIFT;
        render(&mut library, vec![], none);
        ctx.memory_mut(|m| m.request_focus(row));
        render(&mut library, vec![], none);
        render(&mut library, tap(Key::F10, shift), shift);
        let mut tree = render(&mut library, vec![], none);
        for _ in 0..8 {
            if focused(&tree) == Some(tr("Orden de descarga")) { break; }
            render(&mut library, tap(Key::Tab, none), none);
            tree = render(&mut library, vec![], none);
        }
        assert_eq!(focused(&tree), Some(tr("Orden de descarga")));
        for (key, modifiers, expected) in [
            (if grouped { Key::Space } else { Key::Enter }, none, "Bajar un puesto"),
            (Key::Tab, none, "Mover al final"),
            (Key::Tab, none, "Bajar un puesto"),
            (Key::Tab, shift, "Mover al final"),
            (Key::ArrowDown, none, "Bajar un puesto"),
        ] {
            for tree in [
                render(&mut library, tap(key, modifiers), modifiers),
                render(&mut library, vec![], none),
            ] {
                assert_eq!(focused(&tree), Some(tr(expected)), "{key:?}, group={grouped}");
                assert!(egui::Popup::is_any_open(&ctx));
            }
        }
        render(&mut library, tap(Key::Escape, none), none);
        render(&mut library, vec![], none);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(ctx.memory(|m| m.has_focus(row)));
        assert_eq!(library.transfers.hashes, initial);
        assert!(!library.busy && library.dialog.is_none());
        desktop.engine.stop().await;
    }
    Ok(())
}

#[test]
fn mixed_queue_summary_shares_the_command_text_column() {
    let moves = Moves::selection([1].into_iter(), 2, 5).unwrap();
    let summary = tf("{0} de {1} con puesto en la cola", &[&1, &2]);
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        for width in [680., 1120.] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 470.))),
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            let frame = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.with_layout(egui::Layout::top_down_justified(Align::Min), |ui| {
                        ui.set_max_width(226.);
                        transfer_menu::layout(ui);
                        moves.items(ui, false);
                    });
                });
            });
            let position = |label: &str| frame.shapes.iter().find_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else { return None };
                (text.galley.text() == label && !text.galley.elided).then_some(text.pos.x)
            }).unwrap_or_else(|| panic!("Missing {label} at {scale}"));
            for (_, label, _, _) in MOVES {
                assert!((position(&summary) - position(tr(label))).abs() * scale <= 1.,
                    "Misaligned {label} at {scale}");
            }
        }
    }
}

#[test]
fn queue_toolbar_skips_disabled_moves_and_requires_a_fresh_activation() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |moves: Moves, events| {
        let mut selected = None;
        let mut anchor = egui::Id::NULL;
        let tree = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                anchor = ui.next_auto_id();
                let button = appearance::order_button(ui, false);
                if let Some(direction) = moves.toolbar(ui, button, false) {
                    assert!(selected.replace(direction).is_none());
                }
                assert!(!ui.button("Behind the menu").clicked());
            });
        }).platform_output.accesskit_update.unwrap();
        (tree, anchor, selected)
    };
    let none = Modifiers::NONE;
    let front = Moves::single(1, 3);
    let (_, anchor, _) = render(front, vec![]);
    ctx.memory_mut(|m| m.request_focus(anchor));
    render(front, vec![]);
    let check = |moves, events, expected| {
        let (tree, _, selected) = render(moves, events);
        assert_eq!(selected, None);
        assert_eq!(focused(&tree), Some(tr(expected)));
    };
    check(front, tap(Key::Space, none), "Bajar un puesto");
    check(front, tap(Key::ArrowDown, Modifiers::ALT), "Bajar un puesto");
    check(front, tap(Key::Tab, none), "Mover al final");
    check(front, tap(Key::Tab, none), "Bajar un puesto");
    check(front, tap(Key::Escape, none), "Orden de descarga");
    assert!(!egui::Popup::is_any_open(&ctx));
    assert!(ctx.memory(|m| m.has_focus(anchor)));
    check(front, tap(Key::ArrowDown, none), "Bajar un puesto");
    check(front, tap(Key::Tab, Modifiers::SHIFT), "Mover al final");
    check(front, tap(Key::ArrowDown, none), "Bajar un puesto");
    check(front, tap(Key::Escape, none), "Orden de descarga");

    let middle = Moves::single(2, 3);
    let mut held = tap(Key::Enter, none);
    held.truncate(1);
    check(middle, held, "Mover al principio");
    check(middle, tap(Key::Enter, none), "Mover al principio");
    check(middle, tap(Key::End, none), "Mover al final");
    // A refresh disables the focused command. Re-anchor without acting on its replacement.
    let last = Moves::selection([2, 3].into_iter(), 3, 3).unwrap();
    check(last, tap(Key::Enter, none), "Mover al principio");
    check(last, tap(Key::ArrowUp, none), "Subir un puesto");
    assert_eq!(render(last, tap(Key::Enter, none)).2, Some(QueueMove::Up));
    assert!(!egui::Popup::is_any_open(&ctx));
}
