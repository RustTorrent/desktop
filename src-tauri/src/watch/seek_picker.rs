use super::{Watch, controls};
use crate::engine::scenes::{Edit, Scene};
use crate::i18n::{tf, tr};
use eframe::egui::{self, Align, Color32, Frame, Id, Layout, RichText, Stroke, vec2};

mod scenes;
mod scene_list;
pub(super) use scenes::Scenes;

pub(super) struct SeekPicker {
    input: String,
    origin_ms: i64,
    focus_input: bool,
    composing_time: bool,
    reveal_chapter: bool,
    previous_focus: Option<Id>,
    scenes_tab: bool,
    scene_editor: Option<scene_list::Editor>,
    edit_error: Option<String>,
    focus_scene: Option<i64>,
}

#[derive(Debug)]
enum Action {
    Open,
    Close,
    Seek(i64),
    Edit(Edit),
    Reload,
}

fn time_fragment(text: &str) -> bool {
    if text.chars().count() > 24 { return false; }
    let unsigned = text.strip_prefix(['+', '-', '−']).unwrap_or(text);
    let whole = match unsigned.split_once(['.', ',']) {
        Some((whole, fraction)) if fraction.len() <= 3 && crate::field_input::digits(fraction) => whole,
        Some(_) => return false,
        None => unsigned,
    };
    whole.split(':').enumerate().all(|(i, part)| {
        i < 3 && crate::field_input::digits(part)
            && (i == 0 || part.is_empty()
                || (part.len() <= 2 && part.parse::<u8>().is_ok_and(|n| n < 60)))
    })
}

// An unsigned duration, with an optional millisecond part on the seconds.
fn parse_time(input: &str) -> Option<i64> {
    let mut seconds = 0i64;
    let (whole, millis) = match input.split_once(['.', ',']) {
        Some((whole, digits)) => {
            if !(1..=3).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let millis = digits.parse::<i64>().ok()? * 10_i64.pow(3 - digits.len() as u32);
            (whole, millis)
        }
        None => (input, 0),
    };
    for (index, part) in whole.split(':').enumerate() {
        if index > 2 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value: i64 = part.parse().ok()?;
        if index > 0 && (part.len() > 2 || value >= 60) {
            return None;
        }
        seconds = seconds.checked_mul(60)?.checked_add(value)?;
    }
    seconds.checked_mul(1000)?.checked_add(millis)
}

#[derive(Debug, PartialEq)]
enum TimeError {
    Format,
    BeforeStart,
    PastEnd,
}

fn destination(input: &str, origin: i64, length: i64) -> Result<i64, TimeError> {
    let input = input.trim();
    let target = if let Some(value) = input.strip_prefix('+') {
        origin
            .checked_add(parse_time(value).ok_or(TimeError::Format)?)
            .ok_or(TimeError::PastEnd)?
    } else if let Some(value) = input.strip_prefix(['-', '−']) {
        origin - parse_time(value).ok_or(TimeError::Format)?
    } else {
        parse_time(input).ok_or(TimeError::Format)?
    };
    if target < 0 {
        return Err(TimeError::BeforeStart);
    }
    if target > length {
        return Err(TimeError::PastEnd);
    }
    Ok(super::timeline::seek_target(target, length))
}

pub(crate) fn display_time(ms: i64, precise: bool) -> String {
    let time = controls::time(ms);
    if precise && ms % 1000 != 0 {
        format!("{time}{}{:03}", crate::i18n::decimal_separator(), ms % 1000)
    } else {
        time
    }
}

impl Watch {
    pub(super) fn open_seek_picker(&mut self, ctx: &egui::Context) {
        if self.can_seek() {
            self.seek_picker = Some(SeekPicker::new(ctx, self.at().clamp(0, self.length())));
        }
    }

    pub(super) fn show_seek_picker(&mut self, ctx: &egui::Context) {
        let Some(mut picker) = self.seek_picker.take() else {
            return;
        };
        let length = self.length();
        let seekable = self.can_seek();
        match picker.show(ctx, length, seekable, |picker, ui| {
            if picker.scenes_tab {
                picker.scene_list(ui, &self.scenes, self.scene_time(), length, seekable)
            } else if self.chapter_list(ui, &mut picker.reveal_chapter) {
                Action::Close
            } else {
                Action::Open
            }
        }) {
            Action::Open => self.seek_picker = Some(picker),
            Action::Seek(target) => self.seek(target),
            Action::Close => (),
            Action::Edit(edit) => {
                self.request_scenes(ctx, Some(edit));
                self.seek_picker = Some(picker);
            }
            Action::Reload => {
                self.request_scenes(ctx, None);
                self.seek_picker = Some(picker);
            }
        }
    }
}

impl SeekPicker {
    fn new(ctx: &egui::Context, origin_ms: i64) -> Self {
        Self {
            input: String::new(), origin_ms, focus_input: true, reveal_chapter: true, previous_focus: ctx.memory(|m| m.focused()),
            scenes_tab: false, scene_editor: None, edit_error: None, focus_scene: None, composing_time: false,
        }
    }

    fn new_scene(ctx: &egui::Context, at_ms: i64, entries: &[Scene]) -> Self {
        let mut picker = Self::new(ctx, at_ms);
        picker.scenes_tab = true;
        picker.scene_editor = Some(scene_list::Editor::for_time(at_ms, entries));
        picker
    }

    fn submitted_time(&mut self, ctx: &egui::Context, input_id: Id) -> bool {
        if self.scenes_tab {
            self.composing_time = false;
            return false;
        }
        crate::field_input::submitted(ctx, input_id, &mut self.composing_time)
    }

    fn show(
        &mut self,
        ctx: &egui::Context,
        length: i64,
        seekable: bool,
        details: impl FnOnce(&mut Self, &mut egui::Ui) -> Action,
    ) -> Action {
        let input_id = Id::new("destino-de-reproduccion");
        let enter = self.submitted_time(ctx, input_id);
        let mut action = Action::Open;
        let response = egui::Modal::new(Id::new("saltar-a-posicion"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(
                Frame::new()
                    .fill(controls::PANEL)
                    .stroke(Stroke::new(1., controls::LINE))
                    .corner_radius(6)
                    .inner_margin(16),
            )
            .show(ctx, |ui| {
                controls::set_style(ui);
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(220., 420.));
                ui.heading(tr("Ir a un momento"));
                ui.horizontal(|ui| {
                    if ui.selectable_label(!self.scenes_tab, tr("Tiempo y capítulos")).clicked() && self.scenes_tab {
                        self.scenes_tab = false;
                        self.focus_input = true;
                        self.reveal_chapter = true;
                    }
                    if ui.selectable_label(self.scenes_tab, tr("Escenas guardadas")).clicked() {
                        self.scenes_tab = true;
                    }
                });
                ui.add_space(8.);
                if self.scenes_tab {
                    action = details(self, ui);
                    return;
                }
                let label = ui
                    .horizontal(|ui| {
                        let label = ui.label(tr("Tiempo de destino"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.weak(tf("Duración · {0}", &[&controls::time(length)]));
                        });
                        label
                    })
                    .inner;
                // A leading Unicode minus takes three UTF-8 bytes.
                let field = crate::field_input::structured(ui, input_id, &mut self.input, 26, time_fragment, |ui, edit| {
                    ui.add(edit
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .min_size(vec2(0., 28.))
                            .vertical_align(Align::Center)
                            .hint_text(tr("Ej. 1:30, +15, −10")))
                        .labelled_by(label.id)
                });
                if std::mem::take(&mut self.focus_input) {
                    field.request_focus();
                }
                let input = self.input.trim();
                let parsed = destination(input, self.origin_ms, length);
                let target = parsed.as_ref().ok().copied().filter(|_| seekable);
                let precise = input.contains(['.', ',']);
                let origin = display_time(self.origin_ms, precise);
                let feedback = match parsed {
                    Ok(ms) => tf("Destino · {0}", &[&display_time(ms, precise || ms == length.saturating_sub(1))]),
                    Err(_) if input.is_empty() => tf("Usa + o − para saltar desde {0}.", &[&origin]),
                    Err(TimeError::BeforeStart) => tr("El destino queda antes del inicio.").to_owned(),
                    Err(TimeError::PastEnd) => tr("El tiempo supera la duración del archivo.").to_owned(),
                    Err(TimeError::Format) => tr("Introduce segundos, minutos:segundos u horas:minutos:segundos.").to_owned(),
                };
                ui.ctx().accesskit_node_builder(field.id, |node| {
                    node.set_description(feedback.as_str());
                });
                ui.horizontal_wrapped(|ui| {
                    ui.weak(&feedback);
                    if target.is_some() && input.starts_with(['+', '-', '−']) {
                        ui.weak(tf("Desde {0}", &[&origin]));
                    }
                });
                ui.add_space(6.);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let go = ui.add_enabled(
                            target.is_some(),
                            egui::Button::new(RichText::new(tr("Saltar")).color(
                                if target.is_some() {
                                    controls::TEXT
                                } else {
                                    controls::MUTED
                                },
                            ))
                            .fill(if target.is_some() {
                                controls::OXIDE
                            } else {
                                controls::LINE
                            })
                            .min_size(vec2(68., 28.)),
                        );
                        if (go.clicked() || enter)
                            && let Some(target) = target
                        {
                            action = Action::Seek(target);
                        }
                        if ui.add(egui::Button::new(tr("Cancelar")).min_size(vec2(68., 28.))).clicked() {
                            action = Action::Close;
                        }
                    })
                });
                let extra = details(self, ui);
                if !matches!(extra, Action::Open) {
                    action = extra;
                }
            });
        if matches!(action, Action::Open) && response.should_close() {
            action = Action::Close;
        }
        if matches!(action, Action::Close | Action::Seek(_))
            && let Some(id) = self.previous_focus
        {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Key;

    fn key(key: Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn tap(keycode: Key) -> Vec<egui::Event> {
        vec![key(keycode, true), key(keycode, false)]
    }

    #[test]
    fn confirming_an_ime_candidate_keeps_the_time_field_open_until_a_separate_enter() {
        use egui::{Event, ImeEvent};
        for (commit, expected_text, destination) in [("+12", "+12", 54_000), ("12秒", "5", 5_000)] {
            let ctx = egui::Context::default();
            let mut picker = SeekPicker::new(&ctx, 42_000);
            picker.input = "5".into();
            let id = Id::new("destino-de-reproduccion");
            let mut frame = |events| {
                let mut action = Action::Open;
                let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    action = picker.show(ctx, 70_000, true, |_, _| Action::Open);
                });
                (action, picker.input.clone(), ctx.memory(|m| m.has_focus(id)))
            };
            frame(vec![]);
            frame(vec![]);
            crate::field_input::select_chars(&ctx, id, 0..1);
            frame(vec![Event::Ime(ImeEvent::Preedit("候補".into()))]);
            assert!(matches!(frame(tap(Key::Enter)), (Action::Open, _, true)));
            let (action, text, focused) = frame(vec![Event::Ime(ImeEvent::Commit(commit.into())),
                Event::Ime(ImeEvent::Disabled), key(Key::Enter, true)]);
            assert!(matches!(action, Action::Open) && focused);
            assert_eq!(text, expected_text);
            assert!(matches!(frame(vec![key(Key::Enter, true)]), (Action::Open, _, true)));
            frame(vec![key(Key::Enter, false)]);
            assert!(matches!(frame(tap(Key::Enter)).0, Action::Seek(at) if at == destination));
        }
    }

    #[test]
    fn a_paste_never_becomes_a_different_seek_by_truncation() {
        let ctx = egui::Context::default();
        let mut picker = SeekPicker::new(&ctx, 42_000);
        picker.input = "0".into();
        let id = Id::new("destino-de-reproduccion");
        let frame = |picker: &mut SeekPicker, events| {
            let mut action = Action::Open;
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                action = picker.show(ctx, 70_000, true, |_, _| Action::Open);
            });
            action
        };
        frame(&mut picker, vec![]);
        frame(&mut picker, vec![]);
        crate::field_input::select_chars(&ctx, id, 1..1);
        let padded = format!("{:024}", 12);
        frame(&mut picker, vec![egui::Event::Paste(padded)]);
        assert_eq!(picker.input, "0");
        crate::field_input::select_chars(&ctx, id, 0..1);
        for bad in ["+2 sec", "1.2,3", "12:00\n", "1++3", "3:99", "1:60:10", "−2:00:60,05"] {
            frame(&mut picker, vec![egui::Event::Paste(bad.into())]);
            assert_eq!(picker.input, "0");
            assert_eq!(egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap().as_sorted_char_range(), 0..1);
        }
        frame(&mut picker, vec![egui::Event::Paste("0:30".into())]);
        crate::field_input::select_chars(&ctx, id, 2..4);
        frame(&mut picker, vec![egui::Event::Text("60".into()), egui::Event::Paste("59".into())]);
        assert_eq!(picker.input, "0:59");
        crate::field_input::select_chars(&ctx, id, 0..4);
        frame(&mut picker, vec![egui::Event::Paste("−0:10,125".into())]);
        assert!(matches!(frame(&mut picker, tap(Key::Enter)), Action::Seek(31_875)));
    }

    #[test]
    fn dialog_stays_in_view_and_invalid_enter_preserves_editing_focus() {
        for (width, height) in [(1060., 670.), (680., 470.)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let caller = Id::new("control-de-tiempo");
            let field = Id::new("destino-de-reproduccion");
            let mut picker = SeekPicker {
                previous_focus: Some(caller),
                ..SeekPicker::new(&ctx, 48_000)
            };
            let frame = |picker: &mut SeekPicker, events| {
                let mut action = Action::Open;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, height),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.interact(ui.max_rect(), caller, egui::Sense::click());
                        });
                        action = picker.show(ctx, 72_000, true, |_, ui| {
                            ui.separator();
                            ui.label("Capítulos");
                            if ui.button("Primeras luces").clicked() { Action::Close } else { Action::Open }
                        });
                    },
                );
                (action, output.platform_output.accesskit_update.unwrap())
            };
            for _ in 0..3 {
                frame(&mut picker, vec![]);
            }
            assert!(ctx.memory(|m| m.has_focus(field)));
            let (_, tree) = frame(&mut picker, vec![egui::Event::Text("1:".into())]);
            assert_eq!(picker.input, "1:");
            for name in [
                "Ir a un momento",
                "Tiempo de destino",
                "Saltar",
                "Primeras luces",
            ] {
                let node = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
                    .unwrap_or_else(|| panic!("Missing control: {name}"));
                let rect = node.1.bounds().unwrap();
                assert!(
                    0. <= rect.y0 && rect.y1 <= height as f64 && rect.y0 < rect.y1,
                    "{name}: {rect:?}"
                );
                if name == "Saltar" {
                    assert!(node.1.is_disabled());
                }
            }
            assert!(matches!(frame(&mut picker, tap(Key::Enter)).0, Action::Open));
            assert!(ctx.memory(|m| m.has_focus(field)));
            picker.input = "1:13".to_owned();
            assert!(matches!(frame(&mut picker, tap(Key::Enter)).0, Action::Open));
            picker.input = "-1:00".to_owned();
            let (action, tree) = frame(&mut picker, tap(Key::Enter));
            assert!(matches!(action, Action::Open));
            assert!(ctx.memory(|m| m.has_focus(field)));
            assert!(tree.nodes.iter().any(|(_, n)| n.description() == Some(tr("El destino queda antes del inicio."))));
            picker.input = "-0:16".into();
            let (_, tree) = frame(&mut picker, vec![]);
            assert!(tree.nodes.iter().any(|(_, n)| n.description() == Some("Destino · 0:32")));
            assert!(matches!(frame(&mut picker, tap(Key::Enter)).0, Action::Seek(32_000)));
            picker.focus_input = true;
            frame(&mut picker, vec![]);
            picker.input = "1:12".to_owned();
            assert!(matches!(
                frame(&mut picker, tap(Key::Enter)).0,
                Action::Seek(71_999)
            ));
            assert!(ctx.memory(|m| m.has_focus(caller)));
            picker.focus_input = true;
            frame(&mut picker, vec![]);
            assert!(matches!(frame(&mut picker, tap(Key::Escape)).0, Action::Close));
            assert!(ctx.memory(|m| m.has_focus(caller)));
        }
    }

    #[test]
    fn seconds_minutes_and_hours_resolve_to_the_same_playhead() {
        for value in [" 3609 ", "60:09", "1:00:09", "1:0:9"] {
            assert!(time_fragment(value.trim()));
            assert_eq!(destination(value, 35_000, 4_000_000), Ok(3_609_000), "{value}");
        }
        assert!(time_fragment("90"));
        assert_eq!(destination("90", 0, 120_000), Ok(90_000));
        assert_eq!(parse_time("0:00"), Some(0));
    }

    #[test]
    fn signed_inputs_keep_the_opening_position_and_accept_milliseconds() {
        let origin = 48_625;
        for (input, ms) in [("+15", 63_625), (" −0:16 ", 32_625), ("-0,625", 48_000),
            ("+0.125", 48_750), ("1:02.4", 62_400), ("1:02,04", 62_040),
            ("0.001", 1), ("-48.625", 0), ("+23.375", 71_999)] {
            assert_eq!(destination(input, origin, 72_000), Ok(ms), "{input}");
        }
        assert_eq!(destination("-48.626", origin, 72_000), Err(TimeError::BeforeStart));
        assert_eq!(destination("+23.376", origin, 72_000), Err(TimeError::PastEnd));
        assert_eq!(destination("+2", i64::MAX - 5, i64::MAX), Err(TimeError::PastEnd));
        assert_eq!(destination("+", origin, 72_000), Err(TimeError::Format));
    }

    #[test]
    fn rejects_invalid_incomplete_and_overflowing_times() {
        for value in [
            "",
            "-1",
            "+1",
            "3:",
            ":10",
            "0:60",
            "4:60:00",
            "1:2:3:4",
            "1:001",
            "0: 05",
            "10,",
            "1.5:00",
            "1:02.0000",
            "1,2.3",
            "9223372036854775807",
            "99999999999999999:00:00",
        ] {
            assert_eq!(parse_time(value), None, "{value}");
        }
    }
}
