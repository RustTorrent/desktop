use eframe::egui::{self, Event, Id, ImeEvent, Key, Response, Ui, Vec2, Widget};

#[path = "field_input/ordered.rs"]
mod ordered;
pub(crate) use ordered::prepare_input;

#[cfg(test)]
#[path = "field_input/ime_tests.rs"]
mod ime_tests;

#[derive(Clone, Copy)]
struct FieldComposition {
    field: Id,
    pass: u64,
    unsigned: bool,
    composing: bool,
    held_escape: bool,
}

fn composition_id(viewport: egui::ViewportId) -> Id {
    viewport.0.with("structured-field-composition")
}

fn deactivated(raw: &egui::RawInput) -> bool {
    raw.events.iter().any(|e| matches!(e, Event::WindowFocused(false)))
}

fn remember_composition(ctx: &egui::Context, state: FieldComposition) {
    let key = composition_id(ctx.viewport_id());
    let install = ctx.data_mut(|data| {
        data.insert_temp(key, state);
        let installed = data.get_temp_mut_or_default::<bool>(Id::new("structured-field-focus-hook"));
        !std::mem::replace(installed, true)
    });
    if install {
        ctx.on_end_pass("structured field focus", std::sync::Arc::new(|ctx| {
            let key = composition_id(ctx.viewport_id());
            let Some(state) = ctx.data(|data| data.get_temp::<FieldComposition>(key)) else { return };
            // A later widget can take focus, or the editor can be removed during this pass.
            if state.pass != ctx.cumulative_pass_nr() || ctx.input(|i| i.raw.viewport().close_requested())
                || !ctx.memory(|m| m.has_focus(state.field))
            {
                ctx.data_mut(|data| data.remove::<FieldComposition>(key));
            } else if ctx.input(|i| deactivated(&i.raw)) {
                // Accessibility may retain the widget focus across a window switch.
                ctx.data_mut(|data| data.insert_temp(key, FieldComposition {
                    composing: false, held_escape: false, ..state
                }));
            }
        }));
    }
}

/// egui releases keyboard focus before the dialog sees Escape. Only the input
/// method owns the press that cancels its candidate, including OS key repeats.
pub(super) fn protect_ime_escape(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let key = composition_id(raw.viewport_id);
    let Some(mut state) = ctx.data(|data| data.get_temp::<FieldComposition>(key)) else { return };
    if state.pass.checked_add(1) != Some(ctx.cumulative_pass_nr_for(raw.viewport_id))
        || deactivated(raw) || raw.viewport().close_requested()
    {
        ctx.data_mut(|data| data.remove::<FieldComposition>(key));
        return;
    }
    let mut candidate = state.composing;
    raw.events.retain_mut(|event| {
        match event {
            // Some IMEs clear or disable preedit just before sending the physical Escape.
            Event::Ime(ImeEvent::Preedit(text)) if !text.is_empty() => candidate = true,
            Event::Ime(ImeEvent::Commit(text)) if !text.is_empty() => candidate = false,
            Event::Key { key: Key::Escape, pressed, repeat, .. } => {
                if *pressed && candidate {
                    // Keep the end of composition visible to submitted() and restrict()
                    // even on platforms that only report the key itself.
                    *event = Event::Ime(ImeEvent::Preedit(String::new()));
                    candidate = false;
                    state.held_escape = true;
                } else if state.held_escape {
                    if !*pressed { state.held_escape = false; return false; }
                    if *repeat { return false; }
                    state.held_escape = false;
                }
            }
            _ => {}
        }
        true
    });
    ctx.data_mut(|data| data.insert_temp(key, state));
}

fn choosing_candidate(events: &[Event], composing: &mut bool) -> bool {
    let mut choosing = *composing;
    for event in events {
        match event {
            Event::Ime(ImeEvent::Preedit(text)) => {
                *composing = !text.is_empty();
                choosing |= *composing;
            }
            Event::Ime(ImeEvent::Commit(_) | ImeEvent::Disabled) => {
                *composing = false;
                choosing = true;
            }
            _ => {}
        }
    }
    choosing
}

/// Read Enter before a restricted field filters IME events. Confirming a
/// candidate edits the field; a separate key press submits the form.
pub(crate) fn submitted(ctx: &egui::Context, id: Id, composing: &mut bool) -> bool {
    if !ctx.memory(|m| m.has_focus(id)) {
        *composing = false;
        return false;
    }
    ctx.input_mut(|input| {
        let choosing = choosing_candidate(&input.events, composing);
        let fresh = input.events.iter().any(|event| matches!(event,
            Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. }
                if modifiers.matches_exact(egui::Modifiers::NONE)));
        input.consume_key(egui::Modifiers::NONE, egui::Key::Enter) && fresh && !choosing
    })
}

/// Reject an entire insertion before TextEdit removes the selected text.
/// Restricted fields accept IME commits as one edit. Composition previews
/// belong to the input method and must not change a stored number or time.
fn restrict(ui: &Ui, id: Id, unsigned: bool, accepts: impl Fn(&str) -> bool) {
    if !ui.is_enabled() || !ui.memory(|memory| memory.has_focus(id)) {
        return;
    }
    let composition_key = composition_id(ui.ctx().viewport_id());
    let mut state = ui.data(|data| data.get_temp::<FieldComposition>(composition_key))
        .filter(|state| state.field == id && ui.memory(|memory| memory.had_focus_last_frame(id)))
        .unwrap_or(FieldComposition { field: id, pass: 0, unsigned, composing: false, held_escape: false });
    state.pass = ui.ctx().cumulative_pass_nr();
    state.unsigned = unsigned;
    let choosing = ui.input(|input| choosing_candidate(&input.events, &mut state.composing));
    remember_composition(ui.ctx(), state);
    ui.input_mut(|input| input.events.retain_mut(|event| match event {
        Event::Text(text) | Event::Paste(text) => accepts(text),
        Event::Ime(ImeEvent::Commit(text)) if !text.is_empty() && accepts(text) => {
            *event = Event::Text(std::mem::take(text));
            true
        }
        Event::Ime(_) => false,
        // These keys navigate the IME candidate list or edit its preedit.
        // Let the final commit reach the field as one ordinary insertion.
        Event::Key { pressed: true, key: Key::Enter, repeat: true, .. } => false,
        Event::Key { pressed: true, key: Key::Enter | Key::ArrowUp | Key::ArrowDown |
            Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End |
            Key::Backspace | Key::Delete, .. } if choosing => false,
        _ => true,
    }));
}

pub(crate) fn digits(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Edit a short formatted value as a single replacement, including when the
/// clipboard text would fit on its own but would overflow the current value.
pub(crate) fn structured(
    ui: &mut Ui, id: Id, text: &mut String, max_bytes: usize, accepts: impl Fn(&str) -> bool,
    draw: impl FnOnce(&mut Ui, egui::TextEdit<'_>) -> Response,
) -> Response {
    // A fragment has no position yet: "7000" can fill the port in an IPv4
    // address. Check the alphabet before egui normalizes single-line pastes,
    // then validate the whole candidate at the actual cursor in insert_text.
    restrict(ui, id, false, |part| part.len() <= max_bytes
        && part.chars().all(|c| accepts(c.encode_utf8(&mut [0; 4]))));
    edit_buffer(ui, id, text, max_bytes, &accepts, draw)
}

fn edit_buffer(
    ui: &mut Ui, id: Id, text: &mut String, max_bytes: usize, accepts: &dyn Fn(&str) -> bool,
    draw: impl FnOnce(&mut Ui, egui::TextEdit<'_>) -> Response,
) -> Response {
    let mut buffer = StructuredValue { text, max_bytes, accepts, replaced: None, rejected: None };
    let response = draw(ui, egui::TextEdit::singleline(&mut buffer).id(id));
    if let Some(range) = buffer.rejected && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
        if state.cursor.char_range().is_some_and(|cursor| collapsed_at_start(cursor, range)) {
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), id);
            ui.ctx().request_repaint();
        }
    }
    response
}

struct StructuredValue<'a> {
    text: &'a mut String,
    max_bytes: usize,
    accepts: &'a dyn Fn(&str) -> bool,
    replaced: Option<(egui::text::CCursorRange, String)>,
    rejected: Option<egui::text::CCursorRange>,
}

fn collapsed_at_start(cursor: egui::text::CCursorRange, selection: egui::text::CCursorRange) -> bool {
    cursor.is_empty() && cursor.primary.index == selection.as_sorted_char_range().start
}

pub(crate) fn select_chars(ctx: &egui::Context, id: Id, range: std::ops::Range<usize>) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(range.start), CCursor::new(range.end))));
    state.store(ctx, id);
}

impl egui::TextBuffer for StructuredValue<'_> {
    fn type_id(&self) -> std::any::TypeId { std::any::TypeId::of::<StructuredValue<'static>>() }
    fn is_mutable(&self) -> bool { true }
    fn as_str(&self) -> &str { self.text }

    fn delete_char_range(&mut self, range: std::ops::Range<usize>) {
        self.replaced = None;
        self.rejected = None;
        egui::TextBuffer::delete_char_range(self.text, range);
    }

    fn delete_selected(&mut self, range: &egui::text::CCursorRange) -> egui::text::CCursor {
        // TextEdit deletes the selection before inserting a paste or IME commit.
        // Another edit can arrive before this widget has painted the restored selection.
        let range = self.rejected.take().filter(|last| collapsed_at_start(*range, *last)).unwrap_or(*range);
        self.replaced = (!range.is_empty()).then(|| (range, self.text.clone()));
        egui::TextBuffer::delete_selected(self.text, &range)
    }

    fn insert_text(&mut self, part: &str, index: usize) -> usize {
        if self.text.len().saturating_add(part.len()) <= self.max_bytes {
            let mut candidate = self.text.clone();
            let inserted = egui::TextBuffer::insert_text(&mut candidate, part, index);
            if (self.accepts)(&candidate) {
                *self.text = candidate;
                self.replaced = None;
                self.rejected = None;
                return inserted;
            }
        }
        if let Some((range, original)) = self.replaced.take() {
            *self.text = original;
            self.rejected = Some(range);
        }
        0
    }

    fn replace_with(&mut self, previous: &str) {
        // Undo may restore an incomplete edit, e.g. after deleting a separator.
        self.replaced = None;
        self.rejected = None;
        egui::TextBuffer::replace_with(self.text, previous);
    }
}

/// Keep the native spinner's dragging, arrow keys and accessibility actions.
/// Only the resting display uses a unit or a translated name for zero.
pub(crate) fn unsigned<T: egui::emath::Numeric>(
    ui: &mut Ui, size: Vec2, value: &mut T, max: u32,
    display: impl Fn(u32) -> String,
) -> Response {
    ui.add_sized(size, |ui: &mut Ui| {
        let id = ui.next_auto_id();
        let editing = ui.is_enabled() && ui.memory_mut(|memory| {
            memory.interested_in_focus(id, ui.layer_id());
            memory.has_focus(id)
        });
        let original = value.to_f64() as u32;
        let mut number = original.min(max);
        let enabled = ui.is_enabled();
        let max_digits = max.checked_ilog10().unwrap_or(0) as usize + 1;
        let parse = |text: &str| {
            if text.len() > max_digits || !digits(text) { return None; }
            text.parse::<u32>().ok().filter(|&n| n <= max)
        };
        let mut requested_draft = None;
        if editing {
            // Filter composition keys before interpreting the spinner shortcuts.
            restrict(ui, id, true, |part| part.len() <= max_digits && digits(part));
        }
        ui.input_mut(|input| input.events.retain(|event| {
            use egui::accesskit::{Action, ActionData};
            number = match event {
                Event::AccessKitActionRequest(request) if request.target == egui::accesskit::NodeId(id.value()) => {
                    match (&request.action, &request.data) {
                        // Windows exposes both ValuePattern (text) and RangeValuePattern (number).
                        (Action::SetValue, Some(ActionData::Value(text))) if enabled => {
                            if let Some(next) = parse(text) {
                                number = next;
                                requested_draft = editing.then(|| text.to_string());
                            } else if editing && text.is_empty() {
                                requested_draft = Some(String::new());
                            }
                            return false;
                        }
                        (Action::SetValue, Some(ActionData::NumericValue(n)))
                            if enabled && n.fract() == 0. && (0.0..=f64::from(max)).contains(n) => *n as u32,
                        (Action::Increment, _) if enabled => number.saturating_add(1).min(max),
                        (Action::Decrement, _) if enabled => number.saturating_sub(1),
                        (Action::SetValue | Action::Increment | Action::Decrement, _) => return false,
                        _ => return true,
                    }
                }
                Event::Key { key, pressed: true, modifiers, .. } if editing && modifiers.is_none() => match key {
                    egui::Key::ArrowUp => number.saturating_add(1).min(max),
                    egui::Key::ArrowDown => number.saturating_sub(1),
                    _ => return true,
                },
                _ => return true,
            };
            requested_draft = (editing && matches!(event, Event::AccessKitActionRequest(_)))
                .then(|| number.to_string());
            false
        }));
        *value = T::from_f64(f64::from(number));
        let draft_id = id.with("unsigned-draft");
        let mut response = if editing {
            let cached = ui.data_mut(|data| data.remove_temp::<String>(draft_id));
            let just_focused = !ui.memory(|memory| memory.had_focus_last_frame(id)) || cached.is_none();
            let previous = cached.filter(|draft| !just_focused && original == number
                && (draft.is_empty() || draft.parse::<u32>().ok() == Some(number)));
            let replaced = requested_draft.is_some();
            let mut draft = requested_draft.or(previous).unwrap_or_else(|| number.to_string());
            if replaced {
                select_chars(ui.ctx(), id, draft.len()..draft.len());
            } else if just_focused {
                select_chars(ui.ctx(), id, 0..draft.len());
            }
            let accepts = |text: &str| text.is_empty() || parse(text).is_some();
            let response = edit_buffer(ui, id, &mut draft, max_digits, &accepts, |ui, edit| {
                ui.add(edit.horizontal_align(ui.layout().horizontal_align())
                    .vertical_align(ui.layout().vertical_align())
                    .margin(ui.spacing().button_padding)
                    .min_size(ui.spacing().interact_size)
                    .desired_width(ui.spacing().interact_size.x - 2. * ui.spacing().button_padding.x)
                    .font(ui.style().drag_value_text_style.clone()))
            });
            if let Some(accepted) = parse(&draft) {
                *value = T::from_f64(f64::from(accepted));
            }
            ui.data_mut(|data| data.insert_temp(draft_id, draft));
            response.widget_info(|| egui::WidgetInfo::drag_value(enabled, value.to_f64()));
            response
        } else {
            ui.data_mut(|data| data.remove::<String>(draft_id));
            egui::DragValue::new(value).range(0.0..=f64::from(max)).speed(1.)
                .custom_formatter(|n, _| display((n as u32).min(max))).ui(ui)
        };
        let current = value.to_f64();
        if current != f64::from(original) {
            response.mark_changed();
        }
        ui.ctx().accesskit_node_builder(response.id, |node| {
            use egui::accesskit::Action;
            node.set_numeric_value(current);
            node.set_min_numeric_value(0.);
            node.set_max_numeric_value(f64::from(max));
            node.set_numeric_value_step(1.);
            node.add_action(Action::SetValue);
            if current < f64::from(max) { node.add_action(Action::Increment); }
            if current > 0. { node.add_action(Action::Decrement); }
        });
        response
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers, RawInput, vec2};

    #[test]
    fn windows_value_and_range_patterns_respect_the_same_integer_limit() {
        use egui::accesskit::{Action, ActionData, ActionRequest, NodeId};
        for max in [u32::from(u16::MAX), crate::bandwidth::MAX_RATE_KIB] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut number = 0u32;
            let mut render = |events, enabled: bool| {
                let mut id = Id::NULL;
                let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if !enabled { ui.disable(); }
                        id = unsigned(ui, vec2(100., 32.), &mut number, max, |n| n.to_string()).id;
                    });
                });
                (id, number, ctx.data(|d| d.get_temp::<String>(id.with("unsigned-draft"))))
            };
            let id = render(vec![], true).0;
            let set = |data| Event::AccessKitActionRequest(ActionRequest {
                target: NodeId(id.value()), action: Action::SetValue, data: Some(data),
            });
            let text = |s: &str| set(ActionData::Value(s.into()));
            let range = |n| set(ActionData::NumericValue(n));
            assert_eq!(render(vec![text("21")], true).1, 21);
            ctx.memory_mut(|m| m.request_focus(id));
            render(vec![], true);
            assert_eq!(render(vec![text("00017")], true), (id, 17, Some("00017".into())));
            select_chars(&ctx, id, 3..5);
            for invalid in [text("2x3"), text("１２"), text("+42"), text(&(max + 1).to_string()),
                text("0000000"), range(f64::from(max) + 1.), range(1.25)] {
                assert_eq!(render(vec![invalid], true), (id, 17, Some("00017".into())));
            }
            assert_eq!(render(vec![Event::Text("4".into())], true), (id, 4, Some("0004".into())));
            let maximum = max.to_string();
            assert_eq!(render(vec![text(&maximum)], true), (id, max, Some(maximum)));
            assert_eq!(render(vec![text("")], true), (id, max, Some(String::new())));
            assert_eq!(render(vec![range(f64::from(max))], true), (id, max, Some(max.to_string())));
            assert_eq!(render(vec![text("12"), range(9.)], true), (id, 9, Some("9".into())));
            assert_eq!(render(vec![range(10.), text("0")], true), (id, 0, Some("0".into())));
            assert_eq!(render(vec![text("5"), range(7.)], false).1, 0);
        }
    }

    #[test]
    fn choosing_an_ime_candidate_preserves_the_number_focus_and_selected_digits() {
        for max in [u32::from(u16::MAX), crate::bandwidth::MAX_RATE_KIB] {
            for (commit, expected, corrected) in [("字", 17, 14), ("2x3", 17, 14), ("6", 16, 164)] {
                let ctx = egui::Context::default();
                let mut number = 17u32;
                let mut frame = |events| {
                    let mut id = Id::NULL;
                    let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            id = unsigned(ui, vec2(104., 32.), &mut number, max, |n| n.to_string()).id;
                        });
                    });
                    (id, number, ctx.memory(|m| m.has_focus(id)))
                };
                let key = |key, pressed| Event::Key {
                    key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
                };
                let id = frame(vec![]).0;
                ctx.memory_mut(|m| m.request_focus(id));
                frame(vec![]);
                select_chars(&ctx, id, 1..2);
                frame(vec![Event::Ime(ImeEvent::Preedit("候補".into()))]);
                for k in [Key::ArrowUp, Key::ArrowDown, Key::ArrowRight, Key::Backspace] {
                    assert_eq!(frame(vec![key(k, true), key(k, false)]), (id, 17, true));
                }
                let confirmed = vec![key(Key::Enter, true), Event::Ime(ImeEvent::Commit(commit.into())),
                    Event::Ime(ImeEvent::Disabled)];
                assert_eq!(frame(confirmed), (id, expected, true));
                assert_eq!(frame(vec![key(Key::Enter, false), Event::Text("4".into())]), (id, corrected, true));
                assert_eq!(frame(vec![key(Key::ArrowUp, true), key(Key::ArrowUp, false)]), (id, corrected + 1, true));
                assert_eq!(frame(vec![key(Key::Enter, true), key(Key::Enter, false)]), (id, corrected + 1, false));
            }
        }
    }

    #[test]
    fn spinner_rejects_bad_insertions_without_consuming_the_selection_or_changing_the_value() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut number = 0u16;
        let mut render = |events| {
            let mut id = Id::NULL;
            let output = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    id = unsigned(ui, vec2(104., 32.), &mut number, 65535, |n| {
                        if n == 0 { "Unlimited".into() } else { n.to_string() }
                    }).id;
                });
            });
            let drawn: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            }).collect();
            (id, number, drawn)
        };
        let (id, _, idle) = render(vec![]);
        assert!(idle.iter().any(|s| s == "Unlimited"));
        ctx.memory_mut(|m| m.request_focus(id));
        render(vec![]);
        let select_all = || Event::Key {
            key: Key::A, physical_key: None, pressed: true, repeat: false,
            modifiers: Modifiers { ctrl: true, command: true, ..Default::default() },
        };
        render(vec![select_all()]);
        assert_eq!(render(vec![Event::Text("17".into())]).1, 17);
        render(vec![select_all()]);
        for bad in [
            Event::Text("a".into()), Event::Paste("word".into()), Event::Paste("2x3".into()),
            Event::Paste("１２".into()), Event::Paste("17\n".into()), Event::Paste("1e2".into()),
            Event::Paste("−1".into()), Event::Paste("2.3".into()), Event::Paste("65536".into()),
            Event::Paste(format!("{}1", "0".repeat(4096))),
            Event::Ime(ImeEvent::Preedit("字".into())), Event::Ime(ImeEvent::Commit("字".into())),
        ] {
            let (_, value, ink) = render(vec![bad]);
            assert_eq!(value, 17);
            assert!(ink.iter().any(|s| s == "17"), "{ink:?}");
        }
        assert_eq!(render(vec![Event::Paste("23".into())]).1, 23);
        render(vec![select_all()]);
        assert_eq!(render(vec![Event::Ime(ImeEvent::Commit("65535".into()))]).1, 65535);
        let (_, value, ink) = render(vec![Event::Text("7".into())]);
        assert_eq!(value, 65535);
        assert!(ink.iter().any(|s| s == "65535"), "{ink:?}");
        select_chars(&ctx, id, 4..5);
        assert_eq!(render(vec![Event::Text("9".into())]).1, 65535);
        assert_eq!(render(vec![Event::Text("4".into())]).1, 65534);
        for (first, second) in [("9", "4"), ("4", "9")] {
            render(vec![select_all(), Event::Paste("65535".into())]);
            select_chars(&ctx, id, 4..5);
            let (_, value, ink) = render(vec![Event::Text(first.into()), Event::Paste(second.into())]);
            assert_eq!(value, 65534);
            assert!(ink.iter().any(|s| s == "65534"), "{ink:?}");
        }
        render(vec![select_all(), Event::Cut]);
        assert_eq!(render(vec![Event::Text("junk".into())]).1, 65534);
        render(vec![select_all()]);
        assert_eq!(render(vec![Event::Text("00017".into())]).1, 17);
        let (_, value, ink) = render(vec![Event::Text("8".into())]);
        assert_eq!(value, 17);
        assert!(ink.iter().any(|s| s == "00017"), "{ink:?}");
        render(vec![select_all()]);
        assert_eq!(render(vec![Event::Text("0".into())]).1, 0);
        ctx.memory_mut(|m| m.surrender_focus(id));
        assert!(render(vec![]).2.iter().any(|s| s == "Unlimited"));
    }
}
