use super::*;
use crate::library_ui::manifest::natural_cmp;
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(super) enum Column {
    #[default]
    Name,
    Size,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct FileOrder {
    column: Column,
    descending: bool,
}

impl FileOrder {
    pub(super) fn search_positions(self, tree: &Manifest, files: &[PreviewFile]) -> Vec<usize> {
        // Start in natural path order. Equal sizes and duplicate filenames keep
        // their directory order even when the main sort direction changes.
        let mut positions = tree.files(Entry::Folder(0)).to_vec();
        match self.column {
            Column::Size if self.descending => positions.sort_by_key(|&i| Reverse(files[i].bytes)),
            Column::Size => positions.sort_by_key(|&i| files[i].bytes),
            Column::Name => {
                // A flat torrent already has all of its leaves in filename order.
                if !self.descending && !matches!(tree.children(0).first(), Some(Entry::Folder(_))) {
                    return positions;
                }
                let keys: Vec<_> = (0..files.len())
                    .map(|i| tree.name(Entry::File(i)).to_lowercase()).collect();
                positions.sort_by(|&a, &b| {
                    let order = natural_cmp(&keys[a], &keys[b]);
                    if self.descending { order.reverse() } else { order }
                });
            }
        }
        positions
    }
}

#[cfg(test)]
mod tests;

impl Selection {
    pub(super) fn children_in_order(&mut self, folder: usize) -> &[Entry] {
        let children = self.tree.children(folder);
        if self.order == FileOrder::default() {
            return children;
        }
        self.ordered_children.entry(folder).or_insert_with(|| {
            let mut rows = children.to_vec();
            let size = |entry: &Entry| match *entry {
                Entry::Folder(id) => self.folders[id].bytes,
                Entry::File(i) => self.files[i].bytes,
            };
            match self.order.column {
                Column::Name => {
                    let first_file = rows.partition_point(|entry| matches!(entry, Entry::Folder(_)));
                    rows[..first_file].reverse();
                    rows[first_file..].reverse();
                }
                Column::Size if self.order.descending => rows.sort_by_key(|entry| Reverse(size(entry))),
                Column::Size => rows.sort_by_key(size),
            }
            rows
        })
    }

    pub(super) fn sort_by(&mut self, column: Column) {
        let descending = if self.order.column == column { !self.order.descending } else { column == Column::Size };
        self.order = FileOrder { column, descending };
        self.ordered_children.clear();
        self.search_order = None;
        self.rebuild();
        self.reset_scroll = true;
    }

    pub(super) fn filtered_selection_description(&self) -> String {
        let count = tf("Selección en esta vista ({0} de {1})", &[&self.matched_checked, &self.visible.len()]);
        format!("{count} · {}", bytes(self.matched_bytes))
    }

    pub(super) fn sort_header(&self, ui: &mut Ui, rect: Rect, column: Column, text_x: f32) -> bool {
        let palette = Palette::of(ui);
        let (title, align) = match column {
            Column::Name => (tr("Nombre"), Align2::LEFT_CENTER),
            Column::Size => (tr("Tamaño"), Align2::RIGHT_CENTER),
        };
        let selected = self.files.len() > 1 && self.order.column == column;
        let color = if selected { palette.oxide } else { palette.secondary };
        let bounds = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).text(
            pos2(text_x, rect.center().y), align, title, FontId::proportional(12.), color,
        );
        let show_summary = column == Column::Name && self.flat_view() && !self.visible.is_empty();
        if show_summary {
            // Keep the arrow's space reserved even when sorting by size.
            let right = rect.right() - 8.;
            let room = right - bounds.right() - 18.;
            let on = self.matched_checked;
            let total = self.visible.len();
            let size = bytes(self.matched_bytes);
            let count = tf("Incluidos · {0}/{1}", &[&on, &total]);
            for label in [format!("{count} · {size}"), format!("{on}/{total} · {size}"), format!("{on}/{total}")] {
                let text = ui.painter().layout_no_wrap(label, FontId::proportional(12.), palette.secondary);
                if text.size().x <= room {
                    let top = pos2(right - text.size().x, rect.center().y - text.size().y * 0.5);
                    ui.painter().galley(top, text, palette.secondary);
                    break;
                }
            }
        }
        if self.files.len() < 2 {
            return false;
        }
        let response = ui.interact(rect, ui.make_persistent_id(("selection-sort", column)), Sense::click());
        let response = if show_summary {
            response.on_hover_text(self.filtered_selection_description())
        } else {
            response
        };
        let label = tf("Ordenar por {0}", &[&title]);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label));
        if selected {
            use egui::accesskit::SortDirection;
            let x = if column == Column::Size { bounds.left() - 6. } else { bounds.right() + 6. };
            let y = rect.center().y;
            let dy = if self.order.descending { 2. } else { -2. };
            ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).add(egui::Shape::convex_polygon(
                vec![pos2(x - 3., y - dy), pos2(x + 3., y - dy), pos2(x, y + dy)], color, Stroke::NONE,
            ));
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_sort_direction(if self.order.descending { SortDirection::Descending } else { SortDirection::Ascending });
            });
        }
        if response.has_focus() {
            ui.painter().rect_stroke(rect.shrink(1.), 2., Stroke::new(1., palette.oxide), egui::StrokeKind::Inside);
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }
}
