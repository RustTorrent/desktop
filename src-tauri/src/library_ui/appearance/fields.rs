use super::{Icon, Palette, icon};
use crate::i18n::tr;
use eframe::egui::{self, Align, Id, Rect, Response, RichText, Sense, Stroke, Ui, pos2, vec2};

pub(in crate::library_ui) use crate::CONTROL_HEIGHT;

pub(in crate::library_ui) fn align_choice_contents(ui: &mut Ui, inset: f32, text_height: f32) {
    // egui extends a short combo frame downwards to its minimum height after
    // positioning the text and arrow. Centre their shared line inside the frame.
    let line_height = text_height.max(ui.spacing().icon_width);
    let spacing = ui.spacing_mut();
    spacing.interact_size.y = CONTROL_HEIGHT;
    spacing.button_padding = vec2(inset, ((CONTROL_HEIGHT - line_height) * 0.5).max(0.));
}

/// Fit whole choices on the roomier side of a one-control-high row. Tighten
/// row gaps before scrolling and leave room for the popup frame at each edge.
pub(in crate::library_ui) fn fit_choice_popup(ui: &mut Ui, count: usize) -> f32 {
    let screen = ui.ctx().screen_rect();
    let top = ui.max_rect().top();
    let above = top - screen.top();
    let below = screen.bottom() - top - CONTROL_HEIGHT;
    let room = above.max(below) - ui.spacing().menu_margin.sum().y - 4.;
    let visible = (room / CONTROL_HEIGHT).floor().clamp(1., count.max(1) as f32);
    let gap = ((room - visible * CONTROL_HEIGHT) / (visible - 1.).max(1.))
        .floor().clamp(0., ui.spacing().item_spacing.y);
    ui.spacing_mut().combo_height = visible * CONTROL_HEIGHT + (visible - 1.) * gap;
    gap
}

pub(in crate::library_ui) fn choice_field(
    ui: &mut Ui, id: &str, label: &str, value: impl Into<RichText>, width: f32, inset: f32,
    choices: impl FnOnce(&mut Ui),
) -> Response {
    let value = value.into();
    let response = ui.scope(|ui| {
        let text = egui::WidgetText::from(value.clone());
        let height = text.clone().into_galley(ui, None, f32::INFINITY, egui::TextStyle::Button).size().y;
        align_choice_contents(ui, inset, height);
        let parent = ui.layer_id();
        let menu = egui::ComboBox::from_id_salt(id).width(width).truncate().selected_text(text)
            .show_ui(ui, |ui| {
                // Attached editors and their popups both use Foreground. After
                // reattaching an editor the remembered popup can be behind
                // its own backdrop. Keep it immediately above this dialog.
                if parent.order == egui::Order::Foreground && parent != ui.layer_id() {
                    ui.ctx().set_sublayer(parent, ui.layer_id());
                }
                let margin = ui.spacing().menu_margin.leftf();
                ui.spacing_mut().button_padding.x = (inset - margin).max(0.);
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                ui.with_layout(egui::Layout::top_down_justified(Align::Min), choices);
                ui.will_parent_close() || ui.input(|i| i.key_pressed(egui::Key::Escape))
            });
        if menu.inner == Some(true) && !egui::ComboBox::is_open(ui.ctx(), menu.response.id) {
            menu.response.request_focus();
        }
        menu.response
    }).inner;
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(label);
        node.set_value(value.text());
    });
    response
}

pub(crate) fn file_search_hint(edit: Response, hint: &str) -> Response {
    edit.ctx.accesskit_node_builder(edit.id, |node| node.set_description(hint));
    edit.on_hover_text(hint)
}

/// Read before TextEdit processes IME events. Down belongs to the candidate
/// window while composing, and to the result list once composition is finished.
pub(crate) fn down_from_search(ui: &Ui, id: Id, composing: &mut bool) -> bool {
    use egui::{Event, ImeEvent, Key, Modifiers};
    if !ui.is_enabled() || !ui.memory(|m| m.has_focus(id)) {
        *composing = false;
        return false;
    }
    let mut editing = *composing;
    ui.input_mut(|input| {
        for event in &input.events {
            match event {
                Event::Ime(ImeEvent::Preedit(text)) => {
                    *composing = !text.is_empty();
                    editing |= *composing;
                }
                Event::Ime(ImeEvent::Commit(_) | ImeEvent::Disabled) => {
                    *composing = false;
                    editing = true;
                }
                _ => {}
            }
        }
        !editing && input.events.iter().any(|event| matches!(event,
            Event::Key { key: Key::ArrowDown, modifiers, pressed: true, .. }
                if modifiers.matches_exact(Modifiers::NONE)))
            && input.consume_key(Modifiers::NONE, Key::ArrowDown)
    })
}

pub(crate) enum ListFocus {
    Search,
    Row(usize),
}

/// Navigation follows the filtered row order, including rows outside the scroll area.
pub(crate) fn list_key_target(
    ui: &Ui, response: &Response, row: usize, last: usize, page: usize,
) -> Option<ListFocus> {
    use egui::{Event, Key, Modifiers};
    // Route a delivered key to its focused widget in this viewport, like egui's
    // Enter action. Window activation can change before the next paint.
    if !response.enabled() || !ui.memory(|m| m.has_focus(response.id))
        || (egui::Popup::is_any_open(ui.ctx()) && !egui::containers::menu::is_in_menu(ui)) { return None; }
    ui.memory_mut(|m| m.set_focus_lock_filter(response.id,
        egui::EventFilter { vertical_arrows: true, ..Default::default() }));
    ui.input_mut(|input| {
        let (key, target) = input.events.iter().find_map(|event| {
            let Event::Key { key, pressed: true, modifiers, .. } = event else { return None };
            if !modifiers.matches_exact(Modifiers::NONE) { return None; }
            let next = match key {
                Key::ArrowUp if row == 0 => return Some((*key, ListFocus::Search)),
                Key::ArrowUp => row - 1,
                Key::ArrowDown => (row + 1).min(last),
                Key::Home => 0,
                Key::End => last,
                Key::PageUp => row.saturating_sub(page),
                Key::PageDown => row.saturating_add(page).min(last),
                _ => return None,
            };
            Some((*key, ListFocus::Row(next)))
        })?;
        input.consume_key(Modifiers::NONE, key).then_some(target)
    })
}

pub(crate) fn select_search_text(ctx: &egui::Context, id: Id, text: &str) {
    let mut edit = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let start = egui::text::CCursor::new(0);
    let end = egui::text::CCursor::new(text.chars().count());
    edit.cursor.set_char_range(Some(egui::text::CCursorRange::two(start, end)));
    edit.store(ctx, id);
}

pub(in crate::library_ui) fn menu_control(
    ui: &mut Ui,
    label: &str,
    content: impl FnOnce(&mut Ui),
) -> Response {
    configured_menu_control(ui, label, egui::containers::menu::MenuConfig::find(ui), content)
}

pub(in crate::library_ui) fn configured_menu_control(
    ui: &mut Ui,
    label: &str,
    config: egui::containers::menu::MenuConfig,
    content: impl FnOnce(&mut Ui),
) -> Response {
    let button = chevron_button(ui, label);
    let response = egui::containers::menu::MenuButton::from_button(button)
        .config(config)
        .ui(ui, content)
        .0;
    finish_menu_button(ui, response, label, 10.)
}

/// Keep the ink centred when a top-aligned toolbar reserves a full control height.
pub(in crate::library_ui) fn menu_anchor(ui: &mut Ui, label: &str, inset: f32) -> Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let line = ui.painter().layout_no_wrap(label.to_owned(), font, ui.visuals().text_color());
    let maximum = ((CONTROL_HEIGHT - line.size().y) / 2.).floor().max(0.);
    let padding = (CONTROL_HEIGHT / 2. - line.mesh_bounds.center().y).round().clamp(0., maximum);
    let response = ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(inset, padding);
        ui.add(chevron_button(ui, label))
    }).inner;
    finish_menu_button(ui, response, label, inset + 6.)
}

/// Match an adjacent choice field's line box, independent of descenders in
/// the translated menu caption. The chevron and popup keep their usual anchor.
pub(in crate::library_ui) fn inline_menu_anchor(ui: &mut Ui, label: &str, inset: f32) -> Response {
    let response = ui.scope(|ui| {
        let height = ui.text_style_height(&egui::TextStyle::Button);
        align_choice_contents(ui, inset, height);
        ui.add(chevron_button(ui, label))
    }).inner;
    finish_menu_button(ui, response, label, inset + 6.)
}

fn chevron_button<'a>(ui: &Ui, label: &'a str) -> egui::Button<'a> {
    let mut button = egui::Button::new(label)
        .min_size(vec2(CONTROL_HEIGHT, CONTROL_HEIGHT))
        .corner_radius(4);
    if !label.is_empty() {
        button = button.right_text(egui::Atom::custom(
            ui.next_auto_id().with("chevron"),
            vec2(12., 12.),
        ));
    }
    button
}

fn finish_menu_button(ui: &Ui, response: Response, label: &str, arrow_offset: f32) -> Response {
    let mid = response.rect.center().y;
    let x = if label.is_empty() {
        response.rect.center().x
    } else {
        response.rect.right() - arrow_offset
    };
    ui.painter().add(egui::Shape::line(
        vec![
            pos2(x - 3.5, mid - 1.5),
            pos2(x, mid + 2.),
            pos2(x + 3.5, mid - 1.5),
        ],
        Stroke::new(1.4, ui.visuals().text_color()),
    ));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
    response
}

pub(crate) fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    primary_button_with_labels(ui, label, enabled, &[])
}

pub(in crate::library_ui) fn primary_button_with_labels(
    ui: &mut Ui, label: &str, enabled: bool, possible_labels: &[&str],
) -> Response {
    let c = Palette::of(ui);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let padding = 2. * ui.spacing().button_padding.x;
    let width = possible_labels.iter().map(|&text| {
        let galley = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), c.on_accent);
        (galley.size().x + padding).ceil()
    }).fold(88., f32::max);
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = if enabled { c.action } else { c.toolbar };
        w.inactive.bg_stroke = Stroke::new(1., if enabled { c.action } else { c.line });
        w.hovered.weak_bg_fill = c.accent_hover;
        w.hovered.bg_stroke = Stroke::new(1., c.oxide);
        w.active.weak_bg_fill = c.action;
        w.active.bg_stroke = Stroke::new(1., c.on_accent);
        ui.add_enabled(
            enabled,
            egui::Button::new(RichText::new(label).color(if enabled {
                c.on_accent
            } else {
                c.secondary
            }))
            .min_size(vec2(width, CONTROL_HEIGHT))
            .corner_radius(4),
        )
    })
    .inner
}

/// One editable surface including its leading icon. Typing and clearing keep
/// the same left edge and the same outside dimensions, also in RTL toolbars.
pub(crate) fn search_field(
    ui: &mut Ui,
    id: Id,
    query: &mut String,
    width: f32,
    label: &str,
) -> Response {
    search_field_with_bottom_inset(ui, id, query, width, label, 0)
}

pub(in crate::library_ui) fn search_field_with_bottom_inset(
    ui: &mut Ui, id: Id, query: &mut String, width: f32, label: &str, bottom: i8,
) -> Response {
    let c = Palette::of(ui);
    let (frame, _) = ui.allocate_exact_size(vec2(width.max(40.), CONTROL_HEIGHT), Sense::hover());
    ui.painter().rect_filled(frame, 5., c.field);
    let show_clear = !query.is_empty() && frame.width() >= 72.;
    let right = if show_clear {
        frame.right() - 29.
    } else {
        frame.right()
    };
    let edit_area = Rect::from_min_max(frame.min, pos2(right, frame.bottom()));
    let hint = if query.is_empty() {
        let font = egui::TextStyle::Body.resolve(ui.style());
        [label, tr("Buscar…")]
            .into_iter()
            .find(|text| {
                ui.painter()
                    .layout_no_wrap((*text).to_owned(), font.clone(), c.secondary)
                    .size()
                    .x
                    <= edit_area.width() - 39.
            })
            .unwrap_or("")
    } else {
        label
    };
    let mut edit = ui.place(
        edit_area,
        egui::TextEdit::singleline(query)
            .id(id)
            .frame(false)
            .min_size(vec2(0., CONTROL_HEIGHT))
            .vertical_align(Align::Center)
            .margin(egui::Margin {
                left: 32,
                right: 7,
                top: 0,
                bottom,
            })
            .desired_width(edit_area.width())
            .clip_text(true)
            .hint_text(RichText::new(hint).color(c.secondary)),
    );
    ui.ctx().accesskit_node_builder(id, |n| n.set_label(label));
    icon(
        ui,
        Rect::from_center_size(pos2(frame.left() + 16., frame.center().y), vec2(16., 16.)),
        Icon::Search,
        c.secondary,
    );
    if show_clear {
        let clear_rect =
            Rect::from_center_size(pos2(frame.right() - 16., frame.center().y), vec2(24., 24.));
        let clear = ui.interact(clear_rect, id.with("clear"), Sense::click());
        clear.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                ui.is_enabled(),
                tr("Borrar búsqueda"),
            )
        });
        if clear.hovered() || clear.has_focus() {
            ui.painter().rect_filled(clear_rect, 3., c.hover);
        }
        if clear.has_focus() {
            ui.painter().rect_stroke(
                clear_rect,
                3.,
                Stroke::new(1., c.oxide),
                egui::StrokeKind::Inside,
            );
        }
        icon(ui, clear_rect, Icon::Close, c.secondary);
        if clear.on_hover_text(tr("Borrar búsqueda")).clicked() {
            query.clear();
            edit.mark_changed();
            edit.request_focus();
        }
    }
    let focused = edit.has_focus();
    ui.painter().rect_stroke(
        frame,
        5.,
        Stroke::new(
            if focused { 1.5 } else { 1. },
            if focused {
                c.oxide
            } else if edit.hovered() {
                c.secondary
            } else {
                c.line
            },
        ),
        egui::StrokeKind::Inside,
    );
    edit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopened_modal_choices_paint_and_receive_clicks_above_the_dialog() {
        use egui::{Event, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        let modal = Id::new("limits");
        let mut selected = false;
        let mut draw = |visible: bool, events| {
            let mut field = Rect::NOTHING;
            let mut choice = None;
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
                events, ..Default::default()
            }, |ctx| {
                if visible {
                    egui::Modal::new(modal).show(ctx, |ui| {
                        ui.set_min_size(vec2(430., 340.));
                        let label = if selected { "1.00" } else { "Off" };
                        field = choice_field(ui, "pause", "Pause", label, 175., 10., |ui| {
                            for value in [false, true] {
                                let name = if value { "1.00" } else { "Off" };
                                let row = ui.selectable_value(&mut selected, value, name);
                                if row.clicked() {
                                    ui.close();
                                }
                                if value != selected {
                                    choice = Some((ui.layer_id(), row.rect.center()));
                                }
                            }
                        }).rect;
                    });
                }
            });
            (field.center(), choice, selected)
        };
        let press = |pos, pressed| vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
        }];
        for next in [true, false, true] {
            draw(false, vec![]);
            draw(true, vec![]);
            let field = draw(true, vec![]).0;
            draw(true, press(field, true));
            draw(true, press(field, false));
            draw(true, vec![]);
            let (popup, pos) = draw(true, vec![]).1.unwrap();
            assert!(ctx.memory(|m| m.area_rect(modal)).unwrap().contains(pos));
            assert_eq!(ctx.layer_id_at(pos), Some(popup));
            draw(true, press(pos, true));
            assert_eq!(draw(true, press(pos, false)).2, next);
        }
    }

    #[test]
    fn search_menu_and_both_footer_buttons_share_geometry() {
        let ctx = egui::Context::default();
        let mut query = String::new();
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.set_theme(theme);
            for filled in [false, true] {
                if filled {
                    query.push('a');
                } else {
                    query.clear();
                }
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            let edit =
                                search_field(ui, Id::new("buscar"), &mut query, 230., "Buscar");
                            let menu = menu_control(ui, "Seleccionar", |_| {});
                            let cancel = ui.add(
                                egui::Button::new("Cancelar").min_size(vec2(88., CONTROL_HEIGHT)),
                            );
                            let primary = primary_button(ui, "Añadir", true);
                            for response in [menu, cancel, primary] {
                                assert_eq!(response.rect.height(), CONTROL_HEIGHT);
                                assert_eq!(response.rect.y_range(), edit.rect.y_range());
                            }
                        });
                    });
                });
            }
        }
    }
}
