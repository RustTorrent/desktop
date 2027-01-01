use super::*;

const HEADER_TOP: f32 = 14.;
const ROWS_TOP: f32 = HEADER_TOP + CONTROL_HEIGHT + 4.;
const ROW_HEIGHT: f32 = 27.;
const BOTTOM_INSET: f32 = 2.;

impl Selection {
    pub(in crate::library_ui::dialogs) fn outside_preview(&mut self, ui: &mut Ui, room: f32) {
        // Draw only in the unused part of the detached editor. The parent
        // still owns the full spacer and the position of the action footer.
        let origin = ui.next_widget_position();
        let height = room.min(ui.clip_rect().bottom() - origin.y);
        if height < ROWS_TOP + ROW_HEIGHT + BOTTOM_INSET {
            return;
        }
        let Some((count, total)) = self.outside_summary() else { return };
        let slots = ((height - ROWS_TOP - BOTTOM_INSET) / ROW_HEIGHT).floor() as usize;
        let rows = self.outside_rows();
        if rows.is_empty() {
            return;
        }

        let colors = Palette::of(ui);
        let title = tr("Otros incluidos");
        let action = tr("Revisar");
        let amount = bytes(total);
        let line = |text: RichText| {
            egui::WidgetText::from(text).into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body)
        };
        let labels = [
            line(RichText::new(title).strong().color(colors.ink)),
            line(RichText::new(format!("({count}) ·")).color(colors.secondary)),
            line(RichText::new(&amount).color(colors.secondary)),
        ];
        let caption = ui.painter().layout_no_wrap(
            action.to_owned(), egui::TextStyle::Button.resolve(ui.style()), colors.ink,
        );
        let button_width = (caption.size().x + 2. * TEXT_BUTTON_INSET).ceil().max(88.);
        let width = ui.available_width();
        let required = labels.iter().map(|line| line.size().x.ceil()).sum::<f32>()
            + button_width + 3. * ui.spacing().item_spacing.x;
        if width < required {
            return;
        }

        let bounds = Rect::from_min_size(origin, vec2(width, height));
        let mut panel = ui.new_child(egui::UiBuilder::new().id_salt("outside-preview").max_rect(bounds));
        // The focused button paints a stroke beyond its hit rectangle.
        // Keep the footer clipped, with room for the ring at the right edge.
        panel.shrink_clip_rect(bounds.expand2(vec2(3., 0.)));
        panel.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        panel.painter().hline(bounds.x_range(), origin.y + 6., Stroke::new(1., colors.line));
        let header = Rect::from_min_size(origin + vec2(0., HEADER_TOP), vec2(width, CONTROL_HEIGHT));
        let mut heading = panel.new_child(egui::UiBuilder::new()
            .max_rect(header).layout(Layout::left_to_right(Align::Center)));
        for line in labels {
            let label = heading.add(egui::Label::new(line.clone()));
            heading.ctx().accesskit_node_builder(label.id, |node| node.set_label(line.text()));
        }
        let button = egui::Button::new(action).min_size(vec2(button_width, CONTROL_HEIGHT));
        if heading.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(button)).inner.clicked() {
            self.review_outside();
            ui.ctx().request_discard("show included files outside the search results");
            return;
        }

        for (i, &pos) in rows.iter().take(slots.min(3)).enumerate() {
            let top = origin + vec2(0., ROWS_TOP + i as f32 * ROW_HEIGHT);
            let row = Rect::from_min_size(top, vec2(width, ROW_HEIGHT));
            let path = self.tree.path(Entry::File(pos));
            preview_row(&mut panel, row, path, self.files[pos].bytes);
        }
    }
}

fn preview_row(ui: &mut Ui, mut row: Rect, path: &str, size: u64) {
    let colors = Palette::of(ui);
    let glyph = Rect::from_center_size(pos2(row.left() + 17., row.center().y), vec2(16., 16.));
    icon(ui, glyph, file_icon(path), colors.secondary);
    row.min.x += 33.;
    row.max.x -= 14.;
    let mut line = ui.new_child(egui::UiBuilder::new()
        .max_rect(row).layout(Layout::right_to_left(Align::Center)));
    line.shrink_clip_rect(row);
    line.spacing_mut().item_spacing.x = 12.;
    line.label(RichText::new(bytes(size)).size(12.5).color(colors.secondary));
    line.with_layout(Layout::left_to_right(Align::Center), |ui| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let short = middle_ellipsis(ui, path, &font, ui.available_width());
        let label = ui.add(egui::Label::new(RichText::new(short).color(colors.ink)).truncate());
        ui.ctx().accesskit_node_builder(label.id, |node| {
            node.set_label(path);
            node.set_value(path);
        });
        label.on_hover_text(path);
    });
}
