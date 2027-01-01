use crate::i18n::tr;
use eframe::egui::{
    self, Color32, CornerRadius, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2,
};
use std::time::{Duration, Instant};

#[cfg(test)]
mod visibility_tests;

pub(super) struct Visibility {
    last_activity: Instant,
    last_pointer: Option<Pos2>,
    focus_source: FocusSource,
}

#[derive(Clone, Copy)]
enum FocusSource { Pointer, Keyboard, Accessibility }

impl Default for Visibility {
    fn default() -> Self {
        Self { last_activity: Instant::now(), last_pointer: None, focus_source: FocusSource::Pointer }
    }
}

impl Visibility {
    pub(super) fn observe(&mut self, ctx: &egui::Context, now: Instant) {
        use egui::Event;
        ctx.input(|input| {
            for event in &input.raw.events {
                match event {
                    Event::PointerMoved(pos) => {
                        if self.last_pointer.replace(*pos) == Some(*pos) { continue; }
                        self.focus_source = FocusSource::Pointer;
                    }
                    Event::PointerButton { .. } | Event::MouseWheel { .. } | Event::Touch { .. } => {
                        self.focus_source = FocusSource::Pointer;
                    }
                    Event::PointerGone => { self.last_pointer = None; continue; }
                    Event::Key { key, pressed: true, .. } => {
                        if *key == egui::Key::Tab { self.focus_source = FocusSource::Keyboard; }
                    }
                    Event::AccessKitActionRequest(request) => {
                        if request.action == egui::accesskit::Action::Focus { self.focus_source = FocusSource::Accessibility; }
                    }
                    _ => continue,
                }
                self.last_activity = now;
            }
        });
    }

    pub(super) fn opacity(&mut self, ctx: &egui::Context, now: Instant, can_fade: bool, over_controls: bool) -> f32 {
        const IDLE: Duration = Duration::from_secs(3);
        const FADE: Duration = Duration::from_millis(180);
        // Windows may briefly activate and deactivate a video window without any user input.
        // Narrator's focus still belongs to the requested widget across these notifications.
        let using_focus = match self.focus_source {
            FocusSource::Accessibility => true,
            FocusSource::Keyboard => ctx.input(|i| i.focused),
            FocusSource::Pointer => false,
        };
        let focused_control = using_focus
            && ctx.memory(|m| m.focused().is_some_and(|id| id != super::shortcuts::video_id()));
        if !can_fade || over_controls || focused_control || ctx.input(|i| i.pointer.any_down()) {
            self.last_activity = now;
            return 1.;
        }
        let idle = now.saturating_duration_since(self.last_activity);
        if idle < IDLE {
            ctx.request_repaint_after(IDLE - idle);
            return 1.;
        }
        let fading = idle - IDLE;
        if fading >= FADE { return 0.; }
        ctx.request_repaint();
        1. - fading.as_secs_f32() / FADE.as_secs_f32()
    }

    pub(super) fn focus_picture_if_hidden(&self, ctx: &egui::Context, screen: Rect) {
        // Only change the logical focus inside this viewport. The library can keep the native
        // foreground while a detached player lets go of its last pointer-operated control.
        let video = super::shortcuts::video_id();
        if matches!(self.focus_source, FocusSource::Pointer)
            && let Some(id) = ctx.memory(|m| m.focused()).filter(|id| *id != video)
            && let Some(control) = ctx.read_response(id)
            && [bar_rect(screen, true), bar_rect(screen, false)].iter().any(|bar| bar.contains(control.rect.center()))
        {
            ctx.memory_mut(|m| m.request_focus(video));
        }
    }
}

pub(super) const PANEL: Color32 = Color32::from_rgb(35, 33, 31);
pub(super) const SCREEN: Color32 = Color32::from_rgb(16, 15, 14);
pub(super) const TEXT: Color32 = Color32::from_rgb(246, 242, 235);
pub(super) const MUTED: Color32 = Color32::from_rgb(194, 187, 176);
pub(super) const OXIDE: Color32 = Color32::from_rgb(184, 66, 27);
pub(super) const LINE: Color32 = Color32::from_rgb(71, 65, 58);

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Back,
    Check,
    Play,
    Pause,
    Replay,
    Rewind,
    Advance,
    Speaker,
    Muted,
    Full,
    Detach,
    Dock,
    Pin,
    Dismiss,
    Restore,
    Playlist,
    Edit,
    Remove,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransportAction {
    Play,
    Pause,
    Replay,
}

impl TransportAction {
    pub(crate) fn for_state(state: Option<crate::player::PlayState>, local: bool) -> Option<Self> {
        use crate::player::PlayState;
        match state? {
            PlayState::Opening if !local => None,
            PlayState::Opening | PlayState::Playing | PlayState::Buffering => Some(Self::Pause),
            PlayState::Paused => Some(Self::Play),
            PlayState::Ended | PlayState::Stopped | PlayState::Error => Some(Self::Replay),
        }
    }

    pub(super) fn control(self) -> (Icon, &'static str) {
        match self {
            Self::Play => (Icon::Play, tr("Reproducir (Espacio)")),
            Self::Pause => (Icon::Pause, tr("Pausar (Espacio)")),
            Self::Replay => (Icon::Replay, tr("Volver a reproducir (Espacio)")),
        }
    }
}

#[cfg(test)]
#[test]
fn opening_local_playback_offers_the_pause_command_once_the_decoder_starts() {
    use crate::player::PlayState;
    assert_eq!(TransportAction::for_state(None, true), None);
    assert_eq!(TransportAction::for_state(Some(PlayState::Opening), false), None);
    let pause = TransportAction::for_state(Some(PlayState::Opening), true).unwrap();
    assert_eq!(pause, TransportAction::Pause);
    assert_eq!(pause.control().1, tr("Pausar (Espacio)"));
    let pending = super::decoder::transport_state(&PlayState::Opening, Some(true));
    let resume = TransportAction::for_state(Some(*pending), true).unwrap();
    assert_eq!(resume, TransportAction::Play);
    assert_eq!(resume.control().1, tr("Reproducir (Espacio)"));
}

pub(super) fn palette() -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = OXIDE;
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(53, 49, 45);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(74, 65, 56);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, MUTED);
    visuals
}

pub(super) fn set_style(ui: &mut Ui) {
    let style = ui.style_mut();
    style.visuals = palette();
    style.spacing.item_spacing = vec2(7.0, 5.0);
    style.spacing.button_padding = vec2(9.0, 5.0);
}

pub(super) fn bar_style(ui: &mut Ui) {
    let style = ui.style_mut();
    style.spacing.item_spacing = vec2(3., 1.);
    style.spacing.button_padding = vec2(7., 2.);
    style.spacing.interact_size.y = 28.;
    style.spacing.slider_rail_height = 3.;
    style.visuals.selection.bg_fill = Color32::from_rgb(240, 111, 66);
    style.visuals.widgets.inactive.bg_fill = Color32::from_white_alpha(82);
    style.visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
}

/// Paint a scrim into the existing video rectangle without allocating panel space.
pub(super) fn overlay_edge(ui: &Ui, video: Rect, top: bool) -> Rect {
    let depth = if top { 55. } else { 68. };
    let edge = if top {
        video.top()
    } else {
        video.bottom() - depth
    };
    let rect = Rect::from_min_size(pos2(video.left(), edge), vec2(video.width(), depth));
    let strong = Color32::from_black_alpha(if top { 168 } else { 202 });
    let (a, b) = if top {
        (strong, Color32::TRANSPARENT)
    } else {
        (Color32::TRANSPARENT, strong)
    };
    let mut mesh = egui::Mesh::default();
    for (pos, color) in [
        (rect.left_top(), a),
        (rect.right_top(), a),
        (rect.left_bottom(), b),
        (rect.right_bottom(), b),
    ] {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    ui.painter().add(Shape::mesh(mesh));
    bar_rect(video, top)
}

pub(super) fn bar_rect(video: Rect, top: bool) -> Rect {
    let y = if top {
        video.top() + 4.
    } else {
        video.bottom() - 47.
    };
    Rect::from_min_max(
        pos2(video.left() + 10., y),
        pos2(
            video.right() - 10.,
            if top { y + 32. } else { video.bottom() - 2. },
        ),
    )
}

pub(super) fn icon(ui: &Ui, at: Rect, kind: Icon, ink: Color32) {
    let p = ui.painter();
    let point = |x: f32, y: f32| -> Pos2 {
        pos2(
            at.left() + x * at.width() / 24.0,
            at.top() + y * at.height() / 24.0,
        )
    };
    let stroke = Stroke::new((at.width() / 14.0).clamp(1.4, 3.0), ink);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    let solid = |pts: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(
            pts.iter().map(|&(x, y)| point(x, y)).collect(),
            ink,
            Stroke::NONE,
        ));
    };
    match kind {
        Icon::Edit => {
            line(&[(4., 16.), (16., 4.), (20., 8.), (8., 20.), (3., 21.), (4., 16.)]);
            line(&[(13., 7.), (17., 11.)]);
        }
        Icon::Remove => {
            line(&[(3., 6.), (21., 6.)]);
            line(&[(8., 6.), (8., 3.), (16., 3.), (16., 6.)]);
            line(&[(6., 7.), (7., 21.), (17., 21.), (18., 7.)]);
        }
        Icon::Check => line(&[(3., 12.), (9., 18.), (21., 5.)]),
        Icon::Dismiss => {
            line(&[(6., 6.), (18., 18.)]);
            line(&[(18., 6.), (6., 18.)]);
        }
        Icon::Pin => {
            line(&[(7., 4.), (17., 4.)]);
            line(&[
                (9., 4.),
                (9., 10.),
                (6., 14.),
                (18., 14.),
                (15., 10.),
                (15., 4.),
            ]);
            line(&[(12., 14.), (12., 21.)]);
        }
        Icon::Detach | Icon::Dock => {
            line(&[(12., 5.), (4., 5.), (4., 20.), (19., 20.), (19., 13.)]);
            if matches!(kind, Icon::Detach) {
                line(&[(10., 14.), (21., 3.)]);
                line(&[(14., 3.), (21., 3.), (21., 10.)]);
            } else {
                line(&[(21., 3.), (10., 14.)]);
                line(&[(10., 7.), (10., 14.), (17., 14.)]);
            }
        }
        Icon::Playlist => {
            for y in [5., 12., 19.] {
                p.circle_filled(point(4., y), stroke.width, ink);
                line(&[(9., y), (21., y)]);
            }
        }
        Icon::Back => {
            line(&[(11., 5.), (4., 12.), (11., 19.)]);
            line(&[(4., 12.), (21., 12.)]);
        }
        Icon::Play => solid(&[(7., 3.), (21., 12.), (7., 21.)]),
        Icon::Pause => {
            for x in [6., 14.] {
                p.rect_filled(
                    Rect::from_min_max(point(x, 4.), point(x + 4., 20.)),
                    0.5,
                    ink,
                );
            }
        }
        Icon::Replay => {
            line(&[
                (5., 11.),
                (6., 7.),
                (9., 5.),
                (14., 5.),
                (18., 7.),
                (20., 11.),
                (19., 16.),
                (16., 19.),
                (11., 20.),
                (7., 18.),
            ]);
            line(&[(5., 4.), (5., 11.), (12., 11.)]);
        }
        Icon::Rewind | Icon::Advance => {
            let map = |x| {
                if matches!(kind, Icon::Rewind) {
                    24.0 - x
                } else {
                    x
                }
            };
            for x in [4.5, 12.] {
                line(&[(map(x), 5.), (map(x + 7.), 12.), (map(x), 19.)]);
            }
        }
        Icon::Speaker | Icon::Muted => {
            line(&[
                (3., 9.),
                (7., 9.),
                (12., 4.),
                (12., 20.),
                (7., 15.),
                (3., 15.),
                (3., 9.),
            ]);
            if matches!(kind, Icon::Muted) {
                line(&[(16., 9.), (22., 15.)]);
                line(&[(22., 9.), (16., 15.)]);
            } else {
                line(&[(15., 8.), (17., 10.), (17., 14.), (15., 16.)]);
                line(&[(18., 4.), (21., 8.), (22., 12.), (21., 16.), (18., 20.)]);
            }
        }
        Icon::Full => {
            line(&[(3., 9.), (3., 4.), (9., 4.)]);
            line(&[(15., 4.), (21., 4.), (21., 9.)]);
            line(&[(3., 15.), (3., 20.), (9., 20.)]);
            line(&[(15., 20.), (21., 20.), (21., 15.)]);
        }
        Icon::Restore => {
            line(&[(9., 3.), (9., 9.), (3., 9.)]);
            line(&[(15., 3.), (15., 9.), (21., 9.)]);
            line(&[(9., 21.), (9., 15.), (3., 15.)]);
            line(&[(15., 21.), (15., 15.), (21., 15.)]);
        }
    }
}

pub(super) fn button(ui: &mut Ui, shape: Icon, label: &str, primary: bool) -> Response {
    let size = vec2(32., 30.);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let interactive = response.hovered() || response.has_focus();
    if interactive {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), Color32::from_white_alpha(43));
    }
    if primary && matches!(shape, Icon::Pin | Icon::Dock) {
        ui.painter().hline(
            rect.center().x - 5. ..=rect.center().x + 5.,
            rect.bottom() - 3.,
            Stroke::new(2., TEXT),
        );
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, 4, Stroke::new(1.5, TEXT), egui::StrokeKind::Inside);
    }
    icon(
        ui,
        Rect::from_center_size(rect.center(), Vec2::splat(if primary { 21. } else { 18. })),
        shape,
        if ui.is_enabled() { TEXT } else { LINE },
    );
    response
        .on_hover_text(label)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn playlist_button(ui: &mut Ui, open: bool) -> Response {
    let label = tr("Lista");
    let (rect, response) = ui.allocate_exact_size(vec2(32., 30.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, open, label)
    });
    if open || response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, 5., Color32::from_white_alpha(43));
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, 4., Stroke::new(1.5, TEXT), egui::StrokeKind::Inside);
    }
    icon(
        ui,
        Rect::from_center_size(rect.center(), vec2(18., 18.)),
        Icon::Playlist,
        TEXT,
    );
    response
        .on_hover_text(tr("Lista de reproducción de esta descarga"))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(crate) fn time(ms: i64) -> String {
    let sec = ms.max(0) / 1000;
    if sec >= 3600 {
        format!("{}:{:02}:{:02}", sec / 3600, sec / 60 % 60, sec % 60)
    } else {
        format!("{}:{:02}", sec / 60, sec % 60)
    }
}
