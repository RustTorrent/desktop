use super::*;
use crate::engine::pieces::{PieceGroup, PieceMap};

fn range_label(group: &PieceGroup) -> String {
    let first = group.range.start + 1;
    let last = group.range.end;
    if first == last {
        tf("Pieza {0}", &[&first])
    } else {
        tf("Piezas {0}–{1}", &[&first, &last])
    }
}

fn range_status(group: &PieceGroup) -> String {
    let count = group.range.end - group.range.start;
    if count == 1 {
        return tr(if group.verified == 1 {
            "Verificada"
        } else {
            "Pendiente"
        })
        .to_owned();
    }
    tf("{0} de {1} verificadas", &[&group.verified, &count])
}

fn diagram(ui: &mut Ui, map: &PieceMap) {
    let colors = Palette::of(ui);
    let key = ui.make_persistent_id("tramo-de-piezas");
    let last = map.groups.len() - 1;
    let mut selected = ui
        .data_mut(|d| d.get_temp::<usize>(key).unwrap_or(0))
        .min(last);
    let gap = 2.;
    let width = ui.available_width().max(1.);
    let max_columns = ((width / 15.) as usize).clamp(1, map.groups.len());
    let rows = map.groups.len().div_ceil(max_columns);
    let columns = map.groups.len().div_ceil(rows);
    let cell_width = ((width + gap) / columns as f32 - gap).max(1.);
    let height = 16.;
    let (area, response) = ui.allocate_exact_size(
        vec2(width, rows as f32 * (height + gap) - gap),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            tr("Mapa de piezas"),
        )
    });
    if response.has_focus() && ui.is_enabled() {
        ui.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                selected = selected.saturating_sub(1);
            }
            if input.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                selected = (selected + 1).min(last);
            }
            if input.consume_key(egui::Modifiers::NONE, Key::Home) {
                selected = 0;
            }
            if input.consume_key(egui::Modifiers::NONE, Key::End) {
                selected = last;
            }
        });
    }
    let mut hovered = None;
    for (i, group) in map.groups.iter().enumerate() {
        let x = area.left() + (i % columns) as f32 * (cell_width + gap);
        let y = area.top() + (i / columns) as f32 * (height + gap);
        let cell = Rect::from_min_size(pos2(x, y), vec2(cell_width, height));
        if response.hover_pos().is_some_and(|p| cell.contains(p)) {
            hovered = Some(group);
            if response.clicked() {
                selected = i;
            }
        }
        let n = group.range.end - group.range.start;
        ui.painter().rect_filled(cell, 2., colors.toolbar);
        if group.verified > 0 {
            let fraction = group.verified as f32 / n as f32;
            let right =
                (cell.left() + cell.width() * fraction).clamp(cell.left() + 1., cell.right());
            ui.painter().rect_filled(
                Rect::from_min_max(cell.min, pos2(right, cell.bottom())),
                2.,
                colors.complete,
            );
        }
        let outline = if selected == i {
            colors.ink
        } else {
            colors.line
        };
        ui.painter().rect_stroke(
            cell,
            2.,
            Stroke::new(if selected == i { 1.6 } else { 0.6 }, outline),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(group) = hovered {
        response
            .clone()
            .on_hover_text(format!("{} · {}", range_label(group), range_status(group)));
    }
    ui.horizontal_wrapped(|ui| {
        if glyph_button(ui, Icon::ChevronBack, tr("Tramo anterior"), selected > 0).clicked()
            && selected > 0
        {
            selected -= 1;
        }
        if glyph_button(ui, Icon::Chevron, tr("Tramo siguiente"), selected < last).clicked()
            && selected < last
        {
            selected += 1;
        }
        let group = &map.groups[selected];
        ui.label(range_label(group));
        ui.weak(range_status(group));
    });
    ui.data_mut(|d| d.insert_temp(key, selected));
}

pub(super) fn show(ui: &mut Ui, detail: &Detail, explorer: &Explorer, filter: Option<usize>, verify: Option<bool>) -> Option<Action> {
    let mut change = None;
    let scope = filter.and_then(|index| detail.files.iter().find(|f| f.index == index));
    ui.horizontal_wrapped(|ui| {
        menu_control(ui, tr("Elegir archivo"), |ui| {
            ui.set_width(ui.ctx().screen_rect().width().min(360.) - 24.);
            if ui
                .selectable_label(filter.is_none(), tr("Torrent completo"))
                .clicked()
            {
                change = Some(Action::Inspect(Tab::Pieces(None)));
                ui.close();
            }
            if !detail.files.is_empty() {
                ui.separator();
                let id = ui.make_persistent_id(("filtrar-piezas", &detail.hash));
                let mut query = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
                if detail.files.len() > 8 {
                    let edit = search_field(
                        ui,
                        id.with("input"),
                        &mut query,
                        ui.available_width(),
                        tr("Buscar en los archivos"),
                    );
                    if edit.changed() {
                        ui.data_mut(|d| d.insert_temp(id, query.clone()));
                    }
                    file_search_hint(edit, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4."));
                }
                let query = query.trim();
                let matches = if query.is_empty() {
                    None
                } else {
                    // File names and ordering are immutable for an info hash.
                    // Reuse the matches while drawing and scrolling this menu.
                    let cache = id.with("coincidencias");
                    let previous = ui.data_mut(|d| d.get_temp::<(String, Arc<Vec<usize>>)>(cache));
                    if let Some((_, rows)) = previous.filter(|(q, _)| q == query) {
                        Some(rows)
                    } else if let Some(index) = explorer.file_search_index(&detail.hash) {
                        let rows: Arc<Vec<usize>> = Arc::new(index.search(query, 0..detail.files.len()).collect());
                        ui.data_mut(|d| d.insert_temp(cache, (query.to_owned(), rows.clone())));
                        Some(rows)
                    } else {
                        Some(Arc::new(Vec::new()))
                    }
                };
                let n = matches
                    .as_ref()
                    .map_or(detail.files.len(), |rows| rows.len());
                if n == 0 {
                    ui.weak(tr("Sin coincidencias."));
                }
                ScrollArea::vertical().max_height(240.).show_rows(
                    ui,
                    CONTROL_HEIGHT,
                    n,
                    |ui, range| {
                        for row in range {
                            let index = matches.as_ref().map_or(row, |rows| rows[row]);
                            let f = &detail.files[index];
                            let button = egui::Button::selectable(filter == Some(f.index), &f.path)
                                .truncate()
                                .min_size(vec2(ui.available_width(), CONTROL_HEIGHT));
                            if ui.add(button).on_hover_text(&f.path).clicked() {
                                change = Some(Action::Inspect(Tab::Pieces(Some(f.index))));
                                ui.close();
                            }
                        }
                    },
                );
            }
        });
        if let Some(enabled) = verify {
            let hint = tr("Comprueba todos los archivos del torrent, incluidos los omitidos.");
            let button = ui.add_enabled(enabled, egui::Button::new(tr("Verificar datos locales"))
                .min_size(vec2(0., CONTROL_HEIGHT))).on_hover_text(hint);
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_description(hint));
            if button.clicked() {
                change = Some(Action::Verify);
            }
            if let Some(file) = scope && recover_file_button(ui, file, enabled, CONTROL_HEIGHT) {
                change = Some(Action::RecoverFromFile(file.index));
            }
            let hint = tr("Elige la carpeta que contiene los archivos del torrent. Se copiarán las piezas válidas que falten en la descarga.");
            let recover = ui.add_enabled(enabled, egui::Button::new(tr("Recuperar desde otra carpeta…"))
                .min_size(vec2(0., CONTROL_HEIGHT))).on_hover_text(hint);
            ui.ctx().accesskit_node_builder(recover.id, |node| node.set_description(hint));
            if recover.clicked() {
                change = Some(Action::RecoverFromFolder);
            }
        }
        let name = scope.map_or(tr("Torrent completo"), |f| f.path.as_str());
        ui.add(egui::Label::new(RichText::new(name).strong()).truncate())
            .on_hover_text(name);
    });
    ui.add_space(4.);
    let Some(map) = detail.pieces.as_ref().filter(|m| m.file == filter) else {
        if detail.loaded_tab == Tab::Pieces(filter) {
            ui.weak(tr(
                "El mapa estará disponible cuando se comprueben los archivos.",
            ));
        }
        return change;
    };
    if map.groups.is_empty() {
        ui.weak(tr("Este archivo está vacío."));
        return change;
    }
    ScrollArea::vertical()
        .id_salt(("piezas", &detail.hash, filter))
        .show(ui, |ui| {
            ui.push_id((&detail.hash, filter), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(tf(
                        "{0} de {1} piezas verificadas",
                        &[&map.verified, &map.count],
                    ));
                    ui.separator();
                    ui.weak(tf(
                        "{0} de {1}",
                        &[&bytes(map.verified_bytes), &bytes(map.size)],
                    ));
                });
                ui.add_space(3.);
                diagram(ui, map);
                ui.horizontal_wrapped(|ui| {
                    let colors = Palette::of(ui);
                    for (label, fill) in [
                        ("Verificadas", colors.complete),
                        ("Pendientes", colors.toolbar),
                    ] {
                        let (key, _) = ui.allocate_exact_size(vec2(10., 10.), Sense::hover());
                        ui.painter().rect(
                            key,
                            2.,
                            fill,
                            Stroke::new(1., colors.line),
                            egui::StrokeKind::Inside,
                        );
                        ui.label(RichText::new(tr(label)).small().color(colors.secondary));
                        ui.add_space(6.);
                    }
                });
                if scope.is_some() && map.size > 0 {
                    ui.weak(tf(
                        "Se pueden leer {0} desde el inicio del archivo.",
                        &[&bytes(map.readable_prefix)],
                    ));
                }
            });
        });
    change
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, Role};

    #[test]
    fn groups_can_be_inspected_using_accessibility_actions_in_a_narrow_pane() {
        let map = PieceMap {
            file: None,
            size: 96,
            verified_bytes: 32,
            readable_prefix: 32,
            verified: 2,
            count: 6,
            groups: vec![
                PieceGroup {
                    range: 0..2,
                    verified: 2,
                },
                PieceGroup {
                    range: 2..6,
                    verified: 0,
                },
            ],
        };
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 120.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| diagram(ui, &map));
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let tree = render(vec![]);
        let (next, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr("Tramo siguiente")))
            .unwrap();
        assert!(
            node.bounds()
                .is_some_and(|r| r.x0 >= 0. && r.x1 <= 320. && r.y1 <= 120.)
        );
        render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target: *next,
            action: Action::Click,
            data: None,
        })]);
        let tree = render(vec![]);
        let caption = range_label(&map.groups[1]);
        let status = range_status(&map.groups[1]);
        for label in [caption.as_str(), status.as_str()] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some(label) || n.label() == Some(label))
            );
        }
    }
}
