use super::{Command, controls};
use crate::{
    CONTROL_HEIGHT,
    i18n::tr,
    player::{DelayChange, DelayTrack},
};
use eframe::egui::{self, Align, Color32, Layout, RichText, Ui, Vec2, vec2};

#[derive(Default, PartialEq, Eq)]
pub(in crate::watch) enum SyncPanel {
    #[default]
    Closed,
    Opening,
    Active,
    Returning,
}

#[derive(Clone, Copy)]
pub(super) struct Delays {
    pub audio: Option<i64>,
    pub subtitles: Option<i64>,
}

impl SyncPanel {
    pub(in crate::watch) fn active(&self) -> bool {
        matches!(self, Self::Opening | Self::Active)
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, delays: Option<Delays>) -> Option<Command> {
        if let Some(delays) = delays {
            let id = egui::Id::new("track-synchronization");
            let area = egui::Modal::default_area(id)
                .anchor(egui::Align2::CENTER_TOP, vec2(0., 16.));
            let frame = egui::Frame::popup(&ctx.style())
                .inner_margin(egui::Margin::symmetric(16, 12));
            let modal = egui::Modal::new(id)
                .area(area)
                .frame(frame)
                .backdrop_color(Color32::TRANSPARENT)
                .show(ctx, |ui| panel(ui, delays, *self == Self::Opening));
            if !modal.should_close() && !modal.inner.0 {
                *self = Self::Active;
                return modal.inner.1;
            }
        }
        // The menu item that launched the panel no longer exists. Focus
        // Tracks once the transport has been drawn in the next frame.
        *self = Self::Returning;
        ctx.memory_mut(|m| m.stop_text_input());
        ctx.request_repaint();
        None
    }
}

const GAP: f32 = 8.;
const VALUE_WIDTH: f32 = 88.;

fn panel(ui: &mut Ui, delays: Delays, opening: bool) -> (bool, Option<Command>) {
    ui.spacing_mut().item_spacing = Vec2::splat(GAP);
    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
    ui.spacing_mut().button_padding = vec2(5., 4.);
    let measure = |label: &str| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), egui::TextStyle::Button.resolve(ui.style()), Color32::WHITE)
            .size().x.ceil()
    };
    let reset_width = (measure(tr("Restablecer")) + 24.).max(80.);
    let name_width = measure(tr("Subtítulos")).max(measure(tr("Audio"))).max(88.);
    let width = name_width + 2. * CONTROL_HEIGHT + VALUE_WIDTH + reset_width + 4. * GAP;
    ui.set_width(width);
    let close = ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Sincronización")).size(17.).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = ui.add(egui::Button::new("").frame_when_inactive(false)
                .min_size(Vec2::splat(CONTROL_HEIGHT)));
            let label = tr("Cerrar sincronización");
            button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
            let icon = egui::Rect::from_center_size(button.rect.center(), Vec2::splat(20.));
            controls::icon(ui, icon, controls::Icon::Dismiss, ui.style().interact(&button).text_color());
            button.on_hover_text(label).clicked()
        }).inner
    }).inner;
    let audio = row(ui, DelayTrack::Audio, delays.audio, name_width, reset_width, opening);
    let subtitles = row(ui, DelayTrack::Subtitles, delays.subtitles, name_width, reset_width,
        opening && delays.audio.is_none());
    ui.weak(tr("Un valor positivo retrasa la pista."));
    (close, audio.or(subtitles))
}

fn row(ui: &mut Ui, track: DelayTrack, delay: Option<i64>, name_width: f32, reset_width: f32,
    focus: bool) -> Option<Command>
{
    let (heading, earlier, later, reset) = match track {
        DelayTrack::Audio => (
            tr("Audio"), tr("Adelantar el audio 50 ms"), tr("Retrasar el audio 50 ms"),
            tr("Restablecer el desfase del audio"),
        ),
        DelayTrack::Subtitles => (
            tr("Subtítulos"), tr("Adelantar los subtítulos 50 ms"), tr("Retrasar los subtítulos 50 ms"),
            tr("Restablecer el desfase de los subtítulos"),
        ),
    };
    let value = match delay {
        None => "—".to_owned(),
        Some(0) => "0 ms".to_owned(),
        Some(v) => format!("{v:+} ms"),
    };
    ui.horizontal(|ui| {
        if delay.is_none() {
            ui.disable();
        }
        ui.allocate_ui_with_layout(vec2(name_width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center),
            |ui| { ui.set_min_width(name_width); ui.label(heading); });
        let minus = step(ui, earlier, false);
        if focus {
            minus.request_focus();
        }
        // Keep the same font metrics as the track name and reset button.
        // The fixed cell holds the sign and digits without moving the buttons.
        ui.add_sized([VALUE_WIDTH, CONTROL_HEIGHT],
            egui::Label::new(value.as_str()).selectable(false).truncate())
            .on_hover_text(value);
        let plus = step(ui, later, true);
        let clear = action(ui, tr("Restablecer"), reset, reset_width, delay.is_some_and(|v| v != 0));
        let change = if minus.clicked() {
            DelayChange::Earlier
        } else if plus.clicked() {
            DelayChange::Later
        } else if clear.clicked() {
            DelayChange::Reset
        } else {
            return None;
        };
        Some(Command::Delay(track, change))
    }).inner
}

fn step(ui: &mut Ui, label: &str, later: bool) -> egui::Response {
    let button = action(ui, "", label, CONTROL_HEIGHT, true);
    let center = button.rect.center();
    let stroke = egui::Stroke::new(1.5, ui.style().interact(&button).text_color());
    ui.painter().hline(center.x - 5. ..=center.x + 5., center.y, stroke);
    if later {
        ui.painter().vline(center.x, center.y - 5. ..=center.y + 5., stroke);
    }
    button
}

fn action(ui: &mut Ui, text: &str, label: &str, width: f32, enabled: bool) -> egui::Response {
    let button = ui.add_enabled(enabled, egui::Button::new(text).min_size(vec2(width, CONTROL_HEIGHT)));
    button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label));
    button.on_hover_text(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synchronization_keeps_controls_above_captions_and_stable_while_adjusting() {
        for size in [vec2(600., 350.), vec2(889., 541.), vec2(1120., 720.)] {
            for scale in [1., 1.25, 1.5, 2.] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut panel = SyncPanel::Opening;
                let mut draw = |audio, subtitles| {
                    let mut input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    };
                    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap()
                        .native_pixels_per_point = Some(scale);
                    let frame = ctx.run(input, |ctx| {
                        assert!(panel.show(ctx, Some(Delays { audio, subtitles })).is_none());
                    });
                    let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
                    let button = |label: &str| {
                        let node = &nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().1;
                        (node.bounds().unwrap(), node.is_disabled())
                    };
                    [
                        button(tr("Cerrar sincronización")),
                        button(tr("Adelantar el audio 50 ms")),
                        button(tr("Retrasar el audio 50 ms")),
                        button(tr("Restablecer el desfase del audio")),
                        button(tr("Adelantar los subtítulos 50 ms")),
                        button(tr("Retrasar los subtítulos 50 ms")),
                        button(tr("Restablecer el desfase de los subtítulos")),
                    ]
                };
                draw(Some(0), Some(0));
                let zero = draw(Some(0), Some(0));
                let shifted = draw(Some(50), Some(-12300));
                let single = draw(None, Some(50));
                assert!(zero[3].1 && zero[6].1);
                assert!(single[1..4].iter().all(|(_, disabled)| *disabled));
                for (index, (rect, disabled)) in shifted.iter().enumerate() {
                    assert!(!disabled);
                    assert_eq!(*rect, zero[index].0);
                    assert_eq!(*rect, single[index].0);
                    assert!(rect.y1 < f64::from(size.y * 0.65), "{size:?} {scale}: {rect:?}");
                    assert!(rect.x0 > 0. && rect.x1 < f64::from(size.x));
                    assert!((rect.height() - f64::from(CONTROL_HEIGHT)).abs() < 1.);
                    if index > 3 {
                        let above = shifted[index - 3].0;
                        assert_eq!((rect.x0, rect.x1), (above.x0, above.x1));
                        assert!(rect.y0 - above.y1 >= 7.);
                    }
                }
            }
        }
    }

    #[test]
    fn synchronization_returns_to_the_player_if_the_active_track_disappears() {
        let ctx = egui::Context::default();
        let mut panel = SyncPanel::Active;
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(panel.show(ctx, None).is_none());
        });
        assert!(panel == SyncPanel::Returning);
    }
}
