use super::*;

const COLUMN_GAP: f32 = 16.;
const CAPTION_GAP: f32 = 4.;
const SWITCH_WIDTH: f32 = 37.;
const SWITCH_HEIGHT: f32 = 20.;
pub(super) const ROW_VERTICAL_INSET: f32 = 10.;
pub(super) const ROW_INSET: i8 = 16;
const SURFACE_GAP: i8 = 8;

// The visible highlight, focus ring and hit target share the same edges.
// Leave half the text inset clear on either side, even for search results.
pub(super) fn interaction_bounds(slot: Rect) -> Rect {
    let gap = f32::from(SURFACE_GAP).min((slot.width() - 1.).max(0.) * 0.5);
    slot.shrink2(vec2(gap, 0.))
}

// Headings, rules and fields share the same text column as interactive rows.
pub(super) fn content<R>(ui: &mut Ui, draw: impl FnOnce(&mut Ui) -> R) -> R {
    inset_controls(ui, 0, draw)
}

pub(super) fn divider(ui: &mut Ui) {
    content(ui, |ui| ui.separator());
}

pub(super) fn row_details(ui: &mut Ui, draw: impl FnOnce(&mut Ui)) {
    inset_controls(ui, 4, draw);
}

pub(super) fn inset_controls<R>(ui: &mut Ui, vertical: i8, draw: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(ROW_INSET, vertical))
        .show(ui, draw)
        .inner
}

struct RowText {
    title: std::sync::Arc<egui::Galley>,
    detail: Option<std::sync::Arc<egui::Galley>>,
}

impl RowText {
    fn new(ui: &Ui, label: &str, hint: Option<&str>, width: f32) -> Self {
        let colors = Palette::of(ui);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let title = ui.painter().layout(label.to_owned(), font.clone(), colors.ink, width.max(1.));
        let detail = hint.map(|hint| {
            let mut font = font;
            font.size = (font.size - 1.).max(12.);
            ui.painter().layout(hint.to_owned(), font, colors.secondary, width.max(1.))
        });
        Self { title, detail }
    }

    fn height(&self) -> f32 {
        self.title.size().y + self.detail.as_ref().map_or(0., |line| CAPTION_GAP + line.size().y)
    }

    fn paint(self, ui: &Ui, top: egui::Pos2) {
        let colors = Palette::of(ui);
        let detail_top = top + vec2(0., self.title.size().y + CAPTION_GAP);
        ui.painter().galley(top, self.title, colors.ink);
        if let Some(detail) = self.detail {
            ui.painter().galley(detail_top, detail, colors.secondary);
        }
    }
}

fn row_surface(ui: &mut Ui, content_height: f32) -> Rect {
    let height = content_height + 2. * ROW_VERTICAL_INSET;
    let size = vec2(ui.available_width(), height);
    let (_, slot) = ui.allocate_space(size);
    ui.layout().align_size_within_rect(size, slot)
}

fn interactive_row(ui: &mut Ui, label: &str, slot: Rect, surface: Rect) -> egui::Response {
    // A profile or help line above a setting can appear during activation.
    // Its position in the widget list must not determine keyboard focus.
    let response = ui.interact(interaction_bounds(slot), ui.make_persistent_id(("settings-row", label)), Sense::click());
    let surface = interaction_bounds(surface);
    let colors = Palette::of(ui);
    if response.hovered() {
        ui.painter().rect_filled(surface, 4., colors.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(surface, 4., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn preference_row(
    ui: &mut Ui,
    heading: Option<&str>,
    label: &str,
    hint: Option<&str>,
    finish: impl FnOnce(&mut Ui, egui::Response, egui::Pos2) -> egui::Response,
) -> egui::Response {
    let inset = f32::from(ROW_INSET);
    let text = RowText::new(ui, label, hint, ui.available_width() - 2. * inset - SWITCH_WIDTH - COLUMN_GAP);
    let height = text.height().max(SWITCH_HEIGHT);
    if let Some(heading) = heading {
        // Show the heading only when its first command fits below it. The
        // command remains accessible when the heading scrolls out of view.
        let title = egui::WidgetText::from(egui::RichText::new(heading).strong())
            .into_galley(ui, Some(egui::TextWrapMode::Wrap),
                (ui.available_width() - 2. * inset).max(1.), egui::TextStyle::Body);
        let group = title.size().y + ui.spacing().item_spacing.y + height + ROW_VERTICAL_INSET;
        let bounds = Rect::from_min_size(ui.next_widget_position(), vec2(ui.available_width(), group));
        visibility::whole_row(ui, bounds, |ui| content(ui, |ui| ui.label(title)));
    }
    let slot = row_surface(ui, height);
    let surface = visibility::padded_surface(slot, ui.clip_rect(), ROW_VERTICAL_INSET);
    visibility::whole_row(ui, surface, |ui| {
        let response = interactive_row(ui, label, slot, surface);
        let top = pos2(surface.left() + inset, surface.center().y - text.height() * 0.5);
        text.paint(ui, top);
        let centre = pos2(surface.right() - inset - SWITCH_WIDTH * 0.5, surface.center().y);
        finish(ui, response, centre)
    })
}

pub(super) fn switch_with_hint(
    ui: &mut Ui,
    enabled: &mut bool,
    label: &str,
    hint: Option<&str>,
) -> egui::Response {
    preference_row(ui, None, label, hint, |ui, response, centre| {
        finish_switch(ui, enabled, label, hint, response, centre)
    })
}

/// Only the heading toggles scheduling. The saved hours below stay readable
/// when the pointer or the keyboard moves between settings.
pub(super) fn schedule_switch(
    ui: &mut Ui, enabled: &mut bool, label: &str, hint: &str, description: &str,
) -> egui::Response {
    let inset = f32::from(ROW_INSET);
    let width = ui.available_width() - 2. * inset - COLUMN_GAP - SWITCH_WIDTH;
    let text = RowText::new(ui, label, Some(hint), width);
    let heading_height = text.title.size().y;
    let heading_offset = ((SWITCH_HEIGHT - heading_height) * 0.5).max(0.);
    let height = heading_offset + text.height();
    let slot = row_surface(ui, height);
    let surface = visibility::padded_surface(slot, ui.clip_rect(), ROW_VERTICAL_INSET);
    visibility::whole_row(ui, surface, |ui| {
        let response = interactive_row(ui, label, slot, surface);
        let top = pos2(surface.left() + inset, surface.center().y - height * 0.5 + heading_offset);
        text.paint(ui, top);
        let centre = pos2(surface.right() - inset - SWITCH_WIDTH * 0.5, top.y + heading_height * 0.5);
        finish_switch(ui, enabled, label, Some(description), response, centre)
    })
}

pub(super) fn saved_schedule(ui: &mut Ui, hours: &str, limits: &str) {
    let inset = f32::from(ROW_INSET);
    let width = (ui.available_width() - 2. * inset).max(1.);
    let colors = Palette::of(ui);
    let mut font = egui::TextStyle::Body.resolve(ui.style());
    font.size = (font.size - 1.).max(12.);
    let keys = [tr("Horario guardado"), tr("Límites")].map(|label| {
        ui.painter().layout(label.into(), font.clone(), colors.secondary, width)
    });
    let key_width = keys[0].size().x.max(keys[1].size().x).ceil() + COLUMN_GAP;
    let stacked = width - key_width < 12. * font.size;
    let value_x = if stacked { 0. } else { key_width };
    let values = [hours, limits].map(|text| {
        ui.painter().layout(text.into(), font.clone(), colors.ink, (width - value_x).max(1.))
    });
    let top_gap = (6. - ui.spacing().item_spacing.y).max(0.);
    let mut y = top_gap;
    let mut lines = Vec::with_capacity(2);
    for (key, value) in keys.into_iter().zip(values) {
        let value_y = if stacked { y + key.size().y + CAPTION_GAP } else { y };
        let next = (y + key.size().y).max(value_y + value.size().y) + CAPTION_GAP;
        lines.push((y, key, value_y, value));
        y = next;
    }
    // The group frame supplies the bottom margin. Keep this readout outside
    // the switch's response so a click on a time cannot enable the schedule.
    let content_height = y - CAPTION_GAP;
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), content_height));
    let top = rect.left_top() + vec2(inset, 0.);
    for (key_y, key, value_y, value) in lines {
        ui.painter().galley(top + vec2(0., key_y), key, colors.secondary);
        ui.painter().galley(top + vec2(value_x, value_y), value, colors.ink);
    }
}

fn finish_switch(
    ui: &mut Ui, enabled: &mut bool, label: &str, hint: Option<&str>,
    mut response: egui::Response, centre: egui::Pos2,
) -> egui::Response {
    let colors = Palette::of(ui);
    if response.clicked() {
        *enabled = !*enabled;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *enabled, label)
    });
    if let Some(hint) = hint {
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(hint));
    }
    let painter = ui.painter();
    let track = Rect::from_center_size(centre, vec2(SWITCH_WIDTH, SWITCH_HEIGHT));
    painter.rect_filled(track, 10., if *enabled { colors.action } else { colors.field });
    painter.rect_stroke(
        track, 10.,
        Stroke::new(1., if *enabled { colors.oxide } else { colors.secondary }),
        egui::StrokeKind::Inside,
    );
    let x = if *enabled { track.right() - 10. } else { track.left() + 10. };
    painter.circle_filled(
        pos2(x, track.center().y), 6.,
        if *enabled { colors.on_accent } else { colors.secondary },
    );
    response
}

#[cfg(windows)]
pub(super) fn system_shortcut(ui: &mut Ui, heading: Option<&str>, label: &str, hint: &str) -> egui::Response {
    preference_row(ui, heading, label, Some(hint), |ui, response, centre| {
        icon(ui, Rect::from_center_size(centre, vec2(16., 16.)), Icon::Detach, Palette::of(ui).secondary);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(hint));
        response
    })
}

pub(super) fn control_row(
    ui: &mut Ui,
    label: &str,
    preferred_width: f32,
    render: impl FnOnce(&mut Ui, f32) -> egui::Response,
) -> egui::Response {
    control_row_with_hint(ui, label, None, preferred_width, render)
}

pub(super) fn control_row_with_hint(
    ui: &mut Ui,
    label: &str,
    hint: Option<&str>,
    preferred_width: f32,
    render: impl FnOnce(&mut Ui, f32) -> egui::Response,
) -> egui::Response {
    let outer_width = ui.available_width().max(1.);
    let inset = f32::from(ROW_INSET).min((outer_width - 1.) * 0.5);
    let width = (outer_width - 2. * inset).max(1.);
    // Keep a short caption and its field together whenever both fit. Longer
    // captions and explanatory text need a readable column before they wrap.
    let minimum_text_width = if hint.is_some() {
        144.
    } else {
        ui.painter().layout_no_wrap(label.to_owned(), egui::TextStyle::Body.resolve(ui.style()),
            Palette::of(ui).ink).size().x.ceil().min(144.)
    };
    let stacked = width - preferred_width - COLUMN_GAP < minimum_text_width;
    let control_width = if stacked { width } else { preferred_width };
    let control_height = CONTROL_HEIGHT;
    let label_width = if stacked { width } else { width - control_width - COLUMN_GAP };
    let text = RowText::new(ui, label, hint, label_width);
    let text_height = text.height();
    let height = if stacked {
        text_height + 8. + control_height
    } else {
        control_height.max(text_height)
    };
    let vertical_inset = if hint.is_some() { ROW_VERTICAL_INSET } else { 4. };
    let (outer, _) = ui.allocate_exact_size(vec2(outer_width, height + 2. * vertical_inset), Sense::hover());
    let surface = visibility::padded_surface(outer, ui.clip_rect(), vertical_inset);
    let row = Rect::from_center_size(surface.center(), vec2(width, height));
    // Keep the control and its complete description together at a scroll edge.
    // A clipped row still owns the same keyboard target and layout slot.
    visibility::whole_row(ui, surface, |ui| {
        let (label_top, control_top) = if stacked {
            (row.top(), row.bottom() - control_height)
        } else {
            (row.center().y - text_height * 0.5, row.center().y - control_height * 0.5)
        };
        let label_rect = Rect::from_min_size(pos2(row.left(), label_top), vec2(label_width, text_height));
        let mut label_ui = ui.new_child(egui::UiBuilder::new().max_rect(label_rect).layout(Layout::top_down(Align::Min)));
        label_ui.spacing_mut().item_spacing.y = CAPTION_GAP;
        label_ui.spacing_mut().interact_size.y = 0.;
        label_ui.add(egui::Label::new(text.title));
        if let Some(detail) = text.detail {
            label_ui.add(egui::Label::new(detail));
        }
        let control_rect = Rect::from_min_size(
            pos2(row.right() - control_width, control_top), vec2(control_width, control_height),
        );
        let mut control_ui = ui.new_child(
            egui::UiBuilder::new().max_rect(control_rect).layout(Layout::left_to_right(Align::Center)),
        );
        control_ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        let response = render(&mut control_ui, control_width);
        if let Some(hint) = hint {
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(hint));
        }
        response
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_to_text_distance_includes_the_row_padding() {
        for scale in [1., 1.25, 1.5, 2.] {
            for width in [702., 1120.] {
                let ctx = egui::Context::default();
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 720.))),
                    ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let mut sidebar_fill = egui::Color32::TRANSPARENT;
                let mut target = Rect::NOTHING;
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width((width - 56.).min(766.));
                        sidebar_fill = Palette::of(ui).toolbar;
                        Navigation::default().body(ui, |ui, _, _| {
                            target = switch(ui, &mut true, "Show notifications").rect;
                        });
                    });
                });
                let right = output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r) if r.fill == sidebar_fill && r.rect.height() > 200. => Some(r.rect.right()),
                    _ => None,
                }).expect("visible sidebar");
                let left = output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Show notifications" => Some(t.pos.x),
                    _ => None,
                }).expect("visible setting");
                assert!(((target.left() - right - 8.) * scale).abs() <= 1.01,
                    "width {width} at {scale}x: sidebar ends at {right}, target starts at {}", target.left());
                assert!(((left - target.left() - 8.) * scale).abs() <= 1.01);
                assert!(((left - right - 16.) * scale).abs() <= 1.01,
                    "width {width} at {scale}x: sidebar ends at {right}, label starts at {left}");
            }
        }
    }

    #[test]
    fn section_headings_and_settings_use_one_text_column_at_each_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            for sidebar in [false, true] {
                for &section in Section::ALL.iter() {
                    let ctx = egui::Context::default();
                    let mut nav = Navigation { section, ..Default::default() };
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 540.))),
                        ..Default::default()
                    };
                    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                    let mut edge = 0.;
                    let output = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(if sidebar { 560. } else { 416. });
                            edge = ui.next_widget_position().x + f32::from(ROW_INSET);
                            nav.page(ui, 480., sidebar, &mut |ui, _, _| {
                                content(ui, |ui| ui.strong("Folder"));
                                divider(ui);
                                switch_with_hint(ui, &mut true, "Notifications", Some("Show the name"));
                                control_row(ui, "Language", 148., |ui, _| ui.button("English"));
                                preference_row(ui, Some("System settings"), "Startup apps", Some("Check access"),
                                    |_, response, _| response);
                            });
                        });
                    });
                    let labels = ["Folder", "Notifications", "Show the name", "Language", "System settings",
                                  "Startup apps", "Check access"];
                    for label in labels.into_iter().chain(sidebar.then(|| section.label())) {
                        let x = output.shapes.iter().find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos.x),
                            _ => None,
                        }).unwrap_or_else(|| panic!("missing {label}"));
                        assert!(((x - edge) * scale).abs() <= 1.01,
                            "{label} on {} at {scale}x: x={x}, expected {edge}", section.label());
                    }
                }
            }
        }
    }

    #[test]
    fn tab_reveals_the_whole_switch_and_its_help_after_a_clipped_edge() {
        let ctx = egui::Context::default();
        let mut previous = egui::Id::NULL;
        let mut focused = false;
        let mut visible = false;
        for frame in 0..36 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420., 320.))),
                time: Some(frame as f64 / 60.),
                ..Default::default()
            };
            if frame == 1 {
                ctx.memory_mut(|m| m.request_focus(previous));
            }
            if frame == 3 {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().max_height(110.).show(ui, |ui| {
                        let mut on = true;
                        switch(ui, &mut on, "Close to tray");
                        previous = switch(ui, &mut on, "Notifications").id;
                        let r = switch_with_hint(ui, &mut on, "Show names", Some("Include the transfer name."));
                        focus_match(&r, false);
                        if frame == 2 {
                            assert!(r.rect.intersects(ui.clip_rect()));
                            assert!(!r.interact_rect.is_positive());
                        }
                        focused = r.has_focus();
                        visible = r.interact_rect == r.rect;
                        switch(ui, &mut on, "Updates");
                    });
                });
            });
        }
        assert!(focused && visible);
    }

    #[test]
    fn inserting_content_above_a_focused_setting_keeps_its_keyboard_focus() {
        let ctx = egui::Context::default();
        let mut enabled = false;
        let mut render = |expanded| {
            let mut row = egui::Id::NULL;
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if expanded { ui.label("Active profile"); }
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        row = schedule_switch(ui, &mut enabled, "Schedule", "Choose days", "Choose days").id;
                    });
                });
            });
            row
        };
        let initial = render(false);
        ctx.memory_mut(|m| m.request_focus(initial));
        assert_eq!(render(true), initial);
        assert!(ctx.memory(|m| m.has_focus(initial)));
    }

    #[test]
    fn schedule_preview_aligns_keys_with_the_title_and_keeps_long_values_with_their_key() {
        let title = "Programar el perfil alternativo";
        let hint = "Al activarlo, los límites cambian según el horario.";
        let timing = "Lun, Mié, Vie · 22:15–06:30 (+1)";
        let rates = format!("{0} KiB/s de bajada · {0} KiB/s de subida", crate::bandwidth::MAX_RATE_KIB);
        for width in [222., 520.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut row = Rect::NOTHING;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 430.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    row = schedule_switch(ui, &mut false, title, hint, "overnight").rect;
                    saved_schedule(ui, timing, &rates);
                });
            });
            let painted = |label: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => Some(Rect::from_min_size(text.pos, text.galley.size())),
                _ => None,
            }).unwrap_or_else(|| panic!("missing {label}"));
            let heading = painted(title);
            let note = painted(hint);
            let hours_key = painted(tr("Horario guardado"));
            let limits_key = painted(tr("Límites"));
            let hours = painted(timing);
            let limits = painted(&rates);
            assert!((heading.left() - row.left() - f32::from(ROW_INSET - SURFACE_GAP)).abs() <= 1.);
            assert_eq!(heading.left(), note.left());
            assert!((note.top() - heading.bottom() - CAPTION_GAP).abs() <= 1.);
            assert!(note.bottom() <= row.bottom() - ROW_VERTICAL_INSET + 1.);
            assert!(note.right() <= row.right() - f32::from(ROW_INSET - SURFACE_GAP) - SWITCH_WIDTH - COLUMN_GAP + 1.);
            assert_eq!(hours_key.left(), heading.left());
            assert_eq!(hours_key.left(), limits_key.left());
            assert_eq!(hours.left(), limits.left());
            assert!(hours.bottom() <= limits_key.top());
            assert!(limits.right() <= row.right() - f32::from(ROW_INSET - SURFACE_GAP) + 1.);
            assert!((hours_key.top() - row.bottom() - 6.).abs() <= 1.);
            assert!(heading.bottom() <= row.bottom() - ROW_VERTICAL_INSET + 1.);
            assert!(!row.contains(hours.center()) && !row.contains(limits.center()));
            if width == 222. {
                assert_eq!(hours.left(), hours_key.left());
                assert!(hours_key.bottom() <= hours.top() && limits_key.bottom() <= limits.top());
            } else {
                assert!(hours.left() >= hours_key.right() + COLUMN_GAP - 1.);
                assert_eq!(hours.top(), hours_key.top());
                assert_eq!(limits.top(), limits_key.top());
            }
            let tree = output.platform_output.accesskit_update.unwrap();
            let node = tree.nodes.iter().find(|(_, n)| n.label() == Some(title)).unwrap();
            assert_eq!(node.1.description(), Some("overnight"));
            assert_eq!(node.1.toggled(), Some(egui::accesskit::Toggled::False));
        }
    }

    #[test]
    fn fields_align_with_their_whole_description_and_stack_at_narrow_widths() {
        let labels = ["Salto corto", "Descargas simultáneas"];
        let hints = ["Distancia al avanzar con el teclado", "Las demás transferencias esperan en la cola."];
        for width in [220., 550.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        for (&label, &hint) in labels.iter().zip(&hints) {
                            choice_row_with_hint(ui, label, Some(hint), "10 s", false, |_| {});
                        }
                    });
                },
            );
            let tree = output.platform_output.accesskit_update.unwrap();
            let label_node = |name| {
                tree.nodes.iter().map(|(_, n)| n)
                    .find(|n| n.role() == egui::accesskit::Role::Label && n.value() == Some(name)).unwrap()
            };
            let control = |hint| tree.nodes.iter().map(|(_, n)| n)
                .find(|n| n.description() == Some(hint)).unwrap();
            let first = control(hints[0]).bounds().unwrap();
            let last = control(hints[1]).bounds().unwrap();
            assert_eq!((first.x0, first.x1), (last.x0, last.x1));
            assert!(first.y1 < last.y0 && last.x1 <= f64::from(width));
            for (&label, &hint) in labels.iter().zip(&hints) {
                let caption = label_node(label).bounds().unwrap();
                let detail = label_node(hint).bounds().unwrap();
                assert!((caption.x0 - detail.x0).abs() <= 1. && caption.y1 <= detail.y0);
                let bounds = control(hint).bounds().unwrap();
                assert!(bounds.height() >= f64::from(CONTROL_HEIGHT));
                if width == 220. {
                    assert!((bounds.x0 - caption.x0).abs() <= 1. && detail.y1 < bounds.y0);
                } else {
                    assert!(caption.x1 + 8. <= bounds.x0);
                    assert!(((caption.y0 + detail.y1) - (bounds.y0 + bounds.y1)).abs() <= 2.);
                }
            }
        }
    }

    #[test]
    fn short_unexplained_selectors_fit_inline_and_longer_labels_keep_a_gap_when_stacked() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let short = "Días";
        let long = "Usar el horario alternativo después de medianoche";
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(354., 280.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for label in [short, long] {
                    choice_row(ui, label, "Lun–Vie", false, |_| {});
                }
            });
        });
        let tree = output.platform_output.accesskit_update.unwrap();
        let bounds = |label| {
            let caption = tree.nodes.iter().map(|(_, n)| n)
                .find(|n| n.role() == egui::accesskit::Role::Label && n.value() == Some(label)).unwrap();
            let selector = tree.nodes.iter().map(|(_, n)| n).find(|n| n.label() == Some(label)).unwrap();
            (caption.bounds().unwrap(), selector.bounds().unwrap())
        };
        let (caption, selector) = bounds(short);
        assert!(caption.x1 + f64::from(COLUMN_GAP) <= selector.x0 + 1.);
        let (caption, selector) = bounds(long);
        assert!((caption.x0 - selector.x0).abs() <= 1.);
        assert!(selector.y0 - caption.y1 >= 7.);
    }
}
