use super::*;
use crate::library_ui::inspector::glyph_button;
use crate::library_ui::navigation::CategoryEditor;

#[derive(Default)]
pub(in crate::library_ui) struct DialogWindow {
    // The shell document belongs to the draft, including while its metadata is loading.
    pub(in crate::library_ui) request: Option<crate::shell_open::OpenItem>,
    detached: bool,
    focus_after_move: bool,
    return_focus: Option<egui::Id>,
    native: Option<egui::ViewportId>,
    initial_size: Option<(&'static str, egui::Vec2)>,
    measure_move_list: bool,
    dock_blocked: bool,
    embedded_player: bool,
    // Only valid while a detached editor is drawing with the manager swapped out.
    pub(super) install_block: Option<InstallBlock>,
}

fn focusable_this_pass(ctx: &Context, id: egui::Id) -> bool {
    // read_response can find a menu item or a transfer from the previous pass.
    ctx.viewport(|v| {
        let pass = &v.this_pass;
        pass.widgets.get(id).is_some_and(|widget| widget.enabled && widget.sense.is_focusable())
            && pass.accesskit_state.as_ref().is_none_or(|tree| tree.nodes.contains_key(&id))
    })
}

fn fit_move_page(assigned: egui::Vec2, actual: egui::Vec2, desired: egui::Vec2, window: &egui::ViewportInfo) -> Option<egui::Vec2> {
    // A manually sized window keeps its geometry when switching pages. Allow one point for DPI rounding.
    if window.maximized == Some(true) || window.fullscreen == Some(true) || (assigned - actual).abs().max_elem() > 1. {
        return None;
    }
    let ceiling = window.monitor_size.map_or(desired, |size| (size - vec2(32., 65.)).max(vec2(300., 200.)));
    let fit = desired.min(ceiling);
    (fit != assigned).then_some(fit)
}

/// One editor owns its draft and its pending command in either viewport.
/// The workspace, torrent snapshots and operation ID sequence belong to the library.
#[derive(Default)]
pub(in crate::library_ui) struct EditorSlot {
    dialog: Option<Dialog>,
    window: DialogWindow,
    last_caption: Option<&'static str>,
    error: Option<String>,
    job: u64,
    busy: bool,
    cancel: Option<CancellationToken>,
}

impl EditorSlot {
    pub(in crate::library_ui) fn exchange(&mut self, library: &mut LibraryUi) {
        std::mem::swap(&mut self.dialog, &mut library.dialog);
        std::mem::swap(&mut self.window, &mut library.dialog_window);
        std::mem::swap(&mut self.last_caption, &mut library.last_dialog);
        std::mem::swap(&mut self.error, &mut library.error);
        std::mem::swap(&mut self.job, &mut library.job);
        std::mem::swap(&mut self.busy, &mut library.busy);
        std::mem::swap(&mut self.cancel, &mut library.cancel);
    }

    pub(in crate::library_ui) fn owns_job(&self, id: u64) -> bool {
        self.busy && self.job == id
    }

    fn with_editor(
        &mut self, library: &mut LibraryUi, embedded_player: bool, later_editors: &[Self],
        draw: impl FnOnce(&mut LibraryUi),
    ) {
        // The manager and unpainted siblings are inaccessible after exchange.
        self.window.dock_blocked = library.dialog.is_some() || library.busy;
        // Video in a separate window prevents an update but leaves the
        // library available as the destination of a file search.
        self.window.embedded_player = embedded_player;
        self.window.install_block = embedded_player.then_some(InstallBlock::Player)
            .or_else(|| library.install_block(false))
            .or_else(|| (!later_editors.is_empty()).then_some(InstallBlock::Editor));
        self.exchange(library);
        draw(library);
        self.exchange(library);
        self.window.install_block = None;
        self.window.embedded_player = false;
    }

    pub(in crate::library_ui) fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(in crate::library_ui) fn settings_theme(&self) -> Option<ThemeChoice> {
        match self.dialog.as_ref()? {
            Dialog::Settings(editor) => Some(editor.theme()),
            _ => None,
        }
    }
}

impl DialogWindow {
    pub(in crate::library_ui) fn can_reveal_file(&self) -> bool {
        !self.dock_blocked && !self.embedded_player
    }

    fn attach_matching_request(&mut self, item: &crate::shell_open::OpenItem, dialog: Option<&Dialog>, busy: bool) -> bool {
        use crate::shell_open::OpenItem;
        if let (OpenItem::Magnet(link), Some(Dialog::Magnet { draft, .. })) = (item, dialog) {
            let matches = draft.edits_link(link, self.request.as_ref());
            if matches && self.request.is_none() {
                // Explorer can open a link the user has already typed by hand.
                self.request = Some(item.clone());
            }
            return matches;
        }
        if self.request.as_ref() != Some(item) {
            return false;
        }
        let hash = match dialog {
            Some(Dialog::Import(import)) => &import.hash,
            Some(Dialog::Duplicate(review)) => &review.transfer.hash,
            None => return busy,
            _ => return false,
        };
        match item {
            OpenItem::File(_) => true,
            OpenItem::Magnet(link) => crate::imports::magnet_identity(link)
                .is_some_and(|requested| requested.as_string() == *hash),
        }
    }
}

fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("rusttorrent-library-dialog")
}

impl Dialog {
    fn caption(&self) -> &'static str {
        match self {
            Self::Category(editor) => editor.caption(),
            Self::Rename(_) => tr("Cambiar nombre en la biblioteca"),
            Self::Magnet { .. } => tr("Añadir magnet"),
            Self::Import(_) => tr("Añadir torrent"),
            Self::Duplicate(_) => tr("La transferencia ya está en la biblioteca"),
            Self::Files { .. } => tr("Elegir archivos"),
            Self::Move(_) => tr("Trasladar descarga"),
            Self::Share(_) => tr("Compartir transferencia"),
            Self::Create(_) => tr("Crear torrent"),
            Self::Activity(_) => tr("Actividad de la sesión"),
            Self::FindFiles(_) => tr("Buscar en todos los archivos"),
            Self::Scenes(_) => tr("Escenas guardadas"),
            Self::ChooseMedia(_) => tr("Elegir qué reproducir"),
            Self::SpeedLimits(_) => tr("Límites de velocidad"),
            Self::Trackers { .. } => tr("Editar trackers"),
            Self::Remove(removal) if removal.single_name().is_some() => tr("Quitar transferencia"),
            Self::Remove(_) => tr("Quitar transferencias"),
            Self::Settings(_) => tr("Ajustes"),
        }
    }

    fn window_size(&self, compact: bool) -> egui::Vec2 {
        match self {
            Self::Settings(_) => vec2(800., settings::WINDOW_HEIGHT),
            Self::Duplicate(review) => vec2(535., review.window_height()),
            Self::Import(i) => {
                let multi_file_controls = if i.selection.len() > 1 {
                    let search_row = CONTROL_HEIGHT + 6.;
                    // The filter beside the count replaces the single file's 16-point summary line.
                    let taller_summary = CONTROL_HEIGHT - 16.;
                    search_row + taller_summary
                } else { 0. };
                let destination_row = CONTROL_HEIGHT + 8.;
                // The refresh target raises the old single-line capacity report to a full control row.
                let capacity_action = CONTROL_HEIGHT - 16.;
                let files = i.selection.visible_rows().min(12) as f32 * CONTROL_HEIGHT;
                vec2(735., 210. + multi_file_controls + files + destination_row + capacity_action)
            }
            Self::Files { selection, .. } => {
                // The library name and Dock share a fixed header above the table.
                // Count the same row pitch as the file picker, including flat search results.
                let chrome = if selection.len() == 1 { 169. } else { 210. };
                let rows = selection.visible_rows().clamp(1, 12) as f32;
                vec2(695., chrome + CONTROL_HEIGHT + rows * selection.row_height(compact))
            }
            Self::Category(CategoryEditor::Remove(_)) => vec2(420., 155.),
            Self::Rename(_) => vec2(490., 250.),
            Self::Category(CategoryEditor::Name { assign, .. }) => {
                vec2(460., if assign.len() > 1 { 236. } else { 216. })
            }
            Self::Magnet { draft, .. } if draft.multiple() => vec2(575., 326.),
            Self::Magnet { .. } => vec2(575., 232.),
            Self::Move(review) => vec2(600., review.window_height()),
            Self::Share(share) => vec2(510., if share.snapshot.tracker_count() > 0 { 248. } else { 190. }),
            Self::SpeedLimits(editor) => editor.window_size(),
            Self::Create(_) => vec2(640., 440.),
            Self::Activity(_) => vec2(690., 460.),
            Self::FindFiles(finder) => finder.preferred_size(),
            Self::Scenes(browser) => vec2(560., browser.window_height()),
            Self::ChooseMedia(review) => vec2(550., review.picker.window_height()),
            Self::Remove(removal) if removal.single_name().is_some() => vec2(600., 278.),
            Self::Remove(removal) => vec2(620., removal.group_window_height()),
            Self::Trackers { editor, .. } => vec2(670., editor.initial_height()),
        }
    }

    fn same_editor(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Activity(_), Self::Activity(_)) | (Self::Create(_), Self::Create(_)) => true,
            (Self::FindFiles(_), Self::FindFiles(_)) | (Self::Settings(_), Self::Settings(_)) => true,
            (Self::Rename(a), Self::Rename(b)) => a.target.same_instance(&b.target),
            (
                Self::Category(CategoryEditor::Name { previous: Some(a), .. }),
                Self::Category(CategoryEditor::Name { previous: Some(b), .. }),
            ) => a == b,
            (Self::Files { target: a, .. }, Self::Files { target: b, .. }) => a.same_instance(b),
            (Self::Trackers { target: a, .. }, Self::Trackers { target: b, .. }) => a.same_instance(b),
            (Self::Remove(a), Self::Remove(b)) => a.same_targets(b),
            (Self::Move(a), Self::Move(b)) => a.target.same_instance(&b.target),
            (Self::Share(a), Self::Share(b)) => a.target.same_instance(&b.target),
            (Self::Scenes(a), Self::Scenes(b)) => Arc::ptr_eq(&a.transfer, &b.transfer),
            (Self::ChooseMedia(a), Self::ChooseMedia(b)) => Arc::ptr_eq(&a.transfer, &b.transfer),
            (Self::SpeedLimits(a), Self::SpeedLimits(b)) => a.same_targets(b),
            // Different metainfo can share its info dictionary but offer different trackers.
            (Self::Import(a), Self::Import(b)) => a.metainfo_digest == b.metainfo_digest && a.peers == b.peers,
            (Self::Duplicate(a), Self::Duplicate(b)) => a.transfer.same_offer(&b.transfer),
            _ => false,
        }
    }

    fn window_title(&self, rows: &[TorrentRow], nav: &categories::Navigation) -> String {
        let name = match self {
            Self::Files { target, .. } => rows
                .iter()
                .find(|row| row.id == target.id && row.info_hash == target.hash)
                .map(|row| nav.display_name(row)),
            Self::Trackers { title, .. } => Some(title.as_str()),
            Self::Import(i) => Some(i.title.as_str()),
            Self::Duplicate(review) => Some(review.transfer.name.as_str()),
            Self::Remove(removal) => removal.single_name(),
            Self::Move(review) => Some(review.title.as_str()),
            Self::Share(share) => Some(share.review_name.as_str()),
            Self::Rename(editor) => Some(editor.original.as_str()),
            Self::Scenes(browser) => Some(browser.title.as_str()),
            Self::ChooseMedia(review) => Some(review.title.as_str()),
            Self::SpeedLimits(editor) => Some(editor.title.as_str()),
            Self::Category(CategoryEditor::Name { previous: Some(name), .. })
            | Self::Category(CategoryEditor::Remove(name)) => Some(name.as_str()),
            _ => None,
        };
        name.map_or_else(
            || self.caption().to_owned(),
            |name| format!("{} · {name}", self.caption()),
        )
    }
}

#[derive(PartialEq, Eq)]
enum Action {
    None,
    Move,
    Close,
}

impl LibraryUi {
    pub(crate) fn queued_documents(&self) -> impl Iterator<Item = &crate::shell_open::OpenItem> {
        self.queue.iter().map(|(item, _)| item)
    }

    pub(crate) fn open_documents(&self) -> impl Iterator<Item = &crate::shell_open::OpenItem> {
        self.dialog_window.request.iter().chain(
            self.native_editors.iter().filter_map(|editor| editor.window.request.as_ref())
        )
    }

    pub(in crate::library_ui) fn reviewing_request(&mut self, item: &crate::shell_open::OpenItem) -> Option<egui::ViewportId> {
        if self.dialog_window.attach_matching_request(item, self.dialog.as_ref(), self.busy) {
            return Some(egui::ViewportId::ROOT);
        }
        self.native_editors.iter_mut().find_map(|slot| {
            slot.window.attach_matching_request(item, slot.dialog.as_ref(), slot.busy).then_some(slot.window.native).flatten()
        })
    }

    pub(crate) fn has_editor_window(&self, viewport: egui::ViewportId) -> bool {
        self.native_editors.iter().any(|slot| slot.window.native == Some(viewport))
    }
    pub(in crate::library_ui) fn open_bandwidth_schedule(&mut self, ctx: &Context, desktop: &Desktop) {
        self.focus_settings(ctx, desktop, settings::Editor::focus_bandwidth_schedule);
    }

    #[cfg(any(windows, test))]
    pub(in crate::library_ui) fn open_bandwidth_settings(&mut self, ctx: &Context, desktop: &Desktop) {
        self.focus_settings(ctx, desktop, settings::Editor::focus_bandwidth_limits);
    }

    pub(in crate::library_ui) fn open_update_settings(&mut self, ctx: &Context, desktop: &Desktop) {
        self.focus_settings(ctx, desktop, settings::Editor::focus_updates);
    }

    fn focus_settings(&mut self, ctx: &Context, desktop: &Desktop, focus: impl FnOnce(&mut settings::Editor)) {
        for slot in &mut self.native_editors {
            if let (Some(Dialog::Settings(editor)), Some(id)) = (&mut slot.dialog, slot.window.native) {
                focus(editor);
                ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
                ctx.request_repaint_of(id);
                return;
            }
        }
        if self.dialog.is_none() {
            self.settings(desktop);
        }
        if let Some(Dialog::Settings(editor)) = &mut self.dialog {
            focus(editor);
            ctx.request_repaint();
        }
    }

    pub(in crate::library_ui) fn edit_files(&mut self, ctx: &Context, index: Option<usize>) {
        let Some(detail) = &self.detail else { return };
        let target = detail.transfer_target();
        for slot in &mut self.native_editors {
            if let (Some(Dialog::Files { target: open, selection }), Some(viewport)) = (&mut slot.dialog, slot.window.native)
                && open.same_instance(&target)
            {
                if !slot.busy {
                    selection.bookmark = None;
                    if let Some(index) = index { selection.reveal_file(index); }
                }
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
                ctx.request_repaint_of(viewport);
                return;
            }
        }
        let mut selection = Selection::from_files(&detail.files);
        if let Some(index) = index { selection.reveal_file(index); }
        self.dialog = Some(Dialog::Files { target, selection });
        self.error = None;
    }

    pub(in crate::library_ui) fn refresh_share_editors(&mut self, desktop: &Desktop) {
        let current = self.dialog.as_mut().filter(|_| !self.busy);
        let detached = self.native_editors.iter_mut().filter(|slot| !slot.busy).filter_map(|slot| slot.dialog.as_mut());
        for editor in current.into_iter().chain(detached) {
            if let Dialog::Share(share) = editor {
                let _ = share.refresh(desktop);
            }
        }
    }

    pub(in crate::library_ui) fn focus_move_review(&self, ctx: &Context, target: &crate::engine::TransferTarget) -> bool {
        let Some(id) = self.native_editors.iter().find_map(|slot| {
            matches!(&slot.dialog, Some(Dialog::Move(review)) if review.target.same_instance(target))
                .then_some(slot.window.native).flatten()
        }) else { return false };
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        true
    }

    pub(in crate::library_ui) fn finish_dialog_window(&mut self, ctx: &Context) {
        if !self.dialog_window.detached {
            self.pending_dialog_focus = self.dialog_window.return_focus;
            if let Some(id) = ctx.memory(|m| m.focused()).filter(|&id| !focusable_this_pass(ctx, id)) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        self.dialog_window = Default::default();
        self.last_dialog = None;
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    fn restore_dialog_focus(&mut self, ctx: &Context) {
        let Some(id) = self.pending_dialog_focus.take() else { return };
        // The modal still controls focus on the closing pass. Wait for the manager to render
        // its controls again, and keep any new destination the user has already focused.
        if self.library_active() && !self.guide.active() && focusable_this_pass(ctx, id)
            && !ctx.memory(|m| m.focused()).is_some_and(|current| focusable_this_pass(ctx, current)) {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    fn move_dialog(&mut self, ctx: &Context, detached: bool) {
        if detached && matches!(self.dialog, Some(Dialog::Move(_))) {
            // A newly detached inventory may now contain only the search results.
            self.dialog_window.initial_size = None;
        }
        self.dialog_window.detached = detached;
        self.dialog_window.focus_after_move = true;
        if !detached {
            crate::reveal_library_window(ctx);
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(in crate::library_ui) fn detached_dialog_controls(&self, ui: &mut Ui) {
        if self.native_editors.is_empty() {
            return;
        }
        ui.menu_button(tr("Ventanas"), |ui| {
            for entry in &self.native_editors {
                if let (Some(dialog), Some(id)) = (&entry.dialog, entry.window.native) {
                    if ui.button(dialog.window_title(&self.rows, &self.nav)).clicked() {
                        ui.ctx()
                            .send_viewport_cmd_to(id, egui::ViewportCommand::Minimized(false));
                        ui.ctx()
                            .send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
                        ui.close();
                    }
                }
            }
        });
    }

    fn focus_open_editor(ctx: &Context, slots: &mut [EditorSlot], current: &Dialog) -> bool {
        let Some(slot) = slots.iter_mut().find(|slot| {
            slot.window.native.is_some() && slot.dialog.as_ref().is_some_and(|open| open.same_editor(current))
        }) else { return false };
        let Some(id) = slot.window.native else { return false };
        if !slot.busy {
            match (&mut slot.dialog, current) {
                (Some(Dialog::Trackers { editor: open, .. }), Dialog::Trackers { editor: incoming, .. }) =>
                    open.reveal_from(incoming),
                (Some(Dialog::Files { selection: open, .. }), Dialog::Files { selection: incoming, .. }) =>
                    open.reveal_from(incoming),
                _ => {}
            }
        }
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        ctx.request_repaint_of(id);
        true
    }

    pub(in crate::library_ui) fn show_editors(&mut self, ctx: &Context, desktop: &Arc<Desktop>) {
        self.restore_dialog_focus(ctx);
        if self.dialog.as_ref().is_some_and(|current| Self::focus_open_editor(ctx, &mut self.native_editors, current)) {
            self.dialog = None;
            self.finish_dialog_window(ctx);
        }
        self.show_dialog(ctx, desktop);
        if self.dialog_window.detached && self.dialog.is_some() {
            self.next_window = self.next_window.wrapping_add(1);
            self.dialog_window.native = Some(egui::ViewportId::from_hash_of((
                "editor-nativo",
                self.next_window,
            )));
            let mut slot = EditorSlot::default();
            slot.exchange(self);
            self.native_editors.push(slot);
        }
        self.show_native_editors(ctx, desktop, false);
    }

    pub(in crate::library_ui) fn show_native_editors(
        &mut self,
        ctx: &Context,
        desktop: &Arc<Desktop>,
        embedded_player: bool,
    ) {
        let mut remaining = std::mem::take(&mut self.native_editors).into_iter();
        while let Some(mut slot) = remaining.next() {
            let sharing = matches!(slot.dialog, Some(Dialog::Share(_)));
            slot.with_editor(self, embedded_player, remaining.as_slice(), |library| {
                library.show_dialog(ctx, desktop);
            });
            // A detached Share window can go straight to Add trackers. Reuse
            // a draft wherever it lives, including windows still to be drawn.
            if sharing && let Some(next @ Dialog::Trackers { editor: incoming, .. }) = &slot.dialog {
                if self.dialog.as_ref().is_some_and(|open| open.same_editor(next)) {
                    if !self.busy && let Some(Dialog::Trackers { editor: open, .. }) = &mut self.dialog {
                        open.reveal_from(incoming);
                    }
                    crate::reveal_library_window(ctx);
                    continue;
                }
                if Self::focus_open_editor(ctx, &mut self.native_editors, next)
                    || Self::focus_open_editor(ctx, remaining.as_mut_slice(), next) {
                    continue;
                }
            }
            if slot.dialog.is_some() {
                if slot.window.detached {
                    self.native_editors.push(slot);
                } else {
                    slot.exchange(self);
                }
            }
        }
        // While a child is drawing, its parent and remaining siblings are
        // temporarily absent. Deduplicate only once all reviews are visible.
        for (links, category) in std::mem::take(&mut self.magnet_batches) {
            let target = self.queue_items_in(
                links.into_iter().map(crate::shell_open::OpenItem::Magnet),
                category,
            );
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            if target != egui::ViewportId::ROOT {
                ctx.send_viewport_cmd_to(target, egui::ViewportCommand::Focus);
            }
        }
    }

    pub(in crate::library_ui) fn show_dialog(&mut self, ctx: &Context, d: &Arc<Desktop>) {
        if matches!(&self.dialog, Some(Dialog::Remove(removal)) if removal.invalidated()) {
            self.dialog = None;
        }
        let Some(mut dialog) = self.dialog.take() else {
            if self.last_dialog.is_some() {
                self.finish_dialog_window(ctx);
            }
            return;
        };
        let caption = dialog.caption();
        if self.last_dialog.is_none() {
            self.dialog_window.return_focus = ctx.memory(|m| m.focused());
        }
        let moved = std::mem::take(&mut self.dialog_window.focus_after_move);
        // The file list restores its working row when an import changes windows.
        // Reserve the default Add button focus for the first opening.
        let opening = self.last_dialog != Some(caption) || (moved && !matches!(dialog, Dialog::Import(_)));
        self.last_dialog = Some(caption);
        let can_cancel = !self.busy || self.cancel.is_some();
        let detached = self.dialog_window.detached;
        let action = if detached {
            let file_review_min_height = if let Dialog::Files { target, selection } = &dialog
                && let Ok(handle) = target.resolve(&d.engine)
                && (handle.is_paused() && handle.needs_space_review()
                    || handle.disk_full_write_incident().is_some())
            {
                // At compact width allow two lines for the reason and one
                // for free space, plus a folder and its first child.
                // A single file needs neither the search bar nor the filter menu.
                Some(if selection.len() > 1 { 360. } else { 280. })
            } else {
                None
            };
            let monitor = ctx.input(|i| i.viewport().monitor_size);
            let preferred = match self.dialog_window.initial_size {
                Some((kind, size)) if kind == caption => size,
                _ => {
                    let mut size = dialog.window_size(self.view.unwrap_or_default().compact);
                    // On a small display the work area can force category and folder
                    // onto separate rows before the user has ever resized the window.
                    if let Dialog::Import(import) = &dialog
                        && monitor.is_some_and(|m| m.x - 32. - 2. * 15. < destination::INLINE_CATEGORY_WIDTH)
                        && (import.destination.category.is_some() || self.nav.names().next().is_some())
                    {
                        size.y += CONTROL_HEIGHT + ctx.style().spacing.item_spacing.y;
                    }
                    if file_review_min_height.is_some() {
                        size.y += 2. * CONTROL_HEIGHT;
                    }
                    self.dialog_window.initial_size = Some((caption, size));
                    size
                }
            };
            let monitor = monitor.unwrap_or(preferred + vec2(40., 65.));
            let work_area = (monitor - vec2(32., 65.)).max(vec2(300., 200.));
            let size = preferred.max(vec2(0., file_review_min_height.unwrap_or(0.))).min(work_area);
            let minimum = match dialog {
                Dialog::Import(ref import) => vec2(625., import.minimum_height.unwrap_or(245.).max(245.)),
                Dialog::Settings(_) => vec2(510., 320.),
                Dialog::Files { .. } => vec2(460., file_review_min_height.unwrap_or(240.)),
                Dialog::Trackers { .. } => vec2(370., 232.),
                Dialog::Magnet { ref draft, .. } if draft.multiple() => vec2(355., 265.),
                Dialog::Move(_) => vec2(360., 222.),
                Dialog::Rename(_) => vec2(395., 244.),
                Dialog::Share(_) => vec2(360., 190.),
                Dialog::Create(_) => vec2(520., 395.),
                Dialog::Activity(_) => vec2(500., 375.),
                Dialog::FindFiles(_) => vec2(412., 256.),
                Dialog::ChooseMedia(_) => vec2(360., 230.),
                Dialog::SpeedLimits(ref editor) if editor.grouped() => vec2(440., 394.),
                Dialog::SpeedLimits(_) => vec2(390., 397.),
                Dialog::Duplicate(_) => vec2(340., 185.),
                _ => vec2(355., 185.),
            };
            let minimum = if matches!(dialog, Dialog::Import(_)) { minimum.min(work_area) } else { minimum.min(size) };
            let window = egui::ViewportBuilder::default()
                .with_title(format!("{} · RustTorrent", dialog.window_title(&self.rows, &self.nav)))
                .with_inner_size(size)
                .with_min_inner_size(minimum)
                .with_resizable(true);
            ctx.show_viewport_immediate(
                self.dialog_window.native.unwrap_or_else(viewport_id),
                window,
                |child, class| {
                    if class == egui::ViewportClass::Embedded {
                        return Action::Move;
                    }
                    if child.input(|i| i.viewport().close_requested()) {
                        if can_cancel {
                            return Action::Close;
                        }
                        child.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                    let was_browsing = matches!(&dialog, Dialog::Move(review) if review.browsing());
                    let was_multiple = matches!(&dialog, Dialog::Magnet { draft, .. } if draft.multiple());
                    let short_inventory = was_browsing && relocation::MoveReview::short_window(child);
                    let margin = egui::Margin::symmetric(15, if short_inventory { 10 } else { 15 });
                    let action = egui::CentralPanel::default()
                        .frame(Frame::central_panel(child.style().as_ref()).inner_margin(margin))
                        .show(child, |ui| {
                            ui.push_id(child.viewport_id(), |ui| {
                                self.editor(ui, &mut dialog, d, opening, can_cancel, true)
                            })
                            .inner
                        })
                        .inner;
                    if let Dialog::Magnet { draft, .. } = &dialog
                        && was_multiple != draft.multiple() && action == Action::None
                        && !child.input(|i| i.viewport().maximized.unwrap_or(false))
                    {
                        let actual = child.screen_rect().size();
                        let preferred = dialog.window_size(self.view.unwrap_or_default().compact);
                        // Preserve a deliberate resize. Only grow a short editor
                        // or undo our own automatic expansion.
                        if actual.y < preferred.y || (actual.y - size.y).abs() <= 1. {
                            let fit = vec2(actual.x, preferred.y.min(work_area.y));
                            self.dialog_window.initial_size = Some((caption, fit));
                            child.send_viewport_cmd(egui::ViewportCommand::InnerSize(fit));
                            child.request_repaint_of(egui::ViewportId::ROOT);
                        }
                    }
                    // Updating the Win32 tracking minimum only constrains future drag operations.
                    // Grow an already-open import if its wrapped report no longer fits.
                    if let Dialog::Import(import) = &dialog && let Some(height) = import.minimum_height
                        && action == Action::None && !child.input(|i| i.viewport().maximized.unwrap_or(false)) {
                        let actual = child.screen_rect().size();
                        let height = height.min(work_area.y);
                        if actual.y + 1. < height {
                            child.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(actual.x, height)));
                        }
                    }
                    if let Dialog::FindFiles(finder) = &dialog && finder.settled() && action == Action::None {
                        let actual = child.screen_rect().size();
                        let desired = finder.preferred_size();
                        if let Some(fit) = child.input(|i| fit_move_page(size, actual, desired, i.viewport())) {
                            self.dialog_window.initial_size = Some((caption, fit));
                            child.send_viewport_cmd(egui::ViewportCommand::InnerSize(fit));
                            child.request_repaint_of(egui::ViewportId::ROOT);
                        }
                    }
                    if let Dialog::Move(review) = &dialog && action == Action::None {
                        let measure = std::mem::take(&mut self.dialog_window.measure_move_list);
                        if !was_browsing && review.browsing() {
                            // The summary was painted this frame. Measure the file list on its first frame.
                            self.dialog_window.measure_move_list = true;
                            child.request_repaint();
                        } else if measure || (opening && review.browsing()) || (was_browsing && !review.browsing()) {
                            let actual = child.screen_rect().size();
                            let desired = dialog.window_size(self.view.unwrap_or_default().compact);
                            let fit = child.input(|i| fit_move_page(size, actual, desired, i.viewport()));
                            if let Some(fit) = fit {
                                self.dialog_window.initial_size = Some((caption, fit));
                                child.send_viewport_cmd(egui::ViewportCommand::InnerSize(fit));
                                child.request_repaint_of(egui::ViewportId::ROOT);
                            }
                        }
                    }
                    action
                },
            )
        } else {
            let width = match dialog {
                Dialog::Settings(_) => 764.,
                Dialog::Import(_) | Dialog::Files { .. } => 670.,
                Dialog::Category(CategoryEditor::Name { .. }) => 430.,
                Dialog::Category(_) => 390.,
                Dialog::Trackers { .. } => 640.,
                Dialog::Share(_) => 480.,
                Dialog::Rename(_) => 460.,
                Dialog::Create(_) => 610.,
                Dialog::Activity(_) | Dialog::FindFiles(_) => 660.,
                Dialog::ChooseMedia(_) => 520.,
                Dialog::SpeedLimits(ref editor) if editor.grouped() => 552.,
                Dialog::SpeedLimits(_) => 430.,
                Dialog::Duplicate(_) => 500.,
                _ => 570.,
            };
            let picker = matches!(&dialog, Dialog::Import(_) | Dialog::Files { .. });
            let finder = matches!(&dialog, Dialog::FindFiles(_));
            let id = egui::Id::new(("dialogo-biblioteca", caption));
            let mut modal = egui::Modal::new(id);
            // Keep the query and first match still as the number of matches changes.
            let top = (ctx.screen_rect().height() * 0.14).clamp(16., 128.);
            if finder {
                let area = egui::Modal::default_area(id)
                    .anchor(egui::Align2::CENTER_TOP, vec2(0., top));
                modal = modal.area(area);
            }
            let modal = modal
                .backdrop_color(Color32::from_black_alpha(54))
                .frame(Frame::popup(ctx.style().as_ref()).inner_margin(15))
                .show(ctx, |ui| {
                    let room = ctx.screen_rect().size() - vec2(56., 56.);
                    ui.set_width(room.x.clamp(240., width));
                    if finder {
                        ui.set_max_height((room.y - top).max(0.));
                    } else if picker {
                        // Area remembers the size of a short search or review. Its
                        // old height must not cap the outer scroll area when the
                        // full list returns. Only the rows should scroll if the
                        // destination, disk report and actions fit in this window.
                        ui.set_max_height(room.y.max(0.));
                    }
                    self.editor(ui, &mut dialog, d, opening, can_cancel, false)
                });
            if picker && modal.inner == Action::None
                && (modal.response.rect.center().y - ctx.screen_rect().center().y).abs() > 1.
                && modal.response.rect.height() <= ctx.screen_rect().height()
            {
                ctx.request_discard("center the resized file picker before painting");
            }
            modal.inner
        };
        if action == Action::Close {
            self.cancel_dialog();
            self.finish_dialog_window(ctx);
        } else {
            self.dialog = Some(dialog);
            if action == Action::Move {
                self.move_dialog(ctx, !detached);
            }
        }
    }

    fn editor(
        &mut self,
        ui: &mut Ui,
        dialog: &mut Dialog,
        d: &Arc<Desktop>,
        opening: bool,
        can_cancel: bool,
        detached: bool,
    ) -> Action {
        let ctx = ui.ctx();
        // egui also treats modified Enter as a click on the focused widget.
        // Take the import shortcut before drawing the toolbar, rows or popups.
        // Holding Ctrl+Enter to confirm a list must not start discovery as
        // the first queued link takes the place of the list.
        let queued_magnet = self.dialog_window.request.is_some()
            && matches!(dialog, Dialog::Magnet { draft, .. } if !draft.searching());
        let submit_import = matches!(dialog, Dialog::Import(_) | Dialog::Magnet { .. })
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND, Key::Enter)
                    && (!queued_magnet || i.raw.events.iter().any(|event| matches!(event, egui::Event::Key {
                        key: Key::Enter, pressed: true, repeat: false, modifiers, ..
                    } if modifiers.matches_logically(egui::Modifiers::COMMAND))))
            })
            && !egui::Popup::is_any_open(ctx);
        if !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            let repeat = !ctx.input(|input| {
                input.raw.events.iter().any(|event| matches!(event,
                    egui::Event::Key { key: Key::Escape, pressed: true, repeat: false, modifiers, .. }
                        if modifiers.matches_logically(egui::Modifiers::NONE)))
            });
            let cleared = match dialog {
                Dialog::Create(editor) if !repeat => editor.escape(),
                Dialog::Trackers { editor, .. } if !repeat && !self.busy => editor.escape(),
                Dialog::Duplicate(review) if !repeat && !self.busy => review.escape_search(ctx),
                Dialog::Move(review) if !repeat && !self.busy => review.escape(ctx),
                Dialog::Settings(editor) if !repeat && !self.busy => editor.nav.clear_query(ctx),
                Dialog::Import(Import { selection, .. }) | Dialog::Files { selection, .. }
                    if !self.busy =>
                {
                    selection.escape_search(ctx, repeat)
                }
                _ => false,
            };
            if !repeat && !cleared && can_cancel {
                return Action::Close;
            }
        }
        if detached && matches!(dialog, Dialog::Trackers { .. }) {
            // The native title already identifies the edited transfer. Share
            // the fixed footer with Dock so long errors leave room for the URLs.
            let can_dock = !self.busy && !self.dialog_window.dock_blocked;
            let mut dock = false;
            let closed = self.dialog_controls(ui, dialog, d, opening, can_cancel, submit_import, Some((can_dock, &mut dock)));
            return if closed { Action::Close } else if dock { Action::Move } else { Action::None };
        }
        let colors = Palette::of(ui);
        let caption = dialog.caption();
        let mut action = Action::None;
        ui.horizontal_top(|ui| {
            let tools = if detached { 1. } else { 2. };
            let width = (ui.available_width()
                - tools * (CONTROL_HEIGHT + ui.spacing().item_spacing.x))
                .max(1.);
            ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(width);
                if matches!(dialog, Dialog::Import(_) | Dialog::Magnet { .. } | Dialog::Duplicate(_)) {
                    waiting::header(ui, self, dialog, caption);
                    return;
                }
                match dialog {
                    Dialog::Settings(editor) => {
                        ui.add_enabled_ui(!self.busy, |ui| editor.nav.header(ui));
                        if opening && !self.busy {
                            ui.memory_mut(|m| m.request_focus(egui::Id::new("buscar-en-ajustes")));
                        }
                    }
                    Dialog::Move(review) if detached && review.browsing() => {
                        ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center),
                            |ui| review.detached_header(ui));
                    }
                    Dialog::Files { target, selection } if detached && selection.bookmark.is_none() => {
                        // The native title names the action. Use this row for
                        // the transfer so a narrow editor can show two files.
                        let title = self.rows.iter()
                            .find(|row| row.id == target.id && row.info_hash == target.hash)
                            .map_or(caption, |row| self.nav.display_name(row));
                        ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(title).size(18.).strong().color(colors.ink))
                                .truncate()).on_hover_text(title);
                        });
                    }
                    Dialog::Create(_) | Dialog::FindFiles(_) => {
                        ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                            ui.heading(RichText::new(caption).size(20.).color(colors.ink));
                        });
                    }
                    Dialog::Activity(panel) => panel.header(ui, caption, opening),
                    Dialog::ChooseMedia(review) => {
                        if !detached {
                            ui.heading(RichText::new(caption).size(20.).color(colors.ink));
                        }
                        ui.add(egui::Label::new(RichText::new(&review.title)
                            .size(if detached { 18. } else { 13. })
                            .color(if detached { colors.ink } else { colors.secondary })).truncate())
                            .on_hover_text(&review.title);
                    }
                    Dialog::SpeedLimits(editor) if detached => {
                        ui.add(egui::Label::new(
                            RichText::new(&editor.title).size(18.).strong().color(colors.ink),
                        ).truncate()).on_hover_text(&editor.title);
                    }
                    Dialog::Trackers { title, .. } => {
                        ui.horizontal(|ui| {
                            ui.heading(RichText::new(caption).size(20.).color(colors.ink));
                            ui.add(egui::Label::new(RichText::new(title.as_str()).color(colors.secondary))
                                .truncate()).on_hover_text(title.as_str());
                        });
                    }
                    _ => {
                        ui.heading(RichText::new(caption).size(20.).color(colors.ink));
                    }
                }
            });
            let (icon, label) = if detached {
                (Icon::Dock, tr("Acoplar diálogo a la biblioteca"))
            } else {
                (Icon::Detach, tr("Separar diálogo en una ventana"))
            };
            let searching_magnet = self.cancel.is_some()
                && matches!(dialog, Dialog::Magnet { draft, .. } if draft.searching());
            let can_move = (!self.busy || searching_magnet) && (!detached || !self.dialog_window.dock_blocked);
            if glyph_button(ui, icon, label, can_move).clicked() && can_move {
                action = Action::Move;
            }
            if !detached
                && glyph_button(ui, Icon::Close, tr("Cerrar diálogo"), can_cancel).clicked()
            {
                action = Action::Close;
            }
        });
        ui.add_space(6.);
        if action != Action::Close && self.dialog_controls(ui, dialog, d, opening, can_cancel, submit_import, None) {
            action = Action::Close;
        }
        action
    }
}

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;
