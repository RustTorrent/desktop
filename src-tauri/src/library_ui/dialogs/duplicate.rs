use super::*;
use crate::engine::DuplicateImport;

pub(in crate::library_ui) struct Review {
    pub(super) transfer: DuplicateImport,
    endpoints: Vec<String>,
    selected: Vec<bool>,
    query: String,
    visible: Vec<usize>,
    pending: usize,
    reset_scroll: bool,
    // Original candidate, filtered position and native checkbox identity in the last frame.
    focused_row: Option<(usize, usize, egui::Id)>,
}

const SHORT_LIST: usize = 5;

impl Dialog {
    pub(in crate::library_ui) fn duplicate(transfer: DuplicateImport) -> Self {
        let mut endpoints: Vec<_> = transfer.endpoints().collect();
        let mut origins = std::collections::HashMap::<String, Vec<usize>>::new();
        for (index, endpoint) in endpoints.iter().enumerate() {
            origins.entry(endpoint.clone()).or_default().push(index);
        }
        for (origin, indices) in origins.into_iter().filter(|(_, positions)| positions.len() > 1) {
            for (i, &index) in indices.iter().enumerate() {
                endpoints[index] = format!("{origin} ({}/{})", i + 1, indices.len());
            }
        }
        let selected = (0..endpoints.len()).map(|i| i < transfer.available_slots).collect();
        let pending = endpoints.len();
        Self::Duplicate(Review {
            transfer, endpoints, selected, query: String::new(),
            visible: (0..pending).collect(), pending, reset_scroll: false, focused_row: None,
        })
    }

    pub(in crate::library_ui) async fn review_import(
        desktop: &Desktop, bytes: Vec<u8>, peers: Vec<SocketAddr>, view: ViewPrefs,
        category: Option<String>,
    ) -> Result<Change, String> {
        let torrent = crate::imports::parse_torrent(&bytes)?;
        if let Some(id) = desktop.engine.missing_metainfo_id(torrent.info_hash) {
            let result = desktop.engine.repair_metainfo(id, torrent.info_hash, bytes).await.map_err(crate::message)?;
            return Ok(Change::Imported { torrent: result, play: None, destination: None, space_wait_error: None });
        }
        if let Some(transfer) = desktop.engine.duplicate_metadata(&torrent) {
            return Ok(Change::Present(Self::duplicate(transfer)));
        }
        let preview = crate::imports::preview_metadata(torrent)?;
        let form = Import::from_preview(preview, bytes, peers, view, &desktop.state_dir);
        Ok(Change::Present(Self::Import(form.in_category(category))))
    }
}

impl Review {
    fn tracker_action(&self) -> Option<&'static str> {
        (self.pending > 0).then(|| if self.transfer.available_slots == 0 {
            tr("Editar trackers…")
        } else {
            tr("Añadir trackers")
        })
    }

    // Use the rendered translation to decide whether the footer really needs
    // another row. The preferred width of Cancel is flexible down to its label.
    pub(super) fn footer_layout(&self, ui: &Ui) -> (f32, bool) {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let width = |label: &str, minimum: f32| {
            let size = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), ui.visuals().text_color()).size();
            (size.x + 2. * ui.spacing().button_padding.x).ceil().max(minimum)
        };
        let gap = ui.spacing().item_spacing.x;
        let primary = width(tr("Ver transferencia"), 88.);
        let secondary = self.tracker_action().map_or(0., |label| width(label, 88.) + gap);
        let room = ui.available_width() - primary - secondary - gap - 2.;
        let min_cancel = width(tr("Cancelar"), 56.);
        if room < min_cancel && secondary > 0. {
            (88., true)
        } else {
            (room.min(88.).max(min_cancel), false)
        }
    }

    pub(super) fn refresh(&mut self, engine: &crate::engine::Engine) -> bool {
        match engine.refresh_duplicate(&mut self.transfer) {
            Ok(true) => {
                for (index, checked) in self.selected.iter_mut().enumerate() {
                    if self.transfer.already_present(index) { *checked = false; }
                }
                self.filter();
                true
            }
            Ok(false) => true,
            Err(_) => false,
        }
    }

    fn filter(&mut self) {
        let query = self.query.to_ascii_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        self.pending = 0;
        self.visible.clear();
        for (index, endpoint) in self.endpoints.iter().enumerate() {
            if self.transfer.already_present(index) { continue; }
            self.pending += 1;
            // Only the origin and its visible ordinal take part in the search.
            if words.is_empty() || {
                let label = endpoint.to_ascii_lowercase();
                words.iter().all(|word| label.contains(word))
            } {
                self.visible.push(index);
            }
        }
    }

    fn checked(&self) -> usize {
        self.selected.iter().filter(|&&checked| checked).count()
    }

    fn can_add(&self) -> bool {
        (1..=self.transfer.available_slots).contains(&self.checked())
    }

    fn set_visible(&mut self, mark: bool) {
        let mut slots = self.transfer.available_slots.saturating_sub(self.checked());
        for &index in &self.visible {
            if !mark {
                self.selected[index] = false;
            } else if !self.selected[index] {
                if slots == 0 { break; }
                self.selected[index] = true;
                slots -= 1;
            }
        }
    }

    fn search_id(ctx: &Context) -> egui::Id {
        egui::Id::new(("buscar-trackers-del-duplicado", ctx.viewport_id()))
    }

    pub(super) fn escape_search(&mut self, ctx: &Context) -> bool {
        if self.query.is_empty() { return false; }
        self.query.clear();
        self.filter();
        self.reset_scroll = true;
        if self.pending > 0 {
            let id = Self::search_id(ctx);
            ctx.memory_mut(|m| m.request_focus(id));
        }
        true
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                menu_control(ui, tr("Seleccionar"), |ui| {
                    let has_room = self.checked() < self.transfer.available_slots;
                    for (mark, label) in [(true, tr("Marcar los trackers visibles")), (false, tr("Desmarcar los trackers visibles"))] {
                        let enabled = (!mark || has_room) && self.visible.iter().any(|&i| self.selected[i] != mark);
                        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                            self.set_visible(mark);
                            ui.close();
                        }
                    }
                });
                let id = Self::search_id(ui.ctx());
                if ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx())
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F))
                {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                if search_field(ui, id, &mut self.query, ui.available_width(), tr("Buscar un tracker")).changed() {
                    self.filter();
                    self.reset_scroll = true;
                }
            });
        });
    }

    pub(super) fn window_height(&self) -> f32 {
        let details = 27. + if self.transfer.location.pending_path.is_some() { 25. } else { 0. };
        if self.endpoints.is_empty() {
            return details + if self.transfer.private || self.transfer.metadata_pending { 190. } else { 166. };
        }
        if self.pending == 0 { return details + 190.; }
        let capacity_hint = self.pending > self.transfer.available_slots || self.transfer.truncated;
        if self.endpoints.len() > SHORT_LIST {
            // The filter is a full-height control. The checkboxes below it are text rows.
            let rows = self.visible.len().clamp(2, 6);
            return details + 198. + CONTROL_HEIGHT + 7. + 22. * rows as f32 + if capacity_hint { 18. } else { 0. };
        }
        details + 198. + CONTROL_HEIGHT * self.pending as f32 + if capacity_hint { 27. } else { 0. }
    }

    /// Returns true to focus Show transfer when the last usable checkbox disappears.
    pub(super) fn controls(&mut self, ui: &mut Ui, rows: &[TorrentRow], live: bool, body_height: f32) -> bool {
        let top = ui.next_widget_position().y;
        let previous = self.focused_row.take()
            .filter(|(_, _, id)| ui.memory(|memory| memory.has_focus(*id)));
        let row = rows.iter().find(|r| live && r.id == self.transfer.id && r.info_hash == self.transfer.hash);
        ui.horizontal(|ui| {
            let state = row.map(status);
            let width = state.map_or(ui.available_width(), |state| {
                let font = egui::TextStyle::Body.resolve(ui.style());
                let text = ui.painter().layout_no_wrap(state.to_owned(), font, Palette::of(ui).secondary);
                (ui.available_width() - text.size().x - ui.spacing().item_spacing.x).max(24.)
            });
            ui.allocate_ui_with_layout(vec2(width, ui.text_style_height(&egui::TextStyle::Body)),
                Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(width);
                    ui.add(egui::Label::new(RichText::new(&self.transfer.name).strong()).truncate())
                        .on_hover_text(&self.transfer.name);
                });
            if let Some(state) = state { ui.weak(state); }
        });
        if !live {
            ui.weak(tr("La transferencia ya no está en la biblioteca."));
            return false;
        }
        if let Some(files) = &self.transfer.files {
            let count = tf("{0} de {1} archivos seleccionados", &[&files.selected_count(), &files.total]);
            let progress = match files.verified {
                Some(done) => tf("{0} de {1} verificados", &[&bytes(done), &bytes(files.bytes)]),
                None => format!("{} · {}", bytes(files.bytes), tr("Sin verificar")),
            };
            ui.weak(format!("{count}  ·  {progress}"));
        }
        let location = &self.transfer.location;
        let path_row = |ui: &mut Ui, title: &str, path: &std::path::Path| {
            ui.horizontal(|ui| {
                ui.weak(title);
                copyable_download_path(ui, path, Some(title), Palette::of(ui).ink);
            });
        };
        ui.add_space(3.);
        path_row(ui, tr("Ubicación actual"), &location.path);
        if let Some(next) = &location.pending_path {
            use crate::folders::RelinkMode;
            let title = match (location.move_error.is_some(), location.pending_relink) {
                (true, _) => "Destino pendiente de revisión",
                (false, Some(RelinkMode::UseFolder)) => "Usar al reiniciar",
                (false, Some(RelinkMode::RestoreOriginal)) => "Restaurar al reiniciar",
                (false, None) => "Trasladar al reiniciar",
            };
            path_row(ui, tr(title), next);
        }
        let count = self.pending;
        if self.transfer.private || self.transfer.metadata_pending {
            let hint = if self.transfer.metadata_pending {
                "Se podrán revisar los trackers cuando lleguen los metadatos."
            } else {
                "Torrent privado. Puedes editar sus trackers desde la transferencia."
            };
            ui.label(tr(hint));
        }
        if count == 0 {
            if !self.endpoints.is_empty() {
                ui.weak(tr("Todos estos trackers ya están en la transferencia."));
            }
            return previous.is_some();
        }
        ui.add_space(5.);
        ui.separator();
        ui.strong(if count == 1 { tr("1 tracker nuevo").to_owned() }
            else { tf("{0} trackers nuevos", &[&count]) });
        if self.endpoints.len() > SHORT_LIST { self.toolbar(ui); }
        let mut checked = self.checked();
        let line = ui.spacing().interact_size.y.max(21.);
        let mut focus_view = false;
        let mut restore = None;
        if let Some((index, old_position, _)) = previous {
            match self.visible.binary_search(&index) {
                Ok(position) if self.selected[index] || checked < self.transfer.available_slots => {
                    if position != old_position { restore = Some((index, position)); }
                }
                _ if self.endpoints.len() > SHORT_LIST => {
                    let id = Self::search_id(ui.ctx());
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
                _ => focus_view = true,
            }
        }
        let mut scroll = ScrollArea::vertical().id_salt("trackers-del-duplicado");
        if std::mem::take(&mut self.reset_scroll) { scroll = scroll.vertical_scroll_offset(0.); }
        if self.visible.is_empty() {
            ui.weak(tr("Ningún tracker coincide"));
        } else {
            let height = (body_height - (ui.next_widget_position().y - top) - 48.).max(line);
            let height = if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
                height.min(7. * (line + ui.spacing().item_spacing.y))
            } else { height };
            if let Some((_, position)) = restore {
                let y = position as f32 * (line + ui.spacing().item_spacing.y);
                let id = ui.make_persistent_id(egui::Id::new("trackers-del-duplicado"));
                let offset = egui::scroll_area::State::load(ui.ctx(), id).unwrap_or_default().offset.y;
                scroll = scroll.vertical_scroll_offset(offset.clamp((y + line - height).max(0.), y));
            }
            scroll.max_height(height).show_rows(ui, line, self.visible.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                // show_rows reserves one automatic ID per preceding visible row. Also
                // reserve IDs for filtered-out candidates so surviving UIA nodes stay stable.
                let mut logical_row = range.start;
                for position in range {
                    let index = self.visible[position];
                    ui.skip_ahead_auto_ids(index - logical_row);
                    logical_row = index + 1;
                    let selected = &mut self.selected[index];
                    let enabled = *selected || checked < self.transfer.available_slots;
                    let label = self.endpoints[index].as_str();
                    let response = ui.push_id(index, |ui| {
                        ui.add_enabled(enabled, egui::Checkbox::new(selected, label))
                    }).inner;
                    if restore.is_some_and(|(old, _)| old == index) { response.request_focus(); }
                    if response.has_focus() { self.focused_row = Some((index, position, response.id)); }
                    if response.changed() {
                        if *selected { checked += 1; } else { checked -= 1; }
                    }
                    if response.gained_focus() { response.scroll_to_me(None); }
                    response.on_hover_text(label);
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            let oversubscribed = checked > self.transfer.available_slots;
            let summary = if oversubscribed { "Marcados {0} de {1}" } else { "Añadirás {0} de {1}" };
            ui.weak(tf(summary, &[&checked, &count]));
            if !self.query.trim().is_empty() {
                ui.weak(if self.visible.len() == 1 { tr("1 coincidencia").to_owned() }
                    else { tf("{0} coincidencias", &[&self.visible.len()]) });
            }
            if self.transfer.available_slots == 0 {
                ui.weak(tr("Esta transferencia ya tiene 256 trackers."));
            } else if oversubscribed {
                ui.weak(tr("Hay más trackers marcados que plazas disponibles."));
            } else if count > self.transfer.available_slots {
                ui.weak(tf("Hasta {0} más antes del límite de 256.", &[&self.transfer.available_slots]));
            }
            if self.transfer.truncated {
                ui.weak(tr("Se muestran las primeras 256 direcciones nuevas."));
            }
        });
        focus_view
    }
}

impl LibraryUi {
    pub(in crate::library_ui) fn open_existing_transfer(
        &mut self, ctx: &Context, desktop: &Desktop, transfer: &DuplicateImport, tab: Tab,
    ) -> bool {
        if let Err(error) = desktop.engine.check_duplicate(transfer) {
            self.error = Some(crate::message(error));
            return false;
        }
        if self.removing.contains(&transfer.hash) {
            self.error = Some(tr("La transferencia ya no está en la biblioteca.").to_owned());
            return false;
        }
        if !self.rows.iter().any(|row| row.id == transfer.id && row.info_hash == transfer.hash) {
            // Shell activation can arrive before the first library snapshot.
            self.rows = desktop.engine.list();
        }
        self.reveal_transfer(&transfer.hash);
        self.recovery_view.prefer_content();
        self.tab = tab;
        self.last_read = None;
        crate::reveal_library_window(ctx);
        true
    }

    pub(super) fn duplicate_footer(
        &mut self, ui: &mut Ui, desktop: &Arc<Desktop>, review: &Review,
        live: bool, opening: bool, can_cancel: bool,
    ) -> bool {
        let allowed = live && !self.busy;
        let full = review.transfer.available_slots == 0 && review.pending > 0;
        let mut add = false;
        let mut open = false;
        let mut edit = false;
        let mut canceled = false;
        let (cancel_width, split) = review.footer_layout(ui);
        let size = vec2(ui.available_width(), CONTROL_HEIGHT);
        let layout = Layout::right_to_left(Align::Center);
        let mut tracker_button = |ui: &mut Ui| {
            if let Some(label) = review.tracker_action() {
                let enabled = allowed && (full || review.can_add());
                let clicked = ui.add_enabled(enabled, egui::Button::new(label).min_size(vec2(88., CONTROL_HEIGHT))).clicked();
                edit = clicked && full;
                add = clicked && !full;
            }
        };
        if split {
            ui.allocate_ui_with_layout(size, layout, &mut tracker_button);
        }
        ui.allocate_ui_with_layout(size, layout, |ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            let view = primary_button(ui, tr("Ver transferencia"), allowed);
            if opening && allowed { view.request_focus(); }
            open = view.clicked();
            if !split { tracker_button(ui); }
            canceled = ui.add_enabled(can_cancel, egui::Button::new(tr("Cancelar")).min_size(vec2(cancel_width, CONTROL_HEIGHT))).clicked();
        });
        if open {
            return self.open_existing_transfer(ui.ctx(), desktop, &review.transfer, Tab::Files);
        }
        if add || edit {
            let worker = desktop.clone();
            let transfer = review.transfer.clone();
            let indices: Vec<_> = review.selected.iter().enumerate()
                .filter_map(|(i, &selected)| selected.then_some(i)).collect();
            self.run(ui.ctx(), desktop, async move {
                if edit {
                    let handle = worker.engine.duplicate_handle(&transfer).map_err(crate::message)?;
                    let trackers = crate::engine::Engine::trackers_for(&handle).map_err(crate::message)?;
                    return Ok(Change::Present(Dialog::Trackers {
                        target: crate::engine::TransferTarget::from_handle(&handle),
                        title: transfer.name,
                        editor: TrackerEditor::new(&trackers, None),
                    }));
                }
                worker.engine.merge_duplicate_trackers(&transfer, &indices).await.map_err(crate::message)?;
                Ok(Change::RevealDuplicate(transfer, Tab::Trackers))
            });
        }
        canceled
    }
}

#[cfg(test)]
#[path = "duplicate/review_tests.rs"]
mod review_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn duplicate_review_keeps_secrets_out_of_labels_and_reveals_the_original_from_a_filtered_library()
        -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let bytes = b"d4:infod6:lengthi1e4:name8:clip.avi12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let id = desktop.engine.import_prepared(bytes.to_vec(), None, vec![], true, None).await?.id;
        let hash = desktop.engine.handle(id)?.info_hash().as_string();
        let original: Vec<_> = (0..255).map(|i| format!("http://127.0.0.1:1/old/{i}")).collect();
        desktop.engine.set_tracker_list(id, vec![], original.clone()).await?;
        let magnet = format!(
            "magnet:?xt=urn:btih:{hash}&dn=Changed&tr=http://127.0.0.1:2/first-secret&tr=http://127.0.0.1:2/second-secret"
        );
        let transfer = desktop.engine.duplicate_magnet(&magnet).unwrap();
        let Dialog::Duplicate(review) = Dialog::duplicate(transfer) else { unreachable!() };
        assert_eq!(review.transfer.name, "clip.avi");
        assert_eq!(review.selected, [true, false]);
        assert_eq!(review.endpoints, ["http://127.0.0.1:2 (1/2)", "http://127.0.0.1:2 (2/2)"]);

        // A shell activation can arrive before a new transfer appears in the first snapshot.
        library.rows.clear();
        library.nav.scope = categories::Scope::Category("Elsewhere".into());
        library.search = "hidden".into();
        let ctx = Context::default();
        assert!(library.open_existing_transfer(&ctx, &desktop, &review.transfer, Tab::Files));
        assert_eq!(library.selected, Some(id));
        assert!(library.transfers.hashes.contains(&hash));
        assert_eq!(library.notice_row.as_deref(), Some(hash.as_str()));
        assert_eq!(library.nav.scope, categories::Scope::default());
        assert!(library.search.is_empty());
        assert_eq!(desktop.engine.tracker_list(id)?.urls, original);

        library.nav.scope = categories::Scope::State(Filter::Paused);
        library.search = "CLIP".into();
        assert!(library.open_existing_transfer(&ctx, &desktop, &review.transfer, Tab::Trackers));
        assert!(library.tab == Tab::Trackers);
        assert_eq!(library.nav.scope, categories::Scope::State(Filter::Paused));
        assert_eq!(library.search, "CLIP");
        Ok(())
    }
}
