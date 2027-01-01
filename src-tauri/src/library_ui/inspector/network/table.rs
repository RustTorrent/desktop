use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Column {
    Address,
    Client,
    Role,
    Availability,
    Useful,
    ReadPiece,
    Download,
    Upload,
    Activity,
    Received,
    Sent,
    Tracker,
    Protocol,
    Report,
    Seeds,
    Leeches,
    Counts,
}

use Column::*;

impl Column {
    pub(super) fn label(self) -> &'static str {
        tr(match self {
            Address => "Dirección",
            Client => "Cliente",
            Role => "Tipo",
            Availability => "Disponibilidad",
            Useful => "Piezas útiles",
            ReadPiece => "Esta pieza",
            Download => "Bajada",
            Upload => "Subida",
            Activity => "Actividad",
            Received => "Recibido",
            Sent => "Enviado",
            Tracker => "Tracker",
            Protocol => "Protocolo",
            Report => "Último anuncio",
            Seeds => "Seeders",
            Leeches => "Leechers",
            Counts => "Seeders / Leechers",
        })
    }

    fn number(self) -> bool {
        matches!(
            self,
            Availability | Useful | Download | Upload | Activity | Received | Sent | Seeds | Leeches | Counts
        )
    }
}

#[derive(Clone, Copy)]
pub(super) enum TableView {
    Peers { useful_only: bool },
    Playback,
    Trackers,
}

pub(super) enum RowAction {
    FollowPeer(usize),
    EditTracker(usize),
    RetryTracker(usize, std::time::Instant),
}

fn layout(view: TableView, width: f32) -> &'static [(Column, f32)] {
    use TableView::*;
    match (view, width as u32) {
        (Playback, 850..) => &[
            (Address, 24.), (Client, 19.), (ReadPiece, 16.), (Availability, 15.),
            (Download, 13.), (Upload, 13.),
        ],
        (Playback, 580..) => &[(Address, 30.), (ReadPiece, 22.), (Availability, 18.), (Download, 15.), (Upload, 15.)],
        (Playback, _) => &[(Address, 43.), (ReadPiece, 33.), (Download, 24.)],
        (Peers { .. }, 900..) => &[
            (Address, 22.), (Client, 17.), (Role, 11.), (Availability, 15.),
            (Useful, 12.), (Download, 12.), (Upload, 11.),
        ],
        (Peers { .. }, 740..) | (Peers { useful_only: true }, 600..) => &[
            (Address, 31.), (Availability, 21.), (Useful, 16.), (Download, 16.), (Upload, 16.),
        ],
        (Peers { useful_only: true }, 420..) => &[(Address, 38.), (Useful, 22.), (Download, 20.), (Upload, 20.)],
        (Peers { useful_only: true }, _) => &[(Address, 48.), (Useful, 28.), (Download, 24.)],
        (Peers { .. }, 500..) => &[
            (Address, 37.),
            (Availability, 25.),
            (Download, 19.),
            (Upload, 19.),
        ],
        (Peers { .. }, _) => &[(Address, 50.), (Download, 25.), (Upload, 25.)],
        (Trackers, 700..) => &[
            (Tracker, 35.),
            (Protocol, 13.),
            (Report, 28.),
            (Seeds, 12.),
            (Leeches, 12.),
        ],
        (Trackers, 470..) => &[(Tracker, 38.), (Report, 34.), (Seeds, 14.), (Leeches, 14.)],
        (Trackers, _) => &[(Tracker, 38.), (Report, 32.), (Counts, 30.)],
    }
}

pub(super) trait GridRow {
    const DEFAULT_SORT: Option<(Column, bool)> = None;
    fn id(&self) -> egui::Id;
    fn can_follow(&self) -> bool { false }
    fn manual_retry(&self) -> Option<std::time::Instant> { None }
    fn compare(&self, other: &Self, col: Column) -> Ordering;
    fn known(&self, _col: Column) -> bool {
        true
    }
    fn availability_fraction(&self) -> Option<f64> {
        None
    }
    fn matches(&self, query: &str) -> bool;
    fn text(&self, col: Column, columns: &[(Column, f32)]) -> (String, Option<String>);
    fn detail(&self, view: TableView) -> Vec<(Column, String)>;
    fn address(&self) -> &str;
}

fn draw_availability(ui: &Ui, area: Rect, label: Rect, fraction: f64, colors: &Palette) {
    let right = label.left() - 8.;
    let width = (right - area.left() - 8.).min(74.);
    if width < 26. {
        return;
    }
    let track = Rect::from_center_size(
        pos2(right - width * 0.5, area.center().y),
        vec2(width, 4.),
    );
    ui.painter().rect_filled(track, 2., colors.line);
    if fraction > 0. {
        let (fill, color) = if fraction == 1. {
            (width, colors.complete)
        } else {
            ((width * fraction as f32).clamp(1., width - 1.), colors.oxide)
        };
        let filled = Rect::from_min_size(track.min, vec2(fill, track.height()));
        ui.painter().rect_filled(filled, 2., color);
    }
}

#[derive(Default)]
pub(super) struct Sheet {
    pub(super) query: String,
    pub(super) sort: Option<(Column, bool)>,
    pub(super) order: Vec<usize>,
    pub(super) return_focus: Option<egui::Id>,
}

impl Sheet {
    pub(super) fn rebuild_filtered<R: GridRow>(&mut self, data: &[R], mut include: impl FnMut(&R) -> bool) {
        let query = self.query.trim().to_lowercase();
        self.order.clear();
        self.order.extend(data.iter().enumerate().filter_map(|(i, row)| {
            ((query.is_empty() || row.matches(&query)) && include(row)).then_some(i)
        }));
        self.sort_rows(data);
    }

    fn sort_rows<R: GridRow>(&mut self, data: &[R]) {
        self.sort = self.sort.or(R::DEFAULT_SORT);
        if let Some((col, desc)) = self.sort {
            self.order.sort_unstable_by(|&a, &b| {
                let by = |key| {
                    data[b].known(key).cmp(&data[a].known(key)).then_with(|| {
                        let cmp = data[a].compare(&data[b], key);
                        if desc { cmp.reverse() } else { cmp }
                    })
                };
                let cmp = if col == Counts {
                    // Each count is optional, even in the same announce.
                    by(Seeds).then_with(|| by(Leeches))
                } else {
                    by(col)
                };
                cmp.then(a.cmp(&b))
            });
        }
    }

    pub(super) fn search(&mut self, ui: &mut Ui, hint: &str, width: f32, find: &mut bool) -> bool {
        let id = ui.make_persistent_id(hint);
        crate::library_ui::focus_search_if_requested(ui, find, id, &self.query);
        search_field(ui, id, &mut self.query, width, hint).changed()
    }

    pub(super) fn show<R: GridRow>(&mut self, ui: &mut Ui, rows: &[R], view: TableView, empty: impl FnOnce(&mut Ui)) -> Option<RowAction> {
        let colors = Palette::of(ui);
        let width = (ui.available_width() - ui.spacing().scroll.allocated_width()).max(1.);
        let view = match (view, self.sort) {
            (TableView::Peers { .. }, Some((Useful, _))) => TableView::Peers { useful_only: true },
            _ => view,
        };
        let columns = layout(view, width);
        let peer = !matches!(view, TableView::Trackers);
        let returning = self.return_focus.take();
        let target = returning.and_then(|id| self.order.iter().position(|&i| rows[i].id() == id));
        let (_, head) = ui.allocate_space(vec2(width, 28.));
        ui.painter().rect_filled(head, 3., colors.toolbar);
        let mut offset = head.left();
        for &(col, weight) in columns {
            let rect = Rect::from_min_size(
                pos2(offset, head.top()),
                vec2(width * weight / 100., head.height()),
            );
            offset = rect.right();
            let selected = self.sort.filter(|(active, _)| *active == col);
            let right = col.number();
            let mut label = rect;
            if selected.is_some() {
                if right {
                    label.min.x += 8.;
                } else {
                    label.max.x -= 8.;
                }
            }
            let bounds = cell(
                ui,
                label,
                col.label(),
                if selected.is_some() {
                    colors.oxide
                } else {
                    colors.secondary
                },
                12.,
                right,
            );
            if let Some((_, desc)) = selected {
                let x = if right {
                    bounds.left() - 6.
                } else {
                    bounds.right() + 6.
                };
                let y = head.center().y;
                let dy = if desc { 2. } else { -2. };
                ui.painter().add(egui::Shape::convex_polygon(
                    vec![pos2(x - 3., y - dy), pos2(x + 3., y - dy), pos2(x, y + dy)],
                    colors.oxide,
                    Stroke::NONE,
                ));
            }
            let r = ui.interact(
                rect,
                ui.make_persistent_id(("orden-red", col)),
                Sense::click(),
            );
            if returning.is_some() && target.is_none() && col == Address {
                r.request_focus();
            }
            r.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    tf("Ordenar por {0}", &[&col.label()]),
                )
            });
            if let Some((_, desc)) = selected {
                use egui::accesskit::SortDirection;
                ui.ctx().accesskit_node_builder(r.id, |node| {
                    node.set_sort_direction(if desc { SortDirection::Descending } else { SortDirection::Ascending });
                });
            }
            if r.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    3.,
                    Stroke::new(1., colors.oxide),
                    egui::StrokeKind::Inside,
                );
            }
            if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.sort = Some((col, selected.map_or(col.number() || col == ReadPiece, |(_, desc)| !desc)));
                self.sort_rows(rows);
            }
        }
        if self.order.is_empty() {
            ui.add_space(9.);
            empty(ui);
            return None;
        }
        let height = if !peer || !columns.iter().any(|(column, _)| *column == Client) {
            42.
        } else {
            32.
        };
        ui.spacing_mut().item_spacing.y = 0.;
        let mut selected = None;
        let salt = ("filas-red", peer);
        let mut scroll = egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]);
        if let Some(pos) = target {
            let scroll_id = ui.make_persistent_id(egui::Id::new(salt));
            let offset = egui::scroll_area::State::load(ui.ctx(), scroll_id).unwrap_or_default().offset.y;
            let top = pos as f32 * height;
            let bottom = top + height;
            let visible_height = ui.available_height().max(height);
            if top < offset {
                scroll = scroll.vertical_scroll_offset(top);
            } else if bottom > offset + visible_height {
                scroll = scroll.vertical_scroll_offset(bottom - visible_height);
            }
        }
        scroll.show_rows(ui, height, self.order.len(), |ui, range| {
                for pos in range {
                    let index = self.order[pos];
                    let row = &rows[index];
                    let (_, rect) = ui.allocate_space(vec2(width, height));
                    let response =
                        ui.interact(rect, ui.make_persistent_id(row.id()), Sense::click());
                    if Some(pos) == target { response.request_focus(); }
                    let open = egui::Popup::is_id_open(
                        ui.ctx(),
                        egui::Popup::default_response_id(&response),
                    );
                    if response.hovered() || response.has_focus() || open {
                        ui.painter().rect_filled(
                            rect,
                            2.,
                            if open { colors.selected } else { colors.hover },
                        );
                    }
                    ui.painter().hline(
                        rect.x_range(),
                        rect.bottom(),
                        Stroke::new(0.5, colors.line),
                    );
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            rect,
                            2.,
                            Stroke::new(1., colors.oxide),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let mut x = rect.left();
                    for &(col, weight) in columns {
                        let area = Rect::from_min_size(
                            pos2(x, rect.top()),
                            vec2(width * weight / 100., height),
                        );
                        x = area.right();
                        let (main, sub) = row.text(col, columns);
                        let primary = if let Some(sub) = sub {
                            let mid = rect.top() + height * 0.53;
                            cell(
                                ui,
                                Rect::from_min_max(pos2(area.left(), mid - 1.), area.max),
                                &sub,
                                colors.secondary,
                                11.,
                                col.number(),
                            );
                            Rect::from_min_max(area.min, pos2(x, mid))
                        } else {
                            area
                        };
                        let label = cell(ui, primary, &main, colors.ink, 13., col.number());
                        if col == Availability && let Some(fraction) = row.availability_fraction() {
                            draw_availability(ui, primary, label, fraction, &colors);
                        }
                    }
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            row.detail(view)
                                .into_iter()
                                .map(|(c, v)| format!("{} {v}", c.label()))
                                .collect::<Vec<_>>()
                                .join(", "),
                        )
                    });
                    let key_menu = !egui::Popup::is_any_open(ui.ctx()) &&
                        ((ui.memory(|m| m.has_focus(response.id)) &&
                            ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10))) ||
                        ui.input(|i| i.has_accesskit_action_request(response.id, egui::accesskit::Action::ShowContextMenu)));
                    ui.ctx().accesskit_node_builder(response.id, |node| node.add_action(egui::accesskit::Action::ShowContextMenu));
                    let details = |ui: &mut Ui| {
                        ui.set_max_width(360.);
                        if peer {
                            let width = (ui.ctx().screen_rect().width() - 24.).clamp(150., 320.);
                            ui.set_width(width);
                            ui.label(RichText::new(row.address()).strong());
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                                if row.can_follow() {
                                    let follow = ui.button(tr("Seguir conexión"));
                                    if key_menu { follow.request_focus(); }
                                    if follow.clicked() {
                                        selected = Some(RowAction::FollowPeer(index));
                                        ui.close();
                                    }
                                }
                                let copy = ui.button(tr("Copiar dirección"));
                                if key_menu && !row.can_follow() { copy.request_focus(); }
                                if copy.clicked() {
                                    ui.ctx().copy_text(row.address().to_owned());
                                    ui.close();
                                }
                            });
                            ui.separator();
                            let max_height = (ui.ctx().screen_rect().height() - 115.).clamp(42., 260.);
                            egui::ScrollArea::vertical()
                                .id_salt(("detalles-par", row.id()))
                                .min_scrolled_height(max_height)
                                .max_height(max_height)
                                .show(ui, |ui| {
                                    egui::Grid::new(("datos-par", row.id())).spacing(vec2(14., 3.))
                                        .max_col_width((width - 20.) * 0.56)
                                        .show(ui, |ui| {
                                            for (col, value) in row.detail(view) {
                                                if col != Address {
                                                    ui.weak(col.label());
                                                    ui.label(value);
                                                    ui.end_row();
                                                }
                                            }
                                        });
                                });
                            return;
                        }
                        if let Some(action) = super::tracker_view::tracker_popup(ui, row, index, key_menu) {
                            selected = Some(action);
                        }
                    };
                    let mut menu = egui::Popup::menu(&response);
                    if response.secondary_clicked() || key_menu {
                        menu = menu.open_memory(egui::SetOpenCommand::Bool(true));
                    }
                    menu.show(details);
                    response.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            });
        selected
    }
}
