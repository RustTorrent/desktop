use super::*;
use crate::shell_open::OpenItem;

mod name;

pub(super) fn header(ui: &mut Ui, library: &mut LibraryUi, dialog: &mut Dialog, caption: &str) {
    if !matches!(dialog, Dialog::Import(_)) {
        return review_header(ui, library, dialog, caption);
    }
    // Keep the review queue next to the title. Arrivals cannot move the
    // selector, and the file table keeps its full height in small windows.
    let size = vec2(ui.available_width(), CONTROL_HEIGHT);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Min), |ui| {
        if let Dialog::Import(import) = dialog {
            transfer_limits::goal::import_choice(ui, &mut import.auto_pause, !library.busy);
        }
        let slot = vec2(ui.available_width().max(1.), CONTROL_HEIGHT);
        ui.allocate_ui_with_layout(slot, Layout::top_down(Align::Min), |ui| {
            ui.set_width(slot.x);
            review_header(ui, library, dialog, caption);
        });
    });
}

fn review_header(ui: &mut Ui, library: &mut LibraryUi, dialog: &Dialog, caption: &str) {
    let count = library.waiting_import_count();
    if count == 0 {
        review_title(ui, dialog, caption);
        return;
    }

    let size = vec2(ui.available_width(), CONTROL_HEIGHT);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Min), |ui| {
        let label = tf("{0} en espera", &[&count]);
        let mut skipped = None;
        let button = if matches!(dialog, Dialog::Import(_)) {
            inline_menu_anchor(ui, &label, 9.)
        } else {
            menu_anchor(ui, &label, 9.)
        };
        let frame_width = Frame::popup(ui.style()).total_margin().sum().x;
        let width = (button.rect.right() - ui.max_rect().left() - frame_width).clamp(1., 368.);
        egui::Popup::menu(&button).align(egui::emath::RectAlign::BOTTOM_END).show(|ui| {
            ui.set_width(width);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.label(RichText::new(tr("Pendientes de revisión")).strong());
                ui.separator();
                let line = ui.text_style_height(&egui::TextStyle::Body);
                let row_height = (2. * line + 6.).max(CONTROL_HEIGHT);
                let height = (ui.ctx().screen_rect().height() - 100.).clamp(row_height, 6. * (row_height + ui.spacing().item_spacing.y));
                ScrollArea::vertical().id_salt("documentos-pendientes").max_height(height).show_rows(ui, row_height, count, |ui, range| {
                    for pos in range {
                        let item = &library.queue[pos].0;
                        if ui.push_id(item, |ui| row(ui, item, pos + 1, row_height)).inner {
                            skipped = Some(item.clone());
                            ui.close();
                        }
                    }
                });
            });
        });
        if let Some(item) = skipped {
            library.remove_waiting_import(&item);
            if library.waiting_import_count() > 0 {
                button.request_focus();
            }
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }

        // Place the title in the space left by the actual translated button.
        // A new arrival leaves the window controls and the form at the same edges.
        let left = vec2(ui.available_width().max(1.), CONTROL_HEIGHT);
        ui.allocate_ui_with_layout(left, Layout::top_down(Align::Min), |ui| {
            ui.set_width(left.x);
            review_title(ui, dialog, caption);
        });
    });
}

fn review_title(ui: &mut Ui, dialog: &Dialog, caption: &str) {
    let colors = Palette::of(ui);
    if let Dialog::Import(import) = dialog {
        ui.label(RichText::new(caption).size(13.).color(colors.secondary));
        ui.add(egui::Label::new(RichText::new(&import.title).size(20.).strong().color(colors.ink)).truncate())
            .on_hover_text(&import.title);
        return;
    }

    let font = FontId::proportional(20.);
    let full = ui.painter().layout_no_wrap(caption.to_owned(), font, colors.ink);
    let compact = matches!(dialog, Dialog::Duplicate(_)) && full.size().x > ui.available_width();
    let visible = if compact { tr("Torrent duplicado") } else { caption };
    ui.add_space(((CONTROL_HEIGHT - full.size().y) * 0.5).max(0.));
    let heading = ui.add(egui::Label::new(RichText::new(visible).heading().size(20.).color(colors.ink)).wrap());
    if compact {
        ui.ctx().accesskit_node_builder(heading.id, |node| node.set_label(caption));
        heading.on_hover_text(caption);
    }
}

fn row(ui: &mut Ui, item: &OpenItem, position: usize, height: f32) -> bool {
    let (title, detail) = name::describe(item);
    let colors = Palette::of(ui);
    let mut skipped = false;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), height), Layout::right_to_left(Align::Center), |ui| {
        let action = tf("Omitir {0}", &[&title]);
        let button = ui.add(egui::Button::new(tr("Omitir")).min_size(vec2(0., CONTROL_HEIGHT)));
        ui.ctx().accesskit_node_builder(button.id, |node| {
            node.set_label(action.as_str());
            node.set_description(detail.as_str());
        });
        skipped = button.on_hover_text(action).clicked();
        ui.allocate_ui_with_layout(ui.available_size_before_wrap(), Layout::left_to_right(Align::Center), |ui| {
            let number = RichText::new(position.to_string()).color(colors.secondary).size(12.);
            ui.add_sized(vec2(24., height), egui::Label::new(number).halign(Align::Center));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                let title_width = ui.available_width();
                let short_title = middle_ellipsis(ui, &title, &egui::TextStyle::Body.resolve(ui.style()), title_width);
                let label = ui.add(egui::Label::new(RichText::new(short_title).color(colors.ink)).truncate());
                ui.ctx().accesskit_node_builder(label.id, |node| node.set_label(title.as_str()));
                label.on_hover_text(&title);
                let short_detail = middle_ellipsis(ui, &detail, &FontId::proportional(12.), title_width);
                let label = ui.add(egui::Label::new(RichText::new(short_detail).color(colors.secondary).size(12.)).truncate());
                ui.ctx().accesskit_node_builder(label.id, |node| node.set_label(detail.as_str()));
                label.on_hover_text(&detail);
            });
        });
    });
    skipped
}
