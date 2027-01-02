//! Find a file across the library without touching its storage or changing its priority.
use super::*;
use crate::engine::file_finder::{self as search, Hit, Matches, PAGE_SIZE};
use egui::{Id, Modifiers, Response, Vec2};
use std::sync::atomic::{AtomicU64, Ordering};

const TITLE: &str = "Buscar en todos los archivos";
const ROW_HEIGHT: f32 = 48.;
const DEBOUNCE: Duration = Duration::from_millis(90);
static NEXT_EDITOR: AtomicU64 = AtomicU64::new(0);

pub(super) fn shortcut(ctx: &Context) -> bool {
    let keys = Modifiers::COMMAND | Modifiers::SHIFT;
    ctx.input_mut(|i| {
        let fresh = i.raw.events.iter().any(|event| matches!(event,
            egui::Event::Key { key: Key::F, pressed: true, repeat: false, modifiers, .. }
            if modifiers.matches_exact(keys)));
        let pressed = i.consume_key(keys, Key::F);
        fresh && pressed
    })
}

pub(super) fn open_button(ui: &mut Ui) -> Response {
    let label = tr(TITLE);
    let key = tr("Ctrl+Mayús+F");
    let button = ui.add(egui::Button::new("").frame(false).min_size(Vec2::splat(CONTROL_HEIGHT)));
    button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label));
    ui.ctx().accesskit_node_builder(button.id, |node| {
        node.set_label(label);
        node.set_keyboard_shortcut(key);
    });
    icon(ui, button.rect, Icon::FindFiles, Palette::of(ui).ink);
    button.on_hover_text(format!("{label}  ·  {key}"))
}

impl LibraryUi {
    pub(super) fn open_file_finder(&mut self) {
        self.dialog = Some(Dialog::FindFiles(Box::default()));
    }

    fn reveal_match(&mut self, hit: &Hit, desktop: &Desktop) -> bool {
        let target = &hit.target;
        if self.removing.contains(&target.hash) || target.resolve(&desktop.engine).is_err()
            || !self.rows.iter().any(|row| row.id == target.id && row.info_hash == target.hash)
        {
            return false;
        }
        self.reveal_transfer(&target.hash);
        self.player_inspection = None;
        self.recovery_view.prefer_content();
        self.tab = Tab::Files;
        self.playback_file_to_reveal = Some((target.id, target.hash.clone(), hit.index, Some(target.clone())));
        self.last_read = None;
        true
    }
}

struct Pending {
    cancel: CancellationToken,
    receive: mpsc::Receiver<Matches>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
struct Results {
    page: usize,
    revision: u64,
    list: Matches,
    focus: Option<usize>,
    offset: f32,
    pending: Option<Pending>,
    failed: bool,
}

impl Results {
    fn run(&mut self, ctx: &Context, desktop: &Desktop, targets: Arc<Vec<TransferTarget>>, query: &str, page: usize, delay: bool) {
        let (send, receive) = mpsc::channel();
        let cancel = CancellationToken::new();
        // Dropping the receiver makes it impossible for an old search to
        // overwrite newer results, even if its final send won the race.
        // While the user is typing, keep the previous rows in place but
        // disarm them. A new revision always requires a fresh press.
        let list = if delay { std::mem::take(&mut self.list) } else { Matches::default() };
        *self = Self {
            list,
            page,
            revision: self.revision.wrapping_add(1),
            pending: Some(Pending { cancel: cancel.clone(), receive }),
            ..Self::default()
        };
        let ctx = ctx.clone();
        let query = query.to_owned();
        desktop.runtime.spawn(async move {
            if delay {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(DEBOUNCE) => {}
                }
            }
            let result = tokio::task::spawn_blocking(move || {
                search::find(&targets, &query, page, || cancel.is_cancelled())
            }).await;
            if let Ok(Some(list)) = result {
                if send.send(list).is_err() { return; }
            } else {
                drop(send);
            }
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
    }

    fn poll(&mut self) {
        let Some(task) = &self.pending else { return };
        match task.receive.try_recv() {
            Ok(results) => self.list = results,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.list = Matches::default();
                self.failed = true;
            }
            Err(mpsc::TryRecvError::Empty) => return,
        }
        self.pending = None;
    }
}

pub(super) struct Finder {
    id: Id,
    targets: Arc<Vec<TransferTarget>>,
    query: String,
    composing: bool,
    results: Results,
    message: Option<&'static str>,
}

impl Default for Finder {
    fn default() -> Self {
        Self {
            id: Id::new(("find-library-files", NEXT_EDITOR.fetch_add(1, Ordering::Relaxed))),
            targets: Default::default(),
            query: String::new(),
            composing: false,
            results: Default::default(),
            message: None,
        }
    }
}

impl Finder {
    fn visible_rows(&self) -> f32 {
        self.results.list.hits.len().clamp(1, 6) as f32
    }

    pub(super) fn preferred_size(&self) -> Vec2 {
        // Keep room for the search field, header, fixed footer and two complete rows.
        vec2(696., 160. + self.visible_rows().max(2.) * ROW_HEIGHT)
    }

    pub(super) fn settled(&self) -> bool {
        self.results.pending.is_none()
    }

    fn sync(&mut self, library: &LibraryUi, desktop: &Desktop) -> bool {
        // Engine snapshots are ordered by session id. Speed, selection and
        // alias changes do not affect path matches or invalidate a press.
        let members = || library.rows.iter().filter(|r| !library.removing.contains(&r.info_hash));
        if self.results.revision != 0 && members().map(|r| (r.id, r.info_hash.as_str()))
            .eq(self.targets.iter().map(|t| (t.id, t.hash.as_str())))
            && self.targets.iter().all(|t| t.source.strong_count() > 0 || t.source.ptr_eq(&std::sync::Weak::new()))
        {
            return false;
        }
        self.targets = Arc::new(members().map(|r| desktop.engine.transfer_target(r.id, &r.info_hash)).collect());
        true
    }

    pub(in crate::library_ui) fn show(&mut self, ui: &mut Ui, library: &mut LibraryUi, d: &Desktop, opening: bool) -> bool {
        let search_id = self.id.with("query");
        let down = down_from_search(ui, search_id, &mut self.composing);
        let refocus = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F));
        let field = search_field(ui, search_id, &mut self.query, ui.available_width(), tr("Nombre, carpeta o extensión (*.mkv)"));
        if opening || refocus {
            field.request_focus();
            if refocus { select_search_text(ui.ctx(), search_id, &self.query); }
        }
        let changed = field.changed();
        file_search_hint(field, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4. (Ctrl+F)"));
        let membership_changed = self.sync(library, d);
        if changed || membership_changed {
            if changed { self.message = None; }
            self.results.run(ui.ctx(), d, self.targets.clone(), &self.query, 0, changed);
        }
        self.results.poll();
        if down { self.results.focus = Some(0); }

        let detached = ui.ctx().viewport_id() != egui::ViewportId::ROOT;
        let gap = ui.spacing().item_spacing.y;
        let space = (ui.available_height() - CONTROL_HEIGHT - gap * 3. - 8.).max(ROW_HEIGHT);
        let height = if detached { space } else { (space / ROW_HEIGHT).floor().min(self.visible_rows()) * ROW_HEIGHT };
        ui.add_space(2.);
        let blocked = !library.dialog_window.can_reveal_file();
        let picked = self.results.show(ui, library, self.id, height, blocked);
        ui.separator();
        let missing = self.results.list.unavailable + library.nav.missing.len();
        let message = if blocked { Some(tr("Vuelve a la biblioteca para mostrar un archivo.")) } else { self.message };
        let (close, page) = self.results.footer(ui, missing, message);
        if let Some(page) = page {
            self.message = None;
            self.results.run(ui.ctx(), d, self.targets.clone(), &self.query, page, false);
            self.results.focus = Some(0);
        } else if let Some(i) = picked && !blocked {
            if library.reveal_match(&self.results.list.hits[i], d) {
                if detached { crate::reveal_library_window(ui.ctx()); }
                return true;
            }
            self.message = Some(tr("La transferencia ha cambiado. Revisa los resultados."));
            self.targets = Arc::new(Vec::new());
            ui.ctx().request_repaint();
        }
        close
    }
}

impl Results {
    fn show(&mut self, ui: &mut Ui, library: &LibraryUi, id: Id, height: f32, blocked: bool) -> Option<usize> {
        let colors = Palette::of(ui);
        if self.list.hits.is_empty() {
            let text = if self.pending.is_some() {
                tr("Buscando archivos…")
            } else if self.failed {
                tr("No se pudo completar la búsqueda.")
            } else if library.rows.is_empty() {
                tr("Añade un torrent para buscar en sus archivos.")
            } else {
                tr("No hay archivos que coincidan.")
            };
            ui.allocate_ui_with_layout(vec2(ui.available_width(), height), Layout::top_down(Align::Center), |ui| {
                ui.set_min_height(height);
                ui.add_space((height - 45.).max(0.) / 2.);
                ui.label(RichText::new(text).color(colors.ink));
                if self.pending.is_none() && !self.failed && !library.rows.is_empty() {
                    ui.label(RichText::new(tr("Prueba con otra carpeta o extensión.")).color(colors.secondary));
                }
            });
            return None;
        }
        let blocked = blocked || self.pending.is_some();
        let focus = if blocked { None } else { self.focus.take() };
        let visible = (height / ROW_HEIGHT).floor().max(1.) as usize;
        let mut scroll = ScrollArea::vertical().id_salt((id, "matches"))
            .min_scrolled_height(height).max_height(height).auto_shrink([false, false]);
        if let Some(row) = focus {
            let top = row as f32 * ROW_HEIGHT;
            scroll = scroll.vertical_scroll_offset(self.offset.clamp((top + ROW_HEIGHT - height).max(0.), top));
        } else if self.offset == 0. {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut picked = None;
        let mut next = None;
        let gap = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.;
        let count = self.list.hits.len();
        let output = scroll.show_rows(ui, ROW_HEIGHT, count, |ui, range| {
            for i in range {
                let hit = &self.list.hits[i];
                let title = library.rows.binary_search_by_key(&hit.target.id, |row| row.id).ok()
                    .map(|index| library.nav.display_name(&library.rows[index])).unwrap_or_default();
                let response = result_row(ui, id.with((self.revision, i)), hit, title, !blocked);
                if focus == Some(i) && !blocked { response.request_focus(); }
                if let Some(key) = list_key_target(ui, &response, i, count - 1, visible) {
                    next = Some(key);
                }
                if response.clicked() && !blocked { picked = Some(i); }
            }
        });
        ui.spacing_mut().item_spacing.y = gap;
        self.offset = output.state.offset.y;
        match next {
            Some(ListFocus::Search) => ui.memory_mut(|m| m.request_focus(id.with("query"))),
            Some(ListFocus::Row(i)) => {
                self.focus = Some(i);
                ui.ctx().request_repaint();
            }
            None => {}
        }
        picked
    }

    fn footer(&self, ui: &mut Ui, missing: usize, message: Option<&str>) -> (bool, Option<usize>) {
        let mut go = None;
        let total = self.list.total;
        let pages = total.div_ceil(PAGE_SIZE);
        let close = ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
            let close = ui.add_sized(vec2(88., CONTROL_HEIGHT), egui::Button::new(tr("Cerrar"))).clicked();
            if pages > 1 && self.pending.is_none() {
                let next = self.page + 1 < pages;
                if inspector::glyph_button(ui, Icon::Chevron, tr("Página siguiente"), next).clicked() && next {
                    go = Some(self.page + 1);
                }
                let number = ui.label(format!("{} / {pages}", self.page + 1));
                ui.ctx().accesskit_node_builder(number.id, |n| n.set_label(tf("Página {0} de {1}", &[&(self.page + 1), &pages])));
                if inspector::glyph_button(ui, Icon::ChevronBack, tr("Página anterior"), self.page > 0).clicked() && self.page > 0 {
                    go = Some(self.page - 1);
                }
            }
            let count = if total == 1 { tr("1 archivo").to_owned() } else { tf("{0} archivos", &[&total]) };
            let text = if let Some(message) = message {
                message.to_owned()
            } else if self.pending.is_some() || self.failed {
                String::new()
            } else if missing > 0 {
                format!("{count}  ·  {}", tf("Sin metadatos ({0})", &[&missing]))
            } else { count };
            let width = ui.available_width();
            ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&text).color(Palette::of(ui).secondary)).truncate()).on_hover_text(text);
            });
            close
        }).inner;
        (close, go)
    }
}

fn result_row(ui: &mut Ui, id: Id, hit: &Hit, title: &str, enabled: bool) -> Response {
    let colors = Palette::of(ui);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW_HEIGHT));
    let row = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let (folder, name) = hit.path.rsplit_once('/').unwrap_or(("", &hit.path));
    let size = bytes(hit.size);
    let location = if folder.is_empty() { title.to_owned() } else { format!("{title}  ·  {folder}") };
    let label = format!("{name} · {location} · {size}");
    row.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, row.enabled() && enabled, &label));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if row.has_focus() || row.hovered() && enabled {
            painter.rect_filled(rect.shrink(1.), 4., if row.has_focus() { colors.selected } else { colors.toolbar });
            if row.has_focus() {
                painter.rect_stroke(rect.shrink(1.), 4., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
            }
        }
        let center = rect.center().y;
        let at = |x| Rect::from_center_size(pos2(x, center), vec2(18., 18.));
        icon(ui, at(rect.left() + 18.), file_icon(name), if enabled { colors.oxide } else { colors.secondary });
        icon(ui, at(rect.right() - 16.), Icon::Chevron, colors.secondary);
        let size_left = rect.right() - 118.;
        let band = |x1, x2, y| Rect::from_min_max(pos2(x1, y - 9.), pos2(x2, y + 9.));
        let left = rect.left() + 28.;
        let fit = middle_ellipsis(ui, name, &FontId::proportional(14.), size_left - left - 16.);
        cell(ui, band(left, size_left, center - 9.), &fit, if enabled { colors.ink } else { colors.secondary }, 14., false);
        let fit = middle_ellipsis(ui, &location, &FontId::proportional(12.), size_left - left - 16.);
        cell(ui, band(left, size_left, center + 9.), &fit, colors.secondary, 12., false);
        cell(ui, band(size_left, rect.right() - 26., center), &size, colors.secondary, 13., true);
    }
    row.on_hover_text(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers, repeat: bool) -> egui::Event {
        egui::Event::Key { key, pressed: true, physical_key: Some(key), modifiers, repeat }
    }

    #[test]
    fn opening_is_distinct_from_filtering_a_single_transfer_and_ignores_repeats() {
        let ctx = Context::default();
        for (modifiers, repeat, expected) in [
            (Modifiers::COMMAND, false, false),
            (Modifiers::COMMAND | Modifiers::SHIFT, false, true),
            (Modifiers::COMMAND | Modifiers::SHIFT, true, false),
        ] {
            // egui derives repeat from the held keys. Release the plain
            // shortcut before trying the library-wide one, then hold F.
            if modifiers.shift && !repeat {
                let release = egui::Event::Key {
                    key: Key::F, pressed: false, physical_key: Some(Key::F), modifiers, repeat: false,
                };
                let _ = ctx.run(egui::RawInput { events: vec![release], ..Default::default() }, |_| {});
            }
            let input = egui::RawInput { events: vec![key(Key::F, modifiers, repeat)], modifiers, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                assert_eq!(shortcut(ctx), expected);
                assert_eq!(ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)), !modifiers.shift);
            });
        }
    }

    #[tokio::test]
    async fn a_new_query_or_closed_window_drops_the_old_reply_and_cancels_its_scan() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, _) = workspace_tests::four_transfers(temp.path()).await?;
        let ctx = Context::default();
        let mut results = Results::default();
        let (send, receive) = mpsc::channel();
        let old = CancellationToken::new();
        results.pending = Some(Pending { cancel: old.clone(), receive });
        send.send(Matches { total: 202, ..Default::default() }).unwrap();
        results.run(&ctx, &desktop, Arc::default(), "new", 0, true);
        let latest = results.pending.as_ref().unwrap().cancel.clone();
        results.poll();
        assert!(old.is_cancelled() && !latest.is_cancelled());
        assert_eq!(results.list.total, 0);
        assert!(send.send(Matches::default()).is_err());
        drop(results);
        assert!(latest.is_cancelled());
        desktop.engine.stop().await;
        Ok(())
    }

    #[test]
    fn end_and_home_reveal_the_whole_row_and_a_fresh_query_cannot_activate_an_old_hit() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let library = LibraryUi::new();
        let id = Id::new("finder-test");
        let mut results = Results::default();
        results.list.total = PAGE_SIZE;
        results.list.hits = (0..PAGE_SIZE).map(|i| Hit {
            target: TransferTarget { id: 1, hash: "test".to_owned(), source: Default::default() },
            index: i,
            path: format!("Films/episode-{i}.mkv"),
            size: 42,
        }).collect();
        results.focus = Some(0);
        let render = |results: &mut Results, events| {
            let mut picked = None;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(430., 212.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    picked = results.show(ui, &library, id, ROW_HEIGHT * 3., false);
                });
            });
            (output.platform_output.accesskit_update.unwrap(), picked)
        };
        render(&mut results, vec![]);
        for (command, row) in [(Key::End, PAGE_SIZE - 1), (Key::Home, 0)] {
            render(&mut results, vec![key(command, Modifiers::NONE, false)]);
            let (tree, picked) = render(&mut results, vec![]);
            assert!(picked.is_none());
            let focused = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap();
            assert!(focused.1.label().unwrap().contains(&format!("episode-{row}.mkv")));
            let bounds = focused.1.bounds().unwrap();
            assert!(bounds.y0 >= 0. && bounds.y1 <= 154. && bounds.height() >= 47.);
            results.revision += 1;
            let event = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                target: focused.0, action: egui::accesskit::Action::Click, data: None,
            });
            results.focus = Some(row);
            assert!(render(&mut results, vec![event]).1.is_none());
        }
    }
}
