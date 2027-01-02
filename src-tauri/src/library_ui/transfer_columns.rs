use super::*;

pub(super) const ROW_FONT: f32 = 13.;
const MIN_NAME: f32 = 120.;
const SCROLL_GUTTER: f32 = 12.;

// Include the disk and verification states even before the first download
// starts. A peer connecting or a check pausing must not move another column.
const STATES: &[&str] = &[
    "Preparando", "En cola", "En pausa", "Verificando", "Error", "Compartiendo", "Completada",
    "Descargando", "Esperando datos", "Esperando pares", "Esperando espacio", "En pausa por espacio",
    "Verificación en pausa", "Recuperación en pausa",
];

pub(super) fn layout(
    ui: &Ui, queue: bool, categories: bool, peers: bool, order: Sort,
    translate: impl Fn(&'static str) -> &'static str,
) -> Vec<(Sort, &'static str, f32)> {
    let width = ui.available_width();
    let measure = |label: &str, size| {
        ui.painter().layout_no_wrap(label.into(), FontId::proportional(size), ui.visuals().text_color())
            .size().x.ceil()
    };
    // cell() reserves eight points at each edge. Allow one more point for
    // rounding and enough room on either side of a heading for its sort arrow.
    let column = |sort: Sort, minimum: f32| {
        let label = translate(sort.key());
        (sort, label, minimum.max(measure(label, 12.) + 20.))
    };
    let state = STATES.iter().map(|&key| measure(translate(key), ROW_FONT) + 17.).fold(0., f32::max);
    let progress = measure(translate("Sin verificar"), 12.) + 17.;
    let mut columns = Vec::with_capacity(14);
    columns.push(column(Sort::Name, MIN_NAME));
    if queue {
        columns.push(column(Sort::Queue, 52.));
    }
    columns.push(column(Sort::State, state));
    columns.push(column(Sort::Progress, progress.max(88.)));
    let category_index = columns.len();
    if peers {
        columns.push(column(Sort::Seeds, 56.));
        columns.push(column(Sort::Leeches, 64.));
    }

    // Keep peer and queue columns. Reserve one of the available slots for
    // the chosen sort key, even when it normally appears only at larger widths.
    let mut name = width - SCROLL_GUTTER - columns.iter().skip(1).map(|c| c.2).sum::<f32>();
    let optional = [
        (630., Sort::Size, 82.), (780., Sort::Rate, 90.),
        (950., Sort::Remaining, 77.), (1050., Sort::Upload, 90.),
        (1150., Sort::Ratio, 68.),
        (1340., Sort::Received, 88.), (1340., Sort::Sent, 88.),
    ];
    let mut slots = optional.iter().filter(|(threshold, ..)| width > *threshold).count();
    let pinned = optional.iter().find(|(_, sort, _)| *sort == order)
        .map(|&(_, sort, min)| column(sort, min))
        .filter(|c| name - c.2 >= MIN_NAME);
    if let Some(extra) = pinned {
        name -= extra.2;
        slots = slots.saturating_sub(1);
    }
    if categories && (width >= 820. || order == Sort::Category) {
        let category = column(Sort::Category, 102.);
        if name - category.2 >= MIN_NAME {
            columns.insert(category_index, category);
            name -= category.2;
        }
    }
    let start = columns.len();
    for (_, sort, minimum) in optional {
        if sort == order || slots == 0 { continue; }
        let extra = column(sort, minimum);
        if name - extra.2 < MIN_NAME { break; }
        columns.push(extra);
        name -= extra.2;
        slots -= 1;
    }
    if let Some(extra) = pinned {
        columns.push(extra);
    }
    // Switching between two already visible headings leaves both in place.
    columns[start..].sort_by_key(|c| match c.0 {
        Sort::Size => 0, Sort::Rate => 1, Sort::Upload => 2, Sort::Remaining => 3,
        Sort::Received => 4, Sort::Sent => 5, Sort::Ratio => 6,
        _ => unreachable!(),
    });
    columns[0].2 = name.max(0.);
    columns
}

pub(super) fn payload_label(sort: Sort, row: &TorrentRow) -> String {
    let Some((received, sent)) = row.payload else { return "—".into() };
    match sort {
        Sort::Received => bytes(received),
        Sort::Sent => bytes(sent),
        Sort::Ratio => activity::ratio(received, sent),
        _ => unreachable!(),
    }
}

const TOTALS: [Sort; 3] = [Sort::Received, Sort::Sent, Sort::Ratio];

pub(super) fn payload_description(row: &TorrentRow) -> String {
    TOTALS.map(|col| format!("{} {}", tr(col.key()), payload_label(col, row))).join(" · ")
}

pub(super) fn summary(ui: &mut Ui, row: &TorrentRow, name: &str, columns: &[(Sort, &'static str, f32)]) {
    ui.set_max_width(360.);
    let hidden = |sort| !columns.iter().any(|c| c.0 == sort);
    ui.add(egui::Label::new(RichText::new(name).strong()).wrap());
    if name != row.name {
        ui.weak(tf("Nombre original · {0}", &[&row.name]));
    }
    let details = [
        (Sort::Size, hidden(Sort::Size).then(|| bytes(row.total_bytes))),
        (Sort::Rate, (hidden(Sort::Rate) && row.state == "downloading")
            .then(|| format!("{}/s", bytes(row.download_bps)))),
        (Sort::Upload, (hidden(Sort::Upload) && matches!(row.state, "downloading" | "complete"))
            .then(|| format!("{}/s", bytes(row.upload_bps)))),
        (Sort::Remaining, remaining(row).filter(|_| hidden(Sort::Remaining)).map(format_remaining)),
    ];
    if details.iter().any(|(_, value)| value.is_some()) {
        ui.separator();
        egui::Grid::new(("transfer-details", row.id)).spacing(vec2(18., 3.)).show(ui, |ui| {
            for (sort, value) in details {
                if let Some(value) = value {
                    ui.weak(tr(sort.key()));
                    ui.label(value);
                    ui.end_row();
                }
            }
        });
    }
    if row.payload.is_some() {
        ui.separator();
        ui.strong(tr("Totales de esta transferencia"));
        if row.share_pause.target != 0 {
            let target = row.share_pause.target;
            let goal = if target == u16::MAX { tr("Al completar").to_owned() }
                else { format!("{} {}", tr("Ratio"), activity::ratio(100, u64::from(target))) };
            ui.label(format!("{} · {}", tr("Pausa automática"), goal));
        }
        egui::Grid::new(("transfer-totals", row.id)).spacing(vec2(18., 3.)).show(ui, |ui| {
            for col in TOTALS {
                ui.weak(tr(col.key()));
            }
            ui.end_row();
            for col in TOTALS {
                ui.label(payload_label(col, row));
            }
            ui.end_row();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOGS: [&str; 3] = [
        "",
        include_str!("../../locales/desktop.en.tsv"),
        include_str!("../../locales/desktop.fr.tsv"),
    ];

    fn translator(source: &'static str) -> impl Fn(&'static str) -> &'static str {
        let labels: std::collections::HashMap<_, _> = source.lines()
            .filter_map(|line| line.split_once('\t')).collect();
        move |key| if source.is_empty() { key } else { labels[key] }
    }

    #[test]
    fn every_transfer_state_paints_in_full_in_the_same_column_at_each_scale() {
        for source in CATALOGS {
            let translate = translator(source);
            for scale in [1., 1.25, 1.5, 2.] {
                let ctx = Context::default();
                // The 680 pt compact window has two 14 pt margins. The
                // 1120 pt window also shows the 196 pt library sidebar.
                for width in [652., 896.] {
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 520.))),
                        ..Default::default()
                    };
                    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                    let frame = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                            let mut x = 0.;
                            let ink = ui.visuals().text_color();
                            for (sort, heading, w) in layout(ui, true, true, true, Sort::Name, &translate) {
                                let title = Rect::from_min_size(pos2(x, 0.), vec2(w, 24.));
                                cell(ui, title, heading, ink, 12., false);
                                if sort == Sort::State {
                                    for (index, &key) in STATES.iter().enumerate() {
                                        let row = Rect::from_min_size(pos2(x, 24. + index as f32 * 32.), vec2(w, 32.));
                                        cell(ui, row, translate(key), ink, ROW_FONT, false);
                                    }
                                } else if sort == Sort::Progress {
                                    cell(ui, title.translate(vec2(0., 24.)), translate("Sin verificar"), ink, 12., true);
                                }
                                x += w;
                            }
                            assert!((x + SCROLL_GUTTER - width).abs() < 0.5);
                        });
                    });
                    let mut visible = Vec::new();
                    for shape in &frame.shapes {
                        let egui::Shape::Text(text) = &shape.shape else { continue };
                        let label = text.galley.text();
                        let ink = text.visual_bounding_rect();
                        assert!(!text.galley.elided && text.galley.rows.len() == 1
                            && shape.clip_rect.expand(1.).contains_rect(ink),
                            "{label} at {scale}x in {width}: {ink:?} outside {:?}", shape.clip_rect);
                        visible.push(label);
                    }
                    for &key in STATES {
                        assert!(visible.contains(&translate(key)), "missing {}", translate(key));
                    }
                }
            }
        }
    }

    #[test]
    fn compact_view_reserves_a_slot_for_the_selected_measurement_without_moving_visible_headers() {
        for source in CATALOGS {
            let translate = translator(source);
            for scale in [1., 1.25, 1.5, 2.] {
                let ctx = Context::default();
                for width in [652., 896., 1200., 1460.] {
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 470.))),
                        ..Default::default()
                    };
                    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                    let _ = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                            let base = layout(ui, false, false, true, Sort::Name, &translate);
                            for &(sort, _, _) in &base {
                                assert_eq!(layout(ui, false, false, true, sort, &translate), base);
                            }
                            assert_eq!(base.iter().any(|c| c.0 == Sort::Ratio), width > 1150.);
                            for col in [Sort::Received, Sort::Sent] {
                                assert_eq!(base.iter().any(|c| c.0 == col), width > 1340.);
                            }
                            for sort in [Sort::Size, Sort::Rate, Sort::Upload, Sort::Remaining,
                                Sort::Received, Sort::Sent, Sort::Ratio] {
                                let columns = layout(ui, false, false, true, sort, &translate);
                                assert_eq!(columns.iter().filter(|c| c.0 == sort).count(), 1);
                                assert!(columns[0].2 >= MIN_NAME);
                                assert_eq!(columns.len(), base.len());
                                let total: f32 = columns.iter().map(|c| c.2).sum();
                                assert!((total + SCROLL_GUTTER - width).abs() < 0.5);
                            }
                        });
                    });
                }
            }
        }
    }

    #[test]
    fn automatic_columns_keep_the_name_readable_and_respect_manual_peer_visibility() {
        for source in CATALOGS {
            let translate = translator(source);
            let ctx = Context::default();
            for width in [652., 706., 781., 820., 896., 951., 1200.] {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 470.))),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        for (queue, peers) in [(true, true), (false, true), (true, false)] {
                            let columns = layout(ui, queue, true, peers, Sort::Name, &translate);
                            let has = |sort| columns.iter().any(|c| c.0 == sort);
                            assert_eq!(has(Sort::Queue), queue);
                            assert_eq!(has(Sort::Seeds), peers);
                            assert_eq!(has(Sort::Leeches), peers);
                            let name = columns[0].2;
                            assert!(name >= MIN_NAME, "name width {name} at {width}");
                            assert!(has(Sort::Size) || name < MIN_NAME + 82.);
                            assert!(!has(Sort::Rate) || has(Sort::Size));
                            assert!(!has(Sort::Remaining) || has(Sort::Rate));
                            if width == 1200. { assert!(has(Sort::Remaining)); }
                        }
                    });
                });
            }
        }
    }
}
