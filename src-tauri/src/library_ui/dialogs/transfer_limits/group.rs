use super::*;
use std::num::NonZeroU32;

const ROW: f32 = 28.;
const MAX_ROWS: usize = 8;
const STALE: &str = "La selección ha cambiado. Vuelve a elegir las transferencias.";

impl LibraryUi {
    pub(in crate::library_ui) fn open_group_limits(&mut self, desktop: &Desktop) {
        if self.busy || !self.library_active() {
            return;
        }
        self.sync_transfer_selection();
        let mut rows: Vec<_> = self.selected_transfers().collect();
        if rows.len() < 2 || rows.len() != self.transfers.hashes.len() {
            return;
        }
        self.sort_transfer_rows(&mut rows, table_state_labels(&self.verification, &desktop.engine.space_waits));
        let mut targets = Vec::with_capacity(rows.len());
        for row in rows {
            let Ok(edit) = desktop.engine.begin_transfer_limits(row.id, &row.info_hash) else {
                self.error = Some(tr(STALE).into());
                return;
            };
            targets.push(Target {
                name: self.nav.display_name(row).to_owned(),
                hash: row.info_hash.clone(),
                edit,
                live: LimitsConfig::default(), target: 0, payload: (0, 0),
            });
        }
        self.error = None;
        self.dialog = Some(Dialog::SpeedLimits(Editor {
            title: tf("{0} transferencias seleccionadas", &[&targets.len()]),
            targets,
            refreshed: None, auto_pause: None,
            download: String::new(),
            upload: String::new(),
            composing_download: false,
            composing_upload: false,
        }));
    }
}

// A blank direction keeps the live bytes of each individual transfer. Zero
// explicitly clears the local cap, even for a rate below one KiB/s.
fn preview(current: Option<NonZeroU32>, draft: Option<u32>) -> Option<NonZeroU32> {
    draft.map_or(current, |kib| NonZeroU32::new(kib * 1024))
}

// A partial row at the bottom becomes a sliver of text under the heading
// when scrolled to the end. Keep both resting positions on row boundaries.
fn preview_height(space: f32, max_rows: usize) -> f32 {
    (space / ROW).floor().max(1.).min(max_rows as f32) * ROW
}

impl Editor {
    pub(in crate::library_ui::dialogs) fn window_size(&self) -> egui::Vec2 {
        if self.grouped() {
            vec2(582., 338. + ROW * self.targets.len().min(MAX_ROWS) as f32)
        } else {
            vec2(480., 397.)
        }
    }

    pub(super) fn group_change(&self) -> Option<(Option<u32>, Option<u32>)> {
        if !rate_fragment(&self.download) || !rate_fragment(&self.upload) {
            return None;
        }
        let (down, up) = (value(&self.download), value(&self.upload));
        if self.goal_changed() { return Some((down, up)); }
        if down.is_none() && up.is_none() {
            return None;
        }
        self.targets.iter().any(|t| {
            preview(t.live.download_bps, down) != t.live.download_bps
                || preview(t.live.upload_bps, up) != t.live.upload_bps
        }).then_some((down, up))
    }

    pub(super) fn has_group_limits(&self) -> bool {
        let (down, up) = (value(&self.download), value(&self.upload));
        self.targets.iter().any(|t| {
            preview(t.live.download_bps, down).is_some()
                || preview(t.live.upload_bps, up).is_some()
        })
    }

    pub(super) fn group_controls(
        &mut self, ui: &mut Ui, status: BandwidthStatus, available: bool, opening: bool, height: f32,
        error: Option<&str>,
    ) -> (bool, bool) {
        if !available {
            ui.weak(tr(STALE));
            return (false, false);
        }
        let top = ui.next_widget_position().y;
        let colors = Palette::of(ui);
        let mut enter = false;
        ui.spacing_mut().item_spacing.x = 12.;
        ui.columns(2, |columns| {
            let fields = [
                ("Bajada", Icon::Download, &mut self.download, &mut self.composing_download, opening),
                ("Subida", Icon::Up, &mut self.upload, &mut self.composing_upload, false),
            ];
            for (col, (name, symbol, text, ime, focus)) in columns.iter_mut().zip(fields) {
                col.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.;
                    let (rect, _) = ui.allocate_exact_size(vec2(16., 18.), Sense::hover());
                    icon(ui, rect, symbol, colors.secondary);
                    ui.strong(tr(name));
                });
                enter |= rate_field(col, name, text, ime, focus, tr("Sin cambios"));
            }
        });
        ui.add_space(3.);
        group_notice(ui, error);
        self.goal_control(ui);
        ui.add_space(6.);
        let remaining = (top + height - ui.next_widget_position().y - 2.).max(3. * ROW);
        let count = self.targets.len();
        let down = value(&self.download);
        let up = value(&self.upload);
        let profile = status.rates();
        egui::Frame::new().fill(colors.field).stroke(Stroke::new(1., colors.line)).corner_radius(5)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(0., 0.);
                let width = ui.available_width();
                let columns = Columns::new(width);
                let bounds = columns.row(ui, colors.toolbar, |ui, at| {
                    text_cell(ui, at[0], RichText::new(tf("{0} transferencias", &[&count])).strong());
                    text_cell(ui, at[1], RichText::new(tr("Bajada")).strong());
                    text_cell(ui, at[2], RichText::new(tr("Subida")).strong());
                });
                ui.painter().hline(bounds.x_range(), bounds.bottom(), Stroke::new(1., colors.line));
                // Keep the headings, active shared profile and footer fixed while
                // scrolling the selected transfers. Only lay out visible rows.
                let max_rows = if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
                    count.min(MAX_ROWS)
                } else {
                    count
                };
                let visible = preview_height(remaining - ROW * 2., max_rows);
                let viewport = Rect::from_min_size(ui.next_widget_position(), vec2(width, visible));
                ScrollArea::vertical().id_salt("group-rate-preview")
                    .min_scrolled_height(ROW).max_height(visible)
                    .auto_shrink([false, true])
                    .show_rows(ui, ROW, count, |ui, range| {
                        ui.set_clip_rect(ui.clip_rect().intersect(viewport));
                        for index in range {
                            let target = &self.targets[index];
                            let rates = target.live;
                            columns.row(ui, Color32::TRANSPARENT, |ui, at| {
                                text_cell(ui, at[0], RichText::new(&target.name))
                                    .on_hover_text(&target.name);
                                rate_cell(ui, at[1], rates.download_bps, down, profile.download_bps, status.alternative);
                                rate_cell(ui, at[2], rates.upload_bps, up, profile.upload_bps, status.alternative);
                            });
                        }
                    });
                let name = tr(if status.alternative { "Perfil alternativo" } else { "Perfil normal" });
                let bounds = columns.row(ui, colors.toolbar, |ui, at| {
                    text_cell(ui, at[0], RichText::new(name).strong());
                    text_cell(ui, at[1], RichText::new(byte_limit_label(profile.download_bps)));
                    text_cell(ui, at[2], RichText::new(byte_limit_label(profile.upload_bps)));
                });
                ui.painter().hline(bounds.x_range(), bounds.top(), Stroke::new(1., colors.line));
            });
        (self.group_change().is_some(), enter)
    }
}

fn group_notice(ui: &mut Ui, error: Option<&str>) {
    // Replace the helper where it is. A failed save must not shift the footer,
    // even if the helper wraps or the transfer preview fills its entire viewport.
    let colors = Palette::of(ui);
    let hint = tr("Deja en blanco para conservar cada límite. Usa 0 para seguir el perfil.");
    let width = ui.available_width();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let height = ui.painter().layout(hint.into(), font, colors.secondary, width).size().y.max(18.);
    ui.allocate_ui_with_layout(vec2(width, height), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_height(height);
        if let Some(error) = error {
            ui.spacing_mut().item_spacing.x = 6.;
            let (rect, _) = ui.allocate_exact_size(vec2(16., 16.), Sense::hover());
            icon(ui, rect, Icon::Warning, colors.oxide);
            let text = crate::i18n::message(&crate::trackers::redact_urls(error));
            let label = ui.add(egui::Label::new(RichText::new(&text).strong()).truncate());
            let retry = tr("Los cambios siguen aquí. Pulsa Guardar para volver a intentarlo.");
            ui.ctx().accesskit_node_builder(label.id, |node| {
                node.set_live(egui::accesskit::Live::Polite);
                node.set_description(retry);
            });
            label.on_hover_text(format!("{text}\n{retry}"));
        } else {
            ui.add(egui::Label::new(RichText::new(hint).weak()).wrap());
        }
    });
}

struct Columns {
    width: f32,
    rate: f32,
}

impl Columns {
    fn new(width: f32) -> Self {
        let rate = (width * 0.26).clamp(102., 154.).min(width / 3.).floor();
        Self { width, rate }
    }

    fn row(&self, ui: &mut Ui, fill: Color32, cells: impl FnOnce(&mut Ui, [Rect; 3])) -> Rect {
        let (rect, _) = ui.allocate_exact_size(vec2(self.width, ROW), Sense::hover());
        ui.painter().rect_filled(rect, 3, fill);
        let start = rect.right() - 2. * self.rate;
        let cell = |x: f32, right: f32| Rect::from_min_max(
            pos2(x, rect.top()), pos2(right, rect.bottom()),
        );
        cells(ui, [
            cell(rect.left() + 12., start - 10.),
            cell(start, start + self.rate - 8.),
            cell(start + self.rate, rect.right() - 12.),
        ]);
        rect
    }
}

fn text_cell(ui: &mut Ui, rect: Rect, label: RichText) -> egui::Response {
    let mut child = ui.new_child(egui::UiBuilder::new()
        .max_rect(rect).layout(Layout::left_to_right(Align::Center)));
    child.add(egui::Label::new(label).truncate())
}

fn individual(rate: Option<NonZeroU32>) -> String {
    if rate.is_none() { tr("Según perfil").to_owned() } else { byte_limit_label(rate) }
}

fn rate_cell(ui: &mut Ui, rect: Rect, live: Option<NonZeroU32>, draft: Option<u32>,
    profile: Option<NonZeroU32>, alternative: bool)
{
    let rate = preview(live, draft);
    let result = EffectiveLimit::new(rate, profile);
    let amount = RichText::new(individual(rate));
    let amount = if rate != live {
        amount.strong().color(Palette::of(ui).oxide)
    } else if live.is_none() {
        amount.weak()
    } else {
        amount
    };
    let response = text_cell(ui, rect, amount);
    let hint = format!("{} · {}\n{} · {}", tr("Límite actual"), individual(live),
        tr("Máximo al guardar"), effective_limit_label(result, alternative));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(hint.as_str()));
    response.on_hover_text(hint);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_preview_shows_whole_rows_at_both_scroll_endpoints() {
        for (space, rows) in [(64., 2), (65., 2), (232., 8), (252., 9), (500., 14)] {
            let height = preview_height(space, 14);
            assert_eq!(height, rows as f32 * ROW);
            assert_eq!((14. * ROW - height) % ROW, 0.);
        }
        assert_eq!(preview_height(500., MAX_ROWS), 8. * ROW);
        assert_eq!(preview_height(500., 2), 2. * ROW);
    }

    #[test]
    fn blank_preserves_exact_rates_and_zero_explicitly_follows_the_profile() {
        let low = NonZeroU32::new(819);
        assert_eq!(preview(low, None), low);
        assert_eq!(preview(low, Some(0)), None);
        assert_eq!(preview(low, Some(1)), NonZeroU32::new(1024));
        assert_eq!(preview(None, Some(MAX_RATE_KIB)), NonZeroU32::new(999_999_488));
    }

    #[test]
    fn failed_group_save_reuses_the_help_row_without_moving_the_preview() {
        for width in [304., 410., 552.] {
            let ctx = egui::Context::default();
            let draw = |error| {
                let mut next = egui::Pos2::ZERO;
                let _ = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        group_notice(ui, error);
                        next = ui.next_widget_position();
                    });
                });
                next
            };
            let initial = draw(None);
            assert_eq!(initial, draw(Some("No se pudieron guardar los límites")));
            assert_eq!(initial, draw(None));
        }
    }

    #[tokio::test]
    async fn group_editor_keeps_the_original_handles_and_each_unedited_direction() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(dir.path()).await?;
        let mut originals = Vec::new();
        for (name, rate) in [("Atlas", 3), ("Bruma", 5), ("Costa", 7)] {
            let bytes = format!("d4:infod6:lengthi1e4:name5:{name}12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee");
            let id = desktop.engine.import_prepared(bytes.into_bytes(), None, vec![], true, None).await?.id;
            let handle = desktop.engine.handle(id)?;
            handle.wait_until_initialized().await?;
            let hash = handle.info_hash().as_string();
            let edit = desktop.engine.begin_transfer_limits(id, &hash)?;
            let rates = TransferLimits { download_kib: 0, upload_kib: rate };
            desktop.engine.save_transfer_limits(&edit, rates).await?;
            originals.push((id, hash, rates));
        }
        library.rows = desktop.engine.list();
        library.select(originals[0].0);
        library.transfers.hashes.insert(originals[1].1.clone());
        library.open_group_limits(&desktop);
        let Some(Dialog::SpeedLimits(mut editor)) = library.dialog.take() else {
            panic!("missing group editor");
        };
        assert!(editor.refresh(&desktop, &library.removing));
        assert!(editor.save().is_none());
        assert!(editor.has_group_limits());
        editor.upload = "0".into();
        assert_eq!(editor.group_change(), Some((None, Some(0))));
        for invalid in ["976563", "1x", "0000000", "7 KiB/s"] {
            editor.download = invalid.to_owned();
            assert!(editor.save().is_none());
        }
        editor.download = "36".into();
        editor.upload.clear();
        assert_eq!(editor.group_change(), Some((Some(36), None)));
        library.select(originals[2].0);
        editor.save().unwrap().apply(&desktop).await?;
        for (i, (id, hash, before)) in originals.iter().enumerate() {
            let after = desktop.engine.transfer_limits(*id, hash)?;
            assert_eq!(after.upload_kib, before.upload_kib);
            assert_eq!(after.download_kib, if i < 2 { 36 } else { 0 });
        }
        editor.refreshed = None;
        assert!(editor.refresh(&desktop, &library.removing));
        assert!(editor.save().is_none(), "saving the same limits is a no-op");
        for scale in [1., 1.25, 1.5, 2.] {
            for width in [410., 552.] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))),
                    ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap()
                    .native_pixels_per_point = Some(scale);
                let frame = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        editor.group_controls(ui, desktop.engine.bandwidth_status(), true, false, 216., None);
                    });
                });
                let tree = frame.platform_output.accesskit_update.unwrap();
                let field = |name| tree.nodes.iter().find_map(|(_, n)| {
                    (n.label() == Some(name) && n.role() == egui::accesskit::Role::TextInput)
                        .then(|| n.bounds().unwrap())
                }).expect("named numeric input");
                let down = field(tr("Bajada"));
                let up = field(tr("Subida"));
                assert!((down.y0 - up.y0).abs() < 1. && (down.y1 - up.y1).abs() < 1.);
                assert!((down.width() - up.width()).abs() < 1.1);
                assert!((down.height() - f64::from(CONTROL_HEIGHT)).abs() < 1.);
                assert!(up.x0 - down.x1 >= 11. && up.x1 <= f64::from(width) + 1.);
            }
        }
        library.removing.insert(originals[0].1.clone());
        assert!(!editor.refresh(&desktop, &library.removing));
        desktop.engine.stop().await;
        Ok(())
    }
}
