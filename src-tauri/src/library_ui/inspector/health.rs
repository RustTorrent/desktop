use super::*;

fn elapsed_label(idle: Duration) -> String {
    let seconds = idle.as_secs();
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

pub(super) struct Diagnosis {
    title: Arc<egui::Galley>,
    help: Arc<egui::Galley>,
    label: &'static str,
    action: Action,
    button_width: f32,
    stacked: bool,
}

pub(super) fn diagnosis(ui: &Ui, status: TransferHealth, trackers: &TrackerList) -> Diagnosis {
    let (title, description, label, action) = match status {
        TransferHealth::NoDiscovery => {
            let (label, action) = if trackers.urls.is_empty() {
                (tr("Añadir tracker…"), Action::AddTrackers)
            } else {
                (tr("Editar trackers…"), Action::EditTrackers(None))
            };
            (
                tr("Falta un tracker para encontrar pares"),
                tr(if trackers.private {
                    "Coloca el tracker del distribuidor en el primer puesto de la lista."
                } else {
                    "La DHT está desactivada. Un tracker del distribuidor permite buscar pares."
                }).to_owned(),
                label,
                action,
            )
        }
        TransferHealth::WaitingForPeers { idle_for } => {
            let (label, action) = if trackers.urls.is_empty() {
                (tr("Añadir tracker…"), Action::AddTrackers)
            } else {
                (tr("Ver trackers"), Action::Inspect(Tab::Trackers))
            };
            (
                tr("Sin pares conectados"),
                tf(
                    "La descarga lleva {0} esperando una conexión.",
                    &[&elapsed_label(idle_for)],
                ),
                label,
                action,
            )
        }
        TransferHealth::WaitingForData { idle_for } => (
            tr("Pares conectados, sin recibir datos"),
            tf(
                "La descarga lleva {0} sin recibir datos nuevos.",
                &[&elapsed_label(idle_for)],
            ),
            tr("Ver actividad de pares"),
            Action::Inspect(Tab::Peers),
        ),
    };

    let colors = Palette::of(ui);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let button_width = ui.painter().layout_no_wrap(label.to_owned(), font, colors.ink).size().x.ceil()
        + 2. * TEXT_BUTTON_INSET;
    let remaining = ui.available_width() - button_width - 16.;
    let stacked = remaining < 200.;
    let width = if stacked { ui.available_width() } else { remaining };
    let line = |text| egui::WidgetText::from(text).into_galley(
        ui, Some(egui::TextWrapMode::Wrap), width, egui::TextStyle::Body,
    );
    Diagnosis {
        title: line(RichText::new(title).strong().color(colors.ink)),
        help: line(RichText::new(description).color(colors.secondary)),
        label, action, button_width, stacked,
    }
}

impl Diagnosis {
    fn text_height(&self) -> f32 {
        self.title.size().y + 4. + self.help.size().y
    }

    fn height(&self) -> f32 {
        let text = self.text_height();
        let body = if self.stacked { text + 8. + CONTROL_HEIGHT } else { text.max(CONTROL_HEIGHT) };
        body.ceil() + 12.
    }

    pub(super) fn needs_shortcut(&self, ui: &Ui) -> bool {
        // Reserve the tabs, tools, columns and two full search results. Use
        // the same threshold before and after the user starts typing.
        let gap = ui.spacing().item_spacing.y;
        let files = 3. * (CONTROL_HEIGHT + gap) + 2. * 40.;
        ui.available_height() < files + self.height() + gap
    }

    pub(super) fn shortcut(self, ui: &mut Ui) -> Option<Action> {
        let hint = format!("{}\n{}", self.title.text(), self.help.text());
        // Leave room for the name, sharing, bookmarks, local limits and Close.
        let reserve = 4. * (CONTROL_HEIGHT + ui.spacing().item_spacing.x) + 72.;
        let button = if ui.available_width() >= tool_width(ui, self.label) + reserve {
            tool(ui, Icon::Connection, self.label, false, true)
        } else {
            glyph_button(ui, Icon::Connection, self.label, true)
        };
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_description(hint.as_str()));
        button.on_hover_text(hint).clicked().then_some(self.action)
    }

    pub(super) fn show(self, ui: &mut Ui) -> Option<Action> {
        let size = vec2(ui.available_width(), self.height());
        let (row, _) = ui.allocate_exact_size(size, Sense::hover());
        let button_size = vec2(self.button_width, CONTROL_HEIGHT);
        let (top, origin) = if self.stacked {
            (row.top() + 6., pos2(row.left(), row.bottom() - 6. - CONTROL_HEIGHT))
        } else {
            (row.center().y - self.text_height() * 0.5,
                pos2(row.right() - self.button_width, row.center().y - CONTROL_HEIGHT * 0.5))
        };
        let title = Rect::from_min_size(pos2(row.left(), top), self.title.size());
        let help = Rect::from_min_size(pos2(row.left(), title.bottom() + 4.), self.help.size());
        ui.place(title, egui::Label::new(self.title));
        ui.place(help, egui::Label::new(self.help));
        let clicked = ui.place(Rect::from_min_size(origin, button_size),
            egui::Button::new(self.label).min_size(button_size)).clicked();
        ui.painter().hline(row.x_range(), row.bottom(), Stroke::new(1., Palette::of(ui).line));
        clicked.then_some(self.action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{ActionRequest, Role};

    #[test]
    fn short_file_inspector_keeps_the_diagnosis_and_action_in_the_tab_row() {
        let trackers = TrackerList { urls: Vec::new(), private: true };
        let label = tr("Añadir tracker…");
        for scale in [1., 1.25, 1.5, 2.] {
            // Include the icon fallback and the normal width of the shortest library.
            for width in [460., 652.] {
                let ctx = Context::default();
                ctx.enable_accesskit();
                let render = |events| {
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 178.))),
                        events, ..Default::default()
                    };
                    input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
                    let mut action = None;
                    let tree = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                            let message = diagnosis(ui, TransferHealth::NoDiscovery, &trackers);
                            assert!(message.needs_shortcut(ui));
                            let size = vec2(ui.available_width(), CONTROL_HEIGHT);
                            ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 2.;
                                for name in ["Archivos", "Pares", "Trackers", "Piezas"] {
                                    tab_label(ui, tr(name), name == "Archivos");
                                }
                                ui.add_space(10.);
                                ui.separator();
                                ui.add_space(8.);
                                action = ui.push_id(("file-health", "test"), |ui| message.shortcut(ui)).inner;
                            });
                            assert!(ui.available_height() >= 4. * CONTROL_HEIGHT);
                        });
                    }).platform_output.accesskit_update.unwrap();
                    (tree, action)
                };
                let (tree, _) = render(Vec::new());
                let (id, button) = tree.nodes.iter().find(|(_, node)| {
                    node.role() == Role::Button && node.label() == Some(label)
                }).expect("missing tracker command");
                let hint = button.description().unwrap();
                assert!(hint.contains(tr("Falta un tracker para encontrar pares")));
                assert!(hint.contains(tr("Coloca el tracker del distribuidor en el primer puesto de la lista.")));
                let area = button.bounds().unwrap();
                assert!(area.y0 >= -1. && area.y1 <= CONTROL_HEIGHT as f64 + 1.);
                assert!(area.x1 <= width as f64 - 2. * CONTROL_HEIGHT as f64);
                if width <= 460. {
                    assert!((area.x1 - area.x0 - CONTROL_HEIGHT as f64).abs() <= 1.);
                } else {
                    assert!(area.x1 - area.x0 > CONTROL_HEIGHT as f64);
                }
                let (_, clicked) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    target: *id, action: egui::accesskit::Action::Click, data: None,
                })]);
                assert!(matches!(clicked, Some(Action::AddTrackers)));
            }
        }
    }

    #[test]
    fn diagnosis_buttons_fit_and_open_the_relevant_network_view() {
        let idle_for = Duration::from_secs(42);
        for width in [280., 760.] {
            for (status, configured, expected) in [
                (TransferHealth::NoDiscovery, false, "Añadir tracker…"),
                (TransferHealth::NoDiscovery, true, "Editar trackers…"),
                (
                    TransferHealth::WaitingForPeers { idle_for },
                    false,
                    "Añadir tracker…",
                ),
                (
                    TransferHealth::WaitingForPeers { idle_for },
                    true,
                    "Ver trackers",
                ),
                (
                    TransferHealth::WaitingForData { idle_for },
                    true,
                    "Ver actividad de pares",
                ),
            ] {
                let ctx = Context::default();
                ctx.enable_accesskit();
                let trackers = TrackerList {
                    urls: if configured {
                        vec!["https://example.test/announce".into()]
                    } else {
                        Vec::new()
                    },
                    private: true,
                };
                let render = |events| {
                    let mut action = None;
                    let tree = ctx
                        .run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    vec2(width, 180.),
                                )),
                                events,
                                ..Default::default()
                            },
                            |ctx| {
                                egui::CentralPanel::default().show(ctx, |ui| {
                                    action = diagnosis(ui, status, &trackers).show(ui);
                                });
                            },
                        )
                        .platform_output
                        .accesskit_update
                        .unwrap();
                    (tree, action)
                };
                let (tree, _) = render(Vec::new());
                let (id, button) = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(expected)))
                    .unwrap();
                let rect = button.bounds().unwrap();
                assert!(rect.x0 >= 0. && rect.x1 <= width as f64 && rect.y1 <= 180.);
                assert!(rect.y1 - rect.y0 >= CONTROL_HEIGHT as f64 - 1.);
                let (_, clicked) =
                    render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                        target: *id,
                        action: egui::accesskit::Action::Click,
                        data: None,
                    })]);
                assert!(matches!(
                    (expected, clicked),
                    ("Añadir tracker…", Some(Action::AddTrackers))
                        | ("Editar trackers…", Some(Action::EditTrackers(None)))
                        | ("Ver trackers", Some(Action::Inspect(Tab::Trackers)))
                        | ("Ver actividad de pares", Some(Action::Inspect(Tab::Peers)))
                ));
            }
        }
    }
}
