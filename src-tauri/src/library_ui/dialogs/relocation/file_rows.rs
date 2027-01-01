use super::*;

fn folder_font(ui: &Ui) -> egui::FontId {
    let mut font = egui::TextStyle::Body.resolve(ui.style());
    font.size = (font.size - 1.).max(egui::TextStyle::Small.resolve(ui.style()).size);
    font
}

pub(super) fn height(ui: &Ui, inventory: &Inventory) -> f32 {
    if inventory.has_folders() {
        let lines = ui.text_style_height(&egui::TextStyle::Body) + 2. + ui.fonts(|f| f.row_height(&folder_font(ui)));
        (lines + 8.).max(CONTROL_HEIGHT)
    } else {
        CONTROL_HEIGHT
    }
}

pub(super) fn show(ui: &mut Ui, inventory: &Inventory, file: usize, folder: Option<usize>, height: f32, can_reveal: bool) -> egui::Response {
    let tree = &inventory.tree;
    let entry = Entry::File(file);
    let name = tree.name(entry);
    let (path, len) = &inventory.preview.files[file];
    let full = path.to_str().unwrap();
    let size = bytes(*len);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let visible = rect.intersect(ui.clip_rect());
    let sense = if can_reveal { Sense::click() } else { Sense::focusable_noninteractive() };
    let response = ui.interact(visible, ui.make_persistent_id(("move-inventory-file", file)), sense);
    if !visible.is_positive() { return response; }
    let (kind, description) = if can_reveal {
        (egui::WidgetType::Button, tf("Mostrar en su carpeta · {0}", &[&size]))
    } else {
        (egui::WidgetType::Label, size.clone())
    };
    response.widget_info(|| egui::WidgetInfo::labeled(kind, ui.is_enabled(), full));
    ui.ctx().accesskit_node_builder(response.id, |n| n.set_description(description.as_str()));

    let colors = Palette::of(ui);
    let painter = ui.painter().with_clip_rect(visible);
    if can_reveal && (response.hovered() || response.has_focus()) {
        painter.rect_filled(rect, 3., colors.hover);
    }
    if response.has_focus() {
        painter.rect_stroke(rect, 3., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
    }
    let main = egui::TextStyle::Body.resolve(ui.style());
    let small = folder_font(ui);
    let start = rect.left() + 28.;
    let right = rect.right() - 8.;
    let size_galley = painter.layout_no_wrap(size, main.clone(), colors.secondary);
    let name_room = (right - size_galley.size().x - 12. - start).max(0.);
    let cue_room = (right - start).max(0.);
    let fits = |s: &str| painter.layout_no_wrap(s.to_owned(), small.clone(), colors.secondary).size().x <= cue_room;
    let qualifier = inventory.fit_folder_cue(file, fits).or_else(|| {
        let parent = tree.path(Entry::Folder(tree.parent(entry)));
        let current = folder.map(|id| tree.path(Entry::Folder(id))).unwrap_or("");
        if parent.is_empty() || parent == current { return None; }
        let relative = parent.strip_prefix(current).and_then(|tail| tail.strip_prefix('/')).unwrap_or(parent);
        Some(middle_ellipsis(ui, relative, &small, cue_room))
    });
    let main_height = ui.text_style_height(&egui::TextStyle::Body);
    let small_height = ui.fonts(|fonts| fonts.row_height(&small));
    let first_y = rect.center().y - if qualifier.is_some() { (2. + small_height) * 0.5 } else { 0. };
    let visible_name = middle_ellipsis(ui, name, &main, name_room);
    painter.text(pos2(start, first_y), egui::Align2::LEFT_CENTER, visible_name, main, colors.ink);
    painter.galley(pos2(right - size_galley.size().x, first_y - size_galley.size().y * 0.5), size_galley, colors.secondary);
    if let Some(label) = qualifier {
        let label = middle_ellipsis(ui, &label, &small, cue_room);
        painter.text(pos2(start, first_y + (main_height + small_height) * 0.5 + 2.),
            egui::Align2::LEFT_CENTER, label, small, colors.secondary);
    }
    icon(ui, Rect::from_center_size(pos2(rect.left() + 13., first_y), vec2(16., 16.)), file_icon(name), colors.secondary);
    let response = if can_reveal { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response };
    response.on_hover_text(format!("{full}\n{description}"))
}

#[cfg(test)]
mod tests;
