use super::*;

fn escape(pressed: bool, repeat: bool) -> Event {
    Event::Key { key: Key::Escape, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE }
}

fn input(viewport: egui::ViewportId, events: Vec<Event>) -> egui::RawInput {
    let mut raw = egui::RawInput { viewport_id: viewport, events, ..Default::default() };
    raw.viewports.entry(viewport).or_default();
    raw
}

#[test]
fn cancelling_a_field_candidate_preserves_the_modal_selection_until_the_next_escape() {
    for viewport in [egui::ViewportId::ROOT, egui::ViewportId::from_hash_of("detached editor")] {
        for global_close in [false, true] {
            let ctx = egui::Context::default();
            let id = Id::new("time");
            let mut text = "09:17".to_owned();
            let mut opening = true;
            let mut composing = false;
            let mut render = |events| {
                let mut raw = input(viewport, events);
                protect_ime_escape(&ctx, &mut raw);
                let mut closed = false;
                let mut focused = false;
                let _ = ctx.run(raw, |ctx| {
                    if global_close && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                        closed = true;
                        return;
                    }
                    assert!(!submitted(ctx, id, &mut composing));
                    let modal = egui::Modal::new(Id::new("editor")).show(ctx, |ui| {
                        let field = structured(ui, id, &mut text, 5,
                            |s| s.bytes().all(|b| b.is_ascii_digit() || b == b':'), |ui, edit| ui.add(edit));
                        if std::mem::take(&mut opening) { field.request_focus(); }
                        focused = field.has_focus();
                    });
                    closed = modal.should_close();
                });
                (closed, focused, text.clone())
            };
            render(vec![]);
            render(vec![]);
            select_chars(&ctx, id, 3..5);
            render(vec![Event::Ime(ImeEvent::Preedit("候補".into()))]);
            for events in [
                vec![Event::Ime(ImeEvent::Preedit(String::new())), escape(true, false)],
                vec![escape(true, true)],
                vec![escape(false, false), Event::Ime(ImeEvent::Disabled)],
            ] {
                assert_eq!(render(events), (false, true, "09:17".into()));
            }
            assert_eq!(render(vec![Event::Text("42".into())]), (false, true, "09:42".into()));
            assert!(render(vec![escape(true, false), escape(false, false)]).0);
        }
    }
}

#[test]
fn another_window_or_a_replaced_field_keeps_its_own_escape() {
    let ctx = egui::Context::default();
    let root = egui::ViewportId::ROOT;
    let other = Id::new("name");
    let mut number = 17u16;
    let mut render = |events, move_focus| {
        let mut raw = input(root, events);
        protect_ime_escape(&ctx, &mut raw);
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let spinner = unsigned(ui, egui::vec2(88., 32.), &mut number, 65535, |n| n.to_string());
                let ordinary = ui.add(egui::TextEdit::singleline(&mut String::new()).id(other));
                if move_focus { ordinary.request_focus(); }
                else if !ui.memory(|m| m.has_focus(spinner.id)) { spinner.request_focus(); }
            });
        });
    };
    render(vec![], false);
    render(vec![Event::Ime(ImeEvent::Preedit("字".into()))], false);
    let mut child_escape = input(egui::ViewportId::from_hash_of("player"), vec![escape(true, false)]);
    protect_ime_escape(&ctx, &mut child_escape);
    assert!(matches!(&child_escape.events[..], [Event::Key { key: Key::Escape, .. }]));
    render(vec![], true);
    let mut old_escape = input(root, vec![escape(true, false)]);
    protect_ime_escape(&ctx, &mut old_escape);
    assert!(matches!(&old_escape.events[..], [Event::Key { key: Key::Escape, .. }]));
}
