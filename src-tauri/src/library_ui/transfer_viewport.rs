use super::*;

const LIST: &str = "transferencias";

pub(super) fn row_id(row: &TorrentRow) -> egui::Id {
    egui::Id::new(("transferencia", &row.info_hash))
}

/// Use the same pitch for virtualisation, keyboard navigation and direct jumps.
/// A row has a gap before its neighbour, but not after the last visible row.
pub(super) struct TransferViewport {
    pub height: f32,
    pub rows: usize,
    step: f32,
    extent: f32,
}

impl TransferViewport {
    pub fn new(room: f32, gap: f32, compact: bool, category: bool) -> Self {
        let (preferred, minimum) = if compact {
            (23., 21.)
        } else if category {
            (38., 36.)
        } else {
            (31., 27.)
        };
        // Share the remainder between rows when possible. Keep both lines of an
        // inline category legible even at the shortest split.
        let budget = room.max(0.) + gap;
        let rows = (budget / (preferred + gap))
            .round()
            .min((budget / (minimum + gap)).floor())
            .max(1.) as usize;
        let height = ((budget / rows as f32).floor() - gap).clamp(minimum, preferred + 2.);
        let step = height + gap;
        Self { height, rows, step, extent: (rows as f32 * step - gap).min(room.max(0.)) }
    }

    fn offset(&self, index: usize, total: usize) -> f32 {
        let first = index.saturating_sub(self.rows / 2).min(total.saturating_sub(self.rows));
        first as f32 * self.step
    }

    /// Windows can focus a preloaded row just beyond the last painted one.
    /// Check visibility before laying out the list so its focus ring and
    /// keyboard menu share the same on-screen position. Once the focus and
    /// row geometry settle, the wheel is free to scroll away.
    pub fn focus_target(&self, ui: &Ui, rows: &[&TorrentRow]) -> Option<usize> {
        let id = ui.make_persistent_id(egui::Id::new(LIST));
        let focus = ui.memory(|m| m.focused());
        let key = id.with("focus-and-pitch");
        let layout = (focus, self.rows, self.step.to_bits());
        let changed = ui.data_mut(|data| {
            if data.get_temp(key) == Some(layout) {
                return false;
            }
            data.insert_temp(key, layout);
            true
        });
        let requested = ui.input(|input| input.events.iter().rev().find_map(|event| match event {
            egui::Event::AccessKitActionRequest(action)
                if action.action == egui::accesskit::Action::Focus => Some(action.target),
            _ => None,
        }));
        let target = requested.or_else(|| focus.filter(|_| changed).map(|id| id.value().into()))?;
        let index = rows.iter().position(|row| row_id(row).value() == target.0)?;
        let offset = egui::scroll_area::State::load(ui.ctx(), id).unwrap_or_default().offset.y;
        let top = index as f32 * self.step - offset;
        (top < -0.5 || top + self.height > self.extent + 0.5).then_some(index)
    }

    pub fn scroll(&self, ui: &Ui, target: Option<usize>, total: usize) -> ScrollArea {
        let scroll = ScrollArea::vertical()
            .id_salt(LIST)
            .auto_shrink([false, false])
            .min_scrolled_height(0.)
            .max_height(self.extent);
        if let Some(index) = target {
            // An earlier keyboard animation or touch fling must not carry a new
            // target out of view. Ordinary wheel/drag frames retain their state.
            egui::scroll_area::State::default().store(ui.ctx(), ui.make_persistent_id(egui::Id::new(LIST)));
            scroll.vertical_scroll_offset(self.offset(index, total))
        } else {
            scroll
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn native_focus_reveals_the_third_row_once_in_a_two_row_viewport() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let rows: Vec<_> = library.rows.iter().collect();
        let third = row_id(rows[2]);
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let draw = |room, focus, reset| {
                let mut raw = egui::RawInput::default();
                raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                if focus {
                    raw.events.push(egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                        target: third.value().into(), action: egui::accesskit::Action::Focus, data: None,
                    }));
                }
                let mut visible = Vec::new();
                let _ = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().item_spacing.y = 3.;
                        let view = TransferViewport::new(room, 3., false, false);
                        let target = view.focus_target(ui, &rows);
                        let target = if reset { Some(0) } else { target };
                        let mut drawn = Vec::new();
                        let list = view.scroll(ui, target, rows.len()).show_rows(ui, view.height, rows.len(), |ui, range| {
                            for i in range {
                                let (_, area) = ui.allocate_space(vec2(240., view.height));
                                let _ = ui.interact(area, row_id(rows[i]), Sense::click());
                                drawn.push((i, area));
                            }
                        });
                        visible.clear();
                        for (i, area) in drawn {
                            if list.inner_rect.expand(0.5).contains_rect(area) { visible.push(i); }
                        }
                    });
                });
                visible
            };
            assert_eq!(draw(70., false, false), [0, 1]);
            assert_eq!(draw(70., true, false), [1, 2]);
            assert_eq!(draw(70., false, false), [1, 2]);
            assert_eq!(draw(70., false, true), [0, 1]);
            assert_eq!(draw(70., false, false), [0, 1]);
        }
        desktop.engine.stop().await;
        Ok(())
    }

    #[test]
    fn direct_jumps_land_on_whole_rows_including_both_ends() {
        for room in [88., 96., 141.5, 198., 221.25, 379., 487.5, 873.] {
            for (compact, category) in [(false, false), (false, true), (true, false)] {
                let view = TransferViewport::new(room, 3., compact, category);
                assert!(view.extent <= room);
                assert_eq!(view.extent, view.rows as f32 * view.step - 3.);
                for total in [1, 2, 41, 317] {
                    for i in 0..total {
                        let offset = view.offset(i, total);
                        let start = i as f32 * view.step - offset;
                        assert!(start >= 0. && start + view.height <= view.extent);
                        assert_eq!(offset % view.step, 0.);
                        if i == 0 || total <= view.rows {
                            assert_eq!(offset, 0.);
                        }
                        if i == total - 1 && total >= view.rows {
                            assert_eq!(start + view.height, view.extent);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_jump_survives_the_next_frame_and_keeps_the_header_clear_at_each_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            for (room, compact, category) in [
                (88., false, false), (198., false, false), (163.5, true, false),
                (180.5, false, true), (361., true, false),
            ] {
                let ctx = Context::default();
                for target in [0, 2, 34, 40, 1] {
                    let mut positions = Vec::new();
                    for frame in 0..2 {
                        let mut input = egui::RawInput::default();
                        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                        let _ = ctx.run(input, |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                ui.spacing_mut().item_spacing.y = 3.;
                                ui.add_space(25.5);
                                let view = TransferViewport::new(room, 3., compact, category);
                                let mut visible = Vec::new();
                                let list = view.scroll(ui, (frame == 0).then_some(target), 41)
                                    .show_rows(ui, view.height, 41, |ui, range| {
                                        for index in range {
                                            let (_, rect) = ui.allocate_space(vec2(250., view.height));
                                            visible.push((index, rect));
                                        }
                                    });
                                let mut count = 0;
                                for (index, rect) in visible {
                                    if rect.intersect(list.inner_rect).height() > 0.5 {
                                        count += 1;
                                        assert!(rect.top() >= list.inner_rect.top() - 0.5);
                                        assert!(rect.bottom() <= list.inner_rect.bottom() + 0.5);
                                        if index == target { positions.push(rect.top()); }
                                    }
                                }
                                assert_eq!(count, view.rows);
                            });
                        });
                    }
                    assert!(positions.len() >= 2 && positions.iter().all(|y| (*y - positions[0]).abs() < 0.5));
                }
            }
        }
    }
}
