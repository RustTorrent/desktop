use super::*;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Sort {
    #[default]
    Name,
    Queue,
    State,
    Progress,
    Category,
    Seeds,
    Leeches,
    Size,
    #[serde(rename = "download")]
    Rate,
    Upload,
    Remaining,
    Received,
    Sent,
    Ratio,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct TransferOrder {
    pub(super) column: Sort,
    pub(super) descending: bool,
}

impl TransferOrder {
    fn reversed(self) -> Self {
        Self { descending: !self.descending, ..self }
    }

    pub(super) fn click(self, column: Sort) -> Self {
        if column == self.column {
            return self.reversed();
        }
        let descending = matches!(column, Sort::Progress | Sort::Seeds | Sort::Leeches
            | Sort::Size | Sort::Rate | Sort::Upload | Sort::Received | Sort::Sent | Sort::Ratio);
        Self { column, descending }
    }
}

impl Sort {
    const ALL: [Self; 14] = [
        Self::Name, Self::Queue, Self::State, Self::Progress, Self::Category,
        Self::Seeds, Self::Leeches, Self::Size, Self::Rate, Self::Upload, Self::Remaining,
        Self::Received, Self::Sent, Self::Ratio,
    ];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Name => "Nombre",
            Self::Queue => "Puesto",
            Self::State => "Estado",
            Self::Progress => "Progreso",
            Self::Category => "Categoría",
            Self::Seeds => "Seeders",
            Self::Leeches => "Leechers",
            Self::Size => "Tamaño",
            Self::Rate => "Bajada",
            Self::Upload => "Subida",
            Self::Remaining => "Restante",
            Self::Received => "Recibido",
            Self::Sent => "Enviado",
            Self::Ratio => "Ratio",
        }
    }

    pub(super) fn enabled(self, queue: bool, categories: bool, peers: bool) -> bool {
        match self {
            Self::Queue => queue,
            Self::Category => categories,
            Self::Seeds | Self::Leeches => peers,
            _ => true,
        }
    }

    // Use the same distinction between a measured zero and a dash for
    // painting, ordering and the group actions that follow the table order.
    pub(super) fn peer_count(self, row: &TorrentRow) -> Option<u32> {
        if !matches!(row.state, "downloading" | "complete") {
            return None;
        }
        match self {
            Self::Seeds => Some(row.seeders),
            Self::Leeches => Some(row.leechers),
            _ => None,
        }
    }
}

// Reversing a column only reverses its known values. A missing queue
// position, peer count or time estimate always follows the last one.
pub(super) fn ranked<T: Ord>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub(super) fn visible_progress(checks: &verification::Checks, row: &TorrentRow) -> u64 {
    checks.paused_checked_bytes(row).unwrap_or(row.progress_bytes)
}

impl LibraryUi {
    // The queue filter and the guide can temporarily show queue positions.
    // Include scope changes made by notifications and the player, too.
    pub(super) fn resolve_transfer_order(&mut self, view: ViewPrefs, queue: bool, categories: bool) {
        if !queue || self.queue_preview.as_ref() != Some(&self.nav.scope) {
            self.queue_preview = None;
        }
        self.order = if self.queue_preview.is_some() {
            TransferOrder { column: Sort::Queue, descending: false }
        } else if view.order.column.enabled(queue, categories, view.peer_columns) {
            view.order
        } else {
            TransferOrder::default()
        };
    }

    pub(super) fn sort_transfer_rows(&self, rows: &mut [&TorrentRow], row_state: impl Fn(&TorrentRow) -> &'static str) {
        let desc = self.order.descending;
        let directed = |cmp: Ordering| if desc { cmp.reverse() } else { cmp };
        let progress = |r: &TorrentRow| progress_fraction(visible_progress(&self.verification, r), r.total_bytes);
        rows.sort_by(|a, b| {
            let order = match self.order.column {
                Sort::Queue => ranked(a.queue_position, b.queue_position, desc)
                    .then_with(|| self.nav.display_name(a).cmp(self.nav.display_name(b))),
                Sort::Name => directed(manifest::natural_cmp(self.nav.display_name(a), self.nav.display_name(b))),
                Sort::Category => ranked(self.nav.category(&a.info_hash), self.nav.category(&b.info_hash), desc),
                Sort::State => directed(row_state(a).cmp(row_state(b))),
                Sort::Progress if a.progress_available != b.progress_available =>
                    b.progress_available.cmp(&a.progress_available),
                Sort::Progress if !a.progress_available => Ordering::Equal,
                Sort::Progress => directed(progress(a).total_cmp(&progress(b))),
                sort @ (Sort::Seeds | Sort::Leeches) => ranked(sort.peer_count(a), sort.peer_count(b), desc),
                Sort::Rate => directed(a.download_bps.cmp(&b.download_bps)),
                Sort::Upload => directed(a.upload_bps.cmp(&b.upload_bps)),
                Sort::Size => directed(a.total_bytes.cmp(&b.total_bytes)),
                Sort::Remaining => ranked(remaining(a), remaining(b), desc),
                Sort::Received => ranked(a.payload.map(|p| p.0), b.payload.map(|p| p.0), desc),
                Sort::Sent => ranked(a.payload.map(|p| p.1), b.payload.map(|p| p.1), desc),
                Sort::Ratio => ranked(a.payload.and_then(activity::ratio_value),
                    b.payload.and_then(activity::ratio_value), desc),
            };
            order.then(a.id.cmp(&b.id))
        });
    }
}

impl TransferOrder {
    pub(super) fn menu(self, ui: &mut Ui, queue: bool, categories: bool, peers: bool) -> Option<Self> {
        use egui::containers::menu::SubMenuButton;
        let mut choice = None;
        let colors = Palette::of(ui);
        let caption = tr("Ordenar por");
        let current = tr(self.column.key());
        let (asc, desc) = (tr("Orden ascendente"), tr("Orden descendente"));
        let (direction, action) = if self.descending { (desc, asc) } else { (asc, desc) };
        ui.label(RichText::new(caption).small().color(colors.secondary));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            ui.spacing_mut().button_padding.x = 10.;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = colors.toolbar;
            let arrow = ui.add_sized(
                vec2(CONTROL_HEIGHT, CONTROL_HEIGHT),
                egui::Button::new("").frame(true),
            );
            let c = arrow.rect.center();
            let y = if self.descending { 5.5 } else { -5.5 };
            let stroke = Stroke::new(1.5, colors.ink);
            ui.painter().vline(c.x, c.y - 5.5..=c.y + 5.5, stroke);
            ui.painter().add(egui::Shape::line(vec![
                c - vec2(5., 0.), c + vec2(0., y), c + vec2(5., 0.),
            ], stroke));
            ui.ctx().accesskit_node_builder(arrow.id, |node| {
                node.set_label(action);
                node.set_description(direction);
            });
            if arrow.on_hover_text(action).clicked() {
                choice = Some(self.reversed());
                ui.close();
            }

            // A submenu shares the open menu stack. A separate ComboBox here
            // would take ownership of the popup and dismiss its parent.
            let button = egui::Button::new(current).frame(true)
                .min_size(vec2(ui.available_width(), CONTROL_HEIGHT))
                .right_text(SubMenuButton::RIGHT_ARROW);
            let (response, _) = SubMenuButton::from_button(button).ui(ui, |ui| {
                ui.set_width(150.);
                ui.spacing_mut().item_spacing.y = 0.;
                ui.spacing_mut().button_padding.x = 10.;
                let options = Sort::ALL.into_iter().filter(|col| col.enabled(queue, categories, peers));
                let available = ui.ctx().screen_rect().height() - Frame::menu(ui.style()).total_margin().sum().y;
                let needs_scroll = options.clone().count() as f32 * CONTROL_HEIGHT > available;
                let choices = |ui: &mut Ui| {
                    for col in options {
                        let button = egui::Button::selectable(self.column == col, tr(col.key()))
                            .min_size(vec2(0., CONTROL_HEIGHT));
                        let response = ui.add(button);
                        if needs_scroll && response.gained_focus() {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            choice = Some(if self.column == col { self } else { self.click(col) });
                            ui.close();
                        }
                    }
                };
                if needs_scroll {
                    ScrollArea::vertical().max_height(available).show(ui, choices);
                } else {
                    choices(ui);
                }
            });
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_label(caption);
                node.set_value(current);
                node.set_description(direction);
            });
        });
        choice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: usize, state: &'static str, count: u32) -> TorrentRow {
        TorrentRow {
            id, info_hash: id.to_string(), name: format!("Part {id}"), state,
            needs_space_review: false, manual_transfer_state: None, queue_position: None,
            progress_available: true, progress_bytes: 0, fetched_bytes: 0, verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
            total_bytes: 1024, download_bps: u64::from(count), upload_bps: u64::from(count),
            peers: 2 * count, seeders: count, leechers: count, unknown_peers: 0,
            error: None, can_locate_folder: false, discovery_hint: None,
        }
    }

    fn ids(rows: &[TorrentRow], sort: Sort, reverse: bool) -> Vec<usize> {
        let mut library = LibraryUi::new();
        library.order = TransferOrder { column: sort, descending: reverse };
        let mut rows: Vec<_> = rows.iter().collect();
        library.sort_transfer_rows(&mut rows, |r| r.state);
        rows.iter().map(|r| r.id).collect()
    }

    #[test]
    fn all_orders_round_trip_without_translated_labels_or_transfer_data() {
        for column in Sort::ALL {
            for descending in [false, true] {
                let order = TransferOrder { column, descending };
                let encoded = serde_json::to_value(order).unwrap();
                assert_eq!(encoded.as_object().unwrap().len(), 2);
                let field = encoded["column"].as_str().unwrap();
                assert!(field.chars().all(|c| c.is_ascii_lowercase()));
                assert_eq!(encoded["descending"], descending);
                let decoded: TransferOrder = serde_json::from_value(encoded).unwrap();
                assert_eq!(decoded, order);
            }
        }
    }

    #[test]
    fn hiding_a_column_restores_the_saved_order_when_it_becomes_available() {
        let mut library = LibraryUi::new();
        for column in [Sort::Queue, Sort::Category, Sort::Seeds, Sort::Leeches] {
            let order = TransferOrder { column, descending: true };
            let mut view = ViewPrefs { order, ..Default::default() };
            library.resolve_transfer_order(view, true, true);
            assert_eq!(library.order, order);
            view.peer_columns = !matches!(column, Sort::Seeds | Sort::Leeches);
            library.resolve_transfer_order(view, column != Sort::Queue, column != Sort::Category);
            assert_eq!(library.order, TransferOrder::default());
            view.peer_columns = true;
            library.resolve_transfer_order(view, true, true);
            assert_eq!(library.order, order);
        }
    }

    #[test]
    fn leaving_a_queue_preview_restores_the_profile_even_after_navigation_outside_the_sidebar() {
        let mut library = LibraryUi::new();
        let view = ViewPrefs {
            order: TransferOrder::default().click(Sort::Upload),
            ..Default::default()
        };
        library.nav.scope = categories::Scope::State(Filter::Queued);
        library.queue_preview = Some(library.nav.scope.clone());
        library.resolve_transfer_order(view, true, false);
        assert_eq!(library.order, TransferOrder { column: Sort::Queue, descending: false });
        library.nav.scope = categories::Scope::default();
        library.resolve_transfer_order(view, true, false);
        assert_eq!(library.order, view.order);
        assert!(library.queue_preview.is_none());

        library.queue_preview = Some(library.nav.scope.clone());
        library.resolve_transfer_order(view, false, false);
        library.resolve_transfer_order(view, true, false);
        assert_eq!(library.order, view.order);
    }

    #[test]
    fn missing_peer_counts_follow_real_zeroes_even_with_stale_statistics() {
        let rows = [
            row(3, "complete", 0), row(4, "downloading", 7), row(1, "queued", 9),
            row(2, "downloading", 0), row(0, "paused", 0),
        ];
        for sort in [Sort::Seeds, Sort::Leeches] {
            assert_eq!(sort.peer_count(&rows[0]), Some(0));
            assert_eq!(sort.peer_count(&rows[2]), None);
            assert_eq!(ids(&rows, sort, false), [2, 3, 4, 0, 1]);
            assert_eq!(ids(&rows, sort, true), [4, 2, 3, 0, 1]);
        }
    }

    #[test]
    fn totals_survive_a_pause_and_rounded_ratios_keep_the_same_ties_in_both_orders() {
        let rows = [
            (5, None), (2, Some((0, 0))), (4, Some((0, u64::MAX))), (0, Some((1000, 0))),
            (3, Some((1000, 1))), (1, Some((4, 2))), (6, Some((1000, 499))),
        ].map(|(id, payload)| {
            let mut row = row(id, "paused", 0);
            row.payload = payload;
            row
        });
        assert_eq!(ids(&rows, Sort::Received, false), [2, 4, 1, 0, 3, 6, 5]);
        assert_eq!(ids(&rows, Sort::Received, true), [0, 3, 6, 1, 2, 4, 5]);
        assert_eq!(ids(&rows, Sort::Sent, false), [0, 2, 3, 1, 6, 4, 5]);
        assert_eq!(ids(&rows, Sort::Sent, true), [4, 6, 1, 3, 0, 2, 5]);
        assert_eq!(ids(&rows, Sort::Ratio, false), [0, 3, 1, 6, 2, 4, 5]);
        assert_eq!(ids(&rows, Sort::Ratio, true), [1, 6, 3, 0, 2, 4, 5]);
        for (row, expected) in rows.iter().zip(["—", "—", "—", "0.00", "<0.01", "0.50", "0.50"]) {
            assert_eq!(transfer_columns::payload_label(Sort::Ratio, row), crate::i18n::decimal(expected));
        }
        assert_eq!(transfer_columns::payload_label(Sort::Sent, &rows[1]), bytes(0));
        assert_eq!(transfer_columns::payload_label(Sort::Received, &rows[0]), "—");
    }

    #[test]
    fn choosing_and_reversing_a_total_restores_only_the_sort_preference() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut view = ViewPrefs { compact: true, peer_columns: false, ..Default::default() };
        for col in [Sort::Received, Sort::Sent, Sort::Ratio] {
            for descending in [true, false] {
                view.order = view.order.click(col);
                view.save(dir.path())?;
                view = ViewPrefs::load(dir.path());
                assert_eq!(view.order, TransferOrder { column: col, descending });
                assert!(view.compact && !view.peer_columns);
                let mut library = LibraryUi::new();
                library.resolve_transfer_order(view, false, false);
                assert_eq!(library.order, view.order);
            }
        }
        Ok(())
    }

    #[test]
    fn compact_view_paints_all_fourteen_choices_and_the_last_row_takes_a_click() {
        use egui::{Event, PointerButton};
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.));
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            let render = |events| {
                let mut input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let mut picked = None;
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let anchor = ui.allocate_rect(
                            Rect::from_min_size(pos2(390., 60.), vec2(72., CONTROL_HEIGHT)), Sense::hover(),
                        );
                        egui::Popup::menu(&anchor).open(true)
                            .align(egui::emath::RectAlign::BOTTOM_END).show(|ui| {
                                ui.set_width(224.);
                                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                                ui.spacing_mut().item_spacing.y = 4.;
                                if let Some(choice) = TransferOrder::default().menu(ui, true, true, true) {
                                    picked = Some(choice);
                                }
                            });
                    });
                });
                let labels: Vec<_> = output.shapes.iter().filter_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else { return None; };
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect(), shape.clip_rect))
                }).collect();
                (labels, picked)
            };
            for _ in 0..3 { render(vec![]); }
            let field = render(vec![]).0.into_iter().find(|item| item.0 == tr("Nombre")).unwrap().1;
            for _ in 0..3 { render(vec![Event::PointerMoved(field.center())]); }
            let labels = render(vec![]).0;
            let mut last: Option<f32> = None;
            for col in Sort::ALL {
                let (_, ink, clip) = labels.iter().find(|(s, rect, _)| s == tr(col.key()) && rect.left() > 462.)
                    .unwrap_or_else(|| panic!("missing {col:?} in compact menu at {scale}x"));
                assert!(clip.intersect(screen).contains_rect(*ink), "{col:?} at {scale}x");
                if let Some(prev) = last {
                    assert!((ink.center().y - prev - CONTROL_HEIGHT).abs() <= 3.);
                }
                last = Some(ink.center().y);
            }
            let pos = labels.iter().find(|item| item.0 == tr("Ratio")).unwrap().1.center();
            for pressed in [true, false] {
                let (_, selected) = render(vec![Event::PointerMoved(pos), Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                }]);
                assert_eq!(selected, (!pressed).then_some(TransferOrder::default().click(Sort::Ratio)));
            }
        }
    }

    #[test]
    fn estimates_require_a_running_transfer_a_rate_and_verified_progress() {
        let mut rows = [
            row(0, "paused", 8), row(1, "downloading", 0), row(2, "downloading", 10),
            row(3, "downloading", 16), row(4, "downloading", 32),
        ];
        rows[2].progress_available = false;
        assert_eq!(ids(&rows, Sort::Remaining, false), [4, 3, 0, 1, 2]);
        assert_eq!(ids(&rows, Sort::Remaining, true), [3, 4, 0, 1, 2]);
        rows[4].upload_bps = 0;
        assert_eq!(ids(&rows, Sort::Upload, true), [3, 2, 0, 1, 4]);
        assert_eq!(ids(&rows, Sort::Upload, false), [1, 4, 0, 2, 3]);
    }

    #[test]
    fn numbered_names_and_sort_actions_follow_the_same_order_in_both_views() {
        let rows = [row(10, "queued", 0), row(2, "paused", 0), row(1, "complete", 0)];
        assert_eq!(ids(&rows, Sort::Name, false), [1, 2, 10]);
        assert_eq!(ids(&rows, Sort::Name, true), [10, 2, 1]);
        let mut order = TransferOrder::default();
        for (sort, reverse) in [
            (Sort::Upload, true), (Sort::Upload, false),
            (Sort::Remaining, false), (Sort::Remaining, true), (Sort::Name, false),
        ] {
            order = order.click(sort);
            assert_eq!((order.column, order.descending), (sort, reverse));
        }
        let available = Sort::ALL.into_iter().filter(|s| s.enabled(false, false, false)).collect::<Vec<_>>();
        assert_eq!(available, [Sort::Name, Sort::State, Sort::Progress, Sort::Size, Sort::Rate,
            Sort::Upload, Sort::Remaining, Sort::Received, Sort::Sent, Sort::Ratio]);
    }
}
