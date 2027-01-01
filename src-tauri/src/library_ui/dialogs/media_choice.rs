use super::*;
use super::media_folders::FolderLabels;
use crate::path_search::PathIndex;

const ROW_HEIGHT: f32 = 54.;
const MIN_ROW_HEIGHT: f32 = 46.;
const MAX_ROW_HEIGHT: f32 = 70.;
const VISIBLE_ROWS: usize = 7;

pub(in crate::library_ui) struct MediaChoice {
    files: Vec<PreviewFile>,
    folders: FolderLabels,
    opening_rows: usize,
    paths: Option<PathIndex>,
    matches: Vec<usize>,
    query: String,
    composing: bool,
    focus_search: bool,
    focus: Option<usize>,
    focused_file: Option<(egui::Id, usize)>,
    viewport_height: f32,
    scroll_offset: f32,
}

impl MediaChoice {
    pub(in crate::library_ui) fn new(files: Vec<PreviewFile>) -> Self {
        Self {
            matches: (0..files.len()).collect(),
            folders: FolderLabels::new(&files),
            opening_rows: files.len().clamp(1, VISIBLE_ROWS),
            files,
            paths: None,
            query: String::new(),
            composing: false,
            focus_search: true,
            focus: None,
            focused_file: None,
            viewport_height: 0.,
            scroll_offset: 0.,
        }
    }

    pub(in crate::library_ui) fn replace_files(&mut self, files: Vec<PreviewFile>) {
        self.folders = FolderLabels::new(&files);
        self.files = files;
        self.paths = None;
        self.focus = None;
        self.viewport_height = 0.;
        self.filter();
    }

    fn filter(&mut self) {
        self.matches.clear();
        if self.query.trim().is_empty() {
            self.matches.extend(0..self.files.len());
        } else {
            let paths = self.paths.get_or_insert_with(|| {
                PathIndex::new(self.files.iter().map(|file| file.path.as_str()))
            });
            self.matches.extend(paths.search(&self.query, 0..self.files.len()));
        }
    }

    pub(in crate::library_ui) fn window_height(&self) -> f32 {
        161. + self.opening_rows as f32 * ROW_HEIGHT
    }

    pub(in crate::library_ui) fn controls(&mut self, ui: &mut Ui, height: f32, opening: bool) -> Option<usize> {
        let top = ui.next_widget_position().y;
        ui.set_min_height(height);
        let search_id = ui.make_persistent_id("search-playable-files");
        let down = down_from_search(ui, search_id, &mut self.composing);
        let search = search_field(ui, search_id, &mut self.query, ui.available_width(), tr("Buscar por nombre o carpeta"));
        let first_frame = std::mem::take(&mut self.focus_search) || opening;
        let find = ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::F));
        if first_frame || find { search.request_focus(); }
        if find && !self.query.is_empty() {
            select_search_text(ui.ctx(), search_id, &self.query);
        }
        let changed = search.changed();
        file_search_hint(search, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4. (Ctrl+F)"));
        if changed {
            self.filter();
            self.focus = None;
        }
        let active_file = self.focused_file.filter(|(id, _)| ui.memory(|m| m.has_focus(*id)));
        let colors = Palette::of(ui);
        let frame = egui::Frame::new().fill(colors.field).stroke(Stroke::new(1., colors.line)).corner_radius(4.);
        ui.add_space(4.);
        let list_height = (height - (ui.next_widget_position().y - top) - 2.).max(1.);
        if self.matches.is_empty() {
            if active_file.is_some() { ui.memory_mut(|m| m.request_focus(search_id)); }
            let message = if self.files.is_empty() {
                tr("Selecciona un vídeo o una pista en Archivos para reproducirlo.")
            } else {
                tr("Ningún archivo coincide.")
            };
            frame.show(ui, |ui| {
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), list_height));
                let mut text = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(12., 0.)))
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)));
                text.shrink_clip_rect(rect);
                text.add(egui::Label::new(egui::RichText::new(message).color(colors.secondary)).wrap().halign(Align::Center));
            });
            return None;
        }

        let mut focus = self.focus.take();
        // egui resolves spatial arrow navigation at the end of this pass. Give
        // the requested row focus on the next pass, after that move has settled.
        if down {
            self.focus = Some(0);
            ui.ctx().request_repaint();
        }
        // Fit another complete two-line row when both type sizes still have
        // room above and below. A shorter viewport can scroll through a partial row.
        let slots = (list_height / ROW_HEIGHT).ceil().min((list_height / MIN_ROW_HEIGHT).floor()).max(1.);
        let row_height = if self.files.len() as f32 * ROW_HEIGHT <= list_height { ROW_HEIGHT }
            else { (list_height / slots).clamp(MIN_ROW_HEIGHT, MAX_ROW_HEIGHT) };
        if self.viewport_height != list_height && focus.is_none() && let Some((_, index)) = active_file {
            focus = self.matches.iter().position(|&pos| self.files[pos].index == index);
            if focus.is_none() { ui.memory_mut(|m| m.request_focus(search_id)); }
        }
        let mut scroll = ScrollArea::vertical().id_salt("playable-files")
            .min_scrolled_height(list_height).max_height(list_height).auto_shrink([false, false]);
        if let Some(row) = focus {
            let top = row as f32 * row_height;
            let low = (top + row_height.min(list_height) - list_height).max(0.);
            scroll = scroll.vertical_scroll_offset(self.scroll_offset.clamp(low, top));
        } else if changed || first_frame { scroll = scroll.vertical_scroll_offset(0.); }
        let mut choice = None;
        frame.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            let viewport = Rect::from_min_size(ui.next_widget_position(), vec2(ui.available_width(), list_height));
            ui.shrink_clip_rect(viewport);
            let output = scroll.show_rows(ui, row_height, self.matches.len(), |ui, rows| {
                let last = self.matches.len() - 1;
                if let Some(row) = focus {
                    let id = ui.make_persistent_id(("play-file", self.files[self.matches[row]].index));
                    if !ui.memory(|m| m.has_focus(id)) {
                        ui.memory_mut(|m| m.request_focus(id));
                        ui.ctx().request_repaint(); // The search field was painted before the list.
                    }
                }
                for row in rows {
                    let file = &self.files[self.matches[row]];
                    let Some(response) = media_row(ui, file, &self.folders, row_height, row != last) else { continue };
                    if ui.memory(|m| m.has_focus(response.id)) {
                        self.focused_file = Some((response.id, file.index));
                        let page = ((list_height / row_height).floor() as usize).max(1);
                        match list_key_target(ui, &response, row, last, page) {
                            Some(ListFocus::Search) => { self.focus_search = true; ui.ctx().request_repaint(); }
                            Some(ListFocus::Row(next)) if next != row => { self.focus = Some(next); ui.ctx().request_repaint(); }
                            _ => {}
                        }
                    }
                    if response.clicked() && !first_frame { choice = Some(file.index); }
                }
            });
            self.viewport_height = list_height;
            self.scroll_offset = output.state.offset.y;
        });
        choice
    }
}

fn media_row(ui: &mut Ui, file: &PreviewFile, folders: &FolderLabels, height: f32, divider: bool) -> Option<egui::Response> {
    let (folder, name) = file.path.rsplit_once(['/', '\\']).unwrap_or(("", &file.path));
    let colors = Palette::of(ui);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let visible = rect.intersect(ui.clip_rect());
    if !visible.is_positive() { return None; }
    let response = ui.interact(visible, ui.make_persistent_id(("play-file", file.index)), Sense::click());
    let size = bytes(file.bytes);
    let action = tf("Reproducir {0}", &[&file.path]);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &action));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(size.as_str()));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 3., colors.hover);
    }
    if divider && rect.bottom() < ui.clip_rect().bottom() - 1. / ui.ctx().pixels_per_point() {
        ui.painter().hline(rect.left() + 16. ..= rect.right() - 16., rect.bottom() - 0.5, Stroke::new(1., colors.line));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 3., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
    }
    let leading = rect.left() + 16.;
    icon(ui, Rect::from_center_size(pos2(leading + 8., rect.center().y), vec2(16., 16.)), file_icon(name), colors.oxide);
    let right = rect.right() - 16.;
    let left = leading + 20.; // cell() adds the remaining 8-point gap after the icon.
    let top = rect.center().y - 18.;
    let size_rect = ui.painter().text(pos2(right, top + 10.), Align2::RIGHT_CENTER, &size,
        FontId::proportional(12.), colors.secondary);
    cell(ui, Rect::from_min_max(pos2(left, top), pos2(size_rect.left() - 2., top + 20.)), name, colors.ink, 14., false);
    let location = if folder.is_empty() { tr("Raíz del torrent") } else { folder };
    let path_rect = Rect::from_min_max(pos2(left, top + 20.), pos2(right + 8., top + 36.));
    let path = folders.label(file.index, location, |candidate| {
        ui.painter().layout_no_wrap(candidate.into(), FontId::proportional(12.), colors.secondary).size().x <= path_rect.width() - 16.
    });
    cell(ui, path_rect, &path, colors.secondary, 12., false);
    Some(response.on_hover_text(&file.path).on_hover_cursor(egui::CursorIcon::PointingHand))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, accesskit::{Action, ActionRequest, TreeUpdate}};

    fn files(count: usize) -> Vec<PreviewFile> {
        (1..=count).map(|season| PreviewFile {
            index: season * 7,
            path: format!("Vídeos/Temporada {season}/Episodio.mkv"),
            bytes: 1_048_576,
        }).collect()
    }

    fn render(ctx: &Context, chooser: &mut MediaChoice, events: Vec<Event>) -> (TreeUpdate, Option<usize>) {
        let (output, chosen) = render_at(ctx, chooser, events, 240.);
        (output.platform_output.accesskit_update.unwrap(), chosen)
    }

    fn render_at(ctx: &Context, chooser: &mut MediaChoice, events: Vec<Event>, height: f32) -> (egui::FullOutput, Option<usize>) {
        let mut chosen = None;
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(370., 320.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.scope(|ui| chosen = chooser.controls(ui, height, false).or(chosen));
                let _ = ui.button(tr("Cerrar"));
            });
        });
        (output, chosen)
    }

    fn press(key: Key) -> Vec<Event> {
        [true, false].map(|pressed| Event::Key {
            key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
        }).into()
    }

    fn list_frame(output: &egui::FullOutput) -> Rect {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r) if r.stroke.width == 1. && r.rect.height() > CONTROL_HEIGHT + 2.
                && r.corner_radius == egui::CornerRadius::same(4) => Some(r.rect.shrink(1.)),
            _ => None,
        }).expect("file list frame")
    }

    #[test]
    fn search_selects_the_original_index_and_survives_changed_wanted_files() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut chooser = MediaChoice::new(files(40));
        let (first, opening) = render_at(&ctx, &mut chooser, press(Key::Enter), 240.);
        let frame = list_frame(&first);
        let opened = first.platform_output.accesskit_update.unwrap();
        assert_eq!(opening, None);
        let footer = |tree: &TreeUpdate| tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Cerrar")))
            .unwrap().1.bounds().unwrap().y0;
        let (_, typed) = render(&ctx, &mut chooser, vec![Event::Text("videos 23 *.mkv".into())]);
        assert_eq!(typed, None);
        let (single, _) = render_at(&ctx, &mut chooser, vec![], 240.);
        assert_eq!(list_frame(&single), frame, "the list surface moved when only one file matched");
        let tree = single.platform_output.accesskit_update.unwrap();
        assert_eq!(footer(&tree), footer(&opened), "filtering to one file should keep the footer fixed");
        let path = "Vídeos/Temporada 23/Episodio.mkv";
        let label = tf("Reproducir {0}", &[&path]);
        let (id, result) = tree.nodes.iter().find(|(_, node)| node.label() == Some(label.as_str())).unwrap();
        let first_label = tf("Reproducir {0}", &[&chooser.files[0].path]);
        let before = opened.nodes.iter().find(|(_, n)| n.label() == Some(first_label.as_str())).unwrap().1.bounds().unwrap();
        let filtered = result.bounds().unwrap();
        assert_eq!(before.y1 - before.y0, filtered.y1 - filtered.y0, "filtering changed the file row height");
        assert_eq!(result.role(), egui::accesskit::Role::Button);
        assert_eq!(result.description(), Some(bytes(1_048_576).as_str()));
        let click = Event::AccessKitActionRequest(ActionRequest { target: *id, action: Action::Click, data: None });
        assert_eq!(render(&ctx, &mut chooser, vec![click]).1, Some(23 * 7));

        chooser.replace_files(files(20));
        assert_eq!(chooser.query, "videos 23 *.mkv");
        assert!(chooser.matches.is_empty());
        let (empty, _) = render_at(&ctx, &mut chooser, vec![], 240.);
        assert_eq!(list_frame(&empty), frame, "the empty state changed the list surface");
        let empty = empty.platform_output.accesskit_update.unwrap();
        assert_eq!(footer(&empty), footer(&opened), "empty results should keep the footer fixed");
        chooser.replace_files(files(24));
        assert_eq!(chooser.matches.len(), 1);
        assert_eq!(chooser.files[chooser.matches[0]].index, 23 * 7);
    }

    #[test]
    fn keyboard_can_reach_a_last_file_outside_the_painted_rows() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut chooser = MediaChoice::new(files(40));
        render(&ctx, &mut chooser, vec![]);
        render(&ctx, &mut chooser, press(Key::ArrowDown));
        let (first, _) = render(&ctx, &mut chooser, vec![]);
        let name = |season| tf("Reproducir {0}", &[&format!("Vídeos/Temporada {season}/Episodio.mkv")]);
        let focused = |tree: &TreeUpdate| {
            tree.nodes.iter().find(|(id, _)| *id == tree.focus).and_then(|(_, node)| node.label()).map(str::to_owned)
        };
        assert_eq!(focused(&first), Some(name(1)));
        assert!(!first.nodes.iter().any(|(_, node)| node.label() == Some(&name(40))));
        render(&ctx, &mut chooser, press(Key::ArrowUp));
        let (search, _) = render(&ctx, &mut chooser, vec![]);
        assert_eq!(focused(&search).as_deref(), Some(tr("Buscar por nombre o carpeta")));
        render(&ctx, &mut chooser, vec![Event::Text("Temporada 2".into())]);
        render(&ctx, &mut chooser, press(Key::ArrowDown));
        let (first_match, _) = render(&ctx, &mut chooser, vec![]);
        assert_eq!(focused(&first_match), Some(name(2)));
        render(&ctx, &mut chooser, press(Key::End));
        let (last, _) = render(&ctx, &mut chooser, vec![]);
        assert_eq!(focused(&last), Some(name(32)));
        assert_eq!(render(&ctx, &mut chooser, press(Key::Enter)).1, Some(32 * 7));
    }

    #[test]
    fn three_complete_rows_fit_and_wheel_scrolling_clips_ink_and_hit_targets_to_the_frame() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut picker = MediaChoice::new(files(12));
        let labels: Vec<_> = picker.files.iter().map(|file| tf("Reproducir {0}", &[&file.path])).collect();
        let row_bounds = |output: &egui::FullOutput| {
            output.platform_output.accesskit_update.as_ref().unwrap().nodes.iter().filter_map(|(_, n)| {
                if !labels.iter().any(|label| n.label() == Some(label.as_str())) { return None; }
                let b = n.bounds()?;
                Some(Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32)))
            }).collect::<Vec<_>>()
        };
        let (rest, _) = render_at(&ctx, &mut picker, vec![], 192.);
        let rows = row_bounds(&rest);
        assert_eq!(rows.len(), 3, "three complete buttons should fit at the compact height: {rows:?}");
        let frame = list_frame(&rest);
        for row in &rows {
            assert!(frame.contains_rect(*row) && row.height() >= MIN_ROW_HEIGHT && (row.height() - rows[0].height()).abs() <= 0.1,
                "a file button is cut off: {row:?} inside {frame:?}");
        }
        let (minimum, _) = render_at(&ctx, &mut picker, vec![], 110.);
        let one = row_bounds(&minimum);
        assert_eq!(one.len(), 1, "a partial second file appeared at minimum height: {one:?}");
        assert!((list_frame(&minimum).height() - one[0].height()).abs() <= 1.);
        render_at(&ctx, &mut picker, vec![], 192.);
        let wheel = Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0., -19.), modifiers: Modifiers::NONE };
        render_at(&ctx, &mut picker, vec![Event::PointerMoved(frame.center()), wheel], 192.);
        let (scrolled, _) = render_at(&ctx, &mut picker, vec![], 192.);
        assert!(picker.scroll_offset > 0. && picker.scroll_offset < rows[0].height());
        assert!(row_bounds(&scrolled).iter().all(|row| frame.contains_rect(*row)));
        let media_ink: Vec<_> = scrolled.shapes.iter().filter(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.text() == "Episodio.mkv" || text.galley.text() == bytes(1_048_576)
                || text.galley.text().contains("Temporada"))).collect();
        assert!(media_ink.len() >= 6);
        let leaks: Vec<_> = media_ink.iter().filter_map(|shape| {
            let clip = shape.clip_rect;
            (clip.is_positive() && !frame.contains_rect(clip)).then_some(clip)
        }).collect();
        assert!(leaks.is_empty(), "ink can escape {frame:?} through {leaks:?}");
    }

    #[test]
    fn page_keys_resize_and_catalog_updates_keep_focus_on_the_same_file() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut picker = MediaChoice::new(files(20));
        render_at(&ctx, &mut picker, vec![], 192.);
        let press_at = |key, height, picker: &mut MediaChoice| {
            render_at(&ctx, picker, press(key), height);
            render_at(&ctx, picker, vec![], height).0
        };
        let verify_focus = |output: egui::FullOutput| {
            let frame = list_frame(&output);
            let tree = output.platform_output.accesskit_update.unwrap();
            let focused = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap().1.bounds().unwrap();
            let oxide = Palette::for_theme(ctx.theme()).oxide;
            let rings: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if r.stroke.color == oxide && r.stroke.width == 1. && r.rect.intersects(frame)
                    && r.corner_radius == egui::CornerRadius::same(3) => Some(r.rect),
                _ => None,
            }).collect();
            assert_eq!(rings.len(), 1, "expected one focus ring in the file list");
            let ring = rings[0];
            assert!(frame.expand(0.1).contains_rect(ring), "focused row is clipped: {ring:?}, frame {frame:?}");
            assert!((ring.top() - focused.y0 as f32).abs() <= 0.1 && (ring.bottom() - focused.y1 as f32).abs() <= 0.1,
                "painted ring {ring:?} and focused button {focused:?} disagree");
        };
        press_at(Key::ArrowDown, 192., &mut picker);
        verify_focus(press_at(Key::PageDown, 192., &mut picker));
        assert_eq!(picker.focused_file.unwrap().1, 4 * 7);
        verify_focus(press_at(Key::PageUp, 192., &mut picker));
        assert_eq!(picker.focused_file.unwrap().1, 7);
        press_at(Key::End, 192., &mut picker);
        verify_focus(render_at(&ctx, &mut picker, vec![], 110.).0);
        picker.replace_files(files(20).into_iter().skip(7).collect());
        render_at(&ctx, &mut picker, vec![], 110.);
        assert_eq!(render_at(&ctx, &mut picker, press(Key::Enter), 110.).1, Some(20 * 7));
        picker.replace_files(files(2));
        let (removed, _) = render_at(&ctx, &mut picker, vec![], 110.);
        let tree = removed.platform_output.accesskit_update.unwrap();
        let (_, focused) = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap();
        assert_eq!(focused.label(), Some(tr("Buscar por nombre o carpeta")));
        assert_eq!(render_at(&ctx, &mut picker, press(Key::Enter), 110.).1, None);
    }
}
