use super::*;

#[test]
fn share_ratio_is_computed_from_payloads_not_rounded_units() {
    assert_eq!(ratio(0, 0), "—");
    assert_eq!(ratio(0, 1024), "—");
    for (received, sent, expected) in [
        (1u64, 0, "0.00"), (2, 1, "0.50"), (512, 1, "<0.01"), (8, 1, "0.13"),
        (1, 20, "20.00"), (u64::MAX, u64::MAX, "1.00"),
    ] {
        assert_eq!(ratio(received, sent), crate::i18n::decimal(expected));
    }
    assert_eq!(clock(360_061), "100:01:01");
}

fn press(key: Key, modifiers: egui::Modifiers, repeat: bool) -> egui::Event {
    egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat, modifiers }
}

#[test]
fn opening_the_panel_requires_a_fresh_exact_shortcut() {
    let ctx = Context::default();
    let command = egui::Modifiers::COMMAND;
    for (modifiers, repeat, opens) in [
        (command, false, true), (command, true, false), (egui::Modifiers::NONE, false, false),
        (command | egui::Modifiers::SHIFT, false, false),
    ] {
        let mut event = press(Key::I, modifiers, repeat);
        let mut triggered = false;
        let _ = ctx.run(egui::RawInput { events: vec![event.clone()], modifiers, ..Default::default() }, |ctx| {
            triggered |= shortcut(ctx);
        });
        assert_eq!(triggered, opens);
        // egui derives repeat from the keys still held across input frames.
        if opens { continue; }
        if let egui::Event::Key { pressed, .. } = &mut event { *pressed = false; }
        let _ = ctx.run(egui::RawInput { events: vec![event], ..Default::default() }, |_| {});
    }
}

#[test]
fn the_graph_keeps_live_readings_after_end_until_the_mouse_moves() {
    let ctx = Context::default();
    let position = pos2(220., 120.);
    let mut cursor = None;
    let mut frame = |events| {
        let mut age = None;
        let _ = ctx.run(egui::RawInput {
            events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(480., 290.))), ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(440., 220.), Sense::click_and_drag());
                age = plot::read_cursor(ui, &response, rect, 60., &mut cursor);
            });
        });
        age
    };
    frame(vec![egui::Event::PointerMoved(position)]);
    let hover = frame(vec![]).expect("hover over history");
    assert!((25. ..35.).contains(&hover));
    let button = |pressed| vec![egui::Event::PointerButton {
        pos: position, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    }];
    frame(button(true));
    assert_eq!(frame(button(false)), Some(hover));
    let key = |k| vec![press(k, egui::Modifiers::NONE, false)];
    assert_eq!(frame(key(Key::ArrowLeft)), Some(hover.round() + 1.));
    assert_eq!(frame(key(Key::Home)), Some(60.));
    assert_eq!(frame(key(Key::End)), None);
    assert_eq!(frame(vec![]), None);
    assert!(frame(vec![egui::Event::PointerMoved(position + vec2(16.,0.))]).is_some());
}

#[test]
fn minimum_and_default_graphs_keep_the_totals_and_both_traces_within_the_panel() {
    let mut panel = Panel::default();
    let received = 21_263_736;
    let sent = 1_233_728;
    panel.data = TrafficSnapshot {
        received, sent, uptime_secs: 2100,
        samples: (0..=900).rev().map(|i| TrafficSample {
            age_secs: i as f32, download_bps: 32100 * (i % 23), upload_bps: 7350 * (i % 17),
        }).collect(),
    };
    for (width,height) in [(470.,240.), (624.,304.), (660.,356.)] {
        for scale in [1.,1.25,1.5,2.] {
            let ctx = Context::default();
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(width,height));
            for range in 0..INTERVALS.len() {
                panel.range = range;
                let mut input = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let output = ctx.run(input, |ctx| {
                    assert_eq!(ctx.pixels_per_point(), scale);
                    assert_eq!(ctx.screen_rect().size(), rect.size());
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        panel.content(ui, height, [std::num::NonZeroU32::new(1_000_000_000), None]);
                        assert!(ui.min_rect().height() <= height + 1., "{scale} {height} {:?}", ui.min_rect());
                    });
                });
                let mut printed = Vec::new();
                let mut lines = 0;
                for s in output.shapes {
                    match s.shape {
                        egui::Shape::Text(t) => {
                            assert!(rect.expand(1.).contains_rect(t.visual_bounding_rect()), "{:?} {:?}", t.galley.text(), t.visual_bounding_rect());
                            printed.push(t.galley.text().to_owned());
                        }
                        egui::Shape::Path(p) if p.points.len() > 20 => lines += 1,
                        _ => {}
                    }
                }
                assert_eq!(lines, 2);
                for value in [bytes(received),bytes(sent),ratio(received,sent)] {
                    assert!(printed.contains(&value), "{printed:?}");
                }
            }
        }
    }
}