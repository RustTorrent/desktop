use super::*;
use chrono::{Local, NaiveDate};
use egui::{Galley, Id, Pos2};

const SIDE: f32 = 16.;
const TOP: f32 = 10.;
const TEXT: f32 = SIDE + 26.;
const GAP: f32 = 4.;

pub(super) struct Row {
    pub height: f32,
    title: Arc<Galley>,
    detail: Option<Arc<Galley>>,
    time: Arc<Galley>,
    status: Option<Arc<Galley>>,
    action: Option<(String, Action)>,
    waiting: bool,
}

fn text(ui: &Ui, id: Id, start: Pos2, galley: &Arc<Galley>) -> Response {
    let rect = Rect::from_min_size(start, galley.size());
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), galley.text()));
    ui.painter().galley(start, galley.clone(), Palette::of(ui).ink);
    response
}

impl Row {
    pub(super) fn measure(
        ui: &Ui, width: f32, center: &Notices, notice: &Notice, missing: bool, today: NaiveDate,
    ) -> Self {
        let colors = Palette::of(ui);
        let painter = ui.painter();
        let local = notice.received.with_timezone(&Local);
        let format = if local.date_naive() == today { "%H:%M" } else { "%Y-%m-%d %H:%M" };
        let small = FontId::proportional(12.);
        let time = painter.layout_no_wrap(local.format(format).to_string(), small.clone(), colors.secondary);
        let status = (notice.status == NoticeStatus::Resolved)
            .then(|| painter.layout_no_wrap(tr("Resuelto").into(), small, colors.complete));
        let line = width - TEXT - SIDE;
        let meta = time.size().x + status.as_ref().map_or(0., |s| s.size().x + 10.);
        let title = painter.layout(notice.title.clone(), FontId::proportional(14.), colors.ink, (line - meta - 12.).max(40.));
        let mut description = std::borrow::Cow::Borrowed(notice.name.as_str());
        let mut waiting = false;
        let action = match &notice.source {
            NoticeSource::Torrent(hash) if center.contains_transfer(hash) => {
                description = std::borrow::Cow::Borrowed("");
                Some((notice.name.clone(), Action::Transfer(hash.clone())))
            }
            NoticeSource::Metainfo if notice.status == NoticeStatus::Problem => {
                waiting = !missing;
                missing.then(|| (tr("Ver transferencias afectadas").into(), Action::Missing))
            }
            NoticeSource::Release(url) => Some((tr("Ver versión en GitHub").into(), Action::Release(url.clone()))),
            #[cfg(windows)]
            NoticeSource::Installer | NoticeSource::UpdateSpace if notice.status == NoticeStatus::Problem => {
                Some((tr("Abrir ajustes de actualización").into(), Action::Updates))
            }
            #[cfg(windows)]
            NoticeSource::Bandwidth if notice.status == NoticeStatus::Problem => {
                Some((tr("Configurar límites…").into(), Action::Limits))
            }
            NoticeSource::Torrent(_) => {
                let short = middle_ellipsis(ui, &notice.name, &egui::TextStyle::Body.resolve(ui.style()), line);
                description = std::borrow::Cow::Owned(format!("{}\n{short}", tr("Transferencia no disponible")));
                None
            }
            _ => None,
        };
        let detail = (!description.is_empty()).then(|| painter.layout(
            description.into_owned(), egui::TextStyle::Body.resolve(ui.style()), colors.secondary, line,
        ));
        let height = 2. * TOP + title.size().y
            + detail.as_ref().map_or(0., |d| d.size().y + GAP)
            + if action.is_some() { CONTROL_HEIGHT + 2. } else { 0. };
        Self { height, title, detail, time, status, action, waiting }
    }

    pub(super) fn readable(&self, rect: Rect, visible: Rect) -> bool {
        // Count the message and the destination, never a sliver of the heading.
        // For a message taller than the viewport the reader must reach its end.
        !self.waiting && rect.bottom() - TOP <= visible.bottom() + 0.5
            && (rect.top() + TOP >= visible.top() - 0.5 || rect.height() - 2. * TOP > visible.height())
    }

    pub(super) fn paint(&self, ui: &Ui, id: Id, rect: Rect, notice: &Notice) -> Option<Action> {
        let colors = Palette::of(ui);
        let origin = rect.min + vec2(TEXT, TOP);
        let middle = origin.y + self.title.rows.first().map_or(8., |row| row.height() * 0.5);
        let (glyph, color) = match notice.status {
            NoticeStatus::Problem => (Icon::Warning, colors.oxide),
            NoticeStatus::Resolved => (Icon::Check, colors.complete),
            NoticeStatus::Info if matches!(notice.source, NoticeSource::Torrent(_)) => (Icon::Download, colors.complete),
            NoticeStatus::Info => (Icon::Bell, colors.secondary),
        };
        let symbol = pos2(rect.left() + SIDE + 7., middle);
        icon(ui, Rect::from_center_size(symbol, vec2(16., 16.)), glyph, color);
        if notice.unread {
            ui.painter().circle_filled(pos2(rect.left() + 6., middle), 2.5, colors.oxide);
        }
        text(ui, id.with("title"), origin, &self.title);
        let clock = pos2(rect.right() - SIDE - self.time.size().x, middle - self.time.size().y * 0.5);
        text(ui, id.with("time"), clock, &self.time).on_hover_text_at_pointer(
            notice.received.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        if let Some(status) = &self.status {
            text(ui, id.with("status"), clock - vec2(status.size().x + 10., 0.), status);
        }
        if let Some(detail) = &self.detail {
            text(ui, id.with("detail"), origin + vec2(0., self.title.size().y + GAP), detail);
        }
        let (caption, action) = self.action.as_ref()?;
        let target = Rect::from_min_max(
            pos2(origin.x - TEXT_BUTTON_INSET, rect.bottom() - TOP - CONTROL_HEIGHT),
            pos2(rect.right() - SIDE + 4., rect.bottom() - TOP),
        );
        let button = ui.interact(target, id.with("open"), Sense::click());
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), caption));
        if matches!(action, Action::Transfer(_)) {
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_description(tr("Ver transferencia")));
        }
        highlight(ui, &button);
        let font = egui::TextStyle::Button.resolve(ui.style());
        let label = middle_ellipsis(ui, caption, &font, target.width() - 2. * TEXT_BUTTON_INSET - 18.);
        let y = target.center().y;
        ui.painter().text(pos2(origin.x, y), Align2::LEFT_CENTER, &label, font, colors.oxide);
        let end = pos2(target.right() - 14., y);
        icon(ui, Rect::from_center_size(end, vec2(14., 14.)), Icon::Chevron, colors.oxide);
        if button.gained_focus() { ui.scroll_to_rect(rect, None); }
        let clicked = button.clicked();
        let button = button.on_hover_cursor(egui::CursorIcon::PointingHand);
        if label != *caption { button.on_hover_text(caption.as_str()); }
        clicked.then(|| action.clone())
    }
}
