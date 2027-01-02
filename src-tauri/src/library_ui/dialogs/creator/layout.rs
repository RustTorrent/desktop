use super::*;

fn width(ui: &Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.painter().layout_no_wrap(text.to_owned(), font, ui.visuals().text_color()).size().x.ceil()
}

fn button(ui: &mut Ui, label: &str, min: f32) -> egui::Response {
    ui.add(egui::Button::new(label).min_size(vec2(min, CONTROL_HEIGHT)))
}

fn length_label(size: u32) -> String {
    let (count, unit) = if size >= 1 << 20 { (size >> 20, tr("MiB")) } else { (size >> 10, tr("KiB")) };
    format!("{count} {unit}")
}

fn file_count(n: usize) -> String {
    if n == 1 { tr("1 archivo").to_owned() } else { tf("{0} archivos", &[&n]) }
}

impl Creator {
    pub(in crate::library_ui::dialogs) fn show(
        &mut self, ui: &mut Ui, desktop: &Arc<Desktop>, opening: bool, can_close: bool,
    ) -> bool {
        self.poll(ui.ctx());
        ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        ui.spacing_mut().item_spacing.y = 7.;
        let detached = ui.ctx().viewport_id() != egui::ViewportId::ROOT;
        let height = if detached {
            ui.available_height()
        } else {
            (ui.ctx().screen_rect().height() - 116.).min(361.)
        };
        let body = (height - 54.).max(60.);
        let size = vec2(ui.available_width(), body);
        ui.push_id(("create-torrent", self.id), |ui| {
            if self.publish.is_some() {
                self.review(ui, desktop, body);
                return false;
            }
            ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(size);
                ui.add_enabled_ui(self.work.is_none(), |ui| {
                    if self.preview {
                        self.inventory(ui, body);
                    } else if body < 236. {
                        ScrollArea::vertical().max_height(body).auto_shrink([false, false])
                            .show(ui, |ui| self.form(ui, desktop, opening, 250.));
                    } else {
                        self.form(ui, desktop, opening, body);
                    }
                });
            });
            ui.separator();
            self.footer(ui, desktop, can_close)
        }).inner
    }

    fn form(&mut self, ui: &mut Ui, desktop: &Desktop, opening: bool, height: f32) {
        let end = ui.next_widget_position().y + height;
        let colors = Palette::of(ui);
        let gap = ui.spacing().item_spacing.x;
        let source_width = [tr("Archivo…"), tr("Carpeta…")].iter()
            .map(|text| width(ui, text) + TEXT_BUTTON_INSET * 2.).fold(90., f32::max);
        let available = ui.available_width();
        ui.allocate_ui_with_layout(vec2(available, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            let name = self.plan.as_ref().map_or(tr("Elige el contenido"), |plan| plan.name.as_str());
            let column = ui.available_width() - 2. * (source_width + gap);
            ui.allocate_ui_with_layout(vec2(column, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(column);
                if let Some(plan) = &self.plan {
                    let (rect, _) = ui.allocate_exact_size(vec2(17., 20.), Sense::hover());
                    icon(ui, rect, if plan.directory { Icon::Folder } else { Icon::Document }, colors.oxide);
                }
                let label = ui.add(egui::Label::new(RichText::new(name).size(15.).strong()).truncate());
                if let Some(plan) = &self.plan { label.on_hover_text(plan.source.display().to_string()); }
            });
            let pick = button(ui, tr("Archivo…"), source_width);
            if opening { pick.request_focus(); }
            if pick.clicked() { self.work = Some(Job::inspect(ui.ctx(), desktop, false)); }
            if button(ui, tr("Carpeta…"), source_width).clicked() {
                self.work = Some(Job::inspect(ui.ctx(), desktop, true));
            }
        });
        ui.allocate_ui_with_layout(vec2(available, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            if let Some(plan) = self.plan.as_ref() {
                let count = file_count(plan.files().len());
                let mut summary = format!("{count}   ·   {}", bytes(plan.total));
                if plan.skipped > 0 {
                    summary.push_str("   ·   ");
                    summary.push_str(&tf("Ocultos omitidos · {0}", &[&plan.skipped]));
                }
                let review = tr("Ver archivos…");
                let space = available - gap - width(ui, review) - TEXT_BUTTON_INSET * 2.;
                ui.allocate_ui_with_layout(vec2(space, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(space);
                    ui.add(egui::Label::new(RichText::new(&summary).color(colors.secondary)).truncate())
                        .on_hover_text(&summary);
                });
                if button(ui, review, 0.).clicked() {
                    self.filter.clear();
                    self.visible.clear();
                    self.reset_scroll = true;
                    self.preview = true;
                }
            } else {
                ui.add(egui::Label::new(RichText::new(tr("Solo se guarda el .torrent. Los archivos se quedan en tu equipo."))
                    .color(colors.secondary)).wrap());
            }
        });
        ui.separator();
        let prior = (self.piece, self.private);
        ui.allocate_ui_with_layout(vec2(available, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            let label = tr("Tamaño de pieza");
            ui.label(label);
            let auto = tr("Automático");
            let choice = self.piece.map(length_label).unwrap_or_else(|| auto.to_owned());
            let chooser_width = (width(ui, auto) + 50.).max(142.);
            choice_field(ui, "piece-size", label, choice, chooser_width, 10., |ui| {
                if ui.selectable_value(&mut self.piece, None, auto).clicked() { ui.close(); }
                for bits in 14..=24 {
                    let size = 1_u32 << bits;
                    if ui.selectable_value(&mut self.piece, Some(size), length_label(size)).clicked() { ui.close(); }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(&mut self.private, tr("Torrent privado"))
                    .on_hover_text(tr("Los pares se descubren a través del tracker. No cifra los archivos."));
            });
        });
        if prior != (self.piece, self.private) { self.edited(); }
        let detail = if let Some(plan) = &self.plan {
            let length = self.piece.unwrap_or_else(|| plan.piece_length());
            let count = plan.total.div_ceil(length as u64);
            let number = if count == 1 { tr("1 pieza").to_owned() } else { tf("{0} piezas", &[&count]) };
            format!("{number}   ·   {}", length_label(length))
        } else {
            tr("El tamaño automático se calcula al elegir el origen.").to_owned()
        };
        ui.label(RichText::new(detail).color(colors.secondary));
        ui.add_space(2.);
        ui.horizontal(|ui| {
            ui.strong(tr("Trackers"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.weak(tr("Una dirección HTTP, HTTPS o UDP por línea"));
            });
        });
        let rows = ui.text_style_height(&egui::TextStyle::Body);
        let space = end - ui.next_widget_position().y - rows - 12.;
        let (panel, margin) = line_editor::viewport(space, rows, 40.);
        let field_id = ui.make_persistent_id("creator-trackers");
        let field = Frame::new().fill(colors.field).inner_margin(margin).corner_radius(4.)
            .stroke(Stroke::new(1., if ui.memory(|m| m.has_focus(field_id)) { colors.oxide } else { colors.line }))
            .show(ui, |ui| {
                ui.visuals_mut().clip_rect_margin = 0.;
                ScrollArea::vertical().id_salt("tracker-input")
                    .animated(false).max_height(panel).min_scrolled_height(panel)
                    .auto_shrink([false, false]).show(ui, |ui| {
                        egui::TextEdit::multiline(&mut self.text)
                            .id(field_id).frame(false).margin(egui::Margin::symmetric(3, 0))
                            .desired_width(f32::INFINITY).desired_rows(1)
                            .min_size(vec2(0., panel)).show(ui).response
                    }).inner
            }).inner;
        if field.changed() {
            self.edited();
            self.urls = parse(&self.text);
        }
        let hint = self.hint();
        let note = hint.unwrap_or_else(|| if self.text.trim().is_empty() {
            tr("Los trackers son opcionales en un torrent público.")
        } else {
            tr("Quien reciba el .torrent podrá leer las direcciones completas.")
        });
        ui.ctx().accesskit_node_builder(field.id, |node| {
            node.set_label(tr("Trackers"));
            node.set_description(note);
            if hint.is_some() { node.set_invalid(egui::accesskit::Invalid::True); }
        });
        ui.add(egui::Label::new(RichText::new(note).color(if hint.is_some() { colors.oxide } else { colors.secondary }))
            .truncate()).on_hover_text(note);
    }

    fn inventory(&mut self, ui: &mut Ui, height: f32) {
        let Some(plan) = self.plan.as_ref() else { return };
        let colors = Palette::of(ui);
        let bottom = ui.next_widget_position().y + height;
        let size = vec2(ui.available_width(), CONTROL_HEIGHT);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            if button(ui, tr("Volver"), 84.).clicked() { self.preview = false; }
            let id = ui.make_persistent_id("file-query");
            if search_field(ui, id, &mut self.filter, ui.available_width(), tr("Buscar en los archivos")).changed() {
                self.reset_scroll = true;
                let key = crate::path_search::search_key(&self.filter);
                self.visible = if key.is_empty() { Vec::new() } else {
                    plan.files().enumerate().filter_map(|(i, (path, _))| {
                        crate::path_search::search_key(path).contains(&key).then_some(i)
                    }).collect()
                };
            }
        });
        let filtered = !crate::path_search::search_key(&self.filter).is_empty();
        let count = if filtered { self.visible.len() } else { plan.files().len() };
        ui.horizontal(|ui| {
            ui.weak(file_count(count));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui.weak(tr("Tamaño")); });
        });
        ui.separator();
        if count == 0 {
            ui.weak(tr("No hay coincidencias."));
            return;
        }
        let rows = ((bottom - ui.next_widget_position().y) / CONTROL_HEIGHT).floor().max(1.);
        ui.spacing_mut().item_spacing.y = 0.;
        let scroll = ScrollArea::vertical().id_salt("source-files").auto_shrink([false, false])
            .max_height(rows * CONTROL_HEIGHT);
        let scroll = if std::mem::take(&mut self.reset_scroll) {
            scroll.vertical_scroll_offset(0.)
        } else {
            scroll
        };
        scroll.show_rows(ui, CONTROL_HEIGHT, count, |ui, range| {
            for pos in range {
                let index = if filtered { self.visible[pos] } else { pos };
                let (name, length) = plan.file(index);
                let size = vec2(ui.available_width(), CONTROL_HEIGHT);
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(20., 18.), Sense::hover());
                    icon(ui, rect, Icon::Document, colors.secondary);
                    let shown = middle_ellipsis(ui, name, &egui::TextStyle::Body.resolve(ui.style()), ui.available_width() - 101.);
                    ui.add(egui::Label::new(shown).truncate()).on_hover_text(name);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui.weak(bytes(length)); });
                });
            }
        });
    }

    fn footer(&mut self, ui: &mut Ui, desktop: &Arc<Desktop>, can_close: bool) -> bool {
        let colors = Palette::of(ui);
        let size = vec2(ui.available_width(), CONTROL_HEIGHT);
        let mut close = false;
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            let ready = self.ready();
            let saved = self.saved.is_some() && self.work.is_none();
            let captions = [tr("Crear torrent…"), tr("Compartir…")];
            let submit = ui.push_id(("make", ready, saved), |ui| {
                primary_button_with_labels(ui, captions[usize::from(saved)], ready, &captions)
            }).inner;
            if submit.clicked() && ready {
                if saved {
                    self.publish = Some(Default::default());
                } else {
                    self.submit(ui.ctx(), desktop);
                }
            }
            let label = if self.work.is_none() && self.saved.is_some() { tr("Cerrar") } else { tr("Cancelar") };
            let cancel = ui.add_enabled(can_close, egui::Button::new(label).min_size(vec2(90., CONTROL_HEIGHT)));
            if cancel.clicked() {
                if self.work.is_some() { self.escape(); } else { close = true; }
            }
            let width = ui.available_width();
            ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                if let Some(job) = &self.work {
                    let (label, ratio) = job.progress(self.plan.as_ref().map_or(0, |p| p.total));
                    if let Some(fraction) = ratio {
                        ui.add(egui::ProgressBar::new(fraction).desired_width(width).desired_height(22.)
                            .fill(colors.selected).text(&label)).on_hover_text(&label);
                    } else {
                        ui.spinner();
                        ui.add(egui::Label::new(label).truncate());
                    }
                } else if let Some(msg) = &self.error {
                    ui.add(egui::Label::new(RichText::new(msg).color(colors.oxide)).truncate()).on_hover_text(msg);
                } else if let Some(saved) = &self.saved {
                    let (rect, _) = ui.allocate_exact_size(vec2(16., 16.), Sense::hover());
                    icon(ui, rect, Icon::Check, colors.complete);
                    ui.add(egui::Label::new(tr("Archivo .torrent guardado")).truncate())
                        .on_hover_text(saved.path.display().to_string());
                }
            });
        });
        close
    }
}
