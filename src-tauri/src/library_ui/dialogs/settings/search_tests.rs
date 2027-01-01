use super::*;
use egui::accesskit::{Action, ActionRequest, TreeUpdate};

fn frame(ctx: &Context, nav: &mut Navigation, events: Vec<egui::Event>) -> TreeUpdate {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(820., 450.))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                nav.header(ui);
                nav.body(ui, |ui, section, target| {
                    if section == Section::Playback {
                        playback::page(ui, &mut crate::watch::ViewingOptions::default(), target);
                    } else {
                        ui.label(section.label());
                    }
                });
            });
        },
    ).platform_output.accesskit_update.unwrap()
}

fn click(tree: &TreeUpdate, label: &str) -> Vec<egui::Event> {
    let (id, _) = tree.nodes.iter()
        .find(|(_, node)| node.label() == Some(label) && node.supports_action(Action::Click))
        .unwrap_or_else(|| panic!("missing control {label}"));
    vec![egui::Event::AccessKitActionRequest(ActionRequest {
        target: *id, action: Action::Click, data: None,
    })]
}

fn press(key: Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    [true, false].map(|pressed| egui::Event::Key {
        key, physical_key: None, pressed, repeat: false, modifiers,
    }).into()
}

#[test]
fn back_reveals_the_clicked_match_and_find_can_replace_the_restored_query() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let query = Section::Playback.label();
    let mut nav = Navigation { query: query.to_owned(), ..Default::default() };
    let matches = results(query);
    assert!(matches.len() >= 2);
    let index = matches.len() - 1;
    let (section, key) = matches[index];
    let label = format!("{} · {}", tr(key), section.label());
    let search = egui::Id::new("buscar-en-ajustes");
    for shortcut in [false, true] {
        let list = frame(&ctx, &mut nav, vec![]);
        frame(&ctx, &mut nav, click(&list, &label));
        assert_eq!(nav.section, section);
        assert!(nav.query.is_empty());
        let detail = frame(&ctx, &mut nav, vec![]);
        let back = if shortcut {
            press(Key::ArrowLeft, egui::Modifiers::ALT)
        } else {
            click(&detail, tr("Volver a los resultados (Alt+←)"))
        };
        frame(&ctx, &mut nav, back);
        assert_eq!(nav.query, query);
        assert_eq!(nav.result_index, index);
        assert_eq!(nav.section, Section::Appearance);
        assert!(ctx.memory(|m| m.has_focus(search)));
    }
    frame(&ctx, &mut nav, press(Key::Enter, egui::Modifiers::NONE));
    assert_eq!(nav.section, section);
    frame(&ctx, &mut nav, press(Key::F, egui::Modifiers::COMMAND));
    assert_eq!(nav.query, query);
    frame(&ctx, &mut nav, vec![egui::Event::Text("dht".into())]);
    assert_eq!(nav.query, "dht");
    assert_eq!(nav.result_index, 0);
    assert!(nav.clear_query(&ctx));
    assert!(ctx.memory(|m| m.has_focus(search)));
}

#[test]
fn navigating_to_another_section_discards_the_previous_search() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut nav = Navigation { query: "dht".to_owned(), ..Default::default() };
    let tree = frame(&ctx, &mut nav, vec![]);
    let label = format!("{} · {}", tr("Aceptar conexiones entrantes y usar DHT"), Section::Connection.label());
    frame(&ctx, &mut nav, click(&tree, &label));
    nav.select_section(Section::Downloads);
    frame(&ctx, &mut nav, press(Key::ArrowLeft, egui::Modifiers::ALT));
    assert!(nav.query.is_empty() && nav.previous_results.is_none() && nav.target.is_none());
    assert_eq!(nav.section, Section::Downloads);
}
