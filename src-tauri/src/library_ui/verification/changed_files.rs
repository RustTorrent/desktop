use super::*;
use crate::{engine::RecheckFileChange, path_search::PathIndex};

#[cfg(test)]
mod tests;

const SEARCH_AT: usize = 8;
const ROW: f32 = 35.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Column {
    #[default]
    Name,
    Lost,
    Recovered,
}

impl Column {
    fn title(self) -> &'static str {
        tr(match self {
            Self::Name => "Nombre",
            Self::Lost => "Ya no verificados",
            Self::Recovered => "Recuperados",
        })
    }
}

struct Content {
    // Detail snapshots keep manifest order but omit padding files. Neither
    // the visible row nor the position in the changes is a torrent file ID.
    rows: Vec<(usize, usize)>,
    paths: Option<PathIndex>,
    visible: Vec<usize>,
}

impl Content {
    fn new(changes: &[RecheckFileChange], files: &[FileRow]) -> Self {
        let by_index: HashMap<_, _> = changes.iter().enumerate().map(|(i, c)| (c.file_index, i)).collect();
        let rows: Vec<_> = files.iter().enumerate().filter_map(|(i, f)| {
            Some((i, *by_index.get(&f.index)?))
        }).collect();
        let paths = (rows.len() >= SEARCH_AT).then(|| {
            PathIndex::new(rows.iter().map(|&(i, _)| files[i].path.as_str()))
        });
        let visible = (0..rows.len()).collect();
        Self { rows, paths, visible }
    }

    fn update(&mut self, query: &str, sort: (Column, bool), changes: &[RecheckFileChange], files: &[FileRow]) {
        self.visible.clear();
        if let Some(paths) = &self.paths && !query.trim().is_empty() {
            self.visible.extend(paths.search(query, 0..self.rows.len()));
        } else {
            self.visible.extend(0..self.rows.len());
        }
        let (column, descending) = sort;
        self.visible.sort_unstable_by(|&a, &b| {
            let (fa, ca) = self.rows[a];
            let (fb, cb) = self.rows[b];
            let names = || natural_cmp(&files[fa].path, &files[fb].path);
            let order = match column {
                Column::Name => names(),
                Column::Lost => changes[ca].lost_bytes.cmp(&changes[cb].lost_bytes),
                Column::Recovered => changes[ca].recovered_bytes.cmp(&changes[cb].recovered_bytes),
            };
            (if descending { order.reverse() } else { order })
                .then_with(names).then_with(|| files[fa].index.cmp(&files[fb].index))
        });
    }
}

#[derive(Default)]
pub(super) struct View {
    pub(super) open: bool,
    content: Option<Content>,
    query: String,
    sort: (Column, bool),
    composing: bool,
    // The offset is only needed if the destination lies outside the visible rows.
    focus: Option<(usize, Option<f32>)>,
}

fn columns(rect: Rect) -> [Rect; 3] {
    let number = (rect.width() * 0.29).min(125.);
    let split = |left, right| Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
    [
        split(rect.left(), rect.right() - 2. * number),
        split(rect.right() - 2. * number, rect.right() - number),
        split(rect.right() - number, rect.right()),
    ]
}

impl View {
    pub(super) fn toggle(&mut self, ui: &mut Ui, count: usize, enabled: bool) {
        let label = tf("Archivos con cambios ({0})", &[&count]);
        let response = ui.add_enabled(enabled, egui::Button::new(label)
            .selected(self.open).min_size(vec2(0., CONTROL_HEIGHT)));
        if response.clicked() {
            self.open = !self.open;
        }
        let hint = tr("Los cambios corresponden a piezas verificadas. Una pieza puede abarcar varios archivos.");
        ui.ctx().accesskit_node_builder(response.id, |node| {
            // Windows exposes TogglePattern for this stateful button.
            use egui::accesskit::Toggled;
            node.set_toggled(if self.open { Toggled::True } else { Toggled::False });
            node.set_description(hint);
        });
        response.on_hover_text(hint);
    }

    pub(super) fn show(&mut self, ui: &mut Ui, changes: &[RecheckFileChange], files: &[FileRow]) -> Option<usize> {
        let mut refresh = self.content.is_none();
        let content = self.content.get_or_insert_with(|| Content::new(changes, files));
        let search_id = ui.make_persistent_id("buscar");
        let mut down = false;
        if content.paths.is_some() {
            down = down_from_search(ui, search_id, &mut self.composing);
            let width = ui.available_width().min(310.);
            refresh |= search_field(ui, search_id, &mut self.query, width, tr("Buscar en los cambios")).changed();
        }
        let colors = Palette::of(ui);
        let width = ui.available_width();
        let (_, head) = ui.allocate_space(vec2(width, 24.));
        ui.painter().rect_filled(head, 2., colors.toolbar);
        for (rect, column) in columns(head).into_iter().zip([Column::Name, Column::Lost, Column::Recovered]) {
            let selected = self.sort.0 == column;
            let title = column.title();
            let r = ui.interact(rect, ui.make_persistent_id(("orden", column as u8)), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tf("Ordenar por {0}", &[&title])));
            if selected {
                ui.ctx().accesskit_node_builder(r.id, |n| n.set_sort_direction(if self.sort.1 {
                    egui::accesskit::SortDirection::Descending
                } else {
                    egui::accesskit::SortDirection::Ascending
                }));
            }
            let label = if selected { format!("{title} {}", if self.sort.1 { "↓" } else { "↑" }) } else { title.to_owned() };
            cell(ui, rect, &label, colors.ink, 12., column != Column::Name);
            if r.has_focus() {
                ui.painter().rect_stroke(rect.shrink(1.), 2., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
            }
            if r.on_hover_text(title).clicked() {
                self.sort = (column, if selected { !self.sort.1 } else { column != Column::Name });
                refresh = true;
            }
        }
        if refresh {
            content.update(&self.query, self.sort, changes, files);
            self.focus = None;
        }
        if content.visible.is_empty() {
            ui.weak(tr("Ningún archivo coincide."));
            return None;
        }
        if down { self.focus = Some((0, Some(0.))); }
        let height = (ui.available_height() * 0.50).clamp(ROW, ROW * 5.);
        let mut scroll = ScrollArea::vertical().id_salt("cambios").auto_shrink([false, true])
            .min_scrolled_height(0.).max_height(height);
        let focus = self.focus.take();
        if let Some((_, Some(offset))) = focus {
            scroll = scroll.vertical_scroll_offset(offset);
        } else if refresh {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut open_file = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            scroll.show_rows(ui, ROW, content.visible.len(), |ui, range| {
                for pos in range {
                    let (f, c) = content.rows[content.visible[pos]];
                    let file = &files[f];
                    let change = &changes[c];
                    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
                    let id = ui.make_persistent_id(("piezas", file.index));
                    let r = ui.interact(rect, id, Sense::click());
                    let label = tf("Ver piezas de {0}", &[&file.path]);
                    let exact = tf("{0} bytes sin verificar · {1} bytes recuperados", &[&change.lost_bytes, &change.recovered_bytes]);
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
                    ui.ctx().accesskit_node_builder(id, |node| node.set_description(exact.as_str()));
                    if focus.is_some_and(|(target, _)| target == pos) { r.request_focus(); }
                    if r.has_focus() {
                        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
                        let last = content.visible.len() - 1;
                        let page = (height / ROW).floor() as usize;
                        let destination = ui.input_mut(|i| [
                            (Key::ArrowUp, pos.saturating_sub(1)), (Key::ArrowDown, (pos + 1).min(last)),
                            (Key::PageUp, pos.saturating_sub(page)), (Key::PageDown, (pos + page).min(last)),
                            (Key::Home, 0), (Key::End, last),
                        ].into_iter().find(|(key, _)| i.consume_key(egui::Modifiers::NONE, *key)).map(|(_, p)| p));
                        if let Some(next) = destination && next != pos {
                            let top = rect.top() + (next as f32 - pos as f32) * ROW;
                            let offset = if top < ui.clip_rect().top() {
                                Some(next as f32 * ROW)
                            } else if top + ROW > ui.clip_rect().bottom() {
                                Some(((next + 1) as f32 * ROW - height).max(0.))
                            } else {
                                None
                            };
                            self.focus = Some((next, offset));
                            ui.ctx().request_discard("focus changed file");
                        }
                        ui.painter().rect_stroke(rect.shrink(1.), 2., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
                    } else if r.hovered() {
                        ui.painter().rect_filled(rect, 2., colors.hover);
                    }
                    let [name, lost, recovered] = columns(rect);
                    if let Some((folder, basename)) = file.path.rsplit_once(['/', '\\']) {
                        let mid = name.center().y;
                        cell(ui, Rect::from_min_max(name.min, pos2(name.right(), mid + 1.)), basename, colors.ink, 13., false);
                        cell(ui, Rect::from_min_max(pos2(name.left(), mid), name.max), folder, colors.secondary, 12., false);
                    } else {
                        cell(ui, name, &file.path, colors.ink, 13., false);
                    }
                    for (rect, count) in [(lost, change.lost_bytes), (recovered, change.recovered_bytes)] {
                        if count > 0 {
                            cell(ui, rect, &bytes(count), colors.ink, 13., true);
                        } else {
                            cell(ui, rect, "–", colors.secondary, 13., true);
                        }
                    }
                    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(0.5, colors.line));
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!("{label}\n{exact}")).clicked()
                    {
                        open_file = Some(file.index);
                    }
                }
            });
        });
        if open_file.is_some() { self.open = false; }
        open_file
    }
}
