use super::*;
use crate::folders::MovePreview;
use crate::library_ui::inspector::glyph_button;
use crate::library_ui::manifest::Entry;
use std::path::Path;
use tokio::sync::oneshot;

mod file_rows;
mod inventory;
use inventory::Inventory;

enum Inspection {
    New,
    Reading(oneshot::Receiver<Result<Inventory, String>>),
    Ready(Inventory),
    Failed(String),
}

#[derive(Default)]
struct FileList {
    open: bool,
    query: String,
    order: InventoryOrder,
    folder: Option<usize>,
    rows: Option<Vec<Entry>>,
    shown_bytes: u64,
    focus_search: bool,
    composing: bool,
    keyboard_row: Option<usize>,
    focus_entry: Option<Entry>,
    focused_row: Option<(usize, egui::Id)>,
    viewport_height: f32,
    scroll_y: f32,
    row_stride: f32,
    native_chrome_height: Option<f32>,
    locations: Vec<ReturnLocation>,
    restore_button_focus: Option<&'static str>,
}

struct ReturnLocation {
    file: usize,
    folder: Option<usize>,
    query: String,
    order: InventoryOrder,
    scroll_y: f32,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum InventoryOrder {
    #[default]
    Path,
    Largest,
    Smallest,
}

impl InventoryOrder {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Path => "Por ruta",
            Self::Largest => "Mayor tamaño primero",
            Self::Smallest => "Menor tamaño primero",
        })
    }
}

pub(in crate::library_ui) struct MoveReview {
    pub(in crate::library_ui) target: crate::engine::TransferTarget,
    pub(in crate::library_ui) title: String,
    source: PathBuf,
    root: PathBuf,
    inspection: Inspection,
    allow_tight_space: bool,
    list: FileList,
}

impl MoveReview {
    pub(super) fn short_window(ctx: &Context) -> bool {
        ctx.viewport_id() != egui::ViewportId::ROOT && ctx.screen_rect().height() < 260.
    }

    pub(super) fn detached_header(&mut self, ui: &mut Ui) {
        if Self::short_window(ui.ctx()) && let Inspection::Ready(inventory) = &self.inspection {
            let back = self.list.back_label(inventory);
            if glyph_button(ui, Icon::ChevronBack, back, true).clicked() {
                self.list.back(inventory);
            }
        }
        self.location_title(ui, true);
    }
    pub(in crate::library_ui) fn new(target: crate::engine::TransferTarget, title: String, source: PathBuf, root: PathBuf) -> Self {
        Self { target, title, source, root, inspection: Inspection::New, allow_tight_space: false, list: FileList::default() }
    }

    pub(in crate::library_ui) async fn pick_root(initial: &Path) -> Option<PathBuf> {
        rfd::AsyncFileDialog::new()
            .set_title(tr("Mover descarga a otra carpeta"))
            .set_directory(initial)
            .pick_folder()
            .await
            .map(|handle| handle.path().to_owned())
    }

    pub(in crate::library_ui) fn set_root(&mut self, root: PathBuf) {
        self.root = root;
        self.allow_tight_space = false;
        self.list = FileList::default();
        self.inspection = Inspection::New;
    }

    pub(in crate::library_ui) fn failed(&mut self, error: String) {
        self.allow_tight_space = false;
        self.list = FileList::default();
        self.inspection = Inspection::Failed(error);
    }

    pub(super) fn ready(&self) -> Option<(&MovePreview, bool)> {
        match &self.inspection {
            Inspection::Ready(inventory) if inventory.preview.shortfall().is_none() || self.allow_tight_space => {
                Some((&inventory.preview, self.allow_tight_space))
            }
            _ => None,
        }
    }

    fn poll(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        if matches!(self.inspection, Inspection::New) {
            let (send, receive) = oneshot::channel();
            self.inspection = Inspection::Reading(receive);
            let (target, root) = (self.target.clone(), self.root.clone());
            let worker = d.clone();
            let context = ctx.clone();
            let viewport = ctx.viewport_id();
            d.runtime.spawn(async move {
                let result = async {
                    let preview = worker.engine.preview_move(&target, root).await.map_err(crate::message)?;
                    tokio::task::spawn_blocking(move || Inventory::new(preview)).await.map_err(|e| e.to_string())
                }.await;
                if send.send(result).is_ok() {
                    context.request_repaint_of(viewport);
                    context.request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        }
        if let Inspection::Reading(reply) = &mut self.inspection {
            self.inspection = match reply.try_recv() {
                Ok(Ok(inventory)) => Inspection::Ready(inventory),
                Ok(Err(message)) => Inspection::Failed(message),
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(oneshot::error::TryRecvError::Closed) => {
                    Inspection::Failed(tr("No se pudo calcular el inventario de archivos.").to_owned())
                }
            };
        }
    }

    fn location_title(&self, ui: &mut Ui, native_header: bool) {
        let colors = Palette::of(ui);
        let mut font = egui::TextStyle::Body.resolve(ui.style());
        if native_header { font.size = 16.; }
        if let (Inspection::Ready(inventory), Some(id)) = (&self.inspection, self.list.folder)
            && self.list.open && id != 0 {
            let path = inventory.tree.path(Entry::Folder(id));
            let width = ui.available_width();
            let fits = |s: &str| {
                ui.painter().layout_no_wrap(s.to_owned(), font.clone(), colors.ink).size().x <= width
            };
            let visible = if fits(path) {
                path.to_owned()
            } else {
                self.list.location(inventory).and_then(|origin| inventory.fit_folder_cue(origin.file, fits))
                    .unwrap_or_else(|| compact_path(Path::new(path), fits))
            };
            let response = ui.add(egui::Label::new(RichText::new(visible).font(font).strong()).truncate());
            ui.ctx().accesskit_node_builder(response.id, |n| n.set_value(path));
            response.on_hover_text(path);
        } else {
            ui.add(egui::Label::new(RichText::new(&self.title).font(font).strong()).truncate()).on_hover_text(&self.title);
        }
    }

    /// Returns the initial directory of a newly requested folder picker.
    pub(super) fn controls(&mut self, ui: &mut Ui, desktop: &Arc<Desktop>, live: bool, body_height: f32, opening: bool) -> Option<PathBuf> {
        let top = ui.next_widget_position().y;
        let colors = Palette::of(ui);
        if !self.list.open || ui.ctx().viewport_id() == egui::ViewportId::ROOT {
            self.location_title(ui, false);
        }
        if !live {
            ui.label(tr("La transferencia ya no está en la biblioteca."));
            return None;
        }
        self.poll(ui.ctx(), desktop);
        let search_id = Self::search_id(ui.ctx());
        if let Inspection::Ready(inventory) = &self.inspection {
            let find = !inventory.preview.files.is_empty() && ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx())
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F));
            if find {
                self.list.open = true;
                self.list.focus_search = true;
                self.list.focus_entry = None;
                self.list.keyboard_row = None;
            }
            if self.list.open && ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx())
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowLeft)) {
                self.list.back(inventory);
            }
            if self.list.open {
                if opening {
                    let revealed = self.list.location(inventory).map(|origin| Entry::File(origin.file));
                    if let Some(entry) = revealed.filter(|_| self.list.query.is_empty()) {
                        self.list.focus_entry = Some(entry);
                        self.list.rows = None;
                        self.list.focus_search = false;
                    } else {
                        self.list.focus_search = true;
                    }
                }
                self.list.show(ui, inventory, search_id, top + body_height);
                if find { select_search_text(ui.ctx(), search_id, &self.list.query); }
                return None;
            }
        }
        let requested = self.root.join(&self.target.hash);
        let (source, destination) = match &self.inspection {
            Inspection::Ready(inventory) => (inventory.preview.source.as_path(), inventory.preview.destination.as_path()),
            _ => (self.source.as_path(), requested.as_path()),
        };
        ui.add_space(3.);
        let captions = [tr("Carpeta actual"), tr("Destino del traslado")];
        let font = egui::TextStyle::Body.resolve(ui.style());
        let label_width = captions.iter().map(|s| {
            ui.painter().layout_no_wrap((*s).to_owned(), font.clone(), colors.secondary).size().x
        }).fold(0.0, f32::max).min(ui.available_width() * 0.40);
        path_row(ui, captions[0], source, label_width);
        path_row(ui, captions[1], destination, label_width);
        ui.add_space(3.);
        ui.separator();
        let mut retry = false;
        match &self.inspection {
            Inspection::Ready(inventory) => {
                let preview = &inventory.preview;
                ui.strong(if preview.cross_volume {
                    tr("Copiar y verificar en otra unidad")
                } else {
                    tr("Mover en la misma unidad")
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(disk_usage(preview.files.len(), preview.bytes));
                    if let Some(free) = preview.available {
                        ui.label(RichText::new(tf("{0} libres en el destino", &[&bytes(free)])).color(colors.secondary));
                    }
                });
                if let Some(short) = preview.shortfall() {
                    ui.label(tf("Si se copian todos los bytes, faltarán {0}. Los archivos dispersos pueden ocupar menos.", &[&bytes(short)]));
                    ui.checkbox(&mut self.allow_tight_space, tr("Programar con el espacio disponible"));
                    retry = true;
                } else {
                    ui.label(RichText::new(tr("Se trasladará al reiniciar RustTorrent.")).color(colors.secondary));
                }
            }
            Inspection::Failed(error) => {
                super::super::notifications::action_error(ui, error);
                retry = true;
            }
            Inspection::New | Inspection::Reading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Comprobando el traslado…"));
                });
            }
        }
        ui.add_space(3.);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            let change = ui.button(tr("Cambiar destino…")).clicked();
            if let Inspection::Ready(inventory) = &self.inspection
                && !inventory.preview.files.is_empty() {
                let restore = self.list.restore_button_focus.take();
                for (label, folder) in [("Ver archivos", None), ("Ver carpetas", Some(0))] {
                    if folder.is_some() && !inventory.has_folders() { continue; }
                    let browse = ui.button(tr(label));
                    if restore == Some(label) { browse.request_focus(); }
                    if browse.clicked() {
                        self.list.open = true;
                        self.list.enter(folder);
                        self.list.measure_row(ui, inventory);
                    }
                }
            }
            let refresh = if retry {
                ui.button(tr("Volver a comprobar")).clicked()
            } else {
                matches!(self.inspection, Inspection::Ready(_))
                    && glyph_button(ui, Icon::Retry, tr("Volver a comprobar"), true).clicked()
            };
            if refresh {
                self.set_root(self.root.clone());
                ui.ctx().request_repaint();
            }
            change.then(|| self.root.clone())
        }).inner
    }

    pub(super) fn browsing(&self) -> bool { self.list.open }

    pub(super) fn window_height(&self) -> f32 {
        match &self.inspection {
            Inspection::Ready(inventory) if self.list.open => self.list.window_height(inventory),
            _ => 280.,
        }
    }

    fn search_id(ctx: &Context) -> egui::Id {
        egui::Id::new(("buscar-archivos-traslado", ctx.viewport_id()))
    }

    pub(super) fn escape(&mut self, ctx: &Context) -> bool {
        if !self.list.open { return false; }
        if !self.list.query.is_empty() {
            self.list.query.clear();
            self.list.rows = None;
            let search = Self::search_id(ctx);
            ctx.memory_mut(|m| m.request_focus(search));
        } else if let Inspection::Ready(inventory) = &self.inspection {
            self.list.back(inventory);
        }
        true
    }
}

impl FileList {
    fn window_height(&self, inventory: &Inventory) -> f32 {
        let rows = self.rows.as_ref().map_or_else(|| {
            self.folder.map_or(inventory.preview.files.len(), |id| inventory.tree.children(id).len())
        }, Vec::len);
        let chrome = self.native_chrome_height.unwrap_or(200.);
        (chrome + rows.min(10) as f32 * self.row_stride.max(CONTROL_HEIGHT)).ceil().max(280.)
    }

    fn measure_row(&mut self, ui: &Ui, inventory: &Inventory) -> f32 {
        let row = if self.folder.is_some() && self.query.trim().is_empty() {
            CONTROL_HEIGHT
        } else {
            file_rows::height(ui, inventory)
        };
        self.row_stride = row + ui.spacing().item_spacing.y;
        row
    }

    fn rebuild(&mut self, inventory: &Inventory) {
        let rows = inventory.entries(self.folder, &self.query, self.order);
        self.shown_bytes = rows.iter().fold(0u64, |total, &entry| total.saturating_add(inventory.bytes(entry)));
        self.rows = Some(rows);
        self.focused_row = None;
        self.keyboard_row = None;
    }

    fn enter(&mut self, folder: Option<usize>) {
        self.folder = folder;
        self.query.clear();
        self.rows = None;
        self.focus_entry = None;
        self.keyboard_row = None;
        self.composing = false;
        self.focused_row = None;
        self.viewport_height = 0.;
        self.scroll_y = 0.;
        self.focus_search = true;
    }

    fn location(&self, inventory: &Inventory) -> Option<&ReturnLocation> {
        self.locations.last().filter(|origin| self.folder == Some(inventory.tree.parent(Entry::File(origin.file))))
    }

    fn reveal(&mut self, inventory: &Inventory, file: usize) {
        self.locations.push(ReturnLocation {
            file, folder: self.folder, query: std::mem::take(&mut self.query),
            order: self.order, scroll_y: self.scroll_y,
        });
        let entry = Entry::File(file);
        self.enter(Some(inventory.tree.parent(entry)));
        self.focus_search = false;
        self.focus_entry = Some(entry);
    }

    fn back_label(&self, inventory: &Inventory) -> &'static str {
        tr(if let Some(origin) = self.location(inventory) {
            if origin.query.trim().is_empty() { "Volver a los archivos" } else { "Volver a los resultados" }
        } else if self.folder.is_some_and(|id| id != 0) {
            "Subir un nivel"
        } else {
            "Volver al resumen"
        })
    }

    fn back(&mut self, inventory: &Inventory) {
        if self.location(inventory).is_some() {
            let origin = self.locations.pop().unwrap();
            self.enter(origin.folder);
            self.query = origin.query;
            self.order = origin.order;
            self.scroll_y = origin.scroll_y;
            self.focus_search = false;
            self.focus_entry = Some(Entry::File(origin.file));
        } else if let Some(child) = self.folder.filter(|&id| id != 0) {
            self.enter(Some(inventory.tree.parent(Entry::Folder(child))));
            self.focus_search = false;
            self.focus_entry = Some(Entry::Folder(child));
        } else {
            let opener = if self.folder.is_some() { "Ver carpetas" } else { "Ver archivos" };
            *self = Self { restore_button_focus: Some(opener), ..Default::default() };
        }
    }

    fn show(&mut self, ui: &mut Ui, inventory: &Inventory, search_id: egui::Id, bottom: f32) {
        let files = &inventory.preview.files;
        let compact = MoveReview::short_window(ui.ctx());
        let total = disk_usage(files.len(), inventory.preview.bytes);
        let sort = SortMetrics::new(ui, &total);
        let down = !egui::Popup::is_any_open(ui.ctx()) && down_from_search(ui, search_id, &mut self.composing);
        let previous = self.order;
        let mut changed = ui.horizontal(|ui| {
            if !compact {
                let back = self.back_label(inventory);
                if ui.add(egui::Button::new(sort.text(back)).min_size(vec2(0., CONTROL_HEIGHT))).on_hover_text("Alt+←").clicked() {
                    self.back(inventory);
                }
            }
            let available = ui.available_width();
            let picker = if compact { sort.width.min(available * 0.56) } else { 0. };
            let width = if compact { available - picker - ui.spacing().item_spacing.x } else { available };
            let edit = sort.search(ui, search_id, &mut self.query, width, tr("Buscar en los archivos"));
            if std::mem::take(&mut self.focus_search) { edit.request_focus(); }
            let changed = edit.changed();
            file_search_hint(edit, tr("Busca por nombre, carpeta o extensión. Pulsa ↓ para recorrer los resultados."));
            if compact {
                sort.picker(ui, picker, &mut self.order);
            }
            changed || self.order != previous
        }).inner;
        if !self.open { return; }
        let filtering = !self.query.trim().is_empty();
        if changed || self.rows.is_none() {
            self.rebuild(inventory);
            changed = true;
        }
        let count = self.rows.as_ref().map_or(0, Vec::len);
        let total_files = self.folder.map_or(files.len(), |id| inventory.tree.files(Entry::Folder(id)).len());
        let summary = if filtering {
            tf(if total_files == 1 { "{0} de {1} archivo · {2}" } else { "{0} de {1} archivos · {2}" },
                &[&count, &total_files, &bytes(self.shown_bytes)])
        } else {
            disk_usage(total_files, self.shown_bytes)
        };
        let previous = self.order;
        let sort_top = ui.next_widget_position().y;
        if compact {
            ui.add(egui::Label::new(RichText::new(&summary).weak()).truncate()).on_hover_text(total);
        } else {
            inventory_sort_row(ui, &summary, total, &mut self.order, &sort);
        }
        if self.order != previous { self.rebuild(inventory); changed = true; }
        let row = self.measure_row(ui, inventory);
        let rows = self.rows.as_deref().unwrap_or_default();
        let gap = ui.spacing().item_spacing.y;
        let extra_caption = (ui.next_widget_position().y - sort_top - gap - CONTROL_HEIGHT).max(0.);
        ui.separator();
        let body_room = (bottom - ui.next_widget_position().y - gap).max(1.);
        let detached = ui.ctx().viewport_id() != egui::ViewportId::ROOT;
        let height = if detached {
            body_room.min(ui.available_height()).max(1.)
        } else {
            // A centred dialog would move the search field and footer after every
            // keystroke if its height followed the current number of matches.
            let (entries, entry_height) = match self.folder {
                Some(id) => (inventory.tree.children(id).len(), CONTROL_HEIGHT),
                None => (files.len(), row),
            };
            let natural = entries.clamp(1, 10) as f32 * (entry_height + gap) - gap;
            body_room.min((natural.max(file_rows::height(ui, inventory)) - extra_caption).max(1.))
        };
        self.native_chrome_height = detached.then(|| ui.ctx().screen_rect().height() - height);
        if rows.is_empty() {
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
            let mut empty = ui.new_child(egui::UiBuilder::new().max_rect(rect)
                .layout(Layout::centered_and_justified(egui::Direction::TopDown)));
            empty.shrink_clip_rect(rect);
            empty.weak(tr("Ningún archivo coincide."));
            if down {
                self.focus_search = true;
                ui.ctx().request_discard("keep the empty inventory search focused");
                ui.ctx().request_repaint();
            }
            return;
        }
        let hierarchy = self.folder.is_some() && !filtering;
        let can_reveal = inventory.has_folders() || (filtering && files.len() > 1);
        let mut scroll = ScrollArea::vertical().id_salt("inventario-traslado")
            .min_scrolled_height(height).max_height(height).auto_shrink([false, false]);
        let focused_position = if let Some(position) = self.keyboard_row.take().filter(|&p| p < rows.len()) {
            Some(position)
        } else if changed {
            self.focus_entry.and_then(|target| rows.iter().position(|&entry| entry == target))
        } else if height < self.viewport_height {
            let current_focus = ui.memory(|m| m.focused());
            self.focused_row.filter(|(_, id)| current_focus.is_none_or(|current| current == *id))
                .map(|(position, _)| position)
        } else {
            None
        };
        if let Some(position) = focused_position {
            self.focus_entry = Some(rows[position]);
            let top = position as f32 * self.row_stride;
            let content_height = count as f32 * self.row_stride - ui.spacing().item_spacing.y;
            let offset = self.scroll_y.clamp((top - (height - row).max(0.)).max(0.), top)
                .min((content_height - height).max(0.));
            scroll = scroll.vertical_scroll_offset(offset);
        } else if changed {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        self.viewport_height = height;
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        let mut open = None;
        let mut movement = down.then_some(ListFocus::Row(0));
        let page = ((height / self.row_stride).floor() as usize).max(1);
        let revealed = self.location(inventory).map(|origin| Entry::File(origin.file));
        let output = scroll.show_rows(ui, row, count, |ui, range| {
            for position in range {
                let entry = rows[position];
                let row_top = ui.next_widget_position().y;
                let response = ui.push_id(entry, |ui| match (hierarchy, entry) {
                    (false, Entry::File(file)) => file_rows::show(ui, inventory, file, self.folder, row, can_reveal),
                    _ => hierarchy_row(ui, inventory, entry, row, revealed == Some(entry)),
                }).inner;
                if self.focus_entry == Some(entry) {
                    let full = Rect::from_min_size(pos2(response.rect.left(), row_top), vec2(0., row));
                    if full.top() < ui.clip_rect().top() || full.bottom() > ui.clip_rect().bottom() {
                        ui.scroll_to_rect_animation(full, None, egui::style::ScrollAnimation::none());
                    }
                    if response.rect.is_positive() {
                        response.request_focus();
                        self.focus_entry = None;
                    }
                }
                if ui.memory(|m| m.has_focus(response.id)) {
                    self.focused_row = Some((position, response.id));
                    if let Some(next) = list_key_target(ui, &response, position, count - 1, page) {
                        movement = Some(next);
                    }
                }
                if response.clicked() && (matches!(entry, Entry::Folder(_)) || (!hierarchy && can_reveal)) {
                    open = Some(entry);
                }
            }
        });
        self.scroll_y = output.state.offset.y;
        if let Some(target) = movement {
            match target {
                ListFocus::Search => self.focus_search = true,
                ListFocus::Row(position) => self.keyboard_row = Some(position),
            }
            ui.ctx().request_discard("focus the inventory result after directional navigation");
            ui.ctx().request_repaint();
        }
        if let Some(entry) = open {
            match entry {
                Entry::Folder(id) => self.enter(Some(id)),
                Entry::File(file) => self.reveal(inventory, file),
            }
            ui.ctx().request_repaint();
        }
    }
}

const SORT_INSET: f32 = 10.;
const ORDERS: [InventoryOrder; 3] = [InventoryOrder::Path, InventoryOrder::Largest, InventoryOrder::Smallest];

struct SortMetrics {
    width: f32,
    line_height: f32,
}

impl SortMetrics {
    fn new(ui: &Ui, total: &str) -> Self {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let mut width = 0_f32;
        let caption = ui.painter().layout_no_wrap(total.to_owned(), font.clone(), ui.visuals().text_color());
        let mut highest_centre = caption.mesh_bounds.center().y;
        let mut lowest_centre = highest_centre;
        for choice in ORDERS {
            let line = ui.painter().layout_no_wrap(choice.label().to_owned(), font.clone(), ui.visuals().text_color());
            width = width.max(line.size().x);
            let centre = line.mesh_bounds.center().y;
            highest_centre = highest_centre.min(centre);
            lowest_centre = lowest_centre.max(centre);
        }
        // The unfiltered total and the three sort choices set a common baseline.
        // Filtering and switching order preserve it, including across descenders.
        let natural = ui.text_style_height(&egui::TextStyle::Button);
        let line_height = (highest_centre + lowest_centre).min(CONTROL_HEIGHT).max(natural);
        let width = width.ceil() + ui.spacing().icon_width + ui.spacing().icon_spacing + 2. * SORT_INSET;
        Self { width, line_height }
    }

    fn text(&self, label: &str) -> RichText {
        RichText::new(label).text_style(egui::TextStyle::Button).line_height(Some(self.line_height))
    }

    fn search(&self, ui: &mut Ui, id: egui::Id, query: &mut String, width: f32, hint: &str) -> egui::Response {
        let bottom = (self.line_height - ui.text_style_height(&egui::TextStyle::Body)).max(0.).round() as i8;
        search_field_with_bottom_inset(ui, id, query, width, hint, bottom)
    }

    fn picker(&self, ui: &mut Ui, width: f32, order: &mut InventoryOrder) {
        choice_field(ui, "move-inventory-order", tr("Ordenar archivos"), self.text(order.label()), width, SORT_INSET, |ui| {
            for choice in ORDERS {
                if ui.selectable_value(order, choice, choice.label()).clicked() { ui.close(); }
            }
        }).on_hover_text(order.label());
    }
}

fn inventory_sort_row(ui: &mut Ui, summary: &str, total: String, order: &mut InventoryOrder, sort: &SortMetrics) {
    use egui::emath::GuiRounding;
    // A centred dialog can place this row between device pixels. Start its text
    // and the filled selector at the same raster origin before laying either out.
    let top = ui.next_widget_position().y;
    ui.add_space(top.round_to_pixels(ui.painter().pixels_per_point()) - top);
    let colors = Palette::of(ui);
    ui.horizontal_top(|ui| {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let size = summary.rsplit_once(" · ").map(|(_, size)| size);
        let widest_group = summary.split_whitespace().chain(size).map(|group| {
            ui.painter().layout_no_wrap(group.to_owned(), font.clone(), colors.secondary).size().x
        }).fold(0., f32::max);
        let room = ui.available_width() - ui.spacing().item_spacing.x - widest_group.ceil();
        let menu_width = sort.width.min(room.max(1.));
        let summary_width = (ui.available_width() - menu_width - ui.spacing().item_spacing.x).max(1.);
        ui.allocate_ui_with_layout(vec2(summary_width, CONTROL_HEIGHT), Layout::top_down(Align::Min), |ui| {
            ui.set_width(summary_width);
            // A second line extends below the first line of the selector.
            let line = ui.painter().layout_no_wrap(summary.to_owned(), font, colors.secondary);
            ui.add_space(((CONTROL_HEIGHT - sort.line_height) / 2.).max(0.));
            let caption = if line.size().x > summary_width {
                summary.replace(" · ", "\n")
            } else {
                summary.to_owned()
            };
            let label = ui.add(egui::Label::new(sort.text(&caption).color(colors.secondary)).wrap());
            ui.ctx().accesskit_node_builder(label.id, |node| {
                node.set_label(summary);
                node.set_value(summary);
            });
            label.on_hover_text(total);
        });
        sort.picker(ui, menu_width, order);
    });
}

fn hierarchy_row(ui: &mut Ui, inventory: &Inventory, entry: Entry, height: f32, revealed: bool) -> egui::Response {
    let tree = &inventory.tree;
    let folder = matches!(entry, Entry::Folder(_));
    let colors = Palette::of(ui);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let visible = rect.intersect(ui.clip_rect());
    let sense = if folder { Sense::click() } else { Sense::focusable_noninteractive() };
    let response = ui.interact(visible, ui.make_persistent_id(("move-folder-entry", entry)), sense);
    if !visible.is_positive() { return response; }
    let name = tree.name(entry);
    let size = bytes(inventory.bytes(entry));
    let count = tree.files(entry).len();
    let quantity = if count == 1 { tr("1 archivo").to_owned() } else { tf("{0} archivos", &[&count]) };
    let description = if folder { format!("{quantity} · {size}") } else { size.clone() };
    response.widget_info(|| egui::WidgetInfo::labeled(
        if folder { egui::WidgetType::Button } else { egui::WidgetType::Label }, ui.is_enabled(), name));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(description.as_str()));
    if revealed || (folder && response.hovered()) || response.has_focus() {
        ui.painter().rect_filled(rect, 3., if revealed { colors.selected } else { colors.hover });
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect.shrink(1.), 3., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let middle = rect.center().y;
    let size_rect = painter.text(pos2(rect.right() - 6., middle), egui::Align2::RIGHT_CENTER, &size, font.clone(), colors.secondary);
    let size_column = (rect.right() - 88.).min(size_rect.left() - 16.);
    let name_edge = if folder {
        painter.text(pos2(size_column, middle), egui::Align2::RIGHT_CENTER, &quantity, font.clone(), colors.secondary).left()
    } else { size_rect.left() };
    let kind = if folder { Icon::Folder } else { file_icon(name) };
    icon(ui, Rect::from_center_size(pos2(rect.left() + 13., middle), vec2(16., 16.)), kind,
        if folder { colors.oxide } else { colors.secondary });
    let start = rect.left() + 28.;
    let end = (name_edge - 10.).max(start);
    let visible = middle_ellipsis(ui, name, &font, end - start);
    let text_rect = Rect::from_min_max(pos2(start, rect.top()), pos2(end, rect.bottom()));
    painter.with_clip_rect(text_rect.intersect(painter.clip_rect())).text(
        pos2(start, middle), egui::Align2::LEFT_CENTER, visible, font, colors.ink);
    response.on_hover_text(format!("{}\n{description}", tree.path(entry)))
}

fn path_row(ui: &mut Ui, caption: &str, path: &Path, label_width: f32) {
    let colors = Palette::of(ui);
    let full = path.display().to_string();
    ui.horizontal(|ui| {
        let label = ui.add_sized(
            [label_width, ui.text_style_height(&egui::TextStyle::Body)],
            egui::Label::new(RichText::new(caption).color(colors.secondary)).truncate()
                .halign(Align::Min),
        );
        ui.ctx().accesskit_node_builder(label.id, |node| node.set_description(full.as_str()));
        copyable_download_path(ui, path, Some(caption), colors.ink);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};
    use std::{cell::RefCell, rc::Rc};
    mod navigation;

    async fn transfer(desktop: &Desktop) -> anyhow::Result<crate::engine::TransferTarget> {
        let bytes = b"d4:infod6:lengthi1e4:name8:clip.avi12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let id = desktop.engine.import_prepared(bytes.to_vec(), None, vec![], true, None).await?.id;
        let handle = desktop.engine.handle(id)?;
        handle.wait_until_initialized().await?;
        Ok(crate::engine::TransferTarget::from_handle(&handle))
    }

    #[test]
    fn compact_sort_and_search_keep_one_baseline_in_a_short_toolbar() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(460., 222.))),
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            for typed in ["", "resumen"] {
                let mut query = typed.to_owned();
                let mut order = InventoryOrder::Largest;
                let output = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().interact_size.y = 17.;
                        ui.spacing_mut().button_padding.y = 0.;
                        ui.horizontal(|ui| {
                            let sort = SortMetrics::new(ui, "5 archivos en disco · 512,0 KiB");
                            sort.search(ui, egui::Id::new("compact-search"), &mut query, 210., "Buscar");
                            sort.picker(ui, sort.width, &mut order);
                        });
                    });
                });
                let access = output.platform_output.accesskit_update.as_ref().unwrap();
                let bounds = |label: &str| access.nodes.iter().find(|(_, n)| n.label() == Some(label))
                    .unwrap().1.bounds().unwrap();
                let search = bounds("Buscar");
                let sort = bounds(tr("Ordenar archivos"));
                let physical_scale = f64::from(scale);
                let same_edge = |a: f64, b: f64| ((a - b) * physical_scale).abs() <= 1.;
                assert!(same_edge(sort.y0, search.y0) && same_edge(sort.y1, search.y1),
                    "search {search:?}, sort {sort:?} at scale {scale}");
                assert!(same_edge(sort.height(), f64::from(CONTROL_HEIGHT)));
                let baseline = |label: &str| output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let row = &t.galley.rows[0];
                        Some(((t.pos.y + row.pos.y + row.glyphs[0].pos.y) * scale).round())
                    }
                    _ => None,
                }).unwrap();
                let text = if typed.is_empty() { "Buscar" } else { typed };
                assert!((baseline(text) - baseline(order.label())).abs() <= 1., "{text} at scale {scale}");
            }
        }
    }

    #[test]
    fn sort_choices_share_the_counts_first_baseline_and_keep_the_size_together() {
        for scale in [1., 1.25, 1.5, 2.] {
            for (width, wraps, summary, offset_px) in [
                (315., true, "127 de 98 765 archivos en disco · 12 345,6 GiB", 0.),
                (660., false, "5 archivos en disco · 512,0 KiB", 0.),
                (660., false, "6 archivos en disco · 289,5 KiB", 0.5),
            ] {
                let ctx = Context::default();
                crate::system_font(&ctx);
                ctx.enable_accesskit();
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 300.))),
                    ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let mut expected_anchor = None;
                for mut order in [InventoryOrder::Largest, InventoryOrder::Path, InventoryOrder::Smallest] {
                    let output = ctx.run(input.clone(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.add_space(offset_px / scale);
                            let sort = SortMetrics::new(ui, summary);
                            inventory_sort_row(ui, summary, summary.into(), &mut order, &sort);
                        });
                    });
                    let painted = |label: &str| output.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => Some(t),
                        _ => None,
                    }).unwrap();
                    let compact = summary.replace(" · ", "\n");
                    let count = painted(if wraps { &compact } else { summary });
                    assert_eq!(count.galley.rows.len() > 1, wraps, "width {width}, scale {scale}");
                    if wraps {
                        assert_eq!(count.galley.rows.last().unwrap().text(), "12 345,6 GiB");
                    }
                    let baseline = |text: &egui::epaint::TextShape| {
                        let row = &text.galley.rows[0];
                        ((text.pos.y + row.pos.y + row.glyphs[0].pos.y) * scale).round()
                    };
                    let value = painted(order.label());
                    let difference = baseline(count) - baseline(value);
                    assert!(difference.abs() <= 1., "first lines differ by {difference} px at width {width}, scale {scale}");
                    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
                    let field = tree.nodes.iter().find(|(_, node)| node.label() == Some(tr("Ordenar archivos")))
                        .unwrap().1.bounds().unwrap();
                    let top_px = field.y0 * f64::from(scale);
                    assert!((top_px - top_px.round()).abs() <= 0.0625,
                        "sort field starts between pixels at y={top_px}, scale {scale}");
                    let centre = ((field.y0 + field.y1) * 0.5) as f32;
                    for text in [count, value] {
                        let line = &text.galley.rows[0];
                        let ink = text.pos.y + line.pos.y + line.visuals.mesh_bounds.center().y;
                        assert!((ink - centre).abs() <= 1. + 0.5 / scale,
                            "ink at {ink}, field at {centre}, scale {scale}, label {}", text.galley.text());
                    }
                    let anchor = (value.pos.x * scale).round();
                    assert_eq!(*expected_anchor.get_or_insert(anchor), anchor, "changing the order shifted the field");
                }
            }
        }
    }

    #[test]
    fn inventory_orders_matching_files_by_size_with_natural_paths_for_ties() {
        let files = [("Serie/Épisode 10.mkv", 100), ("Notes.txt", 60),
            ("Serie/Épisode 2.mkv", 100), ("Serie/Bande.mkv", 40), ("Vide.txt", 0)];
        let inventory = Inventory::new(MovePreview {
            locations: Default::default(), source: "Source".into(), destination: "Destination".into(),
            files: files.map(|(p, size)| (PathBuf::from(p), size)).into(), bytes: 300,
            cross_volume: false, available: None,
        });
        let mut list = FileList::default();
        for (order, query, expected, bytes) in [
            (InventoryOrder::Path, "", &[1, 3, 2, 0, 4][..], 300),
            (InventoryOrder::Largest, "*.mkv", &[2, 0, 3][..], 240),
            (InventoryOrder::Smallest, "*.mkv", &[3, 2, 0][..], 240),
            (InventoryOrder::Largest, "serie episode", &[2, 0][..], 200),
            (InventoryOrder::Smallest, "vide", &[4][..], 0),
            (InventoryOrder::Path, "absent", &[][..], 0),
        ] {
            list.query = query.into();
            list.order = order;
            list.rebuild(&inventory);
            assert_eq!(list.rows.as_ref().unwrap(), &expected.iter().copied().map(Entry::File).collect::<Vec<_>>());
            assert_eq!(list.shown_bytes, bytes);
            assert_eq!(inventory.preview.files.len(), 5);
        }
    }

    #[test]
    fn folder_view_counts_nested_files_once_and_limits_search_to_the_open_folder() {
        let files = [("Costa/Tomas/02.flac", 400), ("Costa/Tomas/10.flac", 400),
            ("Costa/Notas.txt", 18), ("Costa norte/Tomas/02.flac", 805), ("Notas.txt", 0)];
        let inventory = Inventory::new(MovePreview {
            locations: Default::default(), source: "Source".into(), destination: "Target".into(),
            files: files.map(|(path, len)| (PathBuf::from(path), len)).into(),
            bytes: 1623, cross_volume: false, available: None,
        });
        let sorted = inventory.entries(Some(0), "", InventoryOrder::Largest);
        assert_eq!(sorted.iter().map(|&entry| (inventory.tree.name(entry), inventory.bytes(entry))).collect::<Vec<_>>(),
            [("Costa", 818), ("Costa norte", 805), ("Notas.txt", 0)]);
        let Entry::Folder(coast) = sorted[0] else { panic!("expected a folder") };
        let mut list = FileList { open: true, folder: Some(coast), order: InventoryOrder::Largest, ..Default::default() };
        list.rebuild(&inventory);
        let takes = list.rows.as_ref().unwrap()[0];
        assert_eq!((inventory.tree.name(takes), inventory.tree.files(takes).len(), inventory.bytes(takes)), ("Tomas", 2, 800));
        assert_eq!(list.shown_bytes, 818);
        list.query = "*.flac".into();
        list.rebuild(&inventory);
        assert_eq!(list.rows.as_deref(), Some([Entry::File(0), Entry::File(1)].as_slice()));
        assert_eq!(list.shown_bytes, 800);
        list.back(&inventory);
        assert_eq!((list.folder, list.focus_entry), (Some(0), Some(Entry::Folder(coast))));
        assert!(list.query.is_empty());
        list.back(&inventory);
        assert!(!list.open && list.restore_button_focus == Some("Ver carpetas"));
    }

    #[test]
    fn compact_folder_rows_show_the_distinguishing_suffix_beside_the_totals() {
        let north = "Registros de las estaciones de seguimiento de la campaña del litoral Norte";
        let south = "Registros de las estaciones de seguimiento de la campaña del litoral Sur";
        let inventory = Inventory::new(MovePreview {
            locations: Default::default(), source: "Source".into(), destination: "Target".into(),
            files: [(PathBuf::from(north).join("Costa.txt"), 1024), (PathBuf::from(south).join("Costa.txt"), 2048)].into(),
            bytes: 3072, cross_volume: false, available: None,
        });
        let ctx = Context::default();
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(350., 160.))), ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for &entry in inventory.tree.children(0) { hierarchy_row(ui, &inventory, entry, CONTROL_HEIGHT, false); }
            });
        });
        let painted: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text),
            _ => None,
        }).collect();
        for suffix in ["Norte", "Sur"] {
            let name = painted.iter().find(|text| text.galley.text().ends_with(suffix)).unwrap();
            assert!(name.galley.text().starts_with("Reg") && name.galley.text().contains('…'));
            let count = painted.iter().find(|text| text.galley.text() == tr("1 archivo") && (text.pos.y - name.pos.y).abs() < 1.).unwrap();
            assert!(name.visual_bounding_rect().right() + 6. <= count.visual_bounding_rect().left());
        }
    }
    #[tokio::test]
    async fn file_list_keeps_the_footer_and_distinguishes_matching_names_in_each_window() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let target = transfer(&desktop).await?;
        for detached in [false, true] {
            let files = (0..1_000).map(|i| (PathBuf::from(format!("Extras/{i:04}.txt")), 11))
                .chain([("Mapa/Café.mkv".into(), 2048), ("Serie/Café.mkv".into(), 4096)]);
            let mut review = MoveReview::new(target.clone(), "Atlas".into(), "Source".into(), "Target".into());
            review.inspection = Inspection::Ready(Inventory::new(MovePreview {
                locations: Default::default(),
                source: "Source".into(), destination: "Target".into(), files: files.collect::<Vec<_>>().into(),
                bytes: 17_144, cross_volume: false, available: None,
            }));
            library.dialog = Some(Dialog::Move(review));
            let ctx = Context::default();
            ctx.enable_accesskit();
            ctx.set_embed_viewports(false);
            let events = Rc::new(RefCell::new(Vec::new()));
            let child_tree = Rc::new(RefCell::new(None));
            let child_events = events.clone();
            let child_output = child_tree.clone();
            let size = if detached { vec2(360., 222.) } else { vec2(455., 350.) };
            let rect = Some(Rect::from_min_size(egui::Pos2::ZERO, size));
            Context::set_immediate_viewport_renderer(move |ctx, mut child| {
                let mut input = egui::RawInput {
                    screen_rect: rect, viewport_id: child.ids.this, events: child_events.take(), ..Default::default()
                };
                input.viewports.entry(child.ids.this).or_default().parent = Some(egui::ViewportId::ROOT);
                child_output.replace(ctx.run(input, |ctx| (child.viewport_ui_cb)(ctx)).platform_output.accesskit_update);
            });
            let mut in_child = false;
            let mut draw = |mut input| {
                if in_child { events.replace(std::mem::take(&mut input)); }
                let output = ctx.run(egui::RawInput { events: input, screen_rect: rect, ..Default::default() },
                    |ctx| library.show_dialog(ctx, &desktop));
                if let Some(tree) = child_tree.take() {
                    in_child = true;
                    tree
                } else {
                    output.platform_output.accesskit_update.unwrap()
                }
            };
            let key = |key, modifiers, pressed| egui::Event::Key {
                key, physical_key: Some(key), pressed, repeat: false, modifiers,
            };
            let escape = || vec![key(Key::Escape, egui::Modifiers::NONE, true), key(Key::Escape, egui::Modifiers::NONE, false)];
            let has = |tree: &TreeUpdate, name: &str| tree.nodes.iter().any(|(_, n)| n.value() == Some(name) || n.label() == Some(name));
            for _ in 0..3 { draw(vec![]); }
            if detached {
                let tree = draw(vec![]);
                let (target, _) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Separar diálogo en una ventana"))).unwrap();
                draw(vec![egui::Event::AccessKitActionRequest(ActionRequest { target: *target, action: Action::Click, data: None })]);
                for _ in 0..3 { draw(vec![]); }
            }
            draw(vec![key(Key::F, egui::Modifiers::COMMAND, true), key(Key::F, egui::Modifiers::COMMAND, false)]);
            let tree = draw(vec![]);
            assert!(has(&tree, tr("Volver al resumen")) && has(&tree, "Extras/0000.txt"));
            let bounds = |name| tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(name))).unwrap().1.bounds().unwrap();
            let sort = bounds("Ordenar archivos");
            let search = bounds("Buscar en los archivos");
            let back = bounds("Volver al resumen");
            assert!((sort.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1. && search.width() >= 100.);
            if detached {
                assert!((back.width() - f64::from(CONTROL_HEIGHT)).abs() <= 1. && back.y1 <= search.y0);
                assert!(search.x1 < sort.x0 && (search.y0 - sort.y0).abs() <= 1.);
                assert!(bounds("Extras/0000.txt").height() >= 38., "the compact window must show both lines of a file");
            } else {
                assert!(back.x1 < search.x0 && (sort.x1 - search.x1).abs() <= 2.);
            }
            for key in ["Programar traslado", "Volver al resumen"] {
                if detached && key == "Volver al resumen" { continue; }
                let font = egui::TextStyle::Button.resolve(&ctx.style());
                let caption = ctx.fonts(|f| f.layout_no_wrap(tr(key).into(), font, egui::Color32::WHITE).size().x);
                assert!(bounds(key).width() >= f64::from(caption + 2. * TEXT_BUTTON_INSET - 1.),
                    "{key} needs room on both sides of its caption");
            }
            assert!(!has(&tree, "Extras/0999.txt"), "the list must virtualize offscreen files");
            draw(vec![egui::Event::Text("serie cafe *.mkv".into())]);
            let tree = draw(vec![]);
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some("Serie/Café.mkv")
                && n.description().is_some_and(|text| text.contains(&bytes(4096)))));
            assert!(has(&tree, &tf("{0} de {1} archivos · {2}", &[&1, &1002, &bytes(4096)])));
            assert!(!has(&tree, "Mapa/Café.mkv"));
            for name in ["Cancelar", "Programar traslado"] {
                let button = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(name))).unwrap();
                let bounds = button.1.bounds().unwrap();
                assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(size.x) && bounds.y0 >= 0. && bounds.y1 <= f64::from(size.y),
                    "{name} at {bounds:?} in {size:?}, detached={detached}");
            }
            draw(vec![egui::Event::Text("z".into())]);
            assert!(has(&draw(vec![]), tr("Ningún archivo coincide.")));
            draw(escape());
            assert!(has(&draw(vec![]), "Extras/0000.txt"));
            draw(escape());
            assert!(has(&draw(vec![]), tr("Ver archivos")));
            draw(vec![key(Key::F, egui::Modifiers::COMMAND, true), key(Key::F, egui::Modifiers::COMMAND, false)]);
            let click = |target| vec![egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
            for order in [InventoryOrder::Largest, InventoryOrder::Smallest] {
                let tree = draw(vec![]);
                let (menu, _) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Ordenar archivos"))).unwrap();
                draw(click(*menu));
                let tree = draw(vec![]);
                let (choice, _) = tree.nodes.iter().find(|(_, n)| n.label() == Some(order.label())).unwrap();
                draw(click(*choice));
                let tree = draw(vec![]);
                assert!(tree.nodes.iter().all(|(_, n)| n.label() != Some(order.label())), "choosing closes the menu");
                assert!(tree.nodes.iter().any(|(id, n)| id == menu && n.value() == Some(order.label())));
            }
            draw(escape());
            let tree = draw(vec![]);
            let button = |tree: &TreeUpdate, name: &str| tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(name)).unwrap().0;
            draw(click(button(&tree, tr("Ver carpetas"))));
            let tree = draw(vec![]);
            let folder = button(&tree, "Mapa");
            assert!(tree.nodes.iter().any(|(id, n)| *id == folder && n.description().is_some_and(|s| s.contains(&bytes(2048)))));
            draw(click(folder));
            let tree = draw(vec![]);
            assert!(has(&tree, tr("Subir un nivel")) && has(&tree, "Café.mkv") && !has(&tree, "Extras"));
            draw(escape());
            let tree = draw(vec![]);
            assert_eq!(tree.focus, button(&tree, "Mapa"));
        }
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn late_folder_picker_and_confirmation_replies_leave_the_reimported_editor_intact() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let original = transfer(&desktop).await?;
        let removed = desktop.engine.remove_group_confirmed(std::slice::from_ref(&original), None).await;
        assert!(removed.errors.is_empty());
        let current = transfer(&desktop).await?;
        assert_eq!((original.id, &original.hash), (current.id, &current.hash));
        let dialog = |target| Dialog::Move(MoveReview::new(target, "Atlas".into(), "source".into(), "new destination".into()));
        library.dialog = Some(dialog(current.clone()));
        let ctx = Context::default();
        for reply in [
            Change::MoveDestination { target: original.clone(), folder: Some("outdated folder".into()) },
            Change::MoveScheduled { target: original.clone(), result: Ok(()) },
            Change::Present(dialog(original)),
        ] {
            assert!(library.sender.send((0, Ok(reply))).is_ok());
            library.apply_events(&ctx, &desktop);
            let Some(Dialog::Move(review)) = &library.dialog else { panic!("the current editor was closed") };
            assert!(review.target.same_instance(&current));
            assert_eq!(review.root, Path::new("new destination"));
        }
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn tight_space_requires_a_fresh_choice_and_the_compact_footer_stays_visible() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let target = transfer(&desktop).await?;
        let source = desktop.downloads.join(&target.hash);
        let root = temp.path().join("Copias de campo");
        let destination = root.join(&target.hash);
        let mut review = MoveReview::new(target, "Atlas".into(), source.clone(), root.clone());
        review.inspection = Inspection::Ready(Inventory::new(MovePreview {
            locations: Default::default(),
            source, destination: destination.clone(), files: [(PathBuf::from("archivo.bin"), 1024)].into(),
            bytes: 1024, cross_volume: true, available: Some(512),
        }));
        library.dialog = Some(Dialog::Move(review));
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |library: &mut LibraryUi, events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(455., 360.))),
                events, ..Default::default()
            }, |ctx| library.show_dialog(ctx, &desktop)).platform_output.accesskit_update.unwrap()
        };
        for _ in 0..3 { render(&mut library, vec![]); }
        fn button<'a>(tree: &'a TreeUpdate, key: &'static str) -> &'a egui::accesskit::Node {
            &tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(key))).unwrap().1
        }
        let tree = render(&mut library, vec![]);
        assert!(button(&tree, "Programar traslado").is_disabled());
        for key in ["Cancelar", "Programar traslado"] {
            let bounds = button(&tree, key).bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= 455. && bounds.y0 >= 0. && bounds.y1 <= 360.);
        }
        assert_eq!(button(&tree, "Destino del traslado").description(), Some(destination.to_str().unwrap()));
        let (choice, _) = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Programar con el espacio disponible"))).unwrap();
        render(&mut library, vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target: *choice, action: Action::Click, data: None,
        })]);
        assert!(!button(&render(&mut library, vec![]), "Programar traslado").is_disabled());
        let Some(Dialog::Move(review)) = &mut library.dialog else { panic!("move review closed"); };
        review.set_root(root);
        assert!(review.ready().is_none() && !review.allow_tight_space);
        desktop.engine.stop().await;
        Ok(())
    }
}
