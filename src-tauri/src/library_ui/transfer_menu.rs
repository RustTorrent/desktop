//! Context commands for the transfer table. A submenu never acquires a second selection.
use super::*;
use crate::engine::{Engine, TransferTarget};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum CopyField {
    Name,
    Hash,
    Magnet,
}

/// Follow the selection that opened this menu, even when a live filter or a
/// reused session slot changes the rows while the pointer is over a command.
pub(super) struct OpenMenu {
    pub(super) popup: egui::Id,
    targets: HashMap<String, TransferTarget>,
    wait: Option<WaitKey>,
    group_command: Option<egui::Id>,
    download_now: queue::PromotionButton,
    pub(super) copy: Option<CopyField>,
}

impl OpenMenu {
    pub(super) fn capture(
        popup: egui::Id, engine: &Engine, row: &TorrentRow, rows: &[&TorrentRow],
        group: Option<&TransferSelection>,
    ) -> Self {
        let bind = |r: &TorrentRow| (r.info_hash.clone(), engine.transfer_target(r.id, &r.info_hash));
        let targets = match group {
            Some(group) => rows.iter().copied().filter(|r| group.hashes.contains(&r.info_hash)).map(bind).collect(),
            None => HashMap::from([bind(row)]),
        };
        let wait = if group.is_none() { engine.space_wait_key(row.id, &row.info_hash) } else { None };
        Self {
            popup, targets, wait, group_command: group.map(TransferSelection::command_id),
            download_now: Default::default(), copy: None,
        }
    }

    pub(super) fn matches(&self, row: &TorrentRow, group: Option<&TransferSelection>) -> bool {
        self.group_command == group.map(TransferSelection::command_id)
            && self.targets.get(&row.info_hash).is_some_and(|target| target.id == row.id)
            && match group {
                Some(group) => self.targets.len() == group.hashes.len()
                    && group.hashes.iter().all(|hash| self.targets.contains_key(hash)),
                None => self.targets.len() == 1,
            }
    }

    pub(super) fn current(&self, engine: &Engine) -> bool {
        self.targets.values().all(|target| target.resolve(engine).is_ok())
    }

    // Keep ordinary row commands available while the session resolves a row.
    // Never substitute a different wait, or a regular action, under the pointer.
    pub(super) fn same_wait(&self, engine: &Engine, row: &TorrentRow) -> bool {
        self.wait == engine.space_wait_key(row.id, &row.info_hash)
            && (self.wait.is_none() || self.current(engine))
    }

    pub(super) fn copy_buttons(&mut self, ui: &mut Ui, allow_magnets: bool, mut keys: Option<&mut MenuKeys>) {
        let single = self.targets.len() == 1;
        for (field, icon, enabled, label) in [
            (CopyField::Name, Icon::Document, true, if single { tr("Copiar nombre") } else { tr("Copiar nombres") }),
            (CopyField::Hash, Icon::Hash, true, if single { tr("Copiar info hash") } else { tr("Copiar hashes") }),
            (CopyField::Magnet, Icon::Magnet, allow_magnets, if single { tr("Copiar enlace magnet") } else { tr("Copiar enlaces magnet") }),
        ] {
            let mut button = item(ui, icon, enabled, label, None);
            if field == CopyField::Magnet {
                button = button.on_hover_text(tr("Usa el nombre original y omite los trackers. Solo para torrents públicos."));
            }
            if keys.as_deref_mut().map_or_else(|| button.clicked(), |keys| keys.clicked(&button, enabled)) {
                self.copy = Some(field);
                ui.close();
            }
        }
    }

    pub(super) fn copy_selected(
        &self, ctx: &Context, engine: &Engine, rows: &[&TorrentRow], nav: &categories::Navigation, field: CopyField,
    ) -> Result<CopyNotice, &'static str> {
        let unavailable = match field {
            CopyField::Magnet => tr("No se copió ningún enlace. Revisa la selección y vuelve a intentarlo."),
            _ => tr("La selección ha cambiado. Vuelve a elegir las transferencias."),
        };
        let mut text = String::new();
        let mut count = 0;
        // The sort order can change while a popup is open. Use the order the
        // user sees at activation, and publish only after the full batch passes.
        for row in rows {
            let Some(target) = self.targets.get(&row.info_hash) else { continue };
            if target.id != row.id { return Err(unavailable); }
            if count > 0 { text.push('\n'); }
            match field {
                CopyField::Name if self.targets.len() == 1 => text.push_str(nav.display_name(row)),
                CopyField::Name => text.push_str(&nav.display_name(row).replace(['\r', '\n'], " ")),
                CopyField::Hash => text.push_str(&row.info_hash),
                CopyField::Magnet => {
                    let share = engine.share_transfer(target.id, &target.hash).map_err(|_| unavailable)?;
                    if share.private {
                        return Err(tr("No se copió ningún enlace. Para un torrent privado, usa «Compartir transferencia…» por separado."));
                    }
                    let magnet = share.magnet(false).map_err(|_| tr("El enlace es demasiado largo. Guarda el archivo .torrent."))?;
                    text.push_str(&magnet);
                }
            }
            count += 1;
        }
        if count == 0 || count != self.targets.len() || !self.current(engine) {
            return Err(unavailable);
        }
        ctx.copy_text(text);
        Ok(match field {
            CopyField::Name => CopyNotice::Names(count),
            CopyField::Hash => CopyNotice::Hashes(count),
            CopyField::Magnet => CopyNotice::Magnets(count),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Command {
    Files,
    Folder,
    Move,
    AddTrackers,
    EditTrackers,
    CopyLocation,
}

pub(super) fn layout(ui: &mut Ui) {
    // The queue submenu and its toolbar counterpart share this geometry.
    let height = ((ui.ctx().screen_rect().height() - 62.) / 14.).floor().clamp(21., CONTROL_HEIGHT);
    let spacing = ui.spacing_mut();
    spacing.interact_size.y = height;
    spacing.item_spacing.y = 1.;
    spacing.button_padding = vec2(9., 2.);
    spacing.icon_spacing = 9.;
    ui.set_min_width(250.);
}

// Buttons and submenus use the same native hit targets and keyboard
// handling. A fixed leading slot leaves one text edge for every command.
const GLYPH: f32 = 16.;

pub(super) fn summary(ui: &mut Ui, label: String) {
    let mut column = ui.available_rect_before_wrap();
    column.min.x += text_inset(ui);
    column.max.x -= ui.spacing().button_padding.x;
    ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| { ui.weak(label); });
    ui.separator();
}

pub(super) fn text_inset(ui: &Ui) -> f32 {
    ui.spacing().button_padding.x + GLYPH + ui.spacing().icon_spacing
}

fn glyph_slot() -> egui::Atom<'static> {
    egui::Atom::custom(egui::Id::new("transfer-icon"), vec2(GLYPH, GLYPH))
}

fn draw_glyph(ui: &Ui, slot: Rect, glyph: Icon, active: bool) {
    let colors = Palette::of(ui);
    let color = match glyph {
        Icon::Folder | Icon::Remove => colors.oxide,
        _ if active => colors.ink,
        _ => colors.secondary,
    };
    icon(ui, slot, glyph, color);
}

pub(super) fn branch<R>(
    ui: &mut Ui, glyph: Icon, title: &'static str, body: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let menu = ui.menu_button((glyph_slot(), title), body);
    let row = &menu.response;
    let center = pos2(row.rect.left() + ui.spacing().button_padding.x + GLYPH / 2., row.rect.center().y);
    draw_glyph(ui, Rect::from_center_size(center, vec2(GLYPH, GLYPH)), glyph,
        row.hovered() || row.has_focus() || menu.inner.is_some());
    menu
}

pub(super) fn command(
    ui: &mut Ui, glyph: Icon, enabled: bool, label: &'static str, shortcut: Option<&str>,
) -> egui::Response {
    labelled_command(ui, glyph, enabled, label, shortcut, egui::TextWrapMode::Extend)
}

pub(super) fn extension_search(ui: &mut Ui, label: &str) -> egui::Response {
    // Extensions come from the torrent. Keep even a very long one inside
    // the menu and expose its full value on hover and to screen readers.
    labelled_command(ui, Icon::Search, true, label, None, egui::TextWrapMode::Truncate)
        .on_hover_text(label)
}

fn labelled_command(
    ui: &mut Ui, glyph: Icon, enabled: bool, label: &str, shortcut: Option<&str>, wrap: egui::TextWrapMode,
) -> egui::Response {
    // A row can reuse the last width of its shorter group popup. Let the
    // longest command and shortcut widen it before laying out the next row.
    let mut button = egui::Button::new((glyph_slot(), label))
        .wrap_mode(wrap);
    if let Some(text) = shortcut {
        button = button.shortcut_text(match text {
            "Space" => tr("Espacio"),
            "Enter" => tr("Intro"),
            "Delete" => tr("Supr"),
            "Ctrl+Enter" => tr("Ctrl+Intro"),
            "Ctrl+Shift+S" => tr("Ctrl+Mayús+S"),
            other => other,
        });
    }
    let response = ui.add_enabled(enabled, |ui: &mut Ui| {
        let painted = button.atom_ui(ui);
        if let Some(slot) = painted.rect(egui::Id::new("transfer-icon")) {
            draw_glyph(ui, slot, glyph, painted.response.hovered() || painted.response.has_focus());
        }
        painted.response
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(label);
        if let Some(text) = shortcut {
            node.set_keyboard_shortcut(text);
        }
    });
    response
}

fn item(ui: &mut Ui, glyph: Icon, enabled: bool, label: &'static str, key: Option<(egui::Modifiers, Key)>) -> egui::Response {
    let shortcut = key.map(|(mods, key)| ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(mods, key)));
    command(ui, glyph, enabled, label, shortcut.as_deref())
}

fn keyboard_open(ui: &Ui) -> bool {
    ui.memory(|m| m.has_focus(ui.next_auto_id()))
        && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space))
}

/// Keep focus in an open command list, even while the engine refreshes its enabled rows.
pub(super) struct MenuKeys {
    focus: Option<egui::Id>,
    commands: Vec<egui::Id>,
    refocus: bool,
    suppress: bool,
    activated: bool,
}

impl MenuKeys {
    pub(super) fn new(ui: &Ui, opening: bool) -> Self {
        let repeat = ui.input(|i| i.events.iter().any(|event| matches!(event,
            egui::Event::Key { key: Key::Enter | Key::Space, pressed: true, repeat: true, .. }
        )));
        Self {
            focus: ui.memory(|m| m.focused()),
            commands: Vec::with_capacity(10),
            refocus: opening,
            suppress: opening || repeat,
            activated: false,
        }
    }

    pub(super) fn clicked(&mut self, button: &egui::Response, enabled: bool) -> bool {
        // The first sizing pass disables even the actions available to the user.
        if enabled {
            self.commands.push(button.id);
        } else if self.focus == Some(button.id) {
            self.refocus = true;
        }
        let clicked = enabled && !self.suppress && button.clicked();
        self.activated |= clicked;
        clicked
    }

    pub(super) fn finish(self, ui: &Ui) {
        use egui::Modifiers;
        if self.activated || self.commands.is_empty() { return; }
        let target = if self.refocus {
            self.commands[0]
        } else {
            let Some(index) = self.commands.iter().position(|&id| Some(id) == self.focus) else { return };
            let length = self.commands.len();
            let next = ui.input_mut(|input| {
                let mut take = |mods: Modifiers, key| {
                    input.events.iter().any(|event| matches!(event,
                        egui::Event::Key { key: k, modifiers, pressed: true, .. }
                            if *k == key && modifiers.matches_exact(mods)))
                        && input.consume_key(mods, key)
                };
                if take(Modifiers::SHIFT, Key::Tab) || take(Modifiers::NONE, Key::ArrowUp) {
                    (index + length - 1) % length
                } else if take(Modifiers::NONE, Key::Tab) || take(Modifiers::NONE, Key::ArrowDown) {
                    (index + 1) % length
                } else if take(Modifiers::NONE, Key::Home) {
                    0
                } else if take(Modifiers::NONE, Key::End) {
                    length - 1
                } else {
                    index
                }
            });
            self.commands[next]
        };
        if ui.memory(|m| !m.has_focus(target) || !m.had_focus_last_frame(target)) {
            ui.memory_mut(|m| m.request_focus(target));
            // egui installs the focus filter only after a full pass with the same ID.
            ui.ctx().request_discard("Keep navigation inside the open transfer menu");
        } else {
            ui.memory_mut(|m| m.set_focus_lock_filter(target, egui::EventFilter {
                tab: true, vertical_arrows: true, horizontal_arrows: true, ..Default::default()
            }));
        }
    }
}

pub(super) fn submenu(ui: &mut Ui, glyph: Icon, title: &'static str, contents: impl FnOnce(&mut Ui, bool)) {
    let enter = ui.next_auto_id().with("enter-transfer-submenu");
    if keyboard_open(ui) {
        ui.data_mut(|d| d.insert_temp(enter, true));
    }
    let menu = branch(ui, glyph, title, |ui| {
        layout(ui);
        let focus = ui.data_mut(|d| d.remove_temp::<bool>(enter)).unwrap_or(false);
        contents(ui, focus);
    });
    if menu.inner.is_none() {
        ui.data_mut(|d| d.remove::<bool>(enter));
    }
}

fn inspect(ui: &mut Ui) -> Option<RowAction> {
    let mut selected = None;
    submenu(ui, Icon::Details, tr("Ver detalles"), |ui, focus| {
        let mut keys = MenuKeys::new(ui, focus);
        for (tab, glyph, label) in [
            (Tab::Files, Icon::Document, tr("Archivos")),
            (Tab::Peers, Icon::Peers, tr("Pares")),
            (Tab::Trackers, Icon::Connection, tr("Trackers")),
            (Tab::Pieces(None), Icon::Pieces, tr("Piezas")),
        ] {
            let button = item(ui, glyph, true, label, None);
            if keys.clicked(&button, true) {
                selected = Some(RowAction::Inspect(tab));
                ui.close();
            }
        }
        keys.finish(ui);
    });
    selected
}

fn advanced(ui: &mut Ui, row: &TorrentRow, detail: Option<&Detail>, enabled: bool, can_check: bool, menu: &mut OpenMenu) -> Option<RowAction> {
    let mut selected = None;
    submenu(ui, Icon::Settings, tr("Opciones avanzadas"), |ui, focus| {
        let mut keys = MenuKeys::new(ui, focus);
        let ready = detail.is_some();
        let can_move = folder_available(row, detail) && detail.is_some_and(|d| d.folder.pending_path.is_none());
        for (action, glyph, enabled, label) in [
            (RowAction::Advanced(Command::Move), Icon::MoveFolder, can_move, tr("Mover descarga…")),
            (RowAction::RecoverFromFolder, Icon::Drive, can_check && ready, tr("Recuperar desde otra carpeta…")),
            (RowAction::Advanced(Command::AddTrackers), Icon::Plus, ready, tr("Añadir trackers…")),
            (RowAction::Advanced(Command::EditTrackers), Icon::Connection, ready, tr("Editar trackers…")),
            (RowAction::Advanced(Command::CopyLocation), Icon::Copy, ready, tr("Copiar ubicación")),
        ] {
            if matches!(action, RowAction::Advanced(Command::AddTrackers | Command::CopyLocation)) {
                ui.separator();
            }
            let button = item(ui, glyph, enabled, label, None);
            if keys.clicked(&button, enabled) {
                selected = Some(action);
                ui.close();
            }
        }
        menu.copy_buttons(ui, enabled, Some(&mut keys));
        ui.separator();
        let rename = item(ui, Icon::Edit, enabled, tr("Cambiar nombre en la biblioteca…"), Some((egui::Modifiers::NONE, Key::F2)));
        if keys.clicked(&rename, enabled) {
            selected = Some(RowAction::Rename);
            ui.close();
        }
        keys.finish(ui);
    });
    selected
}

fn folder_available(row: &TorrentRow, detail: Option<&Detail>) -> bool {
    detail.is_some_and(|d| d.folder.pending_relink.is_none())
        && row.issue_kind() != Some(crate::diagnostics::IssueKind::DriveUnavailable)
}

impl LibraryUi {
    pub(super) fn single_menu(
        &self, ui: &mut Ui, engine: &crate::engine::Engine, row: &TorrentRow,
        place: Option<queue::Moves>, focus: bool, category: &mut Option<navigation::NavAction>, menu: &mut OpenMenu,
    ) -> Option<RowAction> {
        use egui::Modifiers as Mods;
        // Twelve regular commands, two possible queue entries and one
        // verification control. Leave space for dividers and both borders.
        let slots = if place.is_some() && can_download_now(row) { 15. } else { 14. };
        ui.spacing_mut().interact_size.y =
            ((ui.ctx().screen_rect().height() - 68.) / slots).floor().clamp(21., CONTROL_HEIGHT);
        let detail = self.detail.as_ref().filter(|d| d.id == row.id && d.hash == row.info_hash);
        let can_play = detail.is_none() || self.explorer.has_media(&row.info_hash);
        let enabled = !self.busy && !self.removing.contains(&row.info_hash);
        let mut action = None;
        let (glyph, label) = primary_control(row.transfer_state(), menu.wait);
        let source = menu.targets.get(&row.info_hash).map(|target| target.source.as_ptr());
        let toggle = ui.push_id((source, label, menu.wait), |ui| {
            item(ui, glyph, enabled, label, Some((Mods::NONE, Key::Space)))
        }).inner;
        if focus && toggle.enabled() {
            toggle.request_focus();
        }
        if toggle.clicked() && menu.current(engine) {
            action = Some(menu.wait.map_or(RowAction::Toggle, RowAction::CancelWait));
        }
        if item(ui, Icon::Video, can_play && enabled, tr("Reproducir"), Some((Mods::NONE, Key::Enter))).clicked() {
            action = Some(RowAction::Play);
        }
        if item(ui, Icon::Bookmark, can_play && enabled, tr("Escenas guardadas…"), None).clicked() {
            action = Some(RowAction::Scenes);
        }
        ui.separator();
        // Keep both commands in place while details arrive. Never borrow
        // the folder from a previous selection during a slow refresh.
        let ready = detail.filter(|d| enabled && menu.targets.get(&row.info_hash)
            .is_some_and(|target| target.same_instance(&d.transfer_target())));
        let folder = item(ui, Icon::Folder, folder_available(row, ready),
            tr("Abrir carpeta de descarga"), Some((Mods::COMMAND, Key::Enter)));
        if let Some(detail) = ready {
            let path = detail.folder.path.display().to_string();
            ui.ctx().accesskit_node_builder(folder.id, |n| n.set_description(path.as_str()));
            if folder.on_hover_text(path).clicked() && menu.current(engine) {
                action = Some(RowAction::Advanced(Command::Folder));
            }
        }
        if item(ui, Icon::Files, ready.is_some(), tr("Elegir archivos…"), None).clicked()
            && menu.current(engine)
        {
            action = Some(RowAction::Advanced(Command::Files));
        }
        if let Some(tab) = inspect(ui) {
            action = Some(tab);
        }
        ui.separator();
        if menu.wait.is_none() && place.is_some() && can_download_now(row) {
            let preview = engine.queue_promotion(row.id, &row.info_hash)
                .filter(|_| enabled && menu.current(engine));
            if let Some(command) = menu.download_now.show(ui, preview, &self.nav, &self.removing, |ui, ready| {
                item(ui, Icon::Download, ready, tr("Descargar ahora"), None)
            }) {
                action = Some(RowAction::Queue(command));
            }
        } else {
            ui.skip_ahead_auto_ids(1);
        }
        if let Some(direction) = queue::order_submenu(ui, place)
            && menu.current(engine)
        {
            action = Some(RowAction::Queue(queue::Command::Reorder(direction)));
        }
        if let Some(edit) = self.nav.assignment_menu(ui, &[row.info_hash.as_str()]) {
            *category = Some(edit);
        }
        if item(ui, Icon::Speed, enabled, tr("Límites de velocidad…"), None).clicked() {
            action = Some(RowAction::SpeedLimits);
        }
        let can_check = enabled && self.verification.can_start(row);
        if let Some(command) = advanced(ui, row, ready, enabled, can_check, menu) {
            action = Some(command);
        }
        ui.separator();
        self.verification.control_menu(ui, row);
        if item(ui, Icon::Verify, can_check, tr("Verificar datos locales"), Some((Mods::COMMAND, Key::R))).clicked() {
            action = Some(RowAction::Verify);
        }
        if item(ui, Icon::Share, enabled, tr("Compartir transferencia…"), Some((Mods::COMMAND | Mods::SHIFT, Key::S))).clicked() {
            action = Some(RowAction::Share);
        }
        ui.separator();
        if item(ui, Icon::Remove, enabled, tr("Quitar transferencia…"), Some((Mods::NONE, Key::Delete))).clicked() {
            action = Some(RowAction::Remove);
        }
        if action.is_some() {
            ui.close();
        }
        action
    }

    // Ctrl+Enter can arrive while the first inspector snapshot is still
    // loading. Only the transfer identity is needed to look up its folder.
    fn folder_before_details(&self, engine: &Engine) -> Option<TransferTarget> {
        if self.busy || self.detail.is_some() || self.transfers.hashes.len() != 1 { return None; }
        let row = self.rows.iter().find(|r| Some(r.id) == self.selected)?;
        if !self.transfers.hashes.contains(&row.info_hash) || self.removing.contains(&row.info_hash)
            || row.issue_kind() == Some(crate::diagnostics::IssueKind::DriveUnavailable)
        {
            return None;
        }
        Some(engine.transfer_target(row.id, &row.info_hash))
    }

    pub(super) fn advanced_command(&mut self, ctx: &Context, desktop: &Arc<Desktop>, command: Command) {
        use inspector::Action;
        if command == Command::CopyLocation {
            self.copy_notice = None;
        }
        if command == Command::Folder && let Some(target) = self.folder_before_details(&desktop.engine) {
            self.open_folder(ctx, desktop, target, inspector::FolderLocation::Download(String::new()));
            return;
        }
        let Some(detail) = self.detail.as_ref().filter(|d| self.selected == Some(d.id)) else { return };
        if let Err(error) = detail.transfer_target().resolve(&desktop.engine) {
            self.error = Some(crate::message(error));
            self.last_read = None;
            return;
        }
        let action = match command {
            Command::Files => Action::EditFiles(None),
            Command::Folder => {
                // Ctrl+Enter goes through the same availability check as
                // the pointer, including a disconnected or relinking drive.
                let Some(row) = self.rows.iter().find(|row| {
                    row.id == detail.id && row.info_hash == detail.hash
                }) else { return };
                if self.busy || self.removing.contains(&detail.hash) || !folder_available(row, Some(detail)) {
                    return;
                }
                Action::Folder(String::new())
            }
            Command::Move => Action::Move,
            Command::AddTrackers => Action::AddTrackers,
            Command::EditTrackers => Action::EditTrackers(None),
            Command::CopyLocation => {
                ctx.copy_text(detail.folder.path.display().to_string());
                self.copy_notice = Some(CopyNotice::Location.timed(ctx));
                return;
            }
        };
        self.inspector_action(ctx, desktop, action, false, &[], None);
    }
}
