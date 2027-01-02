use super::*;
use crate::bandwidth::{BandwidthStatus, EffectiveLimit, MAX_RATE_KIB, TransferLimits};
use crate::engine::TransferLimitEdit;
use crate::library_ui::bandwidth::{byte_limit_label, effective_limit_label, limit_source_label};
use librqbit::limits::LimitsConfig;

mod group;
pub(in crate::library_ui) mod goal;

const RATE_DIGITS: usize = MAX_RATE_KIB.ilog10() as usize + 1;

struct Target {
    name: String,
    hash: String,
    edit: TransferLimitEdit,
    live: LimitsConfig,
    target: u16,
    payload: (u64, u64),
}

pub(in crate::library_ui) struct Editor {
    pub(super) title: String,
    targets: Vec<Target>,
    refreshed: Option<Instant>,
    download: String,
    upload: String,
    composing_download: bool,
    composing_upload: bool,
    auto_pause: Option<u16>,
}

pub(super) enum Save {
    Single(TransferLimitEdit, TransferLimits),
    Batch(Vec<TransferLimitEdit>, Option<u32>, Option<u32>, Option<u16>),
}

impl Save {
    pub(super) async fn apply(self, desktop: &Desktop) -> anyhow::Result<()> {
        match self {
            Self::Single(edit, rates) => desktop.engine.save_transfer_limits(&edit, rates).await,
            Self::Batch(edits, down, up, goal) => desktop.engine.save_transfer_policies(&edits, down, up, goal).await,
        }
    }
}

fn value(text: &str) -> Option<u32> {
    if text.len() > RATE_DIGITS || !crate::field_input::digits(text) {
        return None;
    }
    text.parse::<u32>().ok().filter(|&rate| rate <= MAX_RATE_KIB)
}

fn rate_fragment(text: &str) -> bool { text.is_empty() || value(text).is_some() }

impl Editor {
    pub(super) fn grouped(&self) -> bool { self.targets.len() > 1 }

    pub(super) fn same_targets(&self, other: &Self) -> bool {
        if self.targets.len() != other.targets.len() { return false; }
        let by_hash: std::collections::HashMap<_, _> = self.targets.iter()
            .map(|target| (&target.hash, &target.edit)).collect();
        other.targets.iter().all(|target| by_hash.get(&target.hash)
            .is_some_and(|edit| edit.same_transfer(&target.edit)))
    }

    pub(super) fn refresh(&mut self, desktop: &Desktop, removing: &BTreeSet<String>) -> bool {
        if !removing.is_empty() && self.targets.iter().any(|target| removing.contains(&target.hash)) {
            self.refreshed = None;
            return false;
        }
        // Checking an entire library on every frame would make typing expensive.
        // Save revalidates all handles and merges the exact live rates under lock.
        if self.grouped() && self.refreshed.is_some_and(|at| at.elapsed() < Duration::from_millis(500)) {
            return true;
        }
        self.refreshed = None;
        for target in &mut self.targets {
            let Ok((live, goal, payload)) = desktop.engine.transfer_limit_sample(&target.edit) else { return false };
            target.live = live;
            target.target = goal;
            target.payload = payload;
        }
        self.refreshed = Some(Instant::now());
        true
    }

    fn changed(&self) -> Option<TransferLimits> {
        let draft = TransferLimits { download_kib: value(&self.download)?, upload_kib: value(&self.upload)? };
        (draft != self.targets[0].edit.previous).then_some(draft)
    }

    pub(super) fn save(&self) -> Option<Save> {
        if self.grouped() {
            let (down, up) = self.group_change()?;
            let edits = self.targets.iter().map(|target| target.edit.clone()).collect();
            Some(Save::Batch(edits, down, up, self.auto_pause))
        } else if self.goal_changed() {
            let edit = &self.targets[0].edit;
            let down = value(&self.download)?;
            let up = value(&self.upload)?;
            Some(Save::Batch(vec![edit.clone()],
                (down != edit.previous.download_kib).then_some(down),
                (up != edit.previous.upload_kib).then_some(up), self.auto_pause))
        } else {
            Some(Save::Single(self.targets[0].edit.clone(), self.changed()?))
        }
    }

    pub(super) fn reset_button(&mut self, ui: &mut Ui, enabled: bool) {
        let reset = if self.grouped() {
            self.has_group_limits()
        } else {
            value(&self.download) != Some(0) || value(&self.upload) != Some(0)
        };
        let armed = self.targets.iter().any(|t| self.auto_pause.unwrap_or(t.target) != 0);
        let clear = ui.add_enabled(enabled && (reset || armed), egui::Button::new(tr("Quitar límites"))
            .min_size(vec2(88., CONTROL_HEIGHT)));
        if clear.clicked() {
            self.download = "0".into();
            self.upload = "0".into();
            self.auto_pause = Some(0);
        }
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui,
        status: BandwidthStatus,
        available: bool,
        opening: bool,
        height: f32,
        error: Option<&str>,
    ) -> (bool, bool) {
        if self.grouped() {
            return self.group_controls(ui, status, available, opening, height, error);
        }
        if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
            ui.add(egui::Label::new(RichText::new(&self.title).strong()).truncate())
                .on_hover_text(&self.title);
        }
        if !available {
            ui.weak(tr("La transferencia ya no está en la biblioteca."));
            return (false, false);
        }
        let live = self.targets[0].live;
        let profile = status.rates();
        let profile_name = tr(if status.alternative { "Perfil alternativo" } else { "Perfil normal" });
        let colors = Palette::of(ui);
        let mut enter = false;
        ui.add_space(3.);
        egui::Frame::new()
            .fill(colors.field)
            .stroke(Stroke::new(1., colors.line))
            .corner_radius(5)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.x = 10.;
                ui.columns(3, |cols| {
                    for (col, (name, glyph)) in cols[1..].iter_mut().zip([
                        ("Bajada", Icon::Download), ("Subida", Icon::Up),
                    ]) {
                        col.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.;
                            let (rect, _) = ui.allocate_exact_size(vec2(16., 18.), Sense::hover());
                            icon(ui, rect, glyph, colors.secondary);
                            ui.strong(tr(name));
                        });
                    }
                });
                ui.add_space(3.);
                ui.columns(3, |cols| {
                    let caption = &mut cols[0];
                    caption.allocate_ui_with_layout(
                        vec2(caption.available_width(), CONTROL_HEIGHT), Layout::left_to_right(Align::Center),
                        |ui| { ui.label(tr("Esta transferencia")); },
                    );
                    enter |= rate_input(&mut cols[1], "Bajada", &mut self.download, &mut self.composing_download, opening);
                    enter |= rate_input(&mut cols[2], "Subida", &mut self.upload, &mut self.composing_upload, false);
                });
                ui.add_space(4.);
                ui.columns(3, |cols| {
                    cols[0].vertical(|ui| ui.weak(profile_name));
                    cols[1].label(byte_limit_label(profile.download_bps));
                    cols[2].label(byte_limit_label(profile.upload_bps));
                });
                ui.add(egui::Separator::default().spacing(12.));
                let down = value(&self.download);
                let up = value(&self.upload);
                let previous = self.targets[0].edit.previous;
                let changed = down != Some(previous.download_kib) || up != Some(previous.upload_kib);
                ui.columns(3, |cols| {
                    cols[0].vertical(|ui| {
                        ui.strong(tr(if changed { "Máximo al guardar" } else { "Máximo actual" }));
                    });
                    let directions = [
                        ("Máximo de bajada", down, previous.download_kib, live.download_bps, profile.download_bps),
                        ("Máximo de subida", up, previous.upload_kib, live.upload_bps, profile.upload_bps),
                    ];
                    for (col, (label, draft, original, applied, global)) in cols[1..].iter_mut().zip(directions) {
                        let result = draft.map(|rate| {
                            let local = TransferLimits::preview_direction(rate, original, applied);
                            EffectiveLimit::new(local, global)
                        });
                        col.vertical(|ui| result_cell(ui, label, result, status.alternative));
                    }
                });
            });
        ui.add_space(3.);
        if value(&self.download).is_none() || value(&self.upload).is_none() {
            ui.colored_label(ui.visuals().error_fg_color, tr("Introduce un entero entre 0 y 976562 KiB/s."));
        } else {
            ui.weak(tr("El perfil se comparte entre las transferencias. Usa 0 para seguirlo."));
        }
        self.goal_control(ui);
        let valid = value(&self.download).is_some() && value(&self.upload).is_some();
        (valid && (self.changed().is_some() || self.goal_changed()), enter)
    }
}

fn rate_input(ui: &mut Ui, name: &'static str, text: &mut String, composing: &mut bool, opening: bool) -> bool {
    rate_field(ui, name, text, composing, opening, "")
}

fn rate_field(ui: &mut Ui, name: &'static str, text: &mut String, composing: &mut bool,
    opening: bool, hint: &'static str) -> bool
{
    let unit = tr(" KiB/s").trim();
    let colors = Palette::of(ui);
    let mut font = egui::TextStyle::Body.resolve(ui.style());
    font.size = (font.size - 1.).max(12.);
    let suffix = ui.painter().layout_no_wrap(unit.into(), font, colors.secondary);
    let right = (suffix.size().x.ceil() + 16.) as i8;
    let id = ui.make_persistent_id(("transfer-rate", name));
    let submit = ui.is_enabled() && crate::field_input::submitted(ui.ctx(), id, composing);
    let edit = crate::field_input::structured(ui, id, text, RATE_DIGITS, rate_fragment, |ui, edit| {
        ui.add_sized(vec2(ui.available_width(), CONTROL_HEIGHT), edit
            .return_key(None)
            .font(if hint.is_empty() { egui::TextStyle::Monospace } else { egui::TextStyle::Body })
            .hint_text(RichText::new(hint).color(colors.secondary))
            .vertical_align(Align::Center)
            .background_color(colors.toolbar)
            .margin(egui::Margin { left: 9, right, top: 0, bottom: 0 }))
    });
    let suffix_pos = edit.rect.right_center() - vec2(suffix.size().x + 9., suffix.size().y * 0.5);
    ui.painter().galley(suffix_pos, suffix, colors.secondary);
    ui.ctx().accesskit_node_builder(edit.id, |node| {
        node.set_label(tr(name));
        if hint.is_empty() {
            node.set_description(unit);
        } else {
            node.set_description(format!("{unit} · {hint}"));
        }
    });
    if opening { edit.request_focus(); }
    submit
}

fn result_cell(ui: &mut Ui, label: &'static str, result: Option<EffectiveLimit>, alternative: bool) {
    ui.spacing_mut().item_spacing.y = 3.;
    // Keep the footer and the other direction still while an input is being edited.
    ui.set_min_height(2. * ui.text_style_height(&egui::TextStyle::Body) + 3.);
    let amount = result.map_or_else(|| "—".to_owned(), |limit| byte_limit_label(limit.rate));
    let field = ui.strong(&amount);
    let description = result.map_or(amount, |limit| effective_limit_label(limit, alternative));
    ui.ctx().accesskit_node_builder(field.id, |node| {
        // Windows derives the name of static text from its value. Expose the
        // calculated output as a status so its direction also has a name.
        node.set_role(egui::accesskit::Role::Status);
        node.set_label(tr(label));
        node.set_description(description);
    });
    if let Some(source) = result.and_then(|limit| limit_source_label(limit, alternative)) {
        let size = (egui::TextStyle::Body.resolve(ui.style()).size - 1.).max(12.);
        ui.label(RichText::new(source).size(size).weak());
    }
}

impl LibraryUi {
    pub(in crate::library_ui) fn open_transfer_limits(&mut self, desktop: &Desktop) {
        let Some(row) = self.selected.and_then(|id| self.rows.iter().find(|r| r.id == id)) else { return };
        if self.busy || self.transfers.hashes.len() != 1 || self.removing.contains(&row.info_hash) {
            return;
        }
        match desktop.engine.begin_transfer_limits(row.id, &row.info_hash) {
            Ok(edit) => {
                self.error = None;
                self.dialog = Some(Dialog::SpeedLimits(Editor {
                    title: self.nav.display_name(row).to_owned(),
                    download: edit.previous.download_kib.to_string(), upload: edit.previous.upload_kib.to_string(),
                    composing_download: false, composing_upload: false,
                    targets: vec![Target {
                        name: self.nav.display_name(row).to_owned(), hash: row.info_hash.clone(),
                        edit, live: LimitsConfig::default(), target: 0, payload: (0, 0),
                    }],
                    refreshed: None, auto_pause: None,
                }));
            }
            Err(error) => self.error = Some(crate::message(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirming_an_ime_candidate_in_either_rate_field_requires_a_separate_enter_to_save() {
        use egui::{Event, ImeEvent, Key, Modifiers};
        let enter = |pressed, repeat| Event::Key {
            key: Key::Enter, physical_key: Some(Key::Enter), pressed, repeat, modifiers: Modifiers::NONE,
        };
        for name in ["Bajada", "Subida"] {
            for (candidate, expected) in [("23", "23"), ("2字", "17")] {
                let ctx = egui::Context::default();
                let mut text = "17".to_owned();
                let mut composing = false;
                let mut frame = |events, opening| {
                    let mut submit = false;
                    let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            submit = rate_input(ui, name, &mut text, &mut composing, opening);
                        });
                    });
                    (submit, text.clone(), ctx.memory(|m| m.focused()))
                };
                let id = frame(vec![], true).2.unwrap();
                crate::field_input::select_chars(&ctx, id, 0..2);
                assert_eq!(frame(vec![Event::Ime(ImeEvent::Preedit("候補".into()))], false), (false, "17".to_owned(), Some(id)));
                let commit = vec![Event::Ime(ImeEvent::Commit(candidate.into())),
                                  Event::Ime(ImeEvent::Disabled), enter(true, false)];
                assert_eq!(frame(commit, false), (false, expected.to_owned(), Some(id)));
                assert!(!frame(vec![enter(true, true)], false).0);
                frame(vec![enter(false, false)], false);
                assert!(frame(vec![enter(true, false), enter(false, false)], false).0);
            }
        }
    }

    #[test]
    fn replacing_part_of_a_rate_cannot_cross_the_maximum_or_remove_the_limit() {
        for name in ["Bajada", "Subida"] {
            let ctx = egui::Context::default();
            let mut text = "976562".to_owned();
            let mut composing = false;
            let mut frame = |text: &mut String, events, opening| {
                let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| { rate_input(ui, name, text, &mut composing, opening); });
                });
            };
            frame(&mut text, vec![], true);
            let id = ctx.memory(|m| m.focused().unwrap());
            crate::field_input::select_chars(&ctx, id, 5..6);
            for bad in ["3", "9 KiB/s", "0\n", "1000000", "-1"] {
                frame(&mut text, vec![egui::Event::Paste(bad.into())], false);
                assert_eq!(text, "976562");
            }
            frame(&mut text, vec![egui::Event::Text("3".into()), egui::Event::Paste("1".into())], false);
            assert_eq!(value(&text), Some(976561));
            crate::field_input::select_chars(&ctx, id, 0..6);
            frame(&mut text, vec![egui::Event::Cut], false);
            assert!(text.is_empty() && value(&text).is_none());
            frame(&mut text, vec![egui::Event::Text("0".into())], false);
            assert_eq!(value(&text), Some(0));
            crate::field_input::select_chars(&ctx, id, 0..1);
            frame(&mut text, vec![egui::Event::Paste("000017".into())], false);
            assert_eq!(text, "000017");
            frame(&mut text, vec![egui::Event::Text("8".into())], false);
            assert_eq!(text, "000017");
            crate::field_input::select_chars(&ctx, id, 5..6);
            for pasted in ["0000017", "23"] {
                frame(&mut text, vec![egui::Event::Paste(pasted.into())], false);
                assert_eq!(text, "000017");
                let cursor = egui::TextEdit::load_state(&ctx, id).unwrap().cursor.char_range().unwrap();
                assert_eq!(cursor.as_sorted_char_range(), 5..6);
            }
            frame(&mut text, vec![egui::Event::Paste("9".into())], false);
            assert_eq!(value(&text), Some(19));
        }
    }

    #[test]
    fn only_an_explicit_zero_removes_a_limit_and_invalid_edits_never_become_rates() {
        for invalid in ["", " ", "+1", "-0", "-8", "16.5", "1e3", "976563", "0000017", "999999999999"] {
            assert_eq!(value(invalid), None, "{invalid:?}");
        }
        assert_eq!(value("0"), Some(0));
        assert_eq!(value("16"), Some(16));
        assert_eq!(value("976562"), Some(MAX_RATE_KIB));
    }
}
