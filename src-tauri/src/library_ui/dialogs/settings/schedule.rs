use super::*;
use crate::bandwidth::{Schedule, ScheduledChange};
use chrono::{DateTime, Local};

pub(super) const LABEL: &str = "Programar el perfil alternativo";
const OFF_HINT: &str = "Usa los límites alternativos en el horario guardado.";
const ON_HINT: &str = "Marca los días en que empieza el horario.";
const DAYS: [(&str, &str); 7] = [
    ("Lun", "Lunes"),
    ("Mar", "Martes"),
    ("Mié", "Miércoles"),
    ("Jue", "Jueves"),
    ("Vie", "Viernes"),
    ("Sáb", "Sábado"),
    ("Dom", "Domingo"),
];

pub(super) fn keywords() -> String {
    DAYS.iter().map(|&(_, day)| tr(day))
        .chain([tr("Hora de inicio"), tr("Hora de fin"), tr("Hora local"), tr("Límites de velocidad"), tr("Horario")])
        .collect::<Vec<_>>().join(" ")
}

fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn start_days(mask: u8) -> String {
    if mask == 0b111_1111 {
        return tr("Todos los días").to_owned();
    }
    let mut ranges = Vec::new();
    let mut day = 0;
    while day < DAYS.len() {
        if mask & (1 << day) == 0 {
            day += 1;
            continue;
        }
        let first = day;
        day += 1;
        while day < DAYS.len() && mask & (1 << day) != 0 {
            day += 1;
        }
        let name = tr(DAYS[first].0);
        ranges.push(if day == first + 1 {
            name.to_owned()
        } else {
            format!("{name}–{}", tr(DAYS[day - 1].0))
        });
    }
    ranges.join(", ")
}

struct SavedSchedule {
    hours: String,
    rates: String,
}

impl SavedSchedule {
    fn description(&self) -> String {
        format!("{}\n{}\n{}", tr(OFF_HINT), tf("Desactivado · {0}", &[&self.hours]), self.rates)
    }
}

fn saved_schedule(limits: &Bandwidth) -> SavedSchedule {
    let schedule = &limits.schedule;
    let timing = if schedule.days == 0 {
        tr("Ningún día seleccionado").to_owned()
    } else if schedule.start_minute == schedule.end_minute {
        tr("Las horas de inicio y fin deben ser distintas.").to_owned()
    } else {
        let mut end = clock(schedule.end_minute);
        if schedule.end_minute < schedule.start_minute {
            end = tf("{0} del día siguiente", &[&end]);
        }
        tf("{0} · {1}–{2}", &[&start_days(schedule.days), &clock(schedule.start_minute), &end])
    };
    let download = crate::library_ui::bandwidth::limit_label(limits.alternative_download_kib);
    let upload = crate::library_ui::bandwidth::limit_label(limits.alternative_upload_kib);
    let rates = tf("{0} de bajada · {1} de subida", &[&download, &upload]);
    SavedSchedule { hours: timing, rates }
}

fn minute(text: &str) -> Option<u16> {
    let [h1, h2, b':', m1, m2] = *text.as_bytes() else { return None };
    if ![h1, h2, m1, m2].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hour = (h1 - b'0') * 10 + h2 - b'0';
    let minute = (m1 - b'0') * 10 + m2 - b'0';
    (hour < 24 && minute < 60).then(|| u16::from(hour) * 60 + u16::from(minute))
}

fn clock_fragment(text: &str) -> bool {
    let (hour, minute) = text.split_once(':').unwrap_or((text, ""));
    let component = |part: &str, max: u8| {
        part.is_empty() || (part.len() <= 2 && crate::field_input::digits(part)
            && part.parse::<u8>().is_ok_and(|n| n <= max))
    };
    component(hour, 23) && component(minute, 59)
}

pub(in crate::library_ui::dialogs) struct TimeFields {
    start: String,
    end: String,
    pub(super) edit_alternative: bool,
    pub(super) edit_limits_only: bool,
    pub(super) temporary: Option<crate::bandwidth::TemporaryProfile>,
    reveal_on_open: bool,
    original: Bandwidth,
    forecast: Option<Forecast>,
}

struct Forecast {
    policy: Schedule,
    minute: i64,
    zone_offset: i32,
    next: Option<ScheduledChange>,
}

impl TimeFields {
    pub(super) fn new(limits: Bandwidth) -> Self {
        Self {
            start: clock(limits.schedule.start_minute),
            end: clock(limits.schedule.end_minute),
            edit_alternative: true,
            edit_limits_only: false,
            temporary: None,
            reveal_on_open: false,
            original: limits,
            forecast: None,
        }
    }

    pub(super) fn error(&self, schedule: &Schedule) -> Option<&'static str> {
        if !schedule.enabled {
            return None;
        }
        if minute(&self.start).is_none() || minute(&self.end).is_none() {
            return Some("Escribe la hora en formato HH:MM.");
        }
        if schedule.days == 0 {
            return Some("Elige al menos un día de la semana.");
        }
        (schedule.start_minute == schedule.end_minute).then_some("Las horas de inicio y fin deben ser distintas.")
    }

    fn preview(&mut self, schedule: Schedule, live: Bandwidth, now: DateTime<Local>) -> Option<String> {
        if !schedule.enabled || self.error(&schedule).is_some() {
            return None;
        }
        // Use the same three-way merge as Save. A tray command may have
        // superseded the saved policy while this editor was detached.
        let draft = Bandwidth { schedule, ..self.original };
        let policy = live.edited(self.original, draft).schedule;
        if !policy.enabled {
            return Some(tr("El horario se desactivó fuera de esta ventana.").into());
        }
        if let Some(timer) = self.temporary {
            let end = timer.until.with_timezone(&Local).naive_local();
            let returning = tr(if policy.includes(end) { "Alternativo" } else { "Normal" });
            return Some(tf("Al terminar el perfil temporal · {0}", &[&returning]));
        }
        if policy == live.schedule {
            return None;
        }
        // A week spanning a clock change is expensive to forecast on every
        // repaint. Re-evaluate on edits, minute boundaries and offset changes.
        let minute = now.timestamp().div_euclid(60);
        let zone_offset = now.offset().local_minus_utc();
        if self.forecast.as_ref().is_none_or(|f| {
            f.policy != policy || f.minute != minute || f.zone_offset != zone_offset
        }) {
            self.forecast = Some(Forecast { policy, minute, zone_offset, next: policy.next_change(now) });
        }
        self.forecast.as_ref()?.next.map(|next| next.preview_until(now.date_naive()))
    }

    pub(super) fn show(
        &mut self, ui: &mut Ui, limits: &mut Bandwidth, live: Bandwidth, target: Option<&str>,
    ) {
        let saved = (!limits.schedule.enabled).then(|| saved_schedule(limits));
        let hint = tr(if limits.schedule.enabled { ON_HINT } else { OFF_HINT });
        let description = saved.as_ref().map(SavedSchedule::description);
        let toggle = rows::schedule_switch(ui, &mut limits.schedule.enabled, tr(LABEL), hint, description.as_deref().unwrap_or(hint));
        if toggle.changed() {
            // Reflow the profile controls, switch explanation and schedule editor together.
            self.reveal_on_open = limits.schedule.enabled;
            ui.ctx().request_discard("schedule changed");
            ui.ctx().request_repaint();
        }
        focus_match(&toggle, target == Some(LABEL));
        if target == Some(LABEL) {
            toggle.scroll_to_me(Some(Align::Min));
            self.reveal_on_open = false;
        }
        if !limits.schedule.enabled {
            if let Some(saved) = saved {
                rows::saved_schedule(ui, &saved.hours, &saved.rates);
            }
            return;
        }
        if toggle.changed() {
            self.edit_alternative = true;
        }
        rows::row_details(ui, |ui| self.time_controls(ui, &mut limits.schedule, live));
        if !toggle.changed() && std::mem::take(&mut self.reveal_on_open) {
            // The profile above can grow on activation. Measure the final layout.
            let mut editor = toggle.rect;
            editor.max.y = ui.min_rect().bottom();
            if editor.height() <= ui.clip_rect().height() {
                ui.scroll_to_rect(editor, None);
            } else {
                toggle.scroll_to_me(Some(Align::Min));
            }
        }
    }

    fn time_controls(&mut self, ui: &mut Ui, schedule: &mut Schedule, live: Bandwidth) {
        let gap = 4.;
        let capacity = ((ui.available_width() + gap) / (40. + gap)).floor().clamp(1., 7.) as usize;
        let per_row = if capacity == 7 { 7 } else { capacity.min(4) };
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (row, days) in DAYS.chunks(per_row).enumerate() {
                ui.columns(per_row, |columns| {
                    for (column, (ui, &(short, full))) in columns.iter_mut().zip(days).enumerate() {
                        let bit = 1 << (row * per_row + column);
                        let label = tr(full);
                        let button = ui.add_sized(
                            vec2(ui.available_width(), CONTROL_HEIGHT),
                            egui::Button::new(tr(short)).selected(schedule.days & bit != 0),
                        );
                        if button.clicked() {
                            schedule.days ^= bit;
                        }
                        let selected = schedule.days & bit != 0;
                        if selected {
                            let marker = Rect::from_center_size(
                                pos2(button.rect.center().x, button.rect.bottom() - 5.), vec2(14., 2.),
                            );
                            ui.painter().rect_filled(marker, 1., Palette::of(ui).oxide);
                        }
                        button.widget_info(|| egui::WidgetInfo::selected(
                            egui::WidgetType::Checkbox, ui.is_enabled(), selected, label,
                        ));
                        button.on_hover_text(label);
                    }
                });
            }
        });
        ui.add_space(4.);
        let mut clocks = [None; 2];
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 16.;
            ui.columns(2, |columns| {
                for (i, (ui, (key, text, value))) in columns.iter_mut().zip([
                    ("Hora de inicio", &mut self.start, &mut schedule.start_minute),
                    ("Hora de fin", &mut self.end, &mut schedule.end_minute),
                ]).enumerate() {
                    let label = tr(key);
                    let caption = ui.label(label);
                    let id = ui.make_persistent_id(key);
                    let field = crate::field_input::structured(ui, id, text, 5, clock_fragment, |ui, edit| {
                        ui.add_sized(vec2(ui.available_width(), CONTROL_HEIGHT), edit
                            .font(egui::TextStyle::Monospace).vertical_align(Align::Center)
                            .background_color(Palette::of(ui).toolbar).margin(egui::Margin::symmetric(10, 0))
                            .hint_text("HH:MM")).labelled_by(caption.id)
                    });
                    ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(label));
                    clocks[i] = Some(field.id);
                    if field.changed() && let Some(parsed) = minute(text) {
                        *value = parsed;
                    }
                }
            });
        });
        if let Some(error) = self.error(schedule) {
            let incomplete = [minute(&self.start).is_none(), minute(&self.end).is_none()];
            for (id, invalid) in clocks.into_iter().zip(incomplete) {
                if let Some(id) = id && (invalid || (incomplete == [false, false] && schedule.days != 0)) {
                    ui.ctx().accesskit_node_builder(id, |node| {
                        node.set_invalid(egui::accesskit::Invalid::True);
                        node.set_description(tr(error));
                    });
                }
            }
            ui.horizontal_top(|ui| {
                let colors = Palette::of(ui);
                ui.spacing_mut().item_spacing.x = 6.;
                let (rect, _) = ui.allocate_exact_size(vec2(16., 16.), Sense::hover());
                icon(ui, rect, Icon::Warning, colors.oxide);
                let label = ui.add(egui::Label::new(RichText::new(tr(error)).color(colors.oxide)).wrap());
                ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
            });
        } else if let Some(label) = self.preview(*schedule, live, Local::now()) {
            ui.weak(label).on_hover_text(tr("Hora local"));
        } else if schedule.end_minute < schedule.start_minute {
            ui.weak(tf("Hora local. El perfil normal vuelve a activarse al día siguiente, a las {0}.", &[&self.end]));
        } else {
            ui.weak(tr("Hora local. Fuera de este horario se usa el perfil normal."));
        }
        ui.add_space(4.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn temporary_preview_uses_the_edited_schedule_at_the_end_of_the_timer() {
        let schedule = Schedule { enabled: true, days: 1, start_minute: 22 * 60, end_minute: 30 };
        let saved = Bandwidth { schedule, ..Default::default() };
        let mut fields = TimeFields::new(saved);
        let now = Local.with_ymd_and_hms(2026, 12, 14, 23, 30, 0).unwrap();
        fields.temporary = Some(crate::bandwidth::TemporaryProfile {
            alternative: false, until: now.to_utc() + chrono::TimeDelta::hours(1),
        });
        let expected = |name| Some(tf("Al terminar el perfil temporal · {0}", &[&tr(name)]));
        assert_eq!(fields.preview(schedule, saved, now), expected("Normal"));
        let edited = Schedule { end_minute: 50, ..schedule };
        assert_eq!(fields.preview(edited, saved, now), expected("Alternativo"));
        assert_eq!(fields.original, saved);
    }

    #[test]
    fn unsaved_schedule_previews_both_sides_of_midnight_and_clears_invalid_edits() {
        let initial = Bandwidth::default();
        let draft = Schedule { enabled: true, days: 1, start_minute: 22 * 60, end_minute: 30 };
        let mut fields = TimeFields::new(Bandwidth { schedule: Schedule { enabled: false, ..draft }, ..initial });
        let now = |day, hour, minute| Local.with_ymd_and_hms(2026, 12, day, hour, minute, 0).unwrap();
        let before = now(14, 21, 59);
        let start = now(14, 22, 0);
        let normal = tr("Normal");
        let alt = tr("Alternativo");
        let live = fields.original;
        assert_eq!(fields.preview(draft, live, before),
            Some(tf("Al guardar · {0} hasta las {1} de hoy", &[&normal, &"22:00"])));
        assert_eq!(fields.preview(draft, live, start),
            Some(tf("Al guardar · {0} hasta mañana a las {1}", &[&alt, &"00:30"])));
        assert_eq!(fields.preview(draft, live, now(15, 0, 29)),
            Some(tf("Al guardar · {0} hasta las {1} de hoy", &[&alt, &"00:30"])));
        let date = now(21, 22, 0).format(tr("%d/%m/%Y")).to_string();
        assert_eq!(fields.preview(draft, live, now(15, 0, 30)),
            Some(tf("Al guardar · {0} hasta el {1} a las {2}", &[&normal, &date, &"22:00"])));
        fields.start = "22:".into();
        assert!(fields.preview(draft, live, start).is_none());
        fields.start = "22:00".into();
        assert!(fields.preview(Schedule { days: 0, ..draft }, live, start).is_none());
        assert!(fields.preview(draft, Bandwidth { schedule: draft, ..live }, start).is_none());
        assert!(!fields.original.schedule.enabled);
    }

    #[test]
    fn unsaved_schedule_uses_the_same_merge_as_a_detached_editor_saving_after_a_tray_change() {
        let initial = Bandwidth {
            schedule: Schedule { enabled: true, days: 127, ..Default::default() },
            ..Default::default()
        };
        let mut fields = TimeFields::new(initial);
        let now = Local.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
        let mut draft = initial.schedule;
        let mut live = initial;
        assert!(fields.preview(draft, live, now).is_none());
        draft.start_minute = 8 * 60;
        fields.start = "08:00".into();
        for end in [15, 16] {
            live.schedule.end_minute = end * 60;
            assert_eq!(fields.preview(draft, live, now),
                Some(tf("Al guardar · {0} hasta las {1} de hoy", &[&tr("Alternativo"), &clock(end * 60)])));
        }
        live.schedule.enabled = false;
        assert_eq!(fields.preview(draft, live, now),
            Some(tr("El horario se desactivó fuera de esta ventana.").into()));
    }

    #[test]
    fn disabled_schedule_shows_its_start_days_and_the_two_alternative_limits() {
        let mut limits = Bandwidth {
            download_kib: 73, upload_kib: 44, alternative_download_kib: 512, alternative_upload_kib: 0,
            ..Default::default()
        };
        let down = format!("512{}", tr(" KiB/s"));
        let rates = tf("{0} de bajada · {1} de subida", &[&down, &tr("Sin límite")]);
        let weekdays = format!("{}–{}", tr("Lun"), tr("Vie"));
        let timing = tf("{0} · {1}–{2}", &[&weekdays, &"09:00", &"18:00"]);
        let summary = saved_schedule(&limits);
        assert_eq!(summary.hours, timing);
        assert_eq!(summary.rates, rates);
        assert_eq!(summary.description(), format!("{}\n{}\n{rates}", tr(OFF_HINT), tf("Desactivado · {0}", &[&timing])));
        limits.schedule.days = 0b101_0110;
        limits.schedule.start_minute = 22 * 60;
        limits.schedule.end_minute = 30;
        let end = tf("{0} del día siguiente", &[&"00:30"]);
        let days = format!("{}–{}, {}, {}", tr("Mar"), tr("Mié"), tr("Vie"), tr("Dom"));
        let overnight = tf("{0} · {1}–{2}", &[&days, &"22:00", &end]);
        assert_eq!(saved_schedule(&limits).hours, overnight);
        assert_eq!(saved_schedule(&limits).rates, rates);
        assert_eq!(start_days(0b110_0000), format!("{}–{}", tr("Sáb"), tr("Dom")));
        assert_eq!(start_days(0b111_1111), tr("Todos los días"));
        limits.schedule.days = 0;
        assert_eq!(saved_schedule(&limits).hours, tr("Ningún día seleccionado"));
        limits.schedule.days = 1;
        limits.schedule.end_minute = limits.schedule.start_minute;
        assert_eq!(saved_schedule(&limits).hours, tr("Las horas de inicio y fin deben ser distintas."));
    }

    #[test]
    fn incomplete_clock_text_stays_in_the_editor_and_blocks_saving_an_enabled_schedule() {
        let mut limits = Bandwidth::default();
        limits.schedule.enabled = true;
        let mut fields = TimeFields::new(limits);
        for text in ["", "9:00", "09:", "09:0", "09:60", "24:00", "12:３0"] {
            fields.start = text.into();
            assert_eq!(minute(&fields.start), None);
            assert!(fields.error(&limits.schedule).is_some());
            assert_eq!(fields.start, text);
        }
        limits.schedule.enabled = false;
        assert!(fields.error(&limits.schedule).is_none());
        assert_eq!(minute("00:00"), Some(0));
        assert_eq!(minute("23:59"), Some(1439));
        for at in 0..1440 {
            assert_eq!(minute(&clock(at)), Some(at));
        }
    }

    #[test]
    fn invalid_time_pastes_preserve_the_selection_and_each_clock_commits_only_valid_times() {
        use egui::{Event, accesskit::{Action, ActionRequest}, text::{CCursor, CCursorRange}};

        for (name, start) in [("Hora de inicio", true), ("Hora de fin", false)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut limits = Bandwidth::default();
            limits.schedule.enabled = true;
            let mut fields = TimeFields::new(limits);
            let render = |fields: &mut TimeFields, schedule: &mut Schedule, events| {
                ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 300.))),
                    events, ..Default::default()
                }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| fields.time_controls(ui, schedule, fields.original)); })
            };
            let tree = render(&mut fields, &mut limits.schedule, vec![]).platform_output.accesskit_update.unwrap();
            let node = tree.nodes.iter().find(|(_, node)| node.label() == Some(tr(name))).unwrap().0;
            render(&mut fields, &mut limits.schedule, vec![Event::AccessKitActionRequest(ActionRequest {
                target: node, action: Action::Focus, data: None,
            })]);
            let id = ctx.memory(|memory| memory.focused()).unwrap();
            let select = |from, to| {
                let mut state = egui::TextEdit::load_state(&ctx, id).unwrap();
                state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(from), CCursor::new(to))));
                state.store(&ctx, id);
            };
            let text = |fields: &TimeFields| if start { fields.start.clone() } else { fields.end.clone() };
            let current = |schedule: &Schedule| if start { schedule.start_minute } else { schedule.end_minute };
            let original = text(&fields);
            select(0, 5);
            for event in [Event::Text("a".into()), Event::Paste("2b:15".into()), Event::Paste("22:15\n".into()),
                          Event::Paste("12::3".into()), Event::Paste("１２:３０".into()), Event::Paste("24:00".into()),
                          Event::Paste("09:60".into()), Event::Paste("25:99".into())] {
                render(&mut fields, &mut limits.schedule, vec![event]);
                assert_eq!(text(&fields), original);
                assert_eq!(egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap().as_sorted_char_range(), 0..5);
            }
            render(&mut fields, &mut limits.schedule, vec![Event::Paste("22:15".into())]);
            assert_eq!(current(&limits.schedule), 22 * 60 + 15);
            select(0, 1);
            render(&mut fields, &mut limits.schedule, vec![Event::Paste("19".into())]);
            assert_eq!(text(&fields), "22:15");
            assert_eq!(egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap().as_sorted_char_range(), 0..1);
            select(0, 5);
            render(&mut fields, &mut limits.schedule, vec![Event::Key {
                key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            }]);
            assert!(text(&fields).is_empty() && fields.error(&limits.schedule).is_some());
            render(&mut fields, &mut limits.schedule, vec![Event::Text("2".into()), Event::Text("4".into())]);
            assert_eq!(text(&fields), "2");
            let partial = render(&mut fields, &mut limits.schedule, vec![Event::Text("3:".into()), Event::Text("6".into()), Event::Text("0".into())]);
            let tree = partial.platform_output.accesskit_update.unwrap();
            let invalid: Vec<_> = tree.nodes.iter().filter(|(_, n)| n.invalid() == Some(egui::accesskit::Invalid::True)).collect();
            assert_eq!(invalid.len(), 1);
            assert_eq!(invalid[0].1.label(), Some(tr(name)));
            assert_eq!(invalid[0].1.description(), Some(tr("Escribe la hora en formato HH:MM.")));
            assert_eq!(text(&fields), "23:6");
            assert!(fields.error(&limits.schedule).is_some());
            assert_eq!(current(&limits.schedule), 22 * 60 + 15);
            select(3, 4);
            let fixed = render(&mut fields, &mut limits.schedule, vec![Event::Paste("60".into()), Event::Paste("59".into())]);
            assert!(fixed.platform_output.accesskit_update.unwrap().nodes.iter()
                .all(|(_, n)| n.invalid() != Some(egui::accesskit::Invalid::True)));
            assert_eq!(text(&fields), "23:59");
            assert_eq!(current(&limits.schedule), 1439);
        }
    }

    #[test]
    fn opening_the_schedule_only_scrolls_when_its_editor_needs_room() {
        use egui::accesskit::{Action, ActionRequest};

        for height in [500., 242., 128.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut limits = Bandwidth::default();
            let mut fields = TimeFields::new(limits);
            let mut render = |events| {
                let mut view = (Rect::NOTHING, 0., 0.);
                let output = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(520., 600.))),
                    events, ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let scroll = egui::ScrollArea::vertical().max_height(height).animated(false).show(ui, |ui| {
                            ui.add_space(if limits.schedule.enabled { 110. } else { 80. });
                            fields.show(ui, &mut limits, fields.original, None);
                            let end = ui.min_rect().bottom();
                            ui.add_space(550.);
                            end
                        });
                        view = (scroll.inner_rect, scroll.state.offset.y, scroll.inner);
                    });
                });
                let tree = output.platform_output.accesskit_update.unwrap();
                let (id, node) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(LABEL))).unwrap();
                (*id, node.bounds().unwrap().y0 as f32, view)
            };
            let (id, _, _) = render(vec![]);
            render(vec![egui::Event::AccessKitActionRequest(ActionRequest { target: id, action: Action::Click, data: None })]);
            render(vec![]);
            let (_, header, (viewport, offset, end)) = render(vec![]);
            if height == 500. {
                assert_eq!(offset, 0., "All expanded controls already fit");
            } else if height == 242. {
                assert!(offset > 0. && header > viewport.top() + 15. && end <= viewport.bottom() + 2.,
                    "The editor must clear the footer without hiding the whole profile: {header}, {end}, {viewport:?}");
            } else {
                assert!((header - viewport.top()).abs() <= 8., "Tall editor starts at the switch: {header}, {viewport:?}");
            }
        }
    }

    #[test]
    fn weekdays_fill_the_time_fields_width_and_only_selected_days_have_a_marker() {
        for width in [430., 760.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut limits = Bandwidth::default();
            limits.schedule.days = 0b010_0101;
            let mut fields = TimeFields::new(limits);
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 220.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| fields.time_controls(ui, &mut limits.schedule, fields.original));
            });
            let tree = output.platform_output.accesskit_update.unwrap();
            let bounds = |name| tree.nodes.iter().find(|(_, node)| node.label() == Some(tr(name)))
                .unwrap_or_else(|| panic!("Missing control {name}")).1.bounds().unwrap();
            let days = DAYS.map(|(_, full)| bounds(full));
            assert!((days[0].x0 - bounds("Hora de inicio").x0).abs() < 1.);
            assert!((days[6].x1 - bounds("Hora de fin").x1).abs() < 1.);
            for (i, day) in days.iter().enumerate() {
                assert!((day.width() - days[0].width()).abs() < 1.);
                assert_eq!(day.y0, days[0].y0);
                let painted = output.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::epaint::Shape::Rect(marker) if marker.rect.size() == vec2(14., 2.)
                        && (f64::from(marker.rect.center().x) - (day.x0 + day.x1) / 2.).abs() < 1.
                        && (f64::from(marker.rect.bottom()) - (day.y1 - 4.)).abs() < 1.));
                assert_eq!(painted, limits.schedule.days & (1 << i) != 0);
            }
        }
    }

    #[test]
    fn weekday_controls_wrap_with_full_names_and_keep_their_calendar_bits() {
        use egui::accesskit::{Action, ActionRequest, Role, Toggled};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut limits = Bandwidth::default();
        limits.schedule.enabled = true;
        let mut fields = TimeFields::new(limits);
        let render = |limits: &mut Bandwidth, fields: &mut TimeFields, events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(283., 330.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| fields.show(ui, limits, fields.original, None));
            }).platform_output.accesskit_update.unwrap()
        };
        render(&mut limits, &mut fields, vec![]);
        let tree = render(&mut limits, &mut fields, vec![]);
        let days = DAYS.map(|(_, full)| tree.nodes.iter().find(|(_, n)|
            n.role() == Role::CheckBox && n.label() == Some(tr(full))).unwrap());
        for (i, (_, node)) in days.iter().enumerate() {
            let r = node.bounds().unwrap();
            assert!(r.x0 >= 0. && r.x1 <= 283. && r.height() >= CONTROL_HEIGHT as f64);
            assert_eq!(node.toggled(), Some(if i < 5 { Toggled::True } else { Toggled::False }));
        }
        assert!(days[3].1.bounds().unwrap().y1 <= days[4].1.bounds().unwrap().y0);
        let sunday = days[6].0;
        render(&mut limits, &mut fields, vec![egui::Event::AccessKitActionRequest(
            ActionRequest { target: sunday, action: Action::Click, data: None }
        )]);
        assert_eq!(limits.schedule.days, 0b1011111);
    }
}
