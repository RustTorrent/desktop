use super::*;
use crate::stream::{RecoveryReason, RecoverySample};

fn render(
    ctx: &egui::Context,
    size: Vec2,
    last: Option<RecoverySample>,
    events: Vec<egui::Event>,
) -> (egui::accesskit::TreeUpdate, bool) {
    let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
    let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
    let mut closed = false;
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| {
            let (_, picture) = ui.allocate_space(ui.available_size());
            assert_eq!(picture, screen);
            closed |= statistics_panel(ui, picture, None, last, false, |ui| {
                statistic(ui, "Ventana de vídeo", physical_size(picture, 1.));
                let mut opening = PictureOpening::new(true);
                opening.received(opening.at + Duration::from_millis(170));
                opening.statistic(ui, Some(opening.at), false, opening.at);
                statistic(ui, "Imagen en pantalla", "600 × 300 px");
                statistic(ui, "Fotograma", "1920 × 960 px");
                statistic(ui, "Fotogramas recibidos", "4096");
                statistic(ui, "Velocidad", "1×");
                statistic(ui, "Reserva de lectura", "16384 / 524288 B");
                statistic(ui, "Lectura pendiente", "1048576 B");
            });
        });
    });
    (output.platform_output.accesskit_update.unwrap(), closed)
}

fn node<'a>(tree: &'a egui::accesskit::TreeUpdate, label: &str) -> Option<&'a egui::accesskit::Node> {
    // A label and its text run can have the same text in either tree order.
    // The label owns the description and the bounds of all wrapped lines.
    tree.nodes.iter().find_map(|(_, node)| {
        (node.role() != egui::accesskit::Role::TextRun
            && (node.label() == Some(label) || node.value() == Some(label))).then_some(node)
    })
}

#[test]
fn first_picture_measures_delivery_independently_of_the_first_data_request_and_ui_refresh() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut opening = PictureOpening::new(true);
    let at = opening.at;
    let ms = Duration::from_millis;
    let draw = |opening: &PictureOpening, request, ended| {
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                opening.statistic(ui, request, ended, at + ms(3200));
            });
        }).platform_output.accesskit_update.unwrap()
    };
    let waiting = crate::i18n::tf("Esperando · {0} s", &[&3]);
    let first_request = Some(at + ms(75));
    let request_hint = crate::i18n::tf("Primera solicitud de datos a los {0} ms.", &[&75]);
    let tree = draw(&opening, None, false);
    assert_eq!(node(&tree, &waiting).unwrap().description(), Some(tr("El lector aún no ha solicitado datos.")));
    let tree = draw(&opening, first_request, false);
    assert_eq!(node(&tree, &waiting).unwrap().description(), Some(request_hint.as_str()));
    assert!(node(&draw(&opening, first_request, true), tr("Sin fotograma")).is_some());
    opening.received(at + ms(170));
    opening.received(at + ms(840));
    let tree = draw(&opening, first_request, false);
    assert_eq!(node(&tree, "170 ms").unwrap().description(), Some(request_hint.as_str()));
    assert!(node(&tree, &waiting).is_none());
    opening.leave_local_output();
    assert_eq!(opening.first, Some(ms(170)));
    let mut remote = PictureOpening::new(true);
    remote.leave_local_output();
    remote.received(at + ms(10));
    assert!(node(&draw(&remote, None, false), tr("Primer fotograma")).is_none());
    assert!(node(&draw(&PictureOpening::new(false), None, false), tr("Primer fotograma")).is_none());
}

#[test]
fn statistics_distinguish_the_current_reserve_from_each_completed_release() {
    let size = vec2(600., 350.);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (tree, _) = render(&ctx, size, None, vec![]);
    assert!(node(&tree, "16384 / 524288 B").is_some());
    assert!(node(&tree, tr("Última recuperación")).is_none());

    for (reason, available, label, format) in [
        (RecoveryReason::Target, 262144, "Reserva completa", "{0} de {1} B"),
        (RecoveryReason::Target, 1048576, "Reserva completa", "{0} B · objetivo {1} B"),
        (RecoveryReason::Deadline, 65536, "Límite de espera", "{0} de {1} B"),
        (RecoveryReason::EndOfRange, 131072, "Fin del rango de lectura", "{0} de {1} B"),
    ] {
        let sample = RecoverySample {
            available, target: 262144, elapsed: Duration::from_millis(8040),
            delivered_at: Instant::now(), reason,
        };
        render(&ctx, size, Some(sample), vec![]);
        let (tree, _) = render(&ctx, size, Some(sample), vec![]);
        let amount = crate::i18n::tf(format, &[&available, &sample.target]);
        let elapsed = format!("{} s", crate::i18n::decimal("8.0"));
        let value_x = node(&tree, "16384 / 524288 B").unwrap().bounds().unwrap().x0;
        for value in [amount.as_str(), &elapsed, tr(label)] {
            assert_eq!(node(&tree, value).unwrap().bounds().unwrap().x0, value_x, "{value}");
        }
        for heading in ["Estadísticas de reproducción", "Última recuperación"] {
            assert!(tree.nodes.iter().any(|(_, n)| n.role() == egui::accesskit::Role::Heading
                && n.label() == Some(tr(heading))));
        }
        for value in [tr("Última recuperación"), tr("Reserva liberada"), &amount, tr("Espera de la reserva"),
            &elapsed, tr("Motivo"), tr(label), "16384 / 524288 B"] {
            let bounds = node(&tree, value).unwrap_or_else(|| panic!("missing {value}")).bounds().unwrap();
            assert!(bounds.x0 >= 12. && bounds.x1 <= 356. && bounds.y0 >= 44. && bounds.y1 <= 294.,
                "{value}: {bounds:?}");
        }
    }
}

#[test]
fn long_release_values_keep_both_units_inside_the_panel_with_stable_columns() {
    for width in [360., 600., 968.] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 350.));
        for caption in ["Reserva liberada", "Verified bytes released", "Réserve libérée"] {
            let value = crate::i18n::tf("{0} B · objetivo {1} B", &[&6_291_457, &6_291_456]);
            let result = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    statistics_panel(ui, screen, None, None, false, |ui| {
                        statistic(ui, "Pieza de reproducción", "2097152");
                        statistic_cells(ui, caption, value.clone());
                        statistic(ui, "Velocidad", "1×");
                    });
                });
            });
            let tree = result.platform_output.accesskit_update.unwrap();
            let bounds = |s| node(&tree, s).unwrap().bounds().unwrap();
            let released = bounds(&value);
            assert!(bounds(caption).x1 + 10. <= released.x0);
            assert_eq!(released.x0, bounds("2097152").x0);
            assert_eq!(released.x0, bounds("1×").x0);
            assert!(released.y1 <= bounds("1×").y0);
            let right = bounds(tr("Cerrar estadísticas")).x1;
            assert!(released.x1 <= right + 1., "{caption} at {width}: {released:?} beyond {right}");
        }
    }
}

#[test]
fn statistics_end_on_a_whole_line_above_a_seek_notice() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 350.));
    for top in [162., 176., 194., 211.] {
        let notice = Rect::from_min_max(egui::pos2(12., top), egui::pos2(304., 295.));
        let mut lines = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    statistics_panel(ui, screen, Some(notice), None, false, |ui| {
                        lines.clear();
                        for n in 0..14 {
                            let row = statistic(ui, "Fotogramas recibidos", n.to_string());
                            if ui.clip_rect().intersects(row.rect) {
                                lines.push((row.rect, ui.clip_rect()));
                            }
                        }
                    });
                });
            });
        }
        assert!((2..14).contains(&lines.len()));
        for (row, clip) in lines {
            assert!(row.bottom() <= clip.bottom() + 0.5, "{row:?} cut at {clip:?}");
            assert!(row.bottom() < notice.top() - 6.);
        }
    }
}

#[test]
fn close_statistics_is_reachable_above_scrolling_details_in_a_short_window() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let sample = RecoverySample {
        available: 32768, target: 262144, elapsed: Duration::from_secs(8),
        delivered_at: Instant::now(), reason: RecoveryReason::Deadline,
    };
    let size = vec2(360., 225.);
    render(&ctx, size, Some(sample), vec![]);
    let (tree, _) = render(&ctx, size, Some(sample), vec![]);
    let (id, close) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Cerrar estadísticas"))).unwrap();
    let bounds = close.bounds().unwrap();
    assert!(bounds.y0 >= 44. && bounds.y1 <= 96. && bounds.x1 <= f64::from(size.x));
    let click = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: *id, action: egui::accesskit::Action::Click, data: None,
    });
    assert!(render(&ctx, size, Some(sample), vec![click]).1);
}

#[test]
fn statistics_leave_the_pending_seek_actions_visible_in_the_small_player() {
    for size in [vec2(600., 350.), vec2(360., 225.)] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
        let draw = |events| {
            let mut closed = false;
            let mut waiting = Rect::NOTHING;
            let out = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| {
                    let (_, picture) = ui.allocate_space(ui.available_size());
                    assert_eq!(picture, screen);
                    waiting = notice(ui, picture, 230., false, |ui| {
                        ui.label(tr("Esperando piezas del torrent"));
                        let _ = ui.add(egui::Button::new("0:07").min_size(vec2(80., crate::CONTROL_HEIGHT)));
                    });
                    closed |= statistics_panel(ui, picture, Some(waiting), None, false, |ui| {
                        for count in 0..20 { statistic(ui, "Fotogramas recibidos", count.to_string()); }
                    });
                });
            });
            (out.platform_output.accesskit_update.unwrap(), waiting, closed)
        };
        for _ in 0..3 { draw(vec![]); }
        let (tree, waiting, _) = draw(vec![]);
        let (id, close) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Cerrar estadísticas"))).unwrap();
        assert!(close.bounds().unwrap().y1 <= f64::from(waiting.top() - 6.));
        let back = node(&tree, "0:07").unwrap().bounds().unwrap();
        assert!(back.y0 >= f64::from(waiting.top()) && back.y1 <= f64::from(waiting.bottom()));
        assert!(waiting.bottom() <= screen.bottom() - 54.);
        let click = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: *id, action: egui::accesskit::Action::Click, data: None,
        });
        assert!(draw(vec![click]).2);
    }
}
