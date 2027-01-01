use super::*;
use crate::library_ui::continue_watching::BookmarkReview;
use crate::library_ui::saved_scenes::scene_name;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action { Cancel, Save, Resume }

pub(super) fn heading(ui: &mut Ui, review: &BookmarkReview) {
    let colors = Palette::of(ui);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let (status_text, tooltip) = match (review.scene(), review.available()) {
        (Some(scene), true) => {
            // Keep the precise time intact even if both names need an ellipsis.
            let suffix = format!(" · {}", review.time_label());
            let name = scene_name(scene);
            let suffix_width = ui.painter().layout_no_wrap(suffix.clone(), font.clone(), colors.secondary).size().x;
            let short = middle_ellipsis(ui, name, &font, ui.available_width() * 0.55 - suffix_width);
            (format!("{short}{suffix}"), Some(format!("{name}{suffix}")))
        }
        (Some(_), false) => (tr("Esta escena ha cambiado. Vuelve a seleccionarla.").to_owned(), None),
        (None, true) => (tf("Posición guardada · {0}", &[&review.time_label()]), None),
        (None, false) => (tr("Posición eliminada").to_owned(), None),
    };
    let full = review.path();
    let size = vec2(ui.available_width(), ui.text_style_height(&egui::TextStyle::Body));
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        let status = ui.add(egui::Label::new(RichText::new(&status_text).color(colors.secondary)).truncate());
        // Label nodes normally expose display text as a value. Give every
        // state a stable accessible name, including the changed-scene warning.
        let accessible = tooltip.as_deref().unwrap_or(&status_text);
        ui.ctx().accesskit_node_builder(status.id, |node| node.set_label(accessible));
        if let Some(full) = tooltip {
            status.on_hover_text(full);
        } else if !review.available() {
            let hint = tr("Puedes conservar estos cambios con «Guardar».");
            ui.ctx().accesskit_node_builder(status.id, |node| node.set_description(hint));
            status.on_hover_text(hint);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let name = middle_ellipsis(ui, full, &font, ui.available_width());
            let label = ui.add(egui::Label::new(RichText::new(name).color(colors.ink)).truncate());
            ui.ctx().accesskit_node_builder(label.id, |node| node.set_label(full));
            label.on_hover_text(full);
        });
    });
}

pub(super) fn subject(review: &BookmarkReview) -> std::borrow::Cow<'_, str> {
    match review.scene() {
        Some(scene) => format!("{} ({})", review.path(), scene_name(scene)).into(),
        None => review.path().into(),
    }
}

pub(super) fn split_footer(ui: &Ui) -> bool {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let widths = [tr("Cancelar"), tr("Guardar"), tr("Guardar y continuar")].map(|label| {
        let line = ui.painter().layout_no_wrap(label.into(), font.clone(), ui.visuals().text_color());
        (line.size().x + 2. * TEXT_BUTTON_INSET).ceil().max(88.)
    });
    widths.iter().sum::<f32>() + 2. * ui.spacing().item_spacing.x > ui.available_width()
}

pub(super) fn footer(ui: &mut Ui, path: &str, time: Option<&str>, checked: bool, enabled: bool,
    can_cancel: bool, split: bool) -> Option<Action> {
    let mut action = None;
    let size = vec2(ui.available_width(), CONTROL_HEIGHT);
    let layout = Layout::right_to_left(Align::Center);
    let mut resume = |ui: &mut Ui| {
        let button = primary_button_with_labels(ui, tr("Guardar y continuar"), enabled && checked && time.is_some(),
            &[tr("Guardar y continuar")]);
        let hint = match time {
            Some(time) if checked => tf("Reproducir {0} desde {1}.", &[&path, &time]),
            Some(time) => tf("Marca {0} para continuar desde {1}.", &[&path, &time]),
            None => tr("Puedes conservar estos cambios con «Guardar».").to_owned(),
        };
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_description(hint.as_str()));
        button.on_hover_text(&hint).on_disabled_hover_text(&hint).clicked()
    };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        if split && ui.allocate_ui_with_layout(size, layout, &mut resume).inner { action = Some(Action::Resume); }
        ui.allocate_ui_with_layout(size, layout, |ui| {
            if !split && resume(ui) { action = Some(Action::Resume); }
            let button = |label| egui::Button::new(label).min_size(vec2(88., CONTROL_HEIGHT));
            if ui.add_enabled(enabled, button(tr("Guardar"))).clicked() { action = Some(Action::Save); }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if ui.add_enabled(can_cancel, button(tr("Cancelar"))).clicked() { action = Some(Action::Cancel); }
            });
        });
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_review_keeps_the_full_name_and_time_accessible_in_compact_editors() {
        use crate::engine::scenes::Scene;
        let file = FileRow { index: 2, path: "Reserva/Diario.avi".into(), bytes: 500, progress_bytes: Some(0),
            mime: "video/avi".into(), playable: true, wanted: false, priority: FilePriority::Normal };
        let target = TransferTarget { id: 1, hash: "0".repeat(40), source: std::sync::Weak::new() };
        let ctx = Context::default();
        ctx.enable_accesskit();
        for (name, at_ms) in [("", 0), ("Faro viejo", 8_000), ("Llegada al faro de la reserva del estuario", 8_125)] {
            let scene = Scene { at_ms, name: name.into() };
            let mut review = BookmarkReview::for_scene(target.clone(), &file, scene.clone());
            let time = review.time_label();
            let label = format!("{} · {time}", scene_name(&scene));
            for (checked, available) in [(false, true), (true, true), (true, false)] {
                if !available { review.mark_forgotten(); }
                let frame = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(390., 180.))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        heading(ui, &review);
                        let split = split_footer(ui);
                        let at = review.available().then_some(time.as_str());
                        assert!(footer(ui, &subject(&review), at, checked, true, true, split).is_none());
                    });
                });
                let tree = frame.platform_output.accesskit_update.unwrap();
                let node = |label: &str| &tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing {label:?} in {:?}", tree.nodes)).1;
                let status = if available { label.as_str() } else { tr("Esta escena ha cambiado. Vuelve a seleccionarla.") };
                let left = node(&file.path).bounds().unwrap();
                let right = node(status).bounds().unwrap();
                assert!(left.x1 < right.x0 && (left.y0 - right.y0).abs() <= 1.);
                let play = node(tr("Guardar y continuar"));
                assert_eq!(play.is_disabled(), !available || !checked);
                if available {
                    let hint = play.description().unwrap();
                    for part in [file.path.as_str(), scene_name(&scene), &time] {
                        assert!(hint.contains(part), "missing {part} in {hint}");
                    }
                }
                assert!(!node(tr("Guardar")).is_disabled() && !node(tr("Cancelar")).is_disabled());
            }
        }
    }

    #[test]
    fn resume_footer_keeps_all_three_actions_visible_as_the_episode_is_checked() {
        let path = "Invierno/Piloto.avi";
        for (width, should_split) in [(240., true), (460., false)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut previous = None;
            for (checked, time) in [(false, Some("0:48")), (true, Some("0:48")), (true, None), (false, Some("0:48"))] {
                let frame = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 196.))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert_eq!(split_footer(ui), should_split);
                        assert!(footer(ui, path, time, checked, true, true, should_split).is_none());
                    });
                });
                let tree = frame.platform_output.accesskit_update.unwrap();
                let node = |label| &tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(label))).unwrap().1;
                let resume = node("Guardar y continuar");
                assert_eq!(resume.is_disabled(), !checked || time.is_none());
                let hint = resume.description().unwrap();
                match time {
                    Some(time) => assert!(hint.contains(path) && hint.contains(time)),
                    None => assert_eq!(hint, tr("Puedes conservar estos cambios con «Guardar».")),
                }
                assert!(!node("Guardar").is_disabled());
                let bounds = [node("Cancelar"), node("Guardar"), resume].map(|n| n.bounds().unwrap());
                assert!(bounds.iter().all(|r| r.x0 >= 0. && r.x1 <= f64::from(width)
                    && (r.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1.));
                let [cancel, save, play] = bounds;
                assert!(cancel.x1 < save.x0);
                assert!(if should_split { play.y1 < save.y0 } else { save.x1 < play.x0 && save.y0 == play.y0 });
                assert_eq!(*previous.get_or_insert(bounds), bounds);
            }
        }
    }
}
