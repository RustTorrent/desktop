use super::*;
use egui::accesskit::{Action, ActionRequest, TreeUpdate};

fn draw(
    ctx: &Context, editor: &mut TrackerEditor, size: egui::Vec2, events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let height = ui.available_height();
            editor.controls(ui, false, height);
        });
    })
}

fn tree(output: &egui::FullOutput) -> &TreeUpdate {
    output.platform_output.accesskit_update.as_ref().unwrap()
}

fn settled(ctx: &Context, editor: &mut TrackerEditor, size: egui::Vec2) -> egui::FullOutput {
    // ScrollArea records the target, updates its offset, then paints at that offset.
    // Keep the same three-frame bound even when a deep selection moves upward.
    draw(ctx, editor, size, vec![]);
    draw(ctx, editor, size, vec![]);
    draw(ctx, editor, size, vec![])
}

fn click(output: &egui::FullOutput, label: &'static str) -> egui::Event {
    let (id, _) = tree(output).nodes.iter().find(|(_, node)| node.label() == Some(tr(label))).unwrap();
    egui::Event::AccessKitActionRequest(ActionRequest { target: *id, action: Action::Click, data: None })
}

fn f8(shift: bool) -> egui::Event {
    egui::Event::Key {
        key: Key::F8, physical_key: Some(Key::F8), pressed: true, repeat: false,
        modifiers: if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE },
    }
}

fn history(key: Key, shift: bool) -> egui::Event {
    egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false,
        modifiers: egui::Modifiers { shift, ..egui::Modifiers::COMMAND } }
}

fn check_selection(
    ctx: &Context, editor: &TrackerEditor, output: &egui::FullOutput, expected_line: &str,
) {
    let form = editor.form.as_ref().unwrap();
    let id = form.field.unwrap();
    assert!(ctx.memory(|m| m.has_focus(id)));
    let range = egui::TextEdit::load_state(ctx, id).unwrap().cursor.char_range().unwrap();
    assert_eq!(range.slice_str(&form.text), expected_line);
    let mut samples = Vec::new();
    let visible = output.shapes.iter().any(|shape| {
        let egui::Shape::Text(text) = &shape.shape else { return false };
        let len = text.galley.text().len();
        if len > 256 {
            samples.push((len, text.galley.text() == form.text, text.pos,
                text.galley.pos_from_cursor(range.secondary).translate(text.pos.to_vec2()), shape.clip_rect));
        }
        if text.galley.text() != form.text { return false }
        let line = text.galley.pos_from_cursor(range.secondary).translate(text.pos.to_vec2());
        shape.clip_rect.contains_rect(line)
    });
    assert!(visible, "Selected row {expected_line} was clipped. Source length {}, galleys {samples:?}", form.text.len());
    let field = tree(output).nodes.iter().find(|(id, _)| *id == tree(output).focus).unwrap();
    assert_eq!(field.1.invalid(), Some(egui::accesskit::Invalid::True));
    assert!(field.1.description().is_some_and(|s| !s.contains("private")));
}

#[test]
fn cleaning_repeated_trackers_is_an_undoable_edit_and_keeps_the_other_errors() {
    let size = vec2(356., 185.);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let existing = "https://old.test/announce";
    let mut editor = TrackerEditor::new(&TrackerList { urls: vec![existing.into()], private: true }, None);
    let clean = "Quitar repetidos";
    let original = "HTTPS://OLD.TEST:443/announce\nhttps://b.test/p?key=A\nhttps://b.test/p?key=A\nhttps://b.test/p?key=B\nsin-esquema\n";
    editor.begin_add();
    settled(&ctx, &mut editor, size);
    draw(&ctx, &mut editor, size, vec![egui::Event::Paste(original.into())]);
    assert!(matches!(editor.form.as_ref().unwrap().review, Review::Edited));
    draw(&ctx, &mut editor, size, vec![f8(false)]);
    let ready = settled(&ctx, &mut editor, size);
    for name in [clean, "Aplicar a la lista", "Volver a la lista"] {
        let action = tree(&ready).nodes.iter().find(|(_, node)| node.label() == Some(tr(name))).unwrap();
        let bounds = action.1.bounds().unwrap();
        assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(size.x) && bounds.y0 >= 0. && bounds.y1 <= f64::from(size.y));
    }
    draw(&ctx, &mut editor, size, vec![click(&ready, clean)]);
    let result = settled(&ctx, &mut editor, size);
    check_selection(&ctx, &editor, &result, "sin-esquema");
    let cleaned = "https://b.test/p?key=A\nhttps://b.test/p?key=B\nsin-esquema\n";
    assert_eq!(editor.form.as_ref().unwrap().text, cleaned);
    assert_eq!(editor.draft.lines(), [existing]);
    assert!(!tree(&result).nodes.iter().any(|(_, node)| node.label() == Some(tr(clean))));
    let corrected = draw(&ctx, &mut editor, size, vec![egui::Event::Text("https://fixed.test".into())]);
    assert_eq!(editor.form.as_ref().unwrap().text, cleaned.replace("sin-esquema", "https://fixed.test"));
    assert!(!tree(&corrected).nodes.iter().any(|(_, n)| n.invalid() == Some(egui::accesskit::Invalid::True)));
    draw(&ctx, &mut editor, size, vec![history(Key::Z, false)]);
    assert_eq!(editor.form.as_ref().unwrap().text, cleaned);
    draw(&ctx, &mut editor, size, vec![history(Key::Z, false)]);
    assert_eq!(editor.form.as_ref().unwrap().text, original);
    draw(&ctx, &mut editor, size, vec![history(Key::Y, false)]);
    assert_eq!(editor.form.as_ref().unwrap().text, cleaned);
    let redone = settled(&ctx, &mut editor, size);
    check_selection(&ctx, &editor, &redone, "sin-esquema");
    for (_, node) in &tree(&redone).nodes {
        assert!(!node.description().is_some_and(|hint| hint.contains("key=") || hint.contains("sin-esquema")));
    }

    editor.escape();
    editor.begin_add();
    settled(&ctx, &mut editor, size);
    draw(&ctx, &mut editor, size, vec![egui::Event::Paste(format!("{existing}\n{existing}"))]);
    assert!(editor.save().is_none());
    let ready = settled(&ctx, &mut editor, size);
    draw(&ctx, &mut editor, size, vec![click(&ready, clean)]);
    settled(&ctx, &mut editor, size);
    draw(&ctx, &mut editor, size, vec![history(Key::Z, false)]);
    assert_eq!(editor.form.as_ref().unwrap().text, format!("{existing}\n{existing}"));
    draw(&ctx, &mut editor, size, vec![history(Key::Z, true)]);
    let restored = settled(&ctx, &mut editor, size);
    let already_present = tr("Todos estos trackers ya están en la transferencia.");
    assert!(tree(&restored).nodes.iter().any(|(_, n)| n.value() == Some(already_present)));
    assert!(tree(&restored).nodes.iter().find(|(_, n)| n.label() == Some(tr("Aplicar a la lista"))).unwrap().1.is_disabled());
    assert!(editor.save().is_none());
    let result = draw(&ctx, &mut editor, size, vec![egui::Event::Text("udp://new.test:80".into())]);
    assert!(!tree(&result).nodes.iter().any(|(_, n)| n.value() == Some(already_present)));
    assert!(!tree(&result).nodes.iter().find(|(_, n)| n.label() == Some(tr("Aplicar a la lista"))).unwrap().1.is_disabled());
    draw(&ctx, &mut editor, size, vec![click(&result, "Volver a la lista")]);
    assert!(editor.form.is_none() && !editor.draft.changed());
}

#[test]
fn docking_the_same_form_keeps_undo_and_redo_without_reusing_an_old_field() {
    let size = vec2(470., 345.);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let existing = "https://old.test";
    let mut editor = TrackerEditor::new(&TrackerList { urls: vec![existing.into()], private: true }, None);
    editor.begin_add();
    settled(&ctx, &mut editor, size);
    let original = "https://new.test/a?key=first\nhttps://new.test/a?key=first";
    draw(&ctx, &mut editor, size, vec![egui::Event::Paste(original.into())]);
    assert!(editor.save().is_none());
    let ready = settled(&ctx, &mut editor, size);
    draw(&ctx, &mut editor, size, vec![click(&ready, "Quitar repetidos")]);
    settled(&ctx, &mut editor, size);
    let old = editor.form.as_ref().unwrap().field.unwrap();
    let detached = |editor: &mut TrackerEditor, events| {
        let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| ui.push_id("detached", |ui| {
                editor.controls(ui, false, 345.);
            }));
        });
    };
    detached(&mut editor, vec![]);
    assert_ne!(old, editor.form.as_ref().unwrap().field.unwrap());
    assert!(egui::TextEdit::load_state(&ctx, old).is_none());
    detached(&mut editor, vec![history(Key::Z, false)]);
    assert_eq!(editor.form.as_ref().unwrap().text, original);
    settled(&ctx, &mut editor, size);
    draw(&ctx, &mut editor, size, vec![history(Key::Y, false)]);
    assert_eq!(editor.form.as_ref().unwrap().text, "https://new.test/a?key=first\n");
    assert!(matches!(editor.form.as_ref().unwrap().review, Review::Valid));
    assert_eq!(editor.draft.lines(), [existing]);
}

#[test]
fn validation_selects_and_reveals_each_faulty_line_and_preserves_the_draft() {
    for size in [vec2(356., 185.), vec2(470., 345.), vec2(650., 336.)] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let original = "https://old.test/announce";
        let mut editor = TrackerEditor::new(&TrackerList { urls: vec![original.into()], private: true }, None);
        editor.begin_add();
        let duplicate = "HTTPS://OLD.TEST:443/announce";
        let shared = "private-ñ-🦀";
        let lines = (1..=85).map(|index| match index {
            3 => String::new(),
            43 => duplicate.to_owned(),
            78 => shared.to_owned(),
            _ => format!("https://node-{index}.test/á"),
        }).collect::<Vec<_>>();
        editor.form.as_mut().unwrap().text = lines.join("\r\n");
        assert!(editor.save().is_none());
        assert_eq!(editor.draft.lines(), [original]);
        let first = settled(&ctx, &mut editor, size);
        check_selection(&ctx, &editor, &first, duplicate);
        for control in ["Aplicar a la lista", "Volver a la lista", "Error anterior", "Error siguiente"] {
            let rect = tree(&first).nodes.iter().find(|(_, node)| node.label() == Some(tr(control))).unwrap().1.bounds().unwrap();
            assert!(rect.x0 >= 0. && rect.x1 <= size.x as f64 && rect.y0 >= 0. && rect.y1 <= size.y as f64);
        }
        draw(&ctx, &mut editor, size, vec![click(&first, "Error siguiente")]);
        let second = settled(&ctx, &mut editor, size);
        check_selection(&ctx, &editor, &second, shared);

        draw(&ctx, &mut editor, size, vec![egui::Event::Text("https://fixed.test/announce".into())]);
        assert!(matches!(editor.form.as_ref().unwrap().review, Review::Edited));
        assert_eq!(editor.form.as_ref().unwrap().text.lines().nth(76), Some(lines[76].as_str()));
        assert_eq!(editor.form.as_ref().unwrap().text.lines().nth(78), Some(lines[78].as_str()));
        draw(&ctx, &mut editor, size, vec![f8(true)]);
        let remaining = settled(&ctx, &mut editor, size);
        check_selection(&ctx, &editor, &remaining, duplicate);
        assert!(!tree(&remaining).nodes.iter().any(|(_, n)| n.label() == Some(tr("Error siguiente"))));
        draw(&ctx, &mut editor, size, vec![egui::Event::Text("https://backup.test/announce".into())]);
        let changed = draw(&ctx, &mut editor, size, vec![]);
        draw(&ctx, &mut editor, size, vec![click(&changed, "Revisar cambios")]);
        let valid = draw(&ctx, &mut editor, size, vec![]);
        assert!(tree(&valid).nodes.iter().any(|(_, n)| n.value() == Some(tr("Lista válida"))));
        assert_eq!(editor.draft.lines(), [original]);
        assert!(matches!(editor.form.as_ref().unwrap().review, Review::Valid));
        let (before, saved) = editor.save().unwrap();
        assert_eq!(before, [original]);
        assert_eq!(saved.len(), 85);
        assert!(saved.iter().any(|url| url == "https://fixed.test/announce"));
        assert!(saved.iter().any(|url| url == "https://backup.test/announce"));
    }
}
