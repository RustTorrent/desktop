use crate::{engine::scenes::Scene, i18n::tr, player::{Chapter, Chapters}};
use eframe::egui::{self, Color32, LayerId, Order, Rect, Response, Ui, pos2, vec2};

use super::controls::{TEXT, time};

const BUBBLE: Color32 = Color32::from_rgb(39, 37, 35);
const ORIGIN_TICK: Color32 = Color32::from_rgb(245, 241, 235);
const SCENE_TICK: Color32 = Color32::from_rgb(255, 179, 135);
const CHAPTER_TICK: Color32 = Color32::from_rgb(182, 177, 169);

#[cfg(test)]
mod panel_tests;

// The end timestamp represents EOF. The last seekable position is one millisecond earlier.
pub(super) fn seek_target(position: i64, duration: i64) -> i64 {
    position.clamp(0, duration.saturating_sub(1).max(0))
}

#[derive(Clone, Copy, Default)]
enum Gesture {
    #[default]
    Idle,
    Drag { origin: i64, target: i64 },
    Cancelled { pass: u64 },
}

#[derive(Clone, Default)]
pub(super) struct Scrub {
    gesture: Gesture,
    slider_id: Option<egui::Id>,
}

impl Scrub {
    pub(super) fn preview(&self) -> Option<i64> {
        if let Gesture::Drag { target, .. } = self.gesture { Some(target) } else { None }
    }

    pub(super) fn active(&self) -> bool { self.preview().is_some() }

    pub(super) fn owns_pointer(&self, ctx: &egui::Context) -> bool {
        self.active() || (self.slider_id.is_some() && self.slider_id == ctx.dragged_id()
            && ctx.input(|i| i.pointer.primary_down()) && !matches!(self.gesture, Gesture::Cancelled { .. }))
    }

    pub(super) fn cancel(&mut self, ctx: &egui::Context) {
        if self.owns_pointer(ctx) {
            self.gesture = Gesture::Cancelled { pass: ctx.cumulative_pass_nr() };
        }
    }

    fn requested_seek(&self, ui: &Ui, position: i64, duration: i64, step: i64, keys: bool) -> Option<i64> {
        use egui::accesskit::{Action, ActionData};
        let id = self.slider_id?;
        let keys = keys && ui.memory(|memory| memory.has_focus(id));
        ui.input_mut(|input| {
            let mut target = None;
            if keys {
                input.events.retain(|event| {
                    let egui::Event::Key { key, modifiers, pressed: true, .. } = event else { return true };
                    let distance = if modifiers.matches_exact(egui::Modifiers::SHIFT) { 1_000 }
                        else if modifiers.matches_exact(egui::Modifiers::NONE) { step }
                        else { return true };
                    let at = target.unwrap_or(position);
                    let next = match key {
                        egui::Key::ArrowLeft => at.saturating_sub(distance),
                        egui::Key::ArrowRight => at.saturating_add(distance),
                        _ => return true,
                    };
                    target = Some(seek_target(next, duration));
                    false
                });
            }
            // UI Automation can address this node while another window has the foreground.
            input.consume_accesskit_action_requests(id, |request| {
                let at = target.unwrap_or(position);
                let next = match (&request.action, &request.data) {
                    (Action::SetValue, Some(ActionData::NumericValue(ms))) if ms.is_finite() => ms.round() as i64,
                    (Action::SetValue, _) => return true,
                    (Action::Increment, _) => at.saturating_add(step),
                    (Action::Decrement, _) => at.saturating_sub(step),
                    _ => return false,
                };
                target = Some(seek_target(next, duration));
                true
            });
            target
        })
    }
}

// With no header there is a requested time but no fraction to paint or
// expose to Windows. Reserve exactly the same space as the interactive slider.
fn unmeasured_rail(ui: &mut Ui, position: i64) -> Response {
    ui.add_enabled(false, |ui: &mut Ui| {
        ui.horizontal(|ui| {
            let spacing = ui.spacing();
            let height = spacing.interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body));
            let size = vec2(spacing.slider_width, height);
            let rail_height = spacing.slider_rail_height;
            let response = ui.allocate_response(size, egui::Sense::hover());
            let track = Rect::from_center_size(
                response.rect.center(), vec2(response.rect.width(), rail_height),
            );
            let style = ui.visuals().widgets.inactive;
            ui.painter().rect_filled(track, style.corner_radius, style.bg_fill);
            let title = tr("Posición de reproducción");
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, false, title));
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_label(title);
                node.set_description(time(position));
            });
            response
        }).inner
    })
}

pub(super) fn slider(
    ui: &mut Ui, screen: Rect, scrub: &mut Scrub, position: i64, duration: i64, enabled: bool,
    step_ms: i64, scenes: &[Scene], chapters: &Chapters,
) -> (Response, Option<(i64, Option<i32>)>) {
    let (focused, down, pressed, released, other_pointer) = ui.input(|i| (
        i.focused, i.pointer.primary_down(), i.pointer.primary_pressed(), i.pointer.primary_released(),
        i.pointer.any_down() && !i.pointer.primary_down() || i.events.iter().any(|event| {
            matches!(event, egui::Event::PointerButton { button, .. } if *button != egui::PointerButton::Primary)
        }),
    ));
    let enabled = enabled && ui.is_enabled() && duration > 0;
    if !enabled || !focused || other_pointer { scrub.cancel(ui.ctx()); }
    if let Gesture::Cancelled { pass } = scrub.gesture
        && (!down && !released || pressed && pass != ui.ctx().cumulative_pass_nr())
    {
        scrub.gesture = Gesture::Idle;
    }
    if duration <= 0 {
        scrub.slider_id = None;
        return (unmeasured_rail(ui, position), None);
    }
    let keys = focused && !other_pointer && !down && !released && !matches!(scrub.gesture, Gesture::Cancelled { .. });
    let requested = if enabled {
        scrub.requested_seek(ui, position, duration, step_ms, keys)
    } else {
        None
    };
    if requested.is_some() { scrub.cancel(ui.ctx()); }
    let suppressed = !enabled || requested.is_some() || matches!(scrub.gesture, Gesture::Cancelled { .. }) || !focused || other_pointer;
    let mut cursor = requested.or_else(|| scrub.preview()).unwrap_or(position);
    let response = ui.add_enabled(
        enabled,
        egui::Slider::from_get_set(0.0..=duration as f64, |new| {
            if !suppressed && let Some(value) = new { cursor = value as i64; }
            cursor as f64
        }).integer().show_value(false).trailing_fill(true),
    );
    scrub.slider_id = Some(response.id);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Slider, enabled, tr("Posición de reproducción"),
        )
    });
    // egui positions the handle's centre inside the slider rectangle.
    let aspect = match ui.visuals().handle_shape {
        egui::style::HandleShape::Circle => 1.,
        egui::style::HandleShape::Rect { aspect_ratio } => aspect_ratio,
    };
    let travel = response.rect.x_range().shrink(response.rect.height() / 2.5 * aspect);
    if travel.span() <= 0. {
        return (response, None);
    }
    let x_at = |ms: i64| egui::lerp(travel, (ms as f64 / duration as f64) as f32);
    let y = response.rect.center().y;
    let dragging = response.dragged_by(egui::PointerButton::Primary);
    let pointer = if dragging || released {
        response.interact_pointer_pos().or_else(|| ui.ctx().pointer_interact_pos())
    } else { response.hover_pos() };
    // Hit-test only the ticks we actually paint. Close timestamps can share one pixel.
    let pointer_x = pointer.map_or(f32::INFINITY, |p| p.x);
    let mut chapter_hit = None;
    let mut chapter_distance = f32::INFINITY;
    let mut scene_hit = None;
    let mut scene_distance = f32::INFINITY;
    let timed = &chapters.timed;
    let start = |i: usize| chapters.entries[i].start_ms;
    let mut next = timed.partition_point(|&i| start(i) == 0);
    while let Some(&i) = timed.get(next) {
        let ms = start(i);
        if ms >= duration { break; }
        let x = x_at(ms);
        let distance = (x - pointer_x).abs();
        if distance <= 4. && distance < chapter_distance {
            chapter_distance = distance;
            chapter_hit = Some(&chapters.entries[i]);
        }
        ui.painter().line_segment(
            [pos2(x, (y - 6.).max(response.rect.top())), pos2(x, y - 1.5)],
            egui::Stroke::new(1.5, CHAPTER_TICK),
        );
        next += 1;
        // Several short chapters can land on one pixel in a feature-length file.
        if timed.get(next).is_some_and(|&i| x_at(start(i)) < x + 4.) {
            next += timed[next..].partition_point(|&i| x_at(start(i)) < x + 4.);
        }
    }
    let mut last = f32::NEG_INFINITY;
    for scene in scenes.iter().filter(|s| (0..duration).contains(&s.at_ms)) {
        let x = x_at(scene.at_ms);
        if x - last < 2. { continue }
        last = x;
        let distance = (x - pointer_x).abs();
        if distance <= 4. && distance < scene_distance {
            scene_distance = distance;
            scene_hit = Some(scene);
        }
        ui.painter().line_segment(
            [pos2(x, y + 2.), pos2(x, (y + 6.).min(response.rect.bottom()))],
            egui::Stroke::new(2., SCENE_TICK),
        );
    }
    let mut commit = requested.filter(|&at| at != position).map(|at| (at, None));
    if response.enabled() && !suppressed {
        // A native press and release may arrive in one frame. egui only calls
        // it a drag if the primary button was down through a rendered frame.
        let quick_click = pressed && released && response.contains_pointer() && ui.input(|i| {
            i.events.iter().any(|event| matches!(event, egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed: true, ..
            } if response.rect.contains(*pos)))
        });
        let finishing = released && (scrub.active() || quick_click);
        let active = pointer.filter(|_| dragging || finishing);
        let at_pointer = |point: egui::Pos2| {
            let at = |x| f64::from(egui::emath::remap_clamp(x, travel, 0.0..=1.0)) * duration as f64;
            let radius = ui.input(|i| i.aim_radius());
            egui::emath::smart_aim::best_in_range_f64(at(point.x - radius), at(point.x + radius)).round() as i64
        };
        let markers = |point: egui::Pos2| {
            if response.rect.contains(point) {
                if point.y >= y + 1. {
                    return (scene_hit, None);
                }
                if point.y <= y - 1. {
                    return (None, chapter_hit);
                }
            }
            (None, None)
        };
        let target_at = |point| {
            let (scene, chapter) = markers(point);
            let target = seek_target(scene.map(|s| s.at_ms).or_else(|| chapter.map(|c| c.start_ms))
                .unwrap_or_else(|| at_pointer(point)), duration);
            (target, scene, chapter)
        };
        if let Some(point) = active {
            let (target, scene, chapter) = target_at(point);
            cursor = target;
            let origin = if finishing {
                scrub.gesture = Gesture::Idle;
                commit = Some((cursor, chapter.map(|c| c.index)));
                None
            } else {
                let origin = match scrub.gesture {
                    Gesture::Drag { origin, .. } => origin,
                    _ => position.clamp(0, duration),
                };
                scrub.gesture = Gesture::Drag { origin, target: cursor };
                let x = x_at(origin);
                ui.painter().line_segment([pos2(x, y - 4.), pos2(x, y + 4.)], egui::Stroke::new(2., ORIGIN_TICK));
                Some(origin)
            };
            paint_hint(ui, screen, &response, point.x, cursor, scene, chapters.at_time(cursor), origin);
        } else {
            if scrub.active() && (!down || !dragging) { scrub.cancel(ui.ctx()); }
            if !scrub.active() && response.changed() && !down && !released {
                commit = Some((seek_target(cursor, duration), None));
            }
            if let Some(point) = response.hover_pos() {
                let (ms, scene, _) = target_at(point);
                paint_hint(ui, screen, &response, point.x, ms, scene, chapters.at_time(ms), None);
            }
        }
    }
    if released && matches!(scrub.gesture, Gesture::Cancelled { .. }) { scrub.gesture = Gesture::Idle; }
    if let Some(chapter) = chapters.at_time(seek_target(cursor, duration)) {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(chapter.label().as_ref()));
    }
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_numeric_value(cursor as f64);
        node.set_numeric_value_step(step_ms as f64);
    });
    (response, commit)
}

fn paint_hint(ui: &Ui, screen: Rect, slider: &Response, pointer_x: f32, milliseconds: i64, scene: Option<&Scene>, chapter: Option<&Chapter>, origin: Option<i64>) {
    let visible = screen.intersect(ui.clip_rect()).shrink(4.);
    let layer = LayerId::new(Order::Tooltip, slider.id.with("seek-time"));
    let painter = ui.ctx().layer_painter(layer).with_clip_rect(visible);
    let padding = vec2(6., 3.);
    let mut job = egui::text::LayoutJob::simple_singleline(time(milliseconds), egui::FontId::monospace(12.), TEXT);
    if let Some(origin) = origin {
        let delta = milliseconds - origin;
        let sign = if delta < 0 { "−" } else { "+" };
        let magnitude = delta.abs();
        let offset = if (1..1_000).contains(&magnitude) {
            format!("0:00{}{magnitude:03}", crate::i18n::decimal_separator())
        } else {
            time(magnitude)
        };
        job.append(&format!("  {sign}{offset}"), 0.,
            egui::TextFormat::simple(egui::FontId::monospace(12.), CHAPTER_TICK));
    }
    let name = scene.map(|s| if s.name.is_empty() { tr("Escena guardada") } else { s.name.as_str() }.into())
        .or_else(|| chapter.map(Chapter::label));
    if let Some(name) = name {
        job.append(&format!("  {name}"), 0., egui::TextFormat::simple(egui::FontId::proportional(13.), TEXT));
    }
    job.wrap.max_width = (visible.width() - padding.x * 2.).clamp(1., 320.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let label = painter.layout_job(job);
    let size = label.size() + padding * 2.;
    if visible.width() < size.x || visible.height() < size.y {
        return;
    }
    let left = (pointer_x - size.x / 2.).clamp(visible.left(), visible.right() - size.x);
    let top = (slider.rect.top() - size.y - 5.).clamp(visible.top(), visible.bottom() - size.y);
    let bubble = Rect::from_min_size(pos2(left, top), size);
    painter.rect_filled(bubble, 4., BUBBLE);
    painter.rect_stroke(
        bubble, 4., egui::Stroke::new(1., super::controls::LINE), egui::StrokeKind::Inside,
    );
    painter.galley(bubble.min + padding, label, TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, Shape};

    struct Rendered {
        rail: Rect,
        node_id: egui::accesskit::NodeId,
        chapter: Option<String>,
        selected_chapter: Option<i32>,
        commit: Option<i64>,
        accessible_ms: Option<i64>,
        origin: Option<f32>,
        stamp: Option<String>,
        bubble: Option<Rect>,
    }

    fn frame(
        ctx: &egui::Context, screen: Rect, events: Vec<Event>, cursor: &mut i64,
        length: i64, enabled: bool, scenes: &[Scene], chapters: &Chapters,
    ) -> Rendered {
        frame_with_focus(ctx, screen, events, cursor, length, enabled, scenes, chapters, true)
    }

    fn frame_with_focus(
        ctx: &egui::Context, screen: Rect, events: Vec<Event>, cursor: &mut i64,
        length: i64, enabled: bool, scenes: &[Scene], chapters: &Chapters, focused: bool,
    ) -> Rendered {
        let mut rail = Rect::NOTHING;
        let mut selected_chapter = None;
        let mut commit = None;
        let input = egui::RawInput { screen_rect: Some(screen), events, focused, ..Default::default() };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                let bottom = super::super::controls::overlay_edge(ui, screen, false);
                let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(bottom));
                super::super::controls::bar_style(&mut bar);
                bar.spacing_mut().interact_size.y = 14.;
                bar.horizontal(|ui| {
                    ui.spacing_mut().slider_width = ui.available_width();
                    let id = egui::Id::new("test-scrub");
                    let mut scrub = ctx.data(|data| data.get_temp::<Scrub>(id)).unwrap_or_default();
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) { scrub.cancel(ctx); }
                    let (response, seek) = slider(ui, screen, &mut scrub, *cursor, length, enabled, 10_000, scenes, chapters);
                    rail = response.rect;
                    commit = seek.map(|s| s.0);
                    selected_chapter = seek.and_then(|s| s.1);
                    if let Some(at) = scrub.preview().or(commit) { *cursor = at; }
                    ctx.data_mut(|data| data.insert_temp(id, scrub));
                });
            });
        });
        let tree = output.platform_output.accesskit_update.unwrap();
        use egui::accesskit::Role;
        let mut positions = tree.nodes.iter().filter(|(_, node)| node.label() == Some(tr("Posición de reproducción")));
        let (id, node) = positions.next().unwrap();
        assert!(positions.next().is_none());
        assert_eq!(node.role(), if length > 0 { Role::Slider } else { Role::Label });
        assert_eq!(tree.nodes.iter().filter(|(_, n)| n.role() == Role::Slider).count(), usize::from(length > 0));
        let mut result = Rendered {
            rail, node_id: *id, chapter: node.description().map(str::to_owned), selected_chapter,
            commit, accessible_ms: node.numeric_value().map(|ms| ms as i64), origin: None, stamp: None, bubble: None,
        };
        for shape in output.shapes {
            match shape.shape {
                Shape::Text(text) => result.stamp = Some(text.galley.text().to_owned()),
                Shape::LineSegment { points, stroke } if stroke.color == ORIGIN_TICK => result.origin = Some(points[0].x),
                Shape::Rect(rect) if rect.fill == BUBBLE => {
                    assert!(screen.shrink(4.).contains_rect(rect.rect));
                    assert!(shape.clip_rect.contains_rect(rect.rect));
                    result.bubble = Some(rect.rect);
                }
                _ => {}
            }
        }
        result
    }

    fn press(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    #[test]
    fn background_automation_can_seek_without_releasing_a_cancelled_drag() {
        use egui::accesskit::{Action, ActionData, ActionRequest};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 450.));
        let draw = |events, mut position: i64, enabled, focused| {
            frame_with_focus(&ctx, screen, events, &mut position, 72_000, enabled, &[], &Chapters::default(), focused)
        };
        let rail = draw(vec![], 3_000, true, true);
        let point = rail.rail.center();
        let action = |action, data| Event::AccessKitActionRequest(ActionRequest { target: rail.node_id, action, data });
        let set = |at| action(Action::SetValue, Some(ActionData::NumericValue(at)));
        assert!(draw(vec![Event::PointerMoved(point), press(point, true)], 3_000, true, true).origin.is_some());
        let background = draw(vec![Event::WindowFocused(false), set(48_023.)], 3_000, true, false);
        assert_eq!((background.commit, background.accessible_ms), (Some(48_023), Some(48_023)));
        assert!(background.origin.is_none());
        let release = draw(vec![press(point, false)], 48_023, true, false);
        assert_eq!((release.commit, release.accessible_ms), (None, Some(48_023)));
        assert_eq!(draw(vec![action(Action::Increment, None)], 48_023, true, false).commit, Some(58_023));
        assert_eq!(draw(vec![action(Action::Decrement, None)], 58_023, true, false).commit, Some(48_023));

        draw(vec![Event::PointerMoved(point), press(point, true)], 48_023, true, true);
        let simultaneous = draw(vec![press(point, false), set(24_037.)], 48_023, true, true);
        assert_eq!((simultaneous.commit, simultaneous.accessible_ms), (Some(24_037), Some(24_037)));
        assert!(draw(vec![], 24_037, true, true).commit.is_none());
        assert!(draw(vec![set(f64::NAN)], 24_037, true, true).commit.is_none());
        let disabled = draw(vec![set(48_023.)], 24_037, false, false);
        assert_eq!((disabled.commit, disabled.accessible_ms), (None, Some(24_037)));
    }

    #[test]
    fn cancelling_a_marker_drag_shows_the_live_clock_and_release_does_not_seek() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(620., 360.));
        let chapter = Chapter { index: 3, start_ms: 36_000, name: "Harbour".into() };
        let mut chapters = Chapters::default();
        chapters.set_entries(vec![chapter]);
        let draw = |events, position: i64| {
            let mut value = position;
            frame(&ctx, screen, events, &mut value, 72_000, true, &[], &chapters)
        };
        let rail = draw(vec![], 9_000).rail;
        let begin = pos2(rail.left() + rail.width() * 0.7, rail.center().y);
        let mark = rail.center() - vec2(0., 3.);
        let first = draw(vec![Event::PointerMoved(begin), press(begin, true)], 9_000);
        assert!(first.commit.is_none());
        let origin = first.origin.unwrap();
        assert!(origin > rail.left() && origin < rail.center().x);
        let drag = draw(vec![Event::PointerMoved(mark)], 9_900);
        assert_eq!(drag.origin, Some(origin));
        assert_eq!(drag.stamp.as_deref(), Some("0:36  +0:27  Harbour"));
        assert_eq!(drag.accessible_ms, Some(36_000));
        assert!(drag.commit.is_none());
        let escape = Event::Key {
            key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
        };
        let cancelled = draw(vec![escape], 10_300);
        assert_eq!(cancelled.accessible_ms, Some(10_300));
        assert!(cancelled.origin.is_none() && cancelled.bubble.is_none() && cancelled.commit.is_none());
        assert!(draw(vec![Event::PointerMoved(begin)], 10_700).commit.is_none());
        let released = draw(vec![press(begin, false)], 11_000);
        assert_eq!(released.accessible_ms, Some(11_000));
        assert!(released.commit.is_none());
        let down = draw(vec![Event::PointerMoved(mark), press(mark, true)], 11_500);
        assert!(down.commit.is_none());
        let picked = draw(vec![press(mark, false)], 11_800);
        assert_eq!(picked.commit, Some(36_000));
        assert_eq!(picked.selected_chapter, Some(3));
        assert!(draw(vec![], 36_000).commit.is_none());
        let quick = draw(vec![press(mark, true), press(mark, false)], 42_000);
        assert_eq!((quick.commit, quick.selected_chapter), (Some(36_000), Some(3)));
        let accessible = egui::accesskit::ActionRequest {
            target: quick.node_id, action: egui::accesskit::Action::SetValue,
            data: Some(egui::accesskit::ActionData::NumericValue(30_123.)),
        };
        let jump = draw(vec![Event::AccessKitActionRequest(accessible)], 36_000);
        assert_eq!(jump.commit, Some(30_123));
        assert!(jump.selected_chapter.is_none() && jump.origin.is_none());
        let step = |action| Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: quick.node_id, action, data: None,
        });
        use egui::accesskit::Action::{Decrement, Increment};
        assert_eq!(draw(vec![step(Increment)], 30_123).commit, Some(40_123));
        assert_eq!(draw(vec![step(Decrement)], 40_123).commit, Some(30_123));
        assert_eq!(draw(vec![step(Decrement)], 5_001).commit, Some(0));
        assert_eq!(draw(vec![step(Increment)], 70_123).commit, Some(71_999));
        let slider_id = ctx.data(|data| data.get_temp::<Scrub>(egui::Id::new("test-scrub"))).unwrap().slider_id.unwrap();
        ctx.memory_mut(|m| m.request_focus(slider_id));
        let arrow = |key| Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE };
        assert_eq!(draw(vec![arrow(egui::Key::ArrowLeft)], 30_123).commit, Some(20_123));
        assert_eq!(draw(vec![arrow(egui::Key::ArrowRight)], 20_123).commit, Some(30_123));
        let fine = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::SHIFT };
        assert_eq!(draw(vec![fine(egui::Key::ArrowLeft)], 30_123).commit, Some(29_123));
        // Order matters at the start and end of a short file.
        assert_eq!(draw(vec![fine(egui::Key::ArrowLeft), fine(egui::Key::ArrowRight)], 0).commit, Some(1_000));
        assert_eq!(draw(vec![fine(egui::Key::ArrowRight)], 71_680).commit, Some(71_999));
    }

    #[test]
    fn hover_timestamp_matches_actual_seeks_without_moving_the_rail() {
        let duration = 4_385_000;
        for size in [vec2(172., 88.), vec2(925., 580.)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut cursor = 17_000;
            let draw = |events, length, enabled, at: &mut i64| {
                frame(&ctx, screen, events, at, length, enabled, &[], &Chapters::default())
            };
            let initial = draw(vec![], duration, true, &mut cursor);
            assert!(initial.stamp.is_none());
            let rail = initial.rail;
            for fraction in [0.002, 0.18, 0.53, 0.998] {
                let pos = pos2(rail.left() + fraction * rail.width(), rail.center().y);
                let saved = cursor;
                let hover = draw(vec![Event::PointerMoved(pos)], duration, true, &mut cursor);
                assert_eq!(hover.rail, rail);
                assert!(hover.bubble.unwrap().bottom() <= rail.top());
                assert_eq!(cursor, saved, "hover must leave playback alone");
                let down = draw(vec![press(pos, true)], duration, true, &mut cursor);
                let actual = time(seek_target(cursor, duration));
                assert_eq!(hover.stamp.as_deref(), Some(actual.as_str()));
                assert!(down.stamp.unwrap().starts_with(&format!("{actual}  ")));
                assert!(down.commit.is_none());
                draw(vec![press(pos, false)], duration, true, &mut cursor);
            }
            let start = rail.center();
            draw(vec![Event::PointerMoved(start), press(start, true)], duration, true, &mut cursor);
            let edge = pos2(screen.right() + 40., rail.top() - 13.);
            let drag = draw(vec![Event::PointerMoved(edge)], duration, true, &mut cursor);
            assert!(drag.stamp.unwrap().starts_with(&format!("{}  +", time(duration - 1))));
            assert_eq!(drag.rail, rail);
            assert_eq!(cursor, duration - 1);
            draw(vec![press(edge, false)], duration, true, &mut cursor);
            assert!(draw(vec![Event::PointerGone], duration, true, &mut cursor).stamp.is_none());
            let set_position = egui::accesskit::ActionRequest {
                target: initial.node_id,
                action: egui::accesskit::Action::SetValue,
                data: Some(egui::accesskit::ActionData::NumericValue(307_000.)),
            };
            let accessible = draw(vec![Event::AccessKitActionRequest(set_position)], duration, true, &mut cursor);
            assert_eq!(cursor, 307_000);
            assert!(accessible.stamp.is_none());
            assert!(draw(vec![Event::PointerMoved(start)], duration, false, &mut cursor).stamp.is_none());
            let opening = draw(vec![], 0, true, &mut cursor);
            assert_eq!(opening.rail, rail);
            assert!(opening.stamp.is_none() && opening.accessible_ms.is_none() && opening.commit.is_none());
        }
    }

    #[test]
    fn last_pixel_of_a_72_second_movie_previews_its_last_seekable_second() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(565., 320.));
        let mut cursor = 72_000;
        let chapters = Chapters::default();
        let initial = frame(&ctx, screen, vec![], &mut cursor, 72_000, true, &[], &chapters);
        assert_eq!(cursor, 72_000, "an ended movie can still display its full duration");
        let last = pos2(initial.rail.right() - 0.5, initial.rail.center().y);
        let hovered = frame(&ctx, screen, vec![Event::PointerMoved(last)], &mut cursor, 72_000, true, &[], &chapters);
        assert_eq!(hovered.stamp.as_deref(), Some("1:11"));
        let pressed = frame(&ctx, screen, vec![press(last, true)], &mut cursor, 72_000, true, &[], &chapters);
        assert_eq!(seek_target(cursor, 72_000), 71_999);
        let expected = format!("1:11  −0:00{}001", crate::i18n::decimal_separator());
        assert_eq!(pressed.stamp.as_deref(), Some(expected.as_str()));
    }

    #[test]
    fn the_scene_tick_previews_its_name_and_seeks_the_exact_millisecond() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(565., 320.));
        let mut cursor = 0;
        let marks = [Scene { at_ms: 35_129, name: "Puente".to_owned() },
            Scene { at_ms: 35_209, name: "Oculta por el ancho de la barra".to_owned() }];
        let draw = |events, at: &mut i64| frame(&ctx, screen, events, at, 70_258, true, &marks, &Chapters::default());
        let rail = draw(vec![], &mut cursor).rail;
        let x = rail.center().x + 2.;
        let above = pos2(x, rail.center().y);
        let tick = pos2(x, rail.center().y + 3.);
        let ordinary = draw(vec![Event::PointerMoved(above)], &mut cursor);
        assert!(!ordinary.stamp.unwrap().contains("Puente"));
        let hovered = draw(vec![Event::PointerMoved(tick)], &mut cursor);
        assert_eq!(hovered.stamp.as_deref(), Some("0:35  Puente"));
        assert_eq!(hovered.rail, rail);
        assert!(screen.contains_rect(hovered.bubble.unwrap()));
        draw(vec![press(tick, true)], &mut cursor);
        assert_eq!(cursor, 35_129);
        draw(vec![press(tick, false)], &mut cursor);
        assert_eq!(cursor, 35_129);
    }

    #[test]
    fn chapter_and_personal_scene_at_the_same_pixel_have_distinct_targets() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(580., 350.));
        let mut chapters = Chapters::default();
        let item = |index, start_ms, name: &str| Chapter { index, start_ms, name: name.to_owned() };
        chapters.set_entries(vec![item(0, -1, "Unknown"), item(1, 35_129, "Bay"),
            item(2, 5_000, "Port"), item(3, 35_129, "Same offset"), item(4, 60_000, ""),
            item(5, 35_289, "Below the spacing between painted ticks")]);
        assert!(chapters.at_time(4_999).is_none());
        assert_eq!(chapters.at_time(35_129).unwrap().label(), "Bay");
        assert_eq!(chapters.at_time(60_121).unwrap().label(), crate::i18n::tf("Capítulo {0}", &[&5]));
        let scenes = [Scene { at_ms: 35_191, name: "My shot".to_owned() }];
        let mut at = 5_100;
        let draw = |events, at: &mut i64| frame(&ctx, screen, events, at, 70_258, true, &scenes, &chapters);
        let initial = draw(vec![], &mut at);
        assert_eq!(initial.chapter.as_deref(), Some("Port"));
        let top = initial.rail.center() + vec2(1.5, -3.);
        let bottom = initial.rail.center() + vec2(1.5, 3.);
        let hover = draw(vec![Event::PointerMoved(top)], &mut at);
        assert_eq!(hover.stamp.as_deref(), Some("0:35  Bay"));
        assert_eq!(hover.chapter.as_deref(), Some("Port"));
        assert_eq!(at, 5_100);
        let clicked = draw(vec![press(top, true)], &mut at);
        assert_eq!(at, 35_129);
        assert_eq!(clicked.selected_chapter, None);
        assert_eq!(clicked.chapter.as_deref(), Some("Bay"));
        assert_eq!(draw(vec![press(top, false)], &mut at).selected_chapter, Some(1));
        let hover = draw(vec![Event::PointerMoved(bottom)], &mut at);
        assert_eq!(hover.stamp.as_deref(), Some("0:35  My shot"));
        assert_eq!(draw(vec![press(bottom, true)], &mut at).selected_chapter, None);
        assert_eq!(at, 35_191);
        draw(vec![press(bottom, false)], &mut at);
        chapters.set_entries(Vec::new());
        assert!(chapters.at_time(35_129).is_none());
    }
}
