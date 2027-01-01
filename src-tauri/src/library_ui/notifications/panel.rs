use super::*;
use egui::{Response, WidgetInfo, WidgetType};

mod entry;

#[derive(Clone)]
pub(super) enum Action {
    Transfer(String),
    Missing,
    Release(url::Url),
    #[cfg(windows)]
    Updates,
    #[cfg(windows)]
    Limits,
    Close,
}

pub(super) struct View {
    pub can_read: bool,
    pub from_tray: bool,
    pub missing: bool,
}

fn divider(ui: &Ui, rect: Rect) {
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1., Palette::of(ui).line));
}

fn header(ui: &mut Ui, center: &mut Notices) -> bool {
    Frame::NONE.inner_margin(egui::Margin { top: 8, bottom: 3, left: 16, right: 8 }).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        ui.horizontal(|ui| {
            ui.set_min_height(CONTROL_HEIGHT);
            let size = if ui.available_width() < 248. { 14. } else { 18. };
            ui.add(egui::Label::new(RichText::new(tr("Notificaciones")).size(size)).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let close = inspector::glyph_button(ui, Icon::Close, tr("Cerrar notificaciones"), true);
                if !center.history.is_empty() {
                    ui.separator();
                    let archived = center.history.iter().any(|n| n.status != NoticeStatus::Problem);
                    if inspector::glyph_button(ui, Icon::Remove, tr("Borrar avisos anteriores"), archived).clicked() {
                        center.history.retain(|n| n.status == NoticeStatus::Problem);
                    }
                    let unread = center.history.iter().any(|n| n.unread);
                    if inspector::glyph_button(ui, Icon::Check, tr("Marcar todo como leído"), unread).clicked() {
                        for notice in &mut center.history { notice.unread = false; }
                    }
                }
                close.clicked()
            }).inner
        }).inner
    }).inner
}

fn highlight(ui: &Ui, response: &Response) {
    let colors = Palette::of(ui);
    let rect = response.rect.shrink(1.);
    if response.hovered() { ui.painter().rect_filled(rect, 4., colors.hover); }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 4., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
    }
}

fn filters(ui: &mut Ui, center: &Notices, pending: &mut bool) -> Option<usize> {
    let colors = Palette::of(ui);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let labels = [tr("Todos"), tr("Pendientes")];
    let totals = [center.history.len(), center.history.iter().filter(|n| n.status == NoticeStatus::Problem).count()];
    let unread = center.history.iter().filter(|n| n.unread).count();
    let text = match unread {
        0 => tr("Todo leído").to_owned(),
        1 => tr("1 sin leer").to_owned(),
        n => tf("{0} sin leer", &[&n]),
    };
    let (_, bar) = ui.allocate_space(vec2(ui.available_width(), CONTROL_HEIGHT + 3.));
    let line = |label: &str| ui.painter().layout_no_wrap(label.to_owned(), font.clone(), colors.ink);
    let widths = labels.map(|label| line(label).size().x.ceil() + 2. * TEXT_BUTTON_INSET);
    let counter = line(&totals[0].max(99).to_string()).size().x.ceil() + 7.;
    let available = bar.width() - widths.iter().sum::<f32>() - 16.;
    let show_counts = available >= 2. * counter + 110.;
    let mut start = bar.left() + 5.;
    for (index, label) in labels.into_iter().enumerate() {
        let selected = *pending == (index == 1);
        let width = widths[index] + if show_counts { counter } else { 0. };
        let rect = Rect::from_min_size(pos2(start, bar.top()), vec2(width, CONTROL_HEIGHT));
        let button = ui.interact(rect, ui.make_persistent_id(("notice-tab", index)), Sense::click());
        button.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, label));
        ui.ctx().accesskit_node_builder(button.id, |n| n.set_description(totals[index].to_string()));
        highlight(ui, &button);
        let at = pos2(start + TEXT_BUTTON_INSET, rect.center().y);
        let ink = if selected { colors.oxide } else { colors.ink };
        let title = ui.painter().text(at, Align2::LEFT_CENTER, label, font.clone(), ink);
        if show_counts {
            ui.painter().text(pos2(title.right() + 7., at.y), Align2::LEFT_CENTER,
                totals[index], font.clone(), colors.secondary);
        }
        if selected {
            ui.painter().hline((rect.left() + 8.)..=(rect.right() - 8.), bar.bottom() - 2., Stroke::new(2., colors.oxide));
        }
        if button.clicked() { *pending = index == 1; }
        start = rect.right();
    }
    divider(ui, bar);
    let width = (bar.right() - 6. - start).clamp(CONTROL_HEIGHT, 130.);
    let rect = Rect::from_min_size(pos2(bar.right() - 6. - width, bar.top()), vec2(width, CONTROL_HEIGHT));
    let enabled = unread > 0;
    let next = tr("Siguiente sin leer");
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let button = ui.interact(rect, ui.make_persistent_id("next-unread"), sense);
    button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled && ui.is_enabled(), next));
    ui.ctx().accesskit_node_builder(button.id, |n| n.set_description(text.as_str()));
    if enabled { highlight(ui, &button); }
    let end = pos2(rect.right() - 14., rect.center().y);
    if enabled {
        icon(ui, Rect::from_center_size(end, vec2(16., 16.)), Icon::Chevron, colors.oxide);
    }
    let caption = if line(&text).size().x + 32. <= width { text } else { unread.to_string() };
    if line(&caption).size().x + 28. <= width {
        ui.painter().text(end - vec2(if enabled { 12. } else { 0. }, 0.), Align2::RIGHT_CENTER,
            caption, font, if enabled { colors.oxide } else { colors.secondary });
    } else if !enabled {
        icon(ui, Rect::from_center_size(end, vec2(16., 16.)), Icon::Check, colors.secondary);
    }
    if enabled && button.on_hover_text(next).clicked() {
        *pending = false;
        return center.history.iter().position(|notice| notice.unread);
    }
    None
}

fn pages(ui: &mut Ui, page: &mut usize, count: usize) {
    let pages = count.div_ceil(NOTICES_PER_PAGE);
    *page = (*page).min(pages.saturating_sub(1));
    if pages <= 1 { return; }
    ui.horizontal(|ui| {
        ui.add_space(5.);
        let previous = inspector::glyph_button(ui, Icon::ChevronBack, tr("Página anterior"), *page > 0);
        let caption = ui.label(tf("Página {0} de {1}", &[&(*page + 1).to_string(), &pages.to_string()]));
        ui.ctx().accesskit_node_builder(caption.id, |node| node.set_live(egui::accesskit::Live::Polite));
        let next = inspector::glyph_button(ui, Icon::Chevron, tr("Página siguiente"), *page + 1 < pages);
        if previous.clicked() && *page > 0 {
            *page -= 1;
            if *page == 0 && previous.has_focus() { next.request_focus(); }
        } else if next.clicked() && *page + 1 < pages {
            *page += 1;
            if *page + 1 == pages && next.has_focus() { previous.request_focus(); }
        }
    });
}

pub(super) fn show(
    ui: &mut Ui, center: &mut Notices, pending: &mut bool, positions: &mut [usize; 2], view: View,
) -> Option<Action> {
    if header(ui, center) { return Some(Action::Close); }
    let jump = if center.history.is_empty() {
        *pending = false;
        *positions = [0; 2];
        None
    } else {
        filters(ui, center, pending)
    };
    let count = if *pending {
        center.history.iter().filter(|n| n.status == NoticeStatus::Problem).count()
    } else {
        center.history.len()
    };
    let page = &mut positions[usize::from(*pending)];
    if let Some(index) = jump { *page = index / NOTICES_PER_PAGE; }
    pages(ui, page, count);
    if count == 0 {
        Frame::NONE.inner_margin(16).show(ui, |ui| {
            ui.weak(tr(if *pending { "No hay incidencias pendientes." } else { "No hay avisos recientes." }));
        });
        return None;
    }
    let width = ui.available_width();
    let today = chrono::Local::now().date_naive();
    let entries: Vec<_> = center.history.iter().enumerate()
        .filter(|(_, notice)| !*pending || notice.status == NoticeStatus::Problem)
        .skip(*page * NOTICES_PER_PAGE).take(NOTICES_PER_PAGE)
        .map(|(index, n)| (index, entry::Row::measure(ui, width, center, n, view.missing, today)))
        .collect();
    let max = ui.available_height().clamp(32., 392.);
    let mut total = 0.;
    let mut height = 0.;
    let mut target = None;
    for (index, row) in &entries {
        if jump == Some(*index) { target = Some(total); }
        total += row.height;
        if total <= max || height == 0. { height = total.min(max); }
    }
    // A short first entry must not force taller entries into a one-line viewport.
    if total > max && height < 0.72 * max { height = max; }
    let mut scroll = ScrollArea::vertical().id_salt(("avisos", *pending, *page))
        .min_scrolled_height(0.).max_height(height).animated(false);
    if let Some(offset) = target {
        scroll = scroll.vertical_scroll_offset(offset.min((total - height).max(0.)));
    } else if view.from_tray {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    let mut action = None;
    ui.spacing_mut().scroll.floating = true;
    scroll.show_viewport(ui, |ui, viewport| {
        let visible = viewport.translate(ui.min_rect().min.to_vec2()).intersect(ui.clip_rect());
        let mut rows = entries.into_iter().peekable();
        while let Some((index, row)) = rows.next() {
            let notice = &mut center.history[index];
            let (_, rect) = ui.allocate_space(vec2(width, row.height));
            let id = ui.make_persistent_id(("notice", notice.id));
            if let Some(clicked) = row.paint(ui, id, rect, notice) { action = Some(clicked); }
            if rows.peek().is_some() { divider(ui, rect.shrink2(vec2(16., 0.))); }
            if view.can_read && notice.unread && row.readable(rect, visible) {
                notice.unread = false;
                ui.ctx().request_repaint();
            }
        }
    });
    action
}
