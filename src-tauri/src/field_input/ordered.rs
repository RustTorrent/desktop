use super::{composition_id, deactivated, protect_ime_escape, FieldComposition};
use eframe::egui::{self, accesskit::{Action, NodeId}, Event, Id, ImeEvent, Key, RawInput};

#[derive(Clone)]
struct Pending {
    field: Option<Id>,
    pass: u64,
    events: Vec<Event>,
}

/// TextEdit processes its caret, paste and undo together, but the spinner
/// processes steps before drawing TextEdit. Deliver a later step or focus
/// change in the next pass, after the preceding edit has reached the draft.
pub(crate) fn prepare_input(ctx: &egui::Context, raw: &mut RawInput) {
    let viewport = raw.viewport_id;
    let pending_id = viewport.0.with("unsigned-pending-events");
    let pending = ctx.data_mut(|data| data.remove_temp::<Option<Pending>>(pending_id)).flatten();
    let pass = ctx.cumulative_pass_nr_for(viewport);
    // Windows can deliver keyboard and accessibility actions to a logically focused
    // editor without a foreground activation. A real focus loss cancels queued work.
    let live = !raw.viewport().close_requested() && !deactivated(raw);
    let owner = ctx.data(|data| data.get_temp::<FieldComposition>(composition_id(viewport)));
    let owner = owner.filter(|state| state.unsigned && state.pass.checked_add(1) == Some(pass) && live);
    if let Some(mut queued) = pending && live && queued.pass < pass
        && queued.field.is_none_or(|id| owner.is_some_and(|state| state.field == id))
    {
        queued.events.append(&mut raw.events);
        raw.events = queued.events;
    }
    if let Some(owner) = owner
        && let Some((cut, field)) = split_before(&raw.events, owner.field, owner.composing)
    {
        let events = raw.events.split_off(cut);
        ctx.data_mut(|data| data.insert_temp(pending_id, Some(Pending { field, pass, events })));
        ctx.request_repaint_of(viewport);
    }
    // A candidate in the suffix belongs to the field focused in the next pass.
    protect_ime_escape(ctx, raw);
}

fn split_before(events: &[Event], field: Id, mut composing: bool) -> Option<(usize, Option<Id>)> {
    let mut editor = false;
    let mut stepped = false;
    let mut focus_transfer = false;
    let mut ime_in_batch = composing;
    for (index, event) in events.iter().enumerate() {
        if focus_transfer {
            // Let the click (including its release), Tab or accessibility request
            // reach its destination. Subsequent edits belong to the newly focused
            // widget, which can be a different spinner or an unrestricted field.
            if matches!(event, Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy | Event::Ime(_) |
                Event::Key { pressed: true, .. } | Event::AccessKitActionRequest(_)) {
                return Some((index, None));
            }
            continue;
        }
        let step = match event {
            Event::Key { key: Key::ArrowUp | Key::ArrowDown, pressed: true, modifiers, .. } =>
                !composing && modifiers.is_none(),
            Event::AccessKitActionRequest(request) => request.target == NodeId(field.value())
                && matches!(request.action, Action::Increment | Action::Decrement | Action::SetValue),
            _ => false,
        };
        if step {
            if editor { return Some((index, Some(field))); }
            stepped = true;
            continue;
        }
        focus_transfer = match event {
            Event::Key { key: Key::Tab, pressed: true, .. } => !composing,
            Event::PointerButton { pressed: true, .. } => true,
            Event::AccessKitActionRequest(request) => matches!(request.action, Action::Focus | Action::Click),
            _ => false,
        };
        let submit = !ime_in_batch && matches!(event, Event::Key { key: Key::Enter | Key::Escape, pressed: true, .. });
        if (focus_transfer || submit) && (editor || stepped) { return Some((index, Some(field))); }
        match event {
            Event::Ime(ImeEvent::Preedit(s)) => composing = !s.is_empty(),
            Event::Ime(ImeEvent::Commit(_) | ImeEvent::Disabled) => composing = false,
            _ => {}
        }
        ime_in_batch |= composing || matches!(event, Event::Ime(ImeEvent::Commit(_) | ImeEvent::Disabled));
        editor |= matches!(event,
            Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy | Event::Ime(_) |
            Event::Key { pressed: true, .. }
        ) || matches!(event, Event::AccessKitActionRequest(r) if r.target == NodeId(field.value()) && r.action == Action::SetTextSelection);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{ActionData, ActionRequest};

    fn key(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    struct Form {
        ctx: egui::Context,
        viewport: egui::ViewportId,
        field: Id,
        value: u16,
        draft: Option<String>,
        foreground: bool,
    }

    impl Form {
        fn new(viewport: egui::ViewportId) -> Self {
            let mut form = Self { ctx: Default::default(), viewport, field: Id::NULL, value: 5, draft: None, foreground: true };
            form.frame(vec![], true);
            form.frame(vec![], false);
            super::super::select_chars(&form.ctx, form.field, 0..1);
            form
        }

        fn frame(&mut self, events: Vec<Event>, focus: bool) {
            let mut raw = RawInput { viewport_id: self.viewport, focused: self.foreground, events, ..Default::default() };
            raw.viewports.entry(self.viewport).or_default();
            prepare_input(&self.ctx, &mut raw);
            let _ = self.ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let field = super::super::unsigned(ui, egui::vec2(88., 32.), &mut self.value, 65535, |n| n.to_string());
                    if focus { field.request_focus(); }
                    self.field = field.id;
                    self.draft = ui.data(|d| d.get_temp::<String>(field.id.with("unsigned-draft")));
                    let _ = ui.button("Save");
                });
            });
        }

        fn set(&self, n: f64) -> Event {
            Event::AccessKitActionRequest(ActionRequest {
                target: NodeId(self.field.value()), action: Action::SetValue, data: Some(ActionData::NumericValue(n)),
            })
        }
    }

    #[test]
    fn paste_step_and_windows_setters_keep_their_order_in_both_viewports() {
        for viewport in [egui::ViewportId::ROOT, egui::ViewportId::from_hash_of("detached settings")] {
            for (reverse, expected) in [(false, 22), (true, 21)] {
                let mut form = Form::new(viewport);
                let mut events = vec![Event::Paste("21".into()), key(Key::ArrowUp)];
                if reverse { events.reverse(); }
                form.frame(events, false);
                form.frame(vec![], false);
                assert_eq!(form.value, expected);
                assert_eq!(form.draft, Some(expected.to_string()));
            }
            let mut form = Form::new(viewport);
            form.frame(vec![Event::Paste("21".into()), form.set(17.)], false);
            // A new OS event arrives before the queued setter has been delivered.
            form.frame(vec![Event::Text("3".into())], false);
            assert_eq!(form.value, 173);
            assert_eq!(form.draft.as_deref(), Some("173"));
            form.frame(vec![form.set(19.), Event::Text("4".into()), key(Key::ArrowDown), key(Key::Tab)], false);
            form.frame(vec![], false);
            form.frame(vec![], false);
            assert_eq!(form.value, 193);
            assert!(form.draft.is_none(), "Tab should move focus after the edit");
        }
    }

    #[test]
    fn an_ime_commit_precedes_the_next_step_and_an_abandoned_viewport_drops_its_step() {
        let mut form = Form::new(egui::ViewportId::ROOT);
        form.frame(vec![Event::Ime(ImeEvent::Preedit("候補".into())), key(Key::ArrowDown),
            Event::Ime(ImeEvent::Commit("21".into())), key(Key::ArrowUp)], false);
        assert_eq!(form.value, 21);
        form.frame(vec![], false);
        assert_eq!(form.value, 22);
        super::super::select_chars(&form.ctx, form.field, 0..2);
        form.frame(vec![Event::Paste("10".into()), key(Key::ArrowDown)], false);
        assert_eq!(form.value, 10);
        form.frame(vec![Event::WindowFocused(false)], false);
        form.frame(vec![], false);
        assert_eq!(form.value, 10);
    }

    #[test]
    fn delivered_edits_keep_their_order_without_foreground_activation_and_after_a_window_switch() {
        let mut form = Form::new(egui::ViewportId::ROOT);
        form.foreground = false;
        form.frame(vec![], false);
        for expected in [3, 5] {
            let mut events = Vec::new();
            if expected == 5 {
                form.foreground = true;
                events.push(Event::WindowFocused(true));
            }
            super::super::select_chars(&form.ctx, form.field, 0..1);
            events.extend([Event::Text((expected - 1u16).to_string()), key(Key::ArrowUp)]);
            form.frame(events, false);
            form.frame(vec![], false);
            assert_eq!(form.value, expected);
            if expected == 3 {
                super::super::select_chars(&form.ctx, form.field, 0..1);
                form.frame(vec![Event::Text("8".into()), key(Key::ArrowUp)], false);
                form.frame(vec![Event::WindowFocused(false)], false);
                assert_eq!(form.value, 8, "discard the step left in the deactivated window");
            }
        }
    }

    #[test]
    fn tab_and_accessibility_focus_deliver_the_remaining_edits_to_the_new_field() {
        for next_is_number in [true, false] {
            for use_tab in [true, false] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut a = 5u16;
                let mut b = 7u16;
                let mut name = String::new();
                let mut opening = true;
                let mut draw = |events| {
                    let mut raw = RawInput { events, ..Default::default() };
                    prepare_input(&ctx, &mut raw);
                    let mut ids = [Id::NULL; 2];
                    let _ = ctx.run(raw, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let size = egui::vec2(88., 32.);
                            let first = super::super::unsigned(ui, size, &mut a, 65535, |n| n.to_string());
                            if std::mem::take(&mut opening) { first.request_focus(); }
                            let second = if next_is_number {
                                super::super::unsigned(ui, size, &mut b, 65535, |n| n.to_string())
                            } else {
                                ui.text_edit_singleline(&mut name)
                            };
                            ids = [first.id, second.id];
                        });
                    });
                    ids
                };
                draw(vec![]);
                let [first, second] = draw(vec![]);
                super::super::select_chars(&ctx, first, 0..1);
                let focus = if use_tab { key(Key::Tab) } else {
                    Event::AccessKitActionRequest(ActionRequest { target: NodeId(second.value()), action: Action::Focus, data: None })
                };
                let mut batch = vec![Event::Paste("21".into()), focus];
                if next_is_number {
                    batch.extend([Event::Ime(ImeEvent::Preedit("候補".into())), Event::Ime(ImeEvent::Commit("33".into())),
                        key(Key::ArrowUp), Event::Text("4".into())]);
                } else {
                    batch.extend([Event::Text("33".into()), key(Key::ArrowUp), Event::Text("4".into())]);
                }
                draw(batch);
                for _ in 0..4 { draw(vec![]); }
                assert_eq!(a, 21);
                if next_is_number { assert_eq!(b, 344); } else { assert_eq!(name, "433"); }
            }
        }
    }
}
