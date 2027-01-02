use super::*;
use crate::library_ui::activity::ratio;

const HELP: &str = "Se aplica una vez por transferencia. El ratio es el total enviado dividido entre lo recibido de los pares. Al reanudar, se sigue compartiendo sin objetivo.";
pub(in crate::library_ui) const CHOICES: [u16; 8] = [0, u16::MAX, 50, 100, 150, 200, 300, 500];

pub(in crate::library_ui) fn caption(choice: Option<u16>) -> String {
    match choice {
        None => tr("Sin cambios").to_owned(),
        Some(0) => tr("Desactivada").to_owned(),
        Some(u16::MAX) => tr("Al completar").to_owned(),
        Some(value) => format!("{} {}", tr("Ratio"), ratio(100, u64::from(value))),
    }
}

/// Reuse the transfer editor's values and explanation for one import. Its
/// width is independent of both the current target and the file selection.
pub(in crate::library_ui::dialogs) fn import_choice(ui: &mut Ui, value: &mut u16, enabled: bool) {
    let label = tr("Pausa automática");
    let colors = Palette::of(ui);
    let gap = ui.spacing().item_spacing.x;
    let measure = |text: String, style: egui::TextStyle| {
        ui.painter().layout_no_wrap(text, style.resolve(ui.style()), colors.ink).size().x.ceil()
    };
    let longest = CHOICES.iter().map(|v| measure(caption(Some(*v)), egui::TextStyle::Button))
        .fold(0., f32::max);
    // Include the scrollbar of the open list at the native minimum height.
    let field = (longest + 20. + ui.spacing().icon_width + gap + 14.).ceil().max(128.);
    let label_width = measure(label.to_owned(), egui::TextStyle::Body);
    let show_title = ui.available_width() >= field + label_width + gap + 140.;
    let width = field + if show_title { label_width + gap } else { 0. };
    ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
        if !enabled { ui.disable(); }
        if show_title {
            ui.label(RichText::new(label).color(colors.secondary)).on_hover_text(tr(HELP));
        }
        let gap = fit_choice_popup(ui, CHOICES.len());
        let response = choice_field(ui, "new-transfer-goal", label, caption(Some(*value)), field, 10., |ui| {
            ui.spacing_mut().item_spacing.y = gap;
            for choice in CHOICES {
                if ui.selectable_value(value, choice, caption(Some(choice))).clicked() {
                    ui.close();
                }
            }
        });
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(tr(HELP)));
        response.on_hover_text(format!("{label}\n{}", tr(HELP)));
    });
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
            let gap = fit_choice_popup(ui, CHOICES.len() + usize::from(group));
            let response = choice_field(ui, "auto-pause-goal", label, caption(selected), select_width, 10., |ui| {
                ui.spacing_mut().item_spacing.y = gap;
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
