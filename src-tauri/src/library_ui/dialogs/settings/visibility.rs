use eframe::egui;

/// Let a scroll edge take up to half of each vertical inset. This keeps
/// the entire caption and control centred in the remaining space. Keep the
/// original slot for layout, accessibility and revealing keyboard focus.
pub(super) fn padded_surface(slot: egui::Rect, viewport: egui::Rect, inset: f32) -> egui::Rect {
    let mut visible = slot;
    visible.min.y = slot.top().max(viewport.top());
    visible.max.y = slot.bottom().min(viewport.bottom());
    if slot.height() <= viewport.height() && visible.height() >= slot.height() - inset {
        visible
    } else {
        // whole_row hides shorter fragments and handles oversized rows.
        slot
    }
}

/// Keep the layout slot and keyboard target even when a row crosses a scroll
/// edge. Clipping the entire row also excludes its hidden part from pointer
/// hit testing. The normal scroll area still owns wheel, touch and drag motion.
pub(super) fn whole_row<R>(
    ui: &mut egui::Ui,
    area: egui::Rect,
    render: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let viewport = ui.clip_rect();
    let tolerance = 0.5 / ui.ctx().pixels_per_point();
    // Large text can make a single row taller than the available viewport.
    // Keep it readable by scrolling through it in that case.
    if area.height() > viewport.height()
        || (area.top() >= viewport.top() - tolerance && area.bottom() <= viewport.bottom() + tolerance)
        || !area.intersects(viewport)
    {
        return render(ui);
    }
    ui.set_clip_rect(egui::Rect::NOTHING);
    let result = render(ui);
    ui.set_clip_rect(viewport);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Rect, Sense};

    fn input(scale: f32) -> egui::RawInput {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420., 320.))),
            ..Default::default()
        };
        raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
        raw
    }

    #[test]
    fn a_short_wheel_step_uses_spare_padding_at_either_edge() {
        let viewport = Rect::from_min_max(pos2(0., 93.), pos2(450., 287.));
        for top in [88., 240.] {
            let slot = Rect::from_min_size(pos2(20., top), vec2(410., 57.));
            let surface = padded_surface(slot, viewport, 10.);
            assert_eq!(surface, slot.intersect(viewport));
            let caption = Rect::from_center_size(surface.center(), vec2(240., 37.));
            assert!(surface.shrink(5.).contains_rect(caption));
        }
        for top in [82., 241.] {
            let slot = Rect::from_min_size(pos2(20., top), vec2(410., 57.));
            assert_eq!(padded_surface(slot, viewport, 10.), slot);
        }
    }

    #[test]
    fn clipped_edges_exclude_the_pointer_without_losing_the_layout_or_accessible_target() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            for origin in [0., 0.5] {
                let viewport = Rect::from_min_size(pos2(10., 100. + origin / scale), vec2(390., 120.));
                for (offset, height, visible) in [
                    (-1. / scale, 60., false),
                    (0., 60., true),
                    (60., 60., true),
                    (60. + 1. / scale, 60., false),
                    (-10., 150., true), // Allow scrolling through an oversized row.
                ] {
                    let rect = Rect::from_min_size(viewport.min + vec2(0., offset), vec2(390., height));
                    let out = ctx.run(input(scale), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_clip_rect(viewport);
                            let r = whole_row(ui, rect, |ui| {
                                let r = ui.interact(rect, ui.id().with("switch"), Sense::click());
                                r.widget_info(|| egui::WidgetInfo::selected(
                                    egui::WidgetType::Checkbox, true, false, "Notifications",
                                ));
                                ui.painter().rect_filled(rect, 4., egui::Color32::RED);
                                r
                            });
                            assert_eq!(r.rect, rect);
                            assert_eq!(r.interact_rect.is_positive(), visible);
                            assert_eq!(ui.clip_rect(), viewport);
                        });
                    });
                    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
                    assert!(nodes.iter().any(|(_, node)| node.label() == Some("Notifications")));
                    let painted = out.shapes.iter().any(|s| {
                        matches!(&s.shape, egui::Shape::Rect(r) if r.fill == egui::Color32::RED)
                            && s.clip_rect.intersect(rect).is_positive()
                    });
                    assert_eq!(painted, visible, "{scale}x {rect:?} in {viewport:?}");
                }
            }
        }
    }
}
