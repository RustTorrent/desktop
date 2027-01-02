//! Session-wide activity. Only the bounded, anonymous counters reach this panel.
use super::*;
use crate::engine::{Engine, TrafficSample, TrafficSnapshot};

mod plot;
#[cfg(test)]
mod tests;

const TITLE: &str = "Actividad de la sesión";
const INTERVALS: [(u16, &str); 3] = [(60, "1 min"), (300, "5 min"), (900, "15 min")];

pub(super) fn shortcut(ctx: &Context) -> bool {
    ctx.input_mut(|i| {
        let fresh = i.raw.events.iter().any(|event| matches!(event,
            egui::Event::Key {key: Key::I, pressed: true, repeat: false, modifiers, ..}
            if modifiers.matches_exact(egui::Modifiers::COMMAND)));
        fresh && i.consume_key(egui::Modifiers::COMMAND, Key::I)
    })
}

impl LibraryUi {
    pub(super) fn open_session_activity(&mut self) {
        self.dialog = Some(Dialog::Activity(Panel::default()));
    }
}

// Keep the status strip's existing 26 px height and the rate labels intact.
pub(super) fn status_button(ui: &mut Ui, enabled: bool) -> egui::Response {
    let label = tr(TITLE);
    let r = ui.add_enabled(enabled, egui::Button::new("").min_size(vec2(30., 20.)).frame(false));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), label));
    let colors = Palette::of(ui);
    let c = r.rect.center();
    let points = [(-8., 3.), (-4., -1.), (-1., 1.), (4., -5.), (8., -2.)];
    let color = if r.hovered() || r.has_focus() { colors.oxide } else { colors.secondary };
    ui.painter().add(egui::Shape::line(points.map(|(x,y)| c + vec2(x,y)).to_vec(), Stroke::new(1.65, color)));
    ui.painter().hline(c.x-8. ..= c.x+8., c.y+5., Stroke::new(1., color));
    r.on_hover_text(format!("{label}   Ctrl+I"))
}

#[derive(Default)]
pub(in crate::library_ui) struct Panel {
    range: usize,
    data: TrafficSnapshot,
    sampled: Option<Instant>,
    cursor: Option<u32>,
    alternative: bool,
}

// Sort by the same hundredths we paint. Preserve the distinction between
// a measured zero and a small positive upload shown as <0.01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Ratio {
    Zero,
    BelowPrecision,
    Hundredths(u128),
}

pub(super) fn ratio_value((received, sent): (u64, u64)) -> Option<Ratio> {
    if received == 0 { return None; }
    if sent == 0 { return Some(Ratio::Zero); }
    let scaled = (u128::from(sent) * 100 + u128::from(received) / 2) / u128::from(received);
    Some(if scaled == 0 { Ratio::BelowPrecision } else { Ratio::Hundredths(scaled) })
}

pub(super) fn ratio(received: u64, sent: u64) -> String {
    match ratio_value((received, sent)) {
        None => "—".to_owned(),
        Some(Ratio::Zero) => crate::i18n::decimal("0.00"),
        Some(Ratio::BelowPrecision) => crate::i18n::decimal("<0.01"),
        Some(Ratio::Hundredths(n)) => crate::i18n::decimal(format_args!("{}.{:02}", n / 100, n % 100)),
    }
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

impl Panel {
    pub(in crate::library_ui) fn header(&mut self, ui: &mut Ui, caption: &str, opening: bool) {
        let colors = Palette::of(ui);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let buttons = 3. * 57. + 2. * 4.;
            let title = (ui.available_width() - buttons - 4.).max(0.);
            ui.allocate_ui_with_layout(vec2(title, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                // Allocate the whole title column, even for a short translation.
                // Otherwise the ranges follow the last letter instead of the dock button.
                ui.set_width(title);
                ui.add(egui::Label::new(RichText::new(caption).size(if title < 230. { 17. } else { 20. }).color(colors.ink))
                    .truncate()).on_hover_text(caption);
            });
            let mut choice = self.range;
            for (index, (_, label)) in INTERVALS.into_iter().enumerate() {
                let active = self.range == index;
                let r = ui.add_sized(vec2(57., CONTROL_HEIGHT), egui::Button::new(label).selected(active));
                r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, r.enabled(), active, label));
                if active {
                    let marker = Rect::from_center_size(r.rect.center_bottom() - vec2(0., 4.), vec2(18., 2.));
                    ui.painter().rect_filled(marker, 1., colors.oxide);
                    if opening { r.request_focus(); }
                }
                if r.clicked() { choice = index; }
            }
            if choice != self.range {
                self.range = choice;
                self.cursor = None;
                ui.ctx().request_repaint();
            }
        });
    }

    pub(in crate::library_ui) fn body(&mut self, ui: &mut Ui, engine: &Engine, height: f32) {
        let now = Instant::now();
        if self.sampled.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
            self.data = engine.traffic();
            self.sampled = Some(now);
        }
        let delay = Duration::from_secs(1).saturating_sub(now.duration_since(self.sampled.unwrap_or(now)));
        ui.ctx().request_repaint_after(delay);
        let status = engine.bandwidth_status();
        self.alternative = status.alternative;
        let limits = status.rates();
        self.content(ui, height, [limits.download_bps, limits.upload_bps]);
    }

    fn content(&mut self, ui: &mut Ui, height: f32, limits: [Option<std::num::NonZeroU32>; 2]) {
        let width = ui.available_width();
        let gap = ui.spacing().item_spacing.y;
        let totals = if height >= 260. { 64. } else { 55. };
        let (band, _) = ui.allocate_exact_size(vec2(width, totals), Sense::hover());
        let colors = Palette::of(ui);
        ui.painter().rect_filled(band, 5., colors.toolbar);
        for (index, (label, value, hint)) in [
            ("Recibido", bytes(self.data.received), "Datos recibidos de otros pares, incluidos los reintentos."),
            ("Enviado", bytes(self.data.sent), "Datos enviados a otros pares desde que abriste RustTorrent."),
            ("Ratio", ratio(self.data.received, self.data.sent), "Enviado dividido entre recibido. Sin datos recibidos, el ratio no está definido."),
        ].into_iter().enumerate() {
            let left = band.left() + index as f32 * width / 3.;
            let cell = Rect::from_min_size(pos2(left, band.top()), vec2(width / 3., band.height()));
            if index > 0 {
                ui.painter().vline(left, band.top()+10. ..=band.bottom()-10., Stroke::new(1., colors.line));
            }
            let inner = cell.shrink2(vec2(14., 0.));
            let mut block = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
            block.spacing_mut().item_spacing.y = 1.;
            block.add_space((totals - 41.) / 2.);
            block.label(RichText::new(tr(label)).size(12.).color(colors.secondary)).on_hover_text(tr(hint));
            let size = if inner.width() < 145. { 16. } else { 19. };
            block.add(egui::Label::new(RichText::new(&value).size(size).strong().color(colors.ink)).truncate())
                .on_hover_text(format!("{value}\n{}", tr(hint)));
        }
        let span = INTERVALS[self.range].0;
        plot::show(ui, &self.data, span, (height - totals - gap).max(164.), limits, &mut self.cursor);
    }

    pub(in crate::library_ui) fn footer(&self, ui: &mut Ui) {
        let colors = Palette::of(ui);
        let profile = tr(if self.alternative { "Perfil alternativo" } else { "Perfil normal" });
        ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            let text = format!("{}  {}     ·     {profile}", tr("Duración"), clock(self.data.uptime_secs));
            ui.add(egui::Label::new(RichText::new(text).color(colors.secondary)).truncate())
                .on_hover_text(tr("Datos de todas las transferencias. El historial se borra al salir."));
        });
    }
}
