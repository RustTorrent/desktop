use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action { Save, Cancel, Restart, Review }

struct Footer {
    save: &'static str,
    cancel: &'static str,
    restart: &'static str,
    save_restart: &'static str,
    review: &'static str,
    cancel_width: f32,
    restart_width: f32,
    review_width: f32,
    split: bool,
}

impl Footer {
    fn new(ui: &Ui, translate: impl Fn(&'static str) -> &'static str) -> Self {
        let save = translate("Guardar");
        let cancel = translate("Cancelar");
        let restart = translate("Reiniciar ahora");
        let save_restart = translate("Guardar y reiniciar");
        let review = translate("Revisar horario");
        let font = egui::TextStyle::Button.resolve(ui.style());
        let width = |label: &str| {
            let text = ui.painter().layout_no_wrap(label.into(), font.clone(), ui.visuals().text_color());
            (text.size().x + 2. * TEXT_BUTTON_INSET).ceil().max(88.)
        };
        // Keep Save and Cancel under the pointer even if a pending restart
        // appears, the schedule becomes invalid or its error is resolved.
        let cancel_width = width(cancel);
        let restart_width = width(restart).max(width(save_restart));
        let review_width = width(review);
        let required = width(save) + cancel_width + restart_width.max(review_width)
            + 2. * ui.spacing().item_spacing.x;
        Self { save, cancel, restart, save_restart, review, cancel_width, restart_width, review_width,
            split: required > ui.available_width() }
    }

    fn show(&self, ui: &mut Ui, extra: Option<Action>, changed: bool, valid: bool,
        busy: bool, can_cancel: bool) -> Option<Action> {
        let size = vec2(ui.available_width(), CONTROL_HEIGHT);
        let left = Layout::left_to_right(Align::Center);
        let secondary = |ui: &mut Ui| {
            let (label, width, enabled) = match extra {
                Some(Action::Review) => (self.review, self.review_width, !busy),
                Some(Action::Restart) => (if changed { self.save_restart } else { self.restart },
                    self.restart_width, valid && !busy),
                _ => return None,
            };
            let button = egui::Button::new(label).min_size(vec2(width, CONTROL_HEIGHT));
            if ui.add_enabled(enabled, button).clicked() && enabled { extra } else { None }
        };
        ui.scope(|ui| {
            ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
            let mut action = None;
            if self.split {
                action = ui.allocate_ui_with_layout(size, left, |ui| {
                    ui.set_min_height(CONTROL_HEIGHT);
                    secondary(ui)
                }).inner;
            }
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                let save = primary_button_with_labels(ui, self.save, changed && valid && !busy, &[self.save]);
                if save.clicked() { action = Some(Action::Save); }
                let cancel = egui::Button::new(self.cancel).min_size(vec2(self.cancel_width, CONTROL_HEIGHT));
                if ui.add_enabled(can_cancel, cancel).clicked() { action = Some(Action::Cancel); }
                if !self.split {
                    action = action.or(ui.with_layout(left, secondary).inner);
                }
            });
            action
        }).inner
    }
}

pub(super) fn split(ui: &Ui) -> bool {
    Footer::new(ui, tr).split
}

pub(super) fn show(ui: &mut Ui, editor: &settings::Editor, restart: bool,
    busy: bool, can_cancel: bool) -> Option<Action> {
    let extra = if editor.schedule_error_offscreen() {
        Some(Action::Review)
    } else {
        restart.then_some(Action::Restart)
    };
    Footer::new(ui, tr).show(ui, extra, editor.draft != editor.saved,
        editor.valid_schedule(), busy, can_cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{ActionRequest, Role};

    #[test]
    fn translated_actions_keep_their_padding_and_position_across_restart_states() {
        for catalogue in [
            "",
            include_str!("../../../locales/desktop.en.tsv"),
            include_str!("../../../locales/desktop.fr.tsv"),
        ] {
            let translate = |key: &'static str| {
                if catalogue.is_empty() { return key; }
                catalogue.lines().filter_map(|line| line.split_once('\t'))
                    .find_map(|(source, target)| (source == key).then_some(target)).unwrap()
            };
            for scale in [1., 1.25, 1.5, 2.] {
                for width in [240., 474., 764.] {
                    let ctx = Context::default();
                    ctx.enable_accesskit();
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 100.))),
                        ..Default::default()
                    };
                    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                    let mut pair = None;
                    let mut restart = None;
                    for (extra, changed, label) in [
                        (None, false, ""),
                        (Some(Action::Restart), true, "Guardar y reiniciar"),
                        (Some(Action::Restart), false, "Reiniciar ahora"),
                        (Some(Action::Review), true, "Revisar horario"),
                        (None, true, ""),
                    ] {
                        let valid = extra != Some(Action::Review);
                        let mut measured = Vec::new();
                        let frame = ctx.run(input.clone(), |ctx| {
                            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                                ui.spacing_mut().button_padding.x = 2.;
                                let footer = Footer::new(ui, translate);
                                assert_eq!(footer.split, width == 240.);
                                for name in ["Cancelar", "Guardar", label].into_iter().filter(|s| !s.is_empty()) {
                                    let text = ui.painter().layout_no_wrap(translate(name).into(),
                                        egui::TextStyle::Button.resolve(ui.style()), ui.visuals().text_color());
                                    measured.push((name, text.size().x));
                                }
                                assert_eq!(footer.show(ui, extra, changed, valid, false, true), None);
                            });
                        });
                        let tree = frame.platform_output.accesskit_update.unwrap();
                        let node = |key| &tree.nodes.iter().find(|(_, n)| {
                            n.role() == Role::Button && n.label() == Some(translate(key))
                        }).unwrap_or_else(|| panic!("Missing {key}")).1;
                        for (key, text) in measured {
                            let r = node(key).bounds().unwrap();
                            assert!(r.x0 >= -0.5 && r.x1 <= f64::from(width) + 0.5);
                            assert!((r.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1.);
                            assert!(r.width() >= f64::from(text + 2. * TEXT_BUTTON_INSET - 1.),
                                "{} at {scale}× in {width}: {r:?}, text {text}", translate(key));
                        }
                        let save = node("Guardar");
                        assert_eq!(save.is_disabled(), !valid || !changed);
                        let (save, cancel) = (save.bounds().unwrap(), node("Cancelar").bounds().unwrap());
                        assert!(cancel.x1 < save.x0 && cancel.y0 == save.y0);
                        assert_eq!(*pair.get_or_insert((save, cancel)), (save, cancel));
                        if let Some(action) = extra {
                            let other = node(label).bounds().unwrap();
                            if width == 240. { assert!(other.y1 < cancel.y0); }
                            else { assert!(other.x1 < cancel.x0 && other.y0 == cancel.y0); }
                            if action == Action::Restart {
                                assert_eq!(*restart.get_or_insert(other), other);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_restart_requires_a_valid_schedule_and_an_idle_editor() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let draw = |events, valid, busy| {
            let mut action = None;
            let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = Footer::new(ui, tr).show(ui, Some(Action::Restart), true, valid, busy, !busy);
                });
            });
            (action, output.platform_output.accesskit_update.unwrap())
        };
        let (_, tree) = draw(vec![], true, false);
        let click = |label| {
            let target = tree.nodes.iter().find(|(_, node)| node.label() == Some(tr(label))).unwrap().0;
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target, action: egui::accesskit::Action::Click, data: None,
            })]
        };
        assert_eq!(draw(click("Guardar y reiniciar"), false, false).0, None);
        assert_eq!(draw(click("Guardar y reiniciar"), true, true).0, None);
        assert_eq!(draw(click("Guardar y reiniciar"), true, false).0, Some(Action::Restart));
        assert_eq!(draw(click("Guardar"), true, false).0, Some(Action::Save));
        assert_eq!(draw(click("Cancelar"), true, false).0, Some(Action::Cancel));
    }
}
