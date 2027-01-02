use super::*;
use crate::library_ui::activity::ratio;

const HELP: &str = "Se aplica una vez por transferencia. El ratio es el total enviado dividido entre lo recibido de los pares. Al reanudar, se sigue compartiendo sin objetivo.";
const CHOICES: [u16; 8] = [0, u16::MAX, 50, 100, 150, 200, 300, 500];

fn caption(choice: Option<u16>) -> String {
    match choice {
        None => tr("Sin cambios").to_owned(),
        Some(0) => tr("Desactivada").to_owned(),
        Some(u16::MAX) => tr("Al completar").to_owned(),
        Some(value) => format!("{} {}", tr("Ratio"), ratio(100, u64::from(value))),
    }
}

impl Editor {
    pub(super) fn goal_changed(&self) -> bool {
        self.auto_pause.is_some_and(|n| self.targets.iter().any(|t| t.target != n))
    }

    pub(super) fn goal_control(&mut self, ui: &mut Ui) {
        let group = self.grouped();
        let current = (!group).then(|| self.targets[0].target);
        let mut selected = self.auto_pause.or(current);
        let label = tr("Pausa automática");
        let colors = Palette::of(ui);
        let width = ui.available_width();
        let select_width = 175_f32.min(width * 0.49);
        ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            let leading = width - select_width - ui.spacing().item_spacing.x;
            ui.allocate_ui_with_layout(vec2(leading, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(leading);
                ui.label(RichText::new(label).text_style(egui::TextStyle::Button))
                    .on_hover_text(tr(HELP));
            });
            let response = choice_field(ui, "auto-pause-goal", label, caption(selected), select_width, 10., |ui| {
                let options = group.then_some(None).into_iter().chain(CHOICES.into_iter().map(Some));
                for value in options {
                    if ui.selectable_value(&mut selected, value, caption(value)).clicked() {
                        self.auto_pause = selected.filter(|_| selected != current);
                        ui.close();
                    }
                }
            });
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(tr(HELP)));
            response.on_hover_text(tr(HELP));
        });

        let (received, sent) = self.targets[0].payload;
        let note = match selected {
            Some(u16::MAX) => tr("Se pausa una vez al terminar.").to_owned(),
            None | Some(0) if group => tr("Elige cuándo pausar cada transferencia terminada.").to_owned(),
            Some(0) | None => format!("{} {}   ·   {} {}   ·   {} {}",
                tr("Recibido"), bytes(received), tr("Enviado"), bytes(sent), tr("Ratio"), ratio(received, sent)),
            _ if !group && received == 0 => tr("El ratio requiere datos recibidos de otros pares.").to_owned(),
            _ => tr("Una pausa por descarga al terminar y alcanzar el ratio.").to_owned(),
        };
        ui.add(egui::Label::new(RichText::new(&note).size(12.).color(colors.secondary)).truncate())
            .on_hover_text(format!("{note}\n{}", tr(HELP)));
    }
}
