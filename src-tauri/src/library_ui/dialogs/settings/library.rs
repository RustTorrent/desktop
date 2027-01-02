use super::{
    CONTROL_HEIGHT, Ui, ViewPrefs, choice_control, choice_row_with_hint, egui, fit_choice_popup,
    focus_control_row, focus_match, rows, setting_option, switch, tr,
};
use crate::library_ui::dialogs::transfer_limits::goal::{CHOICES, caption};
use crate::library_ui::view::InitialContent;

pub(super) const AUTO_PAUSE: &str = "Pausa automática";
const AUTO_PAUSE_HINT: &str = "Pausa las nuevas transferencias al terminar y cumplir el objetivo elegido.";

pub(super) fn auto_pause_keywords() -> String {
    let choices = CHOICES.map(|goal| caption(Some(goal))).join(" ");
    format!("{} {} {choices}", tr("Compartir transferencia"), tr(AUTO_PAUSE_HINT))
}

fn auto_pause(ui: &mut Ui, goal: &mut u16, focus: bool) -> egui::Response {
    let current = caption(Some(*goal));
    let label = tr(AUTO_PAUSE);
    let row = ui.scope(|ui| rows::control_row_with_hint(ui, label, Some(tr(AUTO_PAUSE_HINT)), 208., |ui, width| {
        let gap = fit_choice_popup(ui, CHOICES.len());
        choice_control(ui, label, &current, width, |ui| {
            ui.spacing_mut().item_spacing.y = gap;
            for value in CHOICES {
                setting_option(ui, goal, value, caption(Some(value)));
            }
        })
    }));
    focus_control_row(row, focus)
}

pub(in crate::library_ui::dialogs) fn library_page(
    ui: &mut Ui,
    view: &mut ViewPrefs,
    target: Option<&str>,
) {
    rows::content(ui, |ui| {
        let heading = ui.strong(tr("Densidad de filas"));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            ui.spacing_mut().item_spacing.x = 20.;
            for (compact, label) in [(false, tr("Cómoda")), (true, tr("Compacta"))] {
                let selected = view.compact == compact;
                let radio = ui.add(egui::RadioButton::new(selected, label));
                let radio = radio.labelled_by(heading.id);
                focus_match(&radio, target == Some("Densidad de filas") && selected);
                if radio.clicked() {
                    view.compact = compact;
                }
            }
        });
    });
    ui.add_space(8.);
    rows::divider(ui);
    ui.add_space(5.);
    let columns = switch(ui, &mut view.peer_columns, tr("Mostrar seeders y leechers"));
    focus_match(&columns, target == Some("Mostrar seeders y leechers"));
}

pub(in crate::library_ui::dialogs) fn import_controls(
    ui: &mut Ui,
    view: &mut ViewPrefs,
    target: Option<&str>,
) {
    let reuse = switch(ui, &mut view.use_last_folder, tr("Usar la última carpeta de destino"));
    focus_match(&reuse, target == Some("Usar la última carpeta de destino"));
    let reveal_id = ui.make_persistent_id("reveal-file-selection-help");
    let reveal = ui.data_mut(|data| data.remove_temp::<()>(reveal_id)).is_some();
    let previous = view.initial_content;
    let hint = match previous {
        InitialContent::All => None,
        InitialContent::VideoSubtitles => Some(tr(
            "Incluye los subtítulos que coinciden con un solo vídeo. Si no hay vídeos, se seleccionan todos los archivos.",
        )),
        InitialContent::Video | InitialContent::Audio => {
            Some(tr("Si ningún archivo coincide, se seleccionan todos."))
        }
    };
    let row = ui.scope(|ui| choice_row_with_hint(
        ui,
        tr("Archivos seleccionados al añadir"),
        hint,
        view.initial_content.label(),
        target == Some("Archivos seleccionados al añadir"),
        |ui| {
            for value in InitialContent::ALL {
                setting_option(ui, &mut view.initial_content, value, value.label());
            }
        },
    ));
    if reveal {
        row.inner.request_focus();
        row.response.scroll_to_me(None);
    }
    if previous != view.initial_content && view.initial_content != InitialContent::All {
        // The explanation gains its full, wrapped height on the next layout pass.
        ui.data_mut(|data| data.insert_temp(reveal_id, ()));
        ui.ctx().request_repaint();
    }
    auto_pause(ui, &mut view.auto_pause, target == Some(AUTO_PAUSE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_drive_measurement_does_not_hide_a_revealed_pause_target() {
        use egui::{CentralPanel, Context, Pos2, RawInput, Rect, ScrollArea, ViewportId, vec2};
        for scale in [1., 1.25, 1.5, 2.] {
            for width in [350., 560.] {
                let ctx = Context::default();
                let mut goal = 0;
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 320.))),
                    ..Default::default()
                };
                input.viewports.get_mut(&ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let mut position = None;
                // Keep the measurement pending for the first visible frame,
                // then compare its bounds on both success and failure.
                for (step, (request, value, pending)) in [
                    (true, None, true), (false, None, true), (false, None, true),
                    (false, Some("9 GiB / 20 GiB"), false), (false, None, false),
                ].into_iter().enumerate() {
                    input.time = Some(step as f64 / 60.);
                    let frame = ctx.run(input.clone(), |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            let panel = ScrollArea::vertical().max_height(174.).show(ui, |ui| {
                                ui.set_width(width - 42.);
                                super::super::volume_status(ui, value, pending);
                                ui.add_space(185.);
                                let field = auto_pause(ui, &mut goal, request);
                                if step >= 2 {
                                    assert!(field.interact_rect.is_positive());
                                    assert_eq!(field.rect, *position.get_or_insert(field.rect));
                                }
                            });
                            // ScrollArea commits the requested offset after layout.
                            // The following frame must paint the field at that offset.
                            if step == 1 {
                                assert!(panel.state.offset.y > 0.);
                            }
                        });
                    });
                    if step >= 2 {
                        for text in [tr(AUTO_PAUSE), tr(AUTO_PAUSE_HINT)] {
                            assert!(frame.shapes.iter().any(|shape| matches!(&shape.shape,
                                egui::Shape::Text(t) if t.galley.text() == text && !t.galley.elided
                                && shape.clip_rect.contains_rect(t.visual_bounding_rect()))),
                                "clipped {text} at {width} and {scale}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn auto_pause_keeps_the_control_and_its_help_together_for_every_choice() {
        use egui::{CentralPanel, Context, Pos2, RawInput, Rect, ViewportId, vec2};
        for scale in [1., 1.25, 1.5, 2.] {
            for width in [330., 448., 564.] {
                let ctx = Context::default();
                ctx.enable_accesskit();
                let mut initial = None;
                for mut goal in CHOICES {
                    let mut input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 320.))),
                        ..Default::default()
                    };
                    input.viewports.get_mut(&ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                    let out = ctx.run(input, |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            let response = auto_pause(ui, &mut goal, false);
                            assert!(ui.clip_rect().contains_rect(response.rect));
                            assert!((response.rect.height() - CONTROL_HEIGHT).abs() * scale <= 1.);
                            assert_eq!(response.rect, *initial.get_or_insert(response.rect));
                        });
                    });
                    let tree = out.platform_output.accesskit_update.unwrap();
                    let field = tree.nodes.iter().map(|(_, n)| n)
                        .find(|n| n.description() == Some(tr(AUTO_PAUSE_HINT))).unwrap();
                    assert_eq!(field.label(), Some(tr(AUTO_PAUSE)));
                    assert_eq!(field.value(), Some(caption(Some(goal)).as_str()));
                    let bounds = field.bounds().unwrap();
                    let label = |key| tree.nodes.iter().map(|(_, n)| n)
                        .find(|n| n.role() == egui::accesskit::Role::Label && n.value() == Some(tr(key)))
                        .unwrap().bounds().unwrap();
                    let title = label(AUTO_PAUSE);
                    let help = label(AUTO_PAUSE_HINT);
                    assert!((title.x0 - help.x0).abs() <= 1. && title.y1 < help.y0);
                    if width == 330. {
                        assert!((title.x0 - bounds.x0).abs() <= 1. && help.y1 < bounds.y0);
                    } else {
                        assert!(title.x1.max(help.x1) + 8. <= bounds.x0);
                        assert!(((title.y0 + help.y1) - (bounds.y0 + bounds.y1)).abs() <= 2.);
                    }
                }
            }
        }
    }

    #[test]
    fn native_controls_edit_density_columns_initial_media_and_last_destination() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let render = |view: &mut ViewPrefs, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 560.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        library_page(ui, view, None);
                        import_controls(ui, view, None);
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let click = |tree: &egui::accesskit::TreeUpdate, text: &str| {
            let (id, _) = tree
                .nodes
                .iter()
                .find(|(_, n)| {
                    n.label() == Some(text) && n.supports_action(egui::accesskit::Action::Click)
                })
                .unwrap_or_else(|| panic!("Falta el control {text}"));
            egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                target: *id,
                action: egui::accesskit::Action::Click,
                data: None,
            })
        };
        let mut view = ViewPrefs::default();
        let mut tree = render(&mut view, vec![]);
        for label in [
            "Compacta",
            "Mostrar seeders y leechers",
            "Usar la última carpeta de destino",
            "Archivos seleccionados al añadir",
        ] {
            render(&mut view, vec![click(&tree, tr(label))]);
            tree = render(&mut view, vec![]);
        }
        render(&mut view, vec![click(&tree, tr("Solo audio"))]);
        let tree = render(&mut view, vec![]);
        render(&mut view, vec![click(&tree, tr(AUTO_PAUSE))]);
        let tree = render(&mut view, vec![]);
        render(&mut view, vec![click(&tree, &caption(Some(150)))]);
        assert_eq!(view.auto_pause, 150);
        assert!(!view.add_paused);
        assert!(view.compact && !view.peer_columns && view.use_last_folder);
        assert!(view.initial_content == InitialContent::Audio);
    }
}
