use super::*;
use std::num::NonZeroU32;

struct Window<'a> {
    samples: &'a [TrafficSample],
    span: f32,
}

impl<'a> Window<'a> {
    fn new(data: &'a TrafficSnapshot, seconds: u16) -> Self {
        // Let short sessions use the available space without fabricating history.
        let span = (data.uptime_secs as f32).clamp(10., seconds as f32);
        let start = data.samples.partition_point(|v| v.age_secs > span);
        Self { span, samples: &data.samples[start..] }
    }

    fn at(&self, age: f32) -> Option<&TrafficSample> {
        let idx = self.samples.partition_point(|v| v.age_secs > age);
        let nearby = self.samples.get(idx.saturating_sub(1)..self.samples.len().min(idx + 1))?;
        let nearest = nearby.iter().min_by(|a,b| (a.age_secs - age).abs().total_cmp(&(b.age_secs - age).abs()))?;
        // In the live readout allow for the phase of the sampler. A pointer in
        // the middle of a recording gap must never be assigned a made-up zero.
        let tolerance = if age == 0. { TrafficSample::MAX_GAP_SECS } else { 1.25 };
        ((nearest.age_secs - age).abs() <= tolerance).then_some(nearest)
    }

    fn x(&self, rect: Rect, age: f32) -> f32 {
        rect.right() - rect.width() * (age / self.span).clamp(0., 1.)
    }
}

fn elapsed(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn rate(value: u64) -> String {
    format!("{}/s", bytes(value))
}

// None follows the pointer. Some(0) pins the live reading with End until the
// pointer actually moves, even when it was left above an older sample.
pub(super) fn read_cursor(ui: &Ui, graph: &egui::Response, rect: Rect, span: f32, cursor: &mut Option<u32>) -> Option<f32> {
    // Response::clicked reads pointer state on release. Calling it from
    // Ui::input would take egui's context lock twice on a real mouse click.
    let clicked = graph.clicked();
    if clicked { graph.request_focus(); }
    let pointer = ui.input(|i| i.pointer.latest_pos())
        .filter(|&p| (graph.hovered() || graph.dragged()) && rect.contains(p))
        .map(|p| span * (rect.right() - p.x) / rect.width());
    if !graph.has_focus() {
        *cursor = None;
        return pointer;
    }
    ui.memory_mut(|m| m.set_focus_lock_filter(graph.id, egui::EventFilter {
        horizontal_arrows: true, ..Default::default()
    }));
    ui.input(|i| {
        if graph.dragged() || clicked || i.pointer.delta() != egui::Vec2::ZERO {
            *cursor = None;
        }
        for event in &i.events {
            if let egui::Event::Key { key, pressed: true, modifiers, .. } = event
                && !modifiers.command && !modifiers.alt {
                let step = if modifiers.shift { 10 } else { 1 };
                let from = cursor.unwrap_or_else(|| pointer.unwrap_or_default().round() as u32);
                *cursor = Some(match key {
                    Key::ArrowLeft => (from + step).min(span as u32),
                    Key::ArrowRight => from.saturating_sub(step),
                    Key::Home => span as u32,
                    Key::End => 0,
                    _ => continue,
                });
            }
        }
    });
    match *cursor {
        Some(0) => None,
        Some(t) => Some(t as f32),
        None => pointer,
    }
}

pub(super) fn show(
    ui: &mut Ui, data: &TrafficSnapshot, seconds: u16, height: f32,
    limits: [Option<NonZeroU32>; 2], cursor: &mut Option<u32>,
) {
    let window = Window::new(data, seconds);
    let colors = Palette::of(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    let bounds = rect.shrink2(vec2(1., 2.));
    let tracks = Rect::from_min_max(bounds.min, bounds.right_bottom() - vec2(0., 21.));
    let axis = tracks.shrink2(vec2(10., 0.));
    let age = read_cursor(ui, &response, axis, window.span, cursor);
    let sample = window.at(age.unwrap_or_default());
    let time = match age {
        Some(t) => tf("Hace {0}", &[&elapsed(sample.map_or(t, |s| s.age_secs).round() as u32)]),
        None => tr("Ahora").to_owned(),
    };
    let mut description = vec![tr("Actividad por segundo").to_owned(), time.clone()];
    let mut marker = None;
    for (n, (title, color, limit)) in [
        ("Bajada", colors.oxide, limits[0]),
        ("Subida", colors.complete, limits[1]),
    ].into_iter().enumerate() {
        let read = |s: &TrafficSample| if n == 0 { s.download_bps } else { s.upload_bps };
        let peak = window.samples.iter().map(read).max();
        let current = sample.map_or_else(|| "—".to_owned(), |s| rate(read(s)));
        let high = peak.map_or_else(|| "—".to_owned(), rate);
        let limit = limit.map_or_else(|| tr("Sin límite").to_owned(), |bps| {
            format!("{}  {}", tr("Límite"), bandwidth::byte_limit_label(Some(bps)))
        });
        let detail = format!("{}  {high}     ·     {limit}", tr("Pico"));
        let title = tr(title);
        description.push(format!("{title} {current}, {detail}"));
        let lane = tracks.height() / 2.;
        let origin = tracks.left_top() + vec2(0., lane * n as f32);
        let area = Rect::from_min_size(origin + vec2(0., 30.), vec2(tracks.width(), (lane - 34.).max(12.)));
        let label = origin + vec2(1., 15.);
        let font = FontId::proportional(13.);
        ui.painter().text(label, Align2::LEFT_CENTER, title, font, colors.secondary);
        ui.painter().text(label + vec2(82., 0.), Align2::LEFT_CENTER, &current, FontId::proportional(15.), color);
        ui.painter().text(pos2(tracks.right() - 2., label.y), Align2::RIGHT_CENTER,
            &detail, FontId::proportional(12.), colors.secondary);
        ui.painter().rect_filled(area, 4., colors.field);
        let plot = area.shrink2(vec2(10., 6.));
        for index in 0..=4 {
            let x = plot.left() + index as f32 * plot.width() * 0.25;
            ui.painter().vline(x, plot.y_range(), Stroke::new(1., colors.line.gamma_multiply(0.48)));
        }
        if let Some(top) = peak {
            let y = |s: &TrafficSample| plot.bottom() - plot.height() * (read(s) as f64 / top.max(1) as f64) as f32;
            for chunk in window.samples.chunk_by(|a,b| a.age_secs - b.age_secs <= TrafficSample::MAX_GAP_SECS) {
                let line = chunk.iter().map(|s| pos2(window.x(plot, s.age_secs), y(s))).collect::<Vec<_>>();
                paint_trace(ui, line, plot.bottom(), color);
            }
            if let Some(s) = sample {
                let x = window.x(plot, s.age_secs);
                if age.is_some() {
                    ui.painter().vline(x, area.y_range(), Stroke::new(1., colors.secondary));
                }
                ui.painter().circle_filled(pos2(x, y(s)), 3., color);
            }
        }
        if let Some(t) = age {
            marker = Some(window.x(plot, sample.map_or(t, |s| s.age_secs)));
            if sample.is_none() {
                ui.painter().vline(window.x(plot, t), area.y_range(), Stroke::new(1., colors.secondary));
            }
        }
    }
    let font = FontId::proportional(12.);
    let baseline = bounds.bottom() - 8.;
    ui.painter().text(pos2(axis.left(), baseline), Align2::LEFT_CENTER,
        format!("−{}", elapsed(window.span as u32)), font.clone(), colors.secondary);
    ui.painter().text(pos2(axis.right(), baseline), Align2::RIGHT_CENTER, tr("Ahora"), font.clone(), colors.secondary);
    if marker.is_none() && data.received == 0 && data.sent == 0 {
        ui.painter().text(pos2(axis.center().x, baseline), Align2::CENTER_CENTER,
            tr("Sin tráfico en esta sesión"), font.clone(), colors.secondary);
    }
    if let Some(x) = marker {
        let message = if sample.is_none() { format!("{}   ·   {time}", tr("Sin muestras")) } else { time };
        let x = x.clamp(axis.left() + 155., (axis.right() - 155.).max(axis.left() + 155.));
        ui.painter().text(pos2(x, baseline), Align2::CENTER_CENTER, message, font, colors.ink);
    }
    description.push(tr("Usa las flechas para consultar otro instante y Fin para volver al presente.").to_owned());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, description.join(", ")));
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 4., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
    }
    response.on_hover_cursor(egui::CursorIcon::Crosshair);
}

fn paint_trace(ui: &Ui, line: Vec<egui::Pos2>, baseline: f32, color: Color32) {
    if line.len() == 1 {
        ui.painter().circle_filled(line[0], 1.5, color);
        return;
    }
    // A single strip fills under the trace, preserving narrow bursts at 15 min.
    let mut fill = egui::Mesh::default();
    for (i,p) in line.iter().enumerate() {
        fill.colored_vertex(*p, color.linear_multiply(0.22));
        fill.colored_vertex(pos2(p.x, baseline), color.linear_multiply(0.035));
        if i != 0 {
            let j = (i * 2) as u32;
            fill.add_triangle(j-2, j-1, j);
            fill.add_triangle(j, j-1, j+1);
        }
    }
    ui.painter().add(egui::Shape::mesh(fill));
    ui.painter().add(egui::Shape::line(line, Stroke::new(1.65, color)));
}

#[cfg(test)]
#[test]
fn samples_outside_the_range_and_unobserved_seconds_are_missing_not_zero() {
    let mut data = TrafficSnapshot { uptime_secs: 950, ..Default::default() };
    data.samples = [900., 305., 63., 60., 32., 1.].map(|age_secs| TrafficSample {
        age_secs, download_bps: 0, upload_bps: 7,
    }).to_vec();
    for (interval, count) in [(60, 3), (300, 4), (900, 6)] {
        let w = Window::new(&data, interval);
        assert_eq!(w.samples.len(), count);
        assert!(w.at(20.).is_none());
        assert_eq!(w.at(0.).unwrap().download_bps, 0);
        assert_eq!(w.at(32.4).unwrap().upload_bps, 7);
    }
    data.samples.pop();
    assert!(Window::new(&data, 60).at(0.).is_none());
    assert!(Window::new(&TrafficSnapshot::default(), 60).at(0.).is_none());
}
