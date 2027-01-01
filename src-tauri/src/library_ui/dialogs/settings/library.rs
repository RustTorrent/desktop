use super::{CONTROL_HEIGHT, Ui, ViewPrefs, choice_row_with_hint, egui, focus_match, setting_option, switch, tr};
use crate::library_ui::view::InitialContent;

pub(in crate::library_ui::dialogs) fn library_page(
    ui: &mut Ui,
    view: &mut ViewPrefs,
    target: Option<&str>,
) {
    let heading = ui.strong(tr("Densidad de filas"));
    ui.horizontal_wrapped(|ui| {
        let width = ((ui.available_width() - ui.spacing().item_spacing.x) * 0.5).clamp(90., 130.);
        for (compact, label) in [(false, tr("Cómoda")), (true, tr("Compacta"))] {
            let selected = view.compact == compact;
            let radio = ui.add_sized(
                [width, CONTROL_HEIGHT],
                egui::RadioButton::new(selected, label),
            );
            let radio = radio.labelled_by(heading.id);
            focus_match(&radio, target == Some("Densidad de filas") && selected);
            if radio.clicked() {
                view.compact = compact;
            }
        }
    });
    ui.add_space(8.);
    ui.separator();
    ui.add_space(5.);
    let columns = switch(ui, &mut view.peer_columns, tr("Mostrar seeders y leechers"));
    focus_match(&columns, target == Some("Mostrar seeders y leechers"));
}

pub(in crate::library_ui::dialogs) fn import_controls(
    ui: &mut Ui,
    view: &mut ViewPrefs,
    target: Option<&str>,
) {
    ui.add_space(8.);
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
    ui.add_space(5.);
    let reuse = switch(
        ui,
        &mut view.use_last_folder,
        tr("Usar la última carpeta de destino"),
    );
    focus_match(&reuse, target == Some("Usar la última carpeta de destino"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_controls_edit_density_columns_initial_media_and_last_destination() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let render = |view: &mut ViewPrefs, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 410.),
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
        assert!(view.compact && !view.peer_columns && view.use_last_folder);
        assert!(view.initial_content == InitialContent::Audio);
    }
}
