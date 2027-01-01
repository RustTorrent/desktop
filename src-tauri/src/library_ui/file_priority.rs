use super::*;

const LEVELS: [(FilePriority, Key, &str); 3] = [
    (FilePriority::Low, Key::Num1, "Alt+1"),
    (FilePriority::Normal, Key::Num2, "Alt+2"),
    (FilePriority::High, Key::Num3, "Alt+3"),
];

pub(super) fn label(value: Option<FilePriority>) -> &'static str {
    tr(match value {
        Some(FilePriority::Low) => "Baja",
        Some(FilePriority::Normal) => "Normal",
        Some(FilePriority::High) => "Alta",
        None => "Mixta",
    })
}

pub(super) fn description(value: Option<FilePriority>) -> &'static str {
    tr(match value {
        Some(FilePriority::Low) => "Prioridad baja",
        Some(FilePriority::Normal) => "Prioridad normal",
        Some(FilePriority::High) => "Prioridad alta",
        None => "Prioridad mixta",
    })
}

pub(super) fn shortcut(ui: &Ui) -> Option<FilePriority> {
    ui.input_mut(|input| {
        LEVELS.iter().find_map(|&(level, key, _)| {
            input
                .consume_key(egui::Modifiers::ALT, key)
                .then_some(level)
        })
    })
}

pub(super) fn choices(
    ui: &mut Ui,
    target: &str,
    current: Option<FilePriority>,
    included: usize,
    total: usize,
) -> Option<FilePriority> {
    ui.set_max_width(360.);
    // Buttons span the menu. Keep the text above them left-aligned even when it wraps.
    ui.vertical(|ui| {
        ui.add(egui::Label::new(RichText::new(target).strong()).truncate())
            .on_hover_text(target);
        if current.is_none() {
            ui.weak(tr("Los archivos tienen prioridades distintas."));
        }
        if included == 0 && total == 1 {
            ui.weak(tr("Archivo omitido. La prioridad se aplicará si lo incluyes."));
        } else if included < total {
            ui.weak(tf(
                "{0} de {1} archivos incluidos. Los omitidos también guardan la prioridad.",
                &[&included, &total],
            ));
        }
    });
    ui.separator();
    for (level, _, shortcut) in LEVELS {
        let label = label(Some(level));
        let item = ui.add(
            egui::Button::selectable(current == Some(level), label)
                .shortcut_text(shortcut)
                .min_size(vec2(120., CONTROL_HEIGHT)),
        );
        ui.ctx().accesskit_node_builder(item.id, |node| {
            node.set_role(egui::accesskit::Role::RadioButton);
            node.set_toggled(if current == Some(level) {
                egui::accesskit::Toggled::True
            } else {
                egui::accesskit::Toggled::False
            });
            node.set_label(label);
            node.set_keyboard_shortcut(shortcut);
        });
        if item.clicked() {
            ui.close();
            return (current != Some(level)).then_some(level);
        }
    }
    None
}
