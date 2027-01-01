use super::*;
use crate::bandwidth::{BandwidthStatus, Schedule};

#[test]
fn settings_write_failure_stays_in_the_page_above_the_same_footer() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut nav = Navigation { section: Section::Connection, ..Default::default() };
    let mut edge = None;
    let problem = "Local write failed";
    for failed in [false, true, false] {
        nav.set_problem(failed.then_some(problem));
        let tree = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(624.);
                nav.header(ui);
                nav.body(ui, |ui, _, _| ui.add_space(720.));
                let footer = ui.next_widget_position().y;
                assert_eq!(footer, *edge.get_or_insert(footer));
            });
        }).platform_output.accesskit_update.unwrap();
        assert_eq!(tree.nodes.iter().any(|(_, n)| n.value() == Some(problem)), failed);
    }
}

#[test]
fn connection_keeps_the_last_switch_above_the_footer_with_a_live_schedule() {
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1120., 720.))),
            ..Default::default()
        };
        raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
        let mut navigation = Navigation { section: Section::Connection, ..Default::default() };
        let mut saved_edge = None;
        for active in [false, true] {
            let saved = Bandwidth {
                schedule: Schedule { enabled: active, days: 127, ..Default::default() },
                ..Default::default()
            };
            let live = BandwidthStatus {
                settings: saved, alternative: false, next: saved.schedule.next_change(chrono::Local::now()),
                temporary: None,
            };
            let mut times = schedule::TimeFields::new(saved);
            let mut draft = saved;
            for enabled in [false, true, false] {
                draft.schedule.enabled = enabled;
                let mut bottom = 0.;
                let frame = ctx.run(raw.clone(), |ctx| {
                    ThemeChoice::Dark.apply(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(764.);
                        navigation.header(ui);
                        ui.add_space(6.);
                        navigation.body(ui, |ui, _, target| {
                            connection(ui, &mut draft, &mut times, live, &mut false, false, target);
                        });
                        bottom = ui.next_widget_position().y;
                    });
                });
                let tree = frame.platform_output.accesskit_update.unwrap();
                let peer = tree.nodes.iter().find(|(_, n)| {
                    n.label() == Some(tr("Aceptar conexiones entrantes y usar DHT"))
                }).expect("incoming control").1.bounds().unwrap();
                assert!(peer.y1 <= f64::from(bottom) + 1.,
                    "last row {peer:?} clipped at {bottom} for scale {scale}, schedule {enabled}, active {active}");
                assert!((bottom - *saved_edge.get_or_insert(bottom)).abs() * scale <= 1.);
            }
        }
    }
}

#[test]
fn minimum_library_places_the_section_and_search_on_one_line_without_a_second_selector() {
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            ..Default::default()
        };
        raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
        let mut nav = Navigation { section: Section::Connection, ..Default::default() };
        let frame = ctx.run(raw, |ctx| {
            ThemeChoice::Dark.apply(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(624.);
                ui.allocate_ui_with_layout(vec2(544., CONTROL_HEIGHT), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(544.);
                    nav.header(ui);
                });
                nav.body(ui, |ui, _, _| { ui.label("test"); });
            });
        });
        let tree = frame.platform_output.accesskit_update.unwrap();
        let mut choices = tree.nodes.iter().filter(|(_, n)| n.label() == Some(tr("Sección de ajustes")));
        let section = choices.next().unwrap().1.bounds().unwrap();
        assert!(choices.next().is_none());
        let search = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Buscar un ajuste")))
            .unwrap().1.bounds().unwrap();
        assert!(section.x1 < search.x0 && search.width() >= 140.);
        assert!(((section.y0 + section.y1 - search.y0 - search.y1) * 0.5).abs() <= 2.);
    }
}
