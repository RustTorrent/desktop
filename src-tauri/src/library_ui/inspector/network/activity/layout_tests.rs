use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId};

fn node<'a>(frame: &'a egui::FullOutput, label: &str) -> (NodeId, &'a Node) {
    frame.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
        .find(|(_, node)| node.label() == Some(label))
        .map(|(id, node)| (*id, node)).unwrap_or_else(|| panic!("Missing {label}"))
}

fn bounds(node: &Node) -> Rect {
    let rect = node.bounds().unwrap();
    Rect::from_min_max(pos2(rect.x0 as f32, rect.y0 as f32), pos2(rect.x1 as f32, rect.y1 as f32))
}

fn painted_text(frame: &egui::FullOutput, expected: &str, row: Rect) -> Rect {
    for shape in &frame.shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && text.galley.text() == expected
        {
            let ink = text.galley.rect.translate(text.pos.to_vec2());
            if row.y_range().contains(ink.center().y) {
                assert!(!text.galley.elided && text.galley.rows.len() == 1, "{expected} wraps or truncates");
                assert!(row.expand(1.).contains_rect(ink) && shape.clip_rect.expand(1.).contains_rect(ink),
                    "{expected}: {ink:?} outside {row:?} or clip {:?}", shape.clip_rect);
                return ink;
            }
        }
    }
    panic!("Missing painted text {expected} in {row:?}");
}

fn click(target: NodeId) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })
}

#[test]
fn activity_choices_fit_their_count_and_keep_the_same_closed_field_in_all_languages() -> anyhow::Result<()> {
    const LANGUAGE: &str = "RUSTTORRENT_TEST_PEER_ACTIVITY_LAYOUT_LANGUAGE";
    let exact = format!("{}::activity_choices_fit_their_count_and_keep_the_same_closed_field_in_all_languages",
        module_path!().split_once("::").unwrap().1);
    let profile = tempfile::tempdir()?;
    if let Ok(language) = std::env::var(LANGUAGE)
        && std::env::args().any(|arg| arg == exact)
    {
        match language.as_str() {
            "en" => crate::i18n::Preference::English,
            "fr" => crate::i18n::Preference::French,
            _ => anyhow::bail!("Unexpected test language {language}"),
        }.save(profile.path())?;
    } else {
        // Locale is process-wide. Other tests can keep rendering in Spanish.
        for language in ["en", "fr"] {
            let child = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", &exact]).env(LANGUAGE, language).output()?;
            let report = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success() && report.contains("1 passed;"),
                "{language}: {report}{}", String::from_utf8_lossy(&child.stderr));
        }
    }
    // A mostly active swarm and a mostly idle one exercise three-digit
    // counts in every choice. A peer can exchange in both directions.
    for (scale, counts) in [(1., [128, 128, 107, 0]), (1., [128, 12, 16, 110]),
                             (1.5, [128, 128, 107, 0]), (1.5, [128, 12, 16, 110])] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut filter = ActivityFilter { counts, ..Default::default() };
        let mut time = 0.;
        let mut draw = |events| {
            time += 0.1;
            let mut input = egui::RawInput {
                time: Some(time), events,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360., 330.))), ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let width = ActivityFilter::width(ui);
                    ui.horizontal(|ui| { filter.show(ui, width); });
                });
            })
        };
        let label = tr("Actividad del par");
        draw(vec![]);
        let mut frame = draw(vec![]);
        let stable = bounds(node(&frame, label).1);
        for selection in Traffic::OPTIONS {
            let open = node(&frame, label).0;
            draw(vec![click(open)]);
            let menu = draw(vec![]);
            let mut previous_bottom = 0.;
            for (option, count) in Traffic::OPTIONS.into_iter().zip(counts) {
                let row = node(&menu, option.label()).1;
                let rect = bounds(row);
                assert!(rect.top() >= previous_bottom - 1. && (rect.height() - stable.height()).abs() <= 1.);
                previous_bottom = rect.bottom();
                assert_eq!(row.description(), Some(tf("{0} pares", &[&count]).as_str()));
                let title = painted_text(&menu, option.label(), rect);
                let number = painted_text(&menu, &count.to_string(), rect);
                assert!(title.right() + 4. <= number.left(), "{}: {title:?} meets {number:?}", option.label());
            }
            draw(vec![click(node(&menu, selection.label()).0)]);
            frame = draw(vec![]);
            let field = node(&frame, label).1;
            let rect = bounds(field);
            assert_eq!(field.value(), Some(selection.label()));
            assert_eq!(rect, stable, "field moved on selecting {}", selection.label());
            let text = painted_text(&frame, selection.label(), rect);
            let arrow = frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() == 3 => {
                    let triangle = Rect::from_points(&path.points);
                    rect.contains_rect(triangle).then_some(triangle)
                }
                _ => None,
            }).expect("closed selector arrow");
            assert!(text.right() + 2. <= arrow.left() && (arrow.center().y - rect.center().y).abs() <= 1.,
                "{}: text {text:?}, arrow {arrow:?}, field {rect:?}", selection.label());
        }
    }
    Ok(())
}
