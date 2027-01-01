use super::*;
use crate::imports::{MagnetIssue, parse_magnet};
use egui::text::{CCursor, CCursorRange};
use std::collections::HashSet;

// Keep the editor responsive even when someone pastes a large text file.
// Reject an oversized paste as a whole, never silently import a prefix.
use crate::imports::MAX_LINK_PASTE_BYTES as MAX_BATCH_BYTES;
const FIELD_GAP: f32 = 5.;

#[derive(Default)]
pub(super) struct Batch {
    text: String,
    review: Review,
    reveal: bool,
    pub(super) active: bool,
}

impl Batch {
    fn invalid_link(&self) -> Option<CCursorRange> {
        let (line, _) = self.review.invalid?;
        let range = line_editor::line_selection(&self.text, line)?;
        let raw = range.slice_str(&self.text);
        let start = range.secondary.index + raw.chars().take_while(|c| c.is_whitespace()).count();
        let end = start + raw.trim().chars().count();
        (start < end).then(|| CCursorRange::two(CCursor::new(start), CCursor::new(end)))
    }
}

#[derive(Default)]
struct Review {
    links: Vec<String>,
    repeated: usize,
    invalid: Option<(usize, MagnetIssue)>,
}

impl Review {
    fn parse(input: &str) -> Self {
        let mut seen = HashSet::new();
        let mut result = Self::default();
        for (index, raw) in input.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if !seen.insert(line) {
                result.repeated += 1;
            } else if let Err(issue) = parse_magnet(line) {
                return Self { invalid: Some((index + 1, issue)), ..Default::default() };
            } else {
                result.links.push(line.to_owned());
            }
        }
        result
    }

    fn status(&self) -> String {
        if let Some((index, issue)) = self.invalid {
            issue.line_message(index)
        } else if self.links.is_empty() {
            tr("Un enlace magnet por línea").to_owned()
        } else {
            tf("Para revisar: {0} · Repetidos: {1}", &[&self.links.len(), &self.repeated])
        }
    }
}

impl Draft {
    pub(in crate::library_ui::dialogs) fn multiple(&self) -> bool {
        self.batch.as_ref().is_some_and(|batch| batch.active)
    }

    pub(in crate::library_ui::dialogs) fn take_links(&mut self) -> Option<Vec<String>> {
        let batch = self.batch.as_mut()?;
        (batch.active && self.input_error.is_none() && !batch.review.links.is_empty())
            .then(|| std::mem::take(&mut batch.review.links))
    }

    // egui normalizes newlines in a single-line edit. Inspect only the active
    // link field, never the tracker editor or another window's clipboard.
    pub(super) fn prepare_links(&mut self, ui: &mut Ui, opening: bool, manual: bool) -> bool {
        let multiple = self.multiple();
        let id = ui.make_persistent_id(if multiple { "magnet-list" } else { "magnet-url" });
        let mut focus = opening && !self.focus_trackers;
        if focus || ui.memory(|m| m.has_focus(id)) {
            ui.input_mut(|input| input.events.retain_mut(|event| {
                let (egui::Event::Paste(text) | egui::Event::Text(text)
                    | egui::Event::Ime(egui::ImeEvent::Commit(text))) = event else {
                    return true;
                };
                if text.len() > MAX_BATCH_BYTES {
                    self.input_error = Some(tf("Pega bloques de hasta {0} KiB.", &[&(MAX_BATCH_BYTES / 1024)]));
                    return false;
                }
                if text.contains('\r') {
                    *text = text.replace("\r\n", "\n").replace('\r', "\n");
                }
                if multiple {
                    return true;
                }
                if !text.contains('\n') {
                    return true;
                }
                let trimmed = text.trim();
                if !trimmed.contains('\n') {
                    *text = trimmed.to_owned();
                    return true;
                }
                if manual && self.url.is_empty() && self.trackers.is_empty()
                    && self.batch.as_ref().is_none_or(|batch| batch.text.is_empty())
                {
                    let batch = self.batch.get_or_insert_with(Default::default);
                    batch.active = true;
                    batch.text = std::mem::take(text);
                    batch.review = Review::parse(&batch.text);
                    self.input_error = None;
                    focus = true;
                } else {
                    self.input_error = Some(tr("Abre un magnet nuevo con Ctrl+L para pegar una lista.").to_owned());
                }
                false
            }));
        }
        let multiple = self.multiple();
        let label = tr(if multiple { "Enlaces magnet" } else { "Enlace magnet" });
        if manual {
            // Allocate the full row before painting either caption. A normal
            // horizontal layout can grow after the first label is positioned.
            let row = vec2(ui.available_width(), CONTROL_HEIGHT);
            ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                ui.label(label);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let other = if multiple { "Un enlace" } else { "Varios enlaces" };
                    ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
                    let toggle = egui::Button::new(tr(other)).min_size(vec2(0., CONTROL_HEIGHT));
                    if ui.add(toggle).clicked() {
                        self.batch.get_or_insert_with(Default::default).active = !multiple;
                        self.input_error = None;
                        focus = true;
                        ui.ctx().request_repaint();
                    }
                });
            });
            ui.add_space(FIELD_GAP);
        } else {
            ui.label(label);
        }
        focus
    }

    pub(super) fn links_form(&mut self, ui: &mut Ui, focus: bool, height: f32) -> bool {
        let batch = self.batch.as_mut().expect("active list");
        let label = tr("Enlaces magnet");
        let id = ui.make_persistent_id("magnet-list");
        let font = egui::TextStyle::Body.resolve(ui.style());
        let row = ui.text_style_height(&egui::TextStyle::Body);
        // Resolve the widest diagnostics before laying out the editor. A
        // longer translation may wrap without moving the buttons on repair.
        let status_height = [
            MagnetIssue::Invalid, MagnetIssue::TooLong, MagnetIssue::Conflict, MagnetIssue::V2Only,
        ].into_iter().map(|issue| {
            ui.painter().layout(issue.line_message(MAX_BATCH_BYTES), font.clone(),
                ui.visuals().text_color(), ui.available_width()).size().y
        }).fold(row.max(22.), f32::max);
        let available = height - CONTROL_HEIGHT - status_height - 2. * ui.spacing().item_spacing.y - 4. - FIELD_GAP;
        let (viewport, inset) = line_editor::viewport(available, row, 8.);
        let border = if focus || ui.memory(|m| m.has_focus(id)) {
            ui.visuals().selection.stroke
        } else {
            ui.visuals().widgets.inactive.bg_stroke
        };
        let edit = Frame::new()
            .inner_margin(inset)
            .corner_radius(4)
            .fill(ui.visuals().extreme_bg_color)
            .stroke(border)
            .show(ui, |ui| {
                ui.visuals_mut().clip_rect_margin = 0.;
                ScrollArea::vertical()
                    .id_salt("magnet-list-scroll")
                    .auto_shrink([false, false])
                    .min_scrolled_height(viewport)
                    .max_height(viewport)
                    .show(ui, |ui| {
                        // A link is one token. Fill each visual row instead of
                        // leaving its scheme or two leading spaces on a row alone.
                        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
                            let mut job = egui::text::LayoutJob::simple(
                                text.as_str().to_owned(), font.clone(), ui.visuals().text_color(), width,
                            );
                            job.wrap.break_anywhere = true;
                            ui.fonts(|fonts| fonts.layout_job(job))
                        };
                        let output = egui::TextEdit::multiline(&mut batch.text)
                            .id(id)
                            .frame(false)
                            .layouter(&mut layouter)
                            .margin(egui::Margin::symmetric(4, 0))
                            .desired_rows(1)
                            .min_size(vec2(0., viewport))
                            .desired_width(f32::INFINITY)
                            .hint_text("magnet:?xt=urn:btih:…")
                            .show(ui);
                        if std::mem::take(&mut batch.reveal) && !output.response.changed()
                            && let Some(range) = output.cursor_range
                        {
                            line_editor::reveal(ui, &output, range);
                        }
                        output.response
                    }).inner
            }).inner;
        if focus {
            edit.request_focus();
        }
        if edit.changed() {
            self.input_error = None;
            batch.review = if batch.text.len() > MAX_BATCH_BYTES {
                self.input_error = Some(tf("Pega bloques de hasta {0} KiB.", &[&(MAX_BATCH_BYTES / 1024)]));
                Review::default()
            } else {
                Review::parse(&batch.text)
            };
        }
        let warning = batch.review.invalid.is_some() || self.input_error.is_some();
        let status = self.input_error.clone().unwrap_or_else(|| batch.review.status());
        ui.ctx().accesskit_node_builder(edit.id, |node| {
            node.set_label(label);
            if warning {
                node.set_invalid(egui::accesskit::Invalid::True);
                node.set_description(status.as_str());
            }
        });
        // Reserve the same row when a warning becomes a count. Only an explicit
        // action may move the caret, even when every keystroke changes the issue.
        let width = ui.available_width();
        ui.allocate_ui_with_layout(vec2(width, status_height), Layout::left_to_right(Align::Center), |ui| {
            let color = Palette::of(ui).oxide;
            let notice = if self.input_error.is_some() {
                ui.colored_label(color, status)
            } else if let Some((line, issue)) = batch.review.invalid {
                ui.spacing_mut().button_padding = egui::Vec2::ZERO;
                ui.spacing_mut().interact_size.y = status_height;
                let action = ui.push_id(("invalid-magnet", line, issue), |ui| {
                    let caption = egui::RichText::new(status).text_style(egui::TextStyle::Body).color(color).underline();
                    ui.add(egui::Button::new(caption).frame(false).wrap()).on_hover_cursor(egui::CursorIcon::PointingHand)
                }).inner;
                if action.clicked() && let Some(range) = batch.invalid_link() {
                    line_editor::select(ui, id, range);
                    edit.request_focus();
                    batch.reveal = true;
                    ui.ctx().request_repaint();
                }
                action
            } else {
                ui.weak(status)
            };
            ui.ctx().accesskit_node_builder(notice.id, |node| node.set_live(egui::accesskit::Live::Polite));
        });
        !warning && !batch.review.links.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_open::OpenItem;

    const BASE: &str = "magnet:?xt=urn:btih:1111111111111111111111111111111111111111";

    #[test]
    fn correcting_a_wrapped_link_leaves_the_other_lines_and_the_footer_in_place() {
        use egui::accesskit::{Action, ActionRequest, Role};
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut draft = Draft::new(String::new());
        let mut id = egui::Id::NULL;
        let mut render = |draft: &mut Draft, events, opening| {
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(350., 270.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    id = ui.make_persistent_id("magnet-list");
                    draft.form(ui, opening, false, true, 220.);
                    ui.button("Footer").on_hover_text("Footer");
                });
            });
            (output, id)
        };
        let bad = "broken".repeat(18);
        let paste = format!("{}\r\n  {bad}\t\r{BASE}\r\n 別のエラー \n{BASE}", format!("{BASE}&dn=🌊\r").repeat(30));
        render(&mut draft, vec![egui::Event::Paste(paste.clone())], true);
        let mut expected = paste.replace("\r\n", "\n").replace('\r', "\n");
        let mut footer = None;
        for (line, invalid) in [(32, bad.as_str()), (34, "別のエラー")] {
            let (before, _) = render(&mut draft, vec![], false);
            let tree = before.platform_output.accesskit_update.unwrap();
            let status = tf("Revisa el enlace de la línea {0}.", &[&line]);
            let (target, _) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button
                && n.label() == Some(status.as_str())).unwrap();
            let bounds = tree.nodes.iter().find(|(_, n)| n.label() == Some("Footer")).unwrap().1.bounds().unwrap();
            assert_eq!(bounds, *footer.get_or_insert(bounds));
            let click = egui::Event::AccessKitActionRequest(ActionRequest {
                target: *target, action: Action::Click, data: None,
            });
            render(&mut draft, vec![click], false);
            render(&mut draft, vec![], false);
            render(&mut draft, vec![], false);
            let (after, field) = render(&mut draft, vec![], false);
            assert!(ctx.memory(|m| m.has_focus(field)));
            let range = egui::TextEdit::load_state(&ctx, field).unwrap().cursor.char_range().unwrap();
            assert_eq!(range.slice_str(&expected), invalid);
            assert!(after.shapes.iter().any(|shape| {
                let egui::Shape::Text(text) = &shape.shape else { return false };
                if text.galley.text() != expected {
                    return false;
                }
                let first = text.galley.pos_from_cursor(range.secondary);
                let last = text.galley.pos_from_cursor(range.primary);
                let selected = first.union(last).translate(text.pos.to_vec2());
                selected.height() <= shape.clip_rect.height() && shape.clip_rect.contains_rect(selected)
            }));
            assert!(draft.take_links().is_none());
            render(&mut draft, vec![egui::Event::Text(BASE.into())], false);
            expected = expected.replace(invalid, BASE);
            assert_eq!(draft.batch.as_ref().unwrap().text, expected);
        }
        let tree = render(&mut draft, vec![], false).0.platform_output.accesskit_update.unwrap();
        assert_eq!(tree.nodes.iter().find(|(_, n)| n.label() == Some("Footer")).unwrap().1.bounds(), footer);
        assert_eq!(draft.take_links().unwrap(), [format!("{BASE}&dn=🌊"), BASE.to_owned()]);
    }

    #[test]
    fn only_the_first_problem_is_actionable_and_exact_tracker_editions_survive_repair() {
        let v2 = format!("urn:btmh:1220{}", "ab".repeat(32));
        let first = format!("{BASE}&xt={v2}&tr=https://one.invalid/private");
        let second = format!("{BASE}&xt={v2}&tr=https://two.invalid/private");
        let problem = format!("magnet:?%78t={v2}&dn=secret");
        let review = Review::parse(&format!("\n{first}\n\n  {problem}  \n{second}\nbroken"));
        assert_eq!(review.invalid, Some((4, MagnetIssue::V2Only)));
        assert!(review.links.is_empty() && !review.status().contains("secret"));
        let fixed = Review::parse(&format!("\n{first}\n\n  {first}  \n{second}"));
        assert_eq!(fixed.repeated, 1);
        assert_eq!(fixed.links, [first, second]);
    }

    #[test]
    fn first_invalid_physical_line_blocks_the_whole_review_without_echoing_links() {
        let review = Review::parse(&format!("\n{BASE}\r\n{BASE}\n \t\ninvalid?secret=private\n{BASE}"));
        assert_eq!(review.invalid, Some((5, MagnetIssue::Invalid)));
        assert!(review.links.is_empty());
        assert!(!review.status().contains("private"));
        assert!(Review::parse("  \r\n").links.is_empty());
    }

    #[test]
    fn a_multiline_paste_never_replaces_a_shell_review_or_a_private_tracker_draft() {
        let ctx = Context::default();
        let mut draft = Draft::new(BASE.into());
        draft.trackers = "https://tracker.test/private".into();
        let render = |draft: &mut Draft, manual, event| {
            let _ = ctx.run(egui::RawInput { events: vec![event], ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!draft.form(ui, true, false, manual, 240.).0);
                });
            });
        };
        for manual in [true, false] {
            render(&mut draft, manual, egui::Event::Paste(format!("{BASE}\n{BASE}")));
            assert_eq!(draft.url, BASE);
            assert_eq!(draft.trackers, "https://tracker.test/private");
            assert!(!draft.multiple());
        }
        let mut empty = Draft::new(String::new());
        render(&mut empty, true, egui::Event::Paste("x".repeat(MAX_BATCH_BYTES + 1)));
        assert!(empty.url.is_empty() && empty.take_links().is_none());
    }

    #[tokio::test]
    async fn paste_then_confirm_preserves_category_and_tracker_offers_without_lookup() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let ctx = Context::default();
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.);
        let render = |library: &mut LibraryUi, events| {
            ctx.run(egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(370., 320.))),
                ..Default::default()
            }, |ctx| library.show_editors(ctx, &desktop)).platform_output.accesskit_update.unwrap()
        };
        let submit = egui::Event::Key {
            key: Key::Enter, physical_key: None, pressed: true, repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        let category = Some("Coast".to_owned());
        library.new_magnet_in(String::new(), category.clone());
        render(&mut library, vec![]);
        render(&mut library, vec![]);
        let other = format!("{BASE}&tr=https%3A%2F%2Ftracker.test%2Fother");
        let paste = format!("  {BASE}\r\n\r\n{BASE}  \r\n{other}\n");
        render(&mut library, vec![egui::Event::Paste(paste)]);
        let tree = render(&mut library, vec![]);
        let button = super::super::tests::button(&tree, "Revisar enlaces").unwrap();
        assert!(!button.is_disabled());
        assert!(library.queue.is_empty() && !library.busy);
        let job = library.next_job;
        render(&mut library, vec![submit.clone()]);
        assert!(library.dialog.is_none());
        assert_eq!(library.queue.len(), 2);
        let first = OpenItem::Magnet(BASE.into());
        assert_eq!(library.queue.pop_front(), Some((first.clone(), category.clone())));
        assert_eq!(library.queue[0], (OpenItem::Magnet(other), category.clone()));
        library.dialog_window.request = Some(first);
        library.new_magnet_in(BASE.into(), category);
        render(&mut library, vec![submit]);
        assert!(!library.busy && library.next_job == job);
        assert!(matches!(library.dialog, Some(Dialog::Magnet { ref draft, .. }) if !draft.searching()));
        desktop.engine.stop().await;
        Ok(())
    }
}
