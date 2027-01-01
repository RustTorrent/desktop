use super::{SubtitleAction, SubtitleAvailability, SubtitleCatalog, SubtitleDownloadState, SubtitleProgress, split};
use crate::{
    CONTROL_HEIGHT,
    i18n::{tf, tr},
    watch::controls,
};
use eframe::egui::{
    self, Align, Align2, Context, Frame, Id, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke,
    Ui, pos2, vec2,
};
use std::collections::HashMap;

const ROW_HEIGHT: f32 = 44.;
const SEARCH_THRESHOLD: usize = 8;

fn pending_track(ui: &mut Ui, path: &str, status: SubtitleDownloadState, file: Option<&SubtitleProgress>) -> bool {
    use SubtitleDownloadState::*;
    let title = match status {
        Queued(position) => tf("En cola · puesto {0}", &[&position]),
        Checking => tr("Comprobando las piezas guardadas…").to_owned(),
        Downloading => tr("Esperando piezas del torrent").to_owned(),
        Paused => tr("Descarga en pausa").to_owned(),
        PausedForSpace => tr("En pausa por espacio").to_owned(),
        Failed => tr("La descarga necesita atención").to_owned(),
    };
    let cancel = tr("Cancelar espera");
    let cancel_width = ui.painter().layout_no_wrap(
        cancel.to_owned(), egui::TextStyle::Button.resolve(ui.style()), controls::TEXT,
    ).size().x.ceil() + 2. * ui.spacing().button_padding.x;
    let clicked = ui.horizontal(|ui| {
        let width = (ui.available_width() - cancel_width - ui.spacing().item_spacing.x).max(1.);
        ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.;
            ui.add(egui::Label::new(RichText::new(&title).strong()).truncate()).on_hover_text(&title);
            let font = egui::FontId::proportional(12.);
            let compact = crate::library_ui::compact_path(std::path::Path::new(path), |candidate| {
                ui.painter().layout_no_wrap(candidate.into(), font.clone(), controls::MUTED).size().x <= width
            });
            let location = ui.add(egui::Label::new(RichText::new(compact).size(12.).color(controls::MUTED)).truncate());
            ui.ctx().accesskit_node_builder(location.id, |node| node.set_description(path));
            location.on_hover_text(path);
        });
        ui.add_sized(vec2(cancel_width, CONTROL_HEIGHT), egui::Button::new(cancel)).clicked()
    }).inner;
    ui.horizontal(|ui| {
        if let Some(file) = file && let Some(verified) = file.verified_bytes {
            let amount = tf("{0} de {1} bytes verificados", &[&verified, &file.total_bytes]);
            ui.add(egui::Label::new(RichText::new(&amount).size(12.)).truncate()).on_hover_text(&amount);
            if ui.available_width() >= 48. {
                let bar = ui.add(egui::ProgressBar::new(verified as f32 / file.total_bytes as f32)
                    .desired_width(ui.available_width()).desired_height(4.));
                ui.ctx().accesskit_node_builder(bar.id, |node| node.set_label(amount.as_str()));
            }
        } else {
            ui.label(RichText::new(tr("Pendiente de verificación")).size(12.));
        }
    });
    ui.separator();
    clicked
}

#[derive(Default)]
pub(in crate::watch) struct SubtitlePicker {
    pub(in crate::watch) open: bool,
    media: Option<usize>,
    ranked: Vec<usize>,
    scores: Vec<u8>,
    visible: Vec<usize>,
    query: String,
    cursor: Option<usize>,
    reveal_cursor: bool,
    focus_cursor: bool,
    composing: bool,
    pub(in crate::watch) return_to_player: bool,
}

impl SubtitlePicker {
    fn filter(&mut self, catalog: &SubtitleCatalog) {
        self.visible.clear();
        if self.query.trim().is_empty() {
            self.visible.extend_from_slice(&self.ranked);
        } else {
            self.visible.extend(
                catalog
                    .search
                    .search(&self.query, self.ranked.iter().copied()),
            );
        }
        self.cursor = (!self.visible.is_empty()).then_some(0);
        self.reveal_cursor = true;
    }

    pub(in crate::watch) fn show(
        &mut self,
        ctx: &Context,
        catalog: &SubtitleCatalog,
        media_index: usize,
        availability: &SubtitleAvailability,
        pending: Option<usize>,
        opening_file: Option<usize>,
        attached: Option<usize>,
        notice: Option<&str>,
    ) -> Option<SubtitleAction> {
        if !self.open {
            return None;
        }
        let opening = self.media != Some(media_index);
        if opening {
            self.media = Some(media_index);
            (self.ranked, self.scores) = catalog.ranked(media_index);
            self.query.clear();
            self.filter(catalog);
            self.focus_cursor = catalog.entries.len() < SEARCH_THRESHOLD;
            self.composing = false;
        }
        let mut action = None;
        let search_id = Id::new("buscar-subtitulos-del-torrent");
        let modal = egui::Modal::new(Id::new("subtitulos-del-torrent"))
            .backdrop_color(egui::Color32::from_black_alpha(125))
            .frame(
                Frame::new()
                    .fill(controls::PANEL)
                    .stroke(Stroke::new(1., controls::LINE))
                    .corner_radius(6)
                    .inner_margin(12),
            )
            .show(ctx, |ui| {
                controls::set_style(ui);
                let screen = ctx.screen_rect().size();
                ui.set_width((screen.x - 44.).clamp(96., 480.));
                let top = ui.next_widget_position().y;
                ui.heading(tr("Subtítulos del torrent"));
                if catalog.entries.len() >= SEARCH_THRESHOLD {
                    let has_query = !self.query.is_empty();
                    let mut edited = false;
                    ui.horizontal(|ui| {
                        let label = tr("Buscar subtítulos");
                        let width = ui.available_width()
                            - if has_query {
                                CONTROL_HEIGHT + ui.spacing().item_spacing.x
                            } else {
                                0.
                            };
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut self.query)
                                .id(search_id)
                                .return_key(None)
                                .desired_width(width.max(40.))
                                .min_size(vec2(0., CONTROL_HEIGHT))
                                .hint_text(label)
                                .char_limit(256),
                        );
                        ctx.accesskit_node_builder(field.id, |node| node.set_label(label));
                        let field = crate::library_ui::file_search_hint(field, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.srt *.vtt."));
                        if opening {
                            field.request_focus();
                        }
                        edited = field.changed();
                        if has_query
                            && controls::button(
                                ui,
                                controls::Icon::Dismiss,
                                tr("Borrar búsqueda"),
                                false,
                            )
                            .clicked()
                        {
                            self.query.clear();
                            field.request_focus();
                            edited = true;
                        }
                    });
                    if !self.query.is_empty()
                        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
                    {
                        self.query.clear();
                        ctx.memory_mut(|m| m.request_focus(search_id));
                        edited = true;
                    }
                    if edited {
                        self.filter(catalog);
                    }
                }
                if let Some(index) = pending && let Some(path) = catalog.path(index)
                    && pending_track(ui, path, availability.state, availability.files.get(&index))
                {
                    action = Some(SubtitleAction::CancelPending);
                }
                let notice_height = notice.map_or(0., |msg| {
                    ui.painter()
                        .layout(
                            msg.into(),
                            egui::TextStyle::Body.resolve(ui.style()),
                            controls::TEXT,
                            ui.available_width(),
                        )
                        .size()
                        .y
                        .min(60.)
                        + ui.spacing().item_spacing.y
                });
                let height = (screen.y
                    - 44.
                    - (ui.next_widget_position().y - top)
                    - CONTROL_HEIGHT
                    - 18.
                    - notice_height)
                    .clamp(ROW_HEIGHT, 330.);
                if self.visible.is_empty() {
                    ui.weak(tr("No hay subtítulos que coincidan."));
                } else if let Some(index) = self.rows(
                    ui,
                    catalog,
                    &availability.files,
                    pending,
                    opening_file,
                    attached,
                    search_id,
                    height,
                ) {
                    action = Some(SubtitleAction::Use(index));
                }
                if let Some(msg) = notice {
                    egui::ScrollArea::vertical()
                        .id_salt("aviso-subtitulos")
                        .min_scrolled_height(0.)
                        .max_height(60.)
                        .show(ui, |ui| {
                            ui.label(msg);
                        });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let selected = self
                        .cursor
                        .map(|row| catalog.entries[self.visible[row]].index);
                    if let Some(index) = selected
                        && Some(index) != pending
                        && Some(index) != opening_file
                        && Some(index) != attached
                        && availability.files
                            .get(&index)
                            .is_some_and(|s| !s.ready() && !s.wanted)
                    {
                        if ui
                            .add(
                                egui::Button::new(tr("Incluir y usar"))
                                    .min_size(vec2(0., CONTROL_HEIGHT)),
                            )
                            .clicked()
                        {
                            action = Some(SubtitleAction::Include(index));
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(tr("Cerrar")).min_size(vec2(76., CONTROL_HEIGHT)),
                            )
                            .clicked()
                        {
                            action = Some(SubtitleAction::Close);
                        }
                    });
                });
            });
        if modal.should_close() {
            action = Some(SubtitleAction::Close);
        }
        if action == Some(SubtitleAction::Close) {
            self.open = false;
            self.media = None;
            // The opening menu item has disappeared. Release the modal's focus for
            // this tree update and let a visible player control take it next frame.
            ctx.memory_mut(|m| m.stop_text_input());
            self.return_to_player = true;
            ctx.request_repaint();
        }
        action
    }

    pub(in crate::watch) fn focus_player_control(&self, control: &egui::Response) {
        if self.return_to_player {
            control.request_focus();
        }
    }

    fn rows(
        &mut self,
        ui: &mut Ui,
        catalog: &SubtitleCatalog,
        availability: &HashMap<usize, SubtitleProgress>,
        pending: Option<usize>,
        opening_file: Option<usize>,
        attached: Option<usize>,
        search: Id,
        height: f32,
    ) -> Option<usize> {
        let list_id = ui.make_persistent_id("candidatos-subtitulos");
        let id = |index| list_id.with(index);
        let focused = ui.memory(|m| m.focused());
        let from_search = focused == Some(search);
        let on_row = self
            .cursor
            .is_some_and(|row| focused == Some(id(catalog.entries[self.visible[row]].index)));
        let mut activate = false;
        if from_search || on_row {
            let mut editing_ime = self.composing;
            ui.input(|input| {
                for event in &input.events {
                    if let egui::Event::Ime(event) = event {
                        match event {
                            egui::ImeEvent::Preedit(text) => {
                                self.composing = !text.is_empty();
                                editing_ime |= self.composing;
                            }
                            egui::ImeEvent::Commit(_) | egui::ImeEvent::Disabled => {
                                self.composing = false
                            }
                            _ => {}
                        }
                    }
                }
            });
            if !editing_ime {
                let last = self.visible.len() - 1;
                let current = self.cursor.unwrap_or(0);
                let enabled = |row: &usize| {
                    availability.contains_key(&catalog.entries[self.visible[*row]].index)
                };
                let next = ui.input_mut(|i| {
                    if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                        let start = if from_search { 0 } else { current + 1 };
                        (start..=last).find(enabled)
                    } else if on_row && i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                        (0..current).rev().find(enabled)
                    } else if on_row && i.consume_key(Modifiers::NONE, Key::Home) {
                        (0..=last).find(enabled)
                    } else if on_row && i.consume_key(Modifiers::NONE, Key::End) {
                        (0..=last).rev().find(enabled)
                    } else {
                        activate = i.consume_key(Modifiers::NONE, Key::Enter);
                        None
                    }
                });
                if let Some(next) = next {
                    self.cursor = Some(next);
                    self.reveal_cursor = true;
                    self.focus_cursor = true;
                }
            }
        } else {
            self.composing = false;
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("filas-subtitulos")
            .max_height(height)
            .min_scrolled_height(ROW_HEIGHT)
            .auto_shrink([false, true]);
        if std::mem::take(&mut self.reveal_cursor)
            && let Some(row) = self.cursor
        {
            let step = ROW_HEIGHT + ui.spacing().item_spacing.y;
            let stored = ui.make_persistent_id(Id::new("filas-subtitulos"));
            let old = egui::scroll_area::State::load(ui.ctx(), stored).map_or(0., |s| s.offset.y);
            let top = row as f32 * step;
            scroll =
                scroll.vertical_scroll_offset(old.min(top).max(top + ROW_HEIGHT - height).max(0.));
        }
        let mut use_index = None;
        scroll.show_rows(ui, ROW_HEIGHT, self.visible.len(), |ui, range| {
            for row in range {
                let slot = self.visible[row];
                let entry = &catalog.entries[slot];
                let index = entry.index;
                let state = availability.get(&index);
                let in_use = attached == Some(index);
                let waiting = pending == Some(index);
                let loading = opening_file == Some(index);
                let status = if loading {
                    tr("Abriendo…")
                } else if in_use {
                    tr("En uso")
                } else if waiting {
                    tr("En espera")
                } else {
                    match state {
                        Some(s) if s.ready() => tr("Listo"),
                        Some(s) if s.wanted => tr("Incompleto"),
                        Some(_) => tr("Omitido"),
                        None => tr("Comprobando…"),
                    }
                };
                let (folder, name) = split(&entry.path);
                if self.focus_cursor
                    && state.is_some()
                    && self.cursor.is_some_and(|row| {
                        !availability.contains_key(&catalog.entries[self.visible[row]].index)
                    })
                {
                    self.cursor = Some(row);
                }
                let selected = self.cursor == Some(row);
                let preferred = self.scores[slot] != u8::MAX;
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW_HEIGHT));
                let response = ui.interact(
                    rect,
                    id(index),
                    if state.is_some() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        state.is_some(),
                        selected,
                        &entry.path,
                    )
                });
                ui.ctx().accesskit_node_builder(response.id, |n| {
                    n.set_description(if preferred {
                        format!("{} · {status}", tr("Para este archivo"))
                    } else {
                        status.to_owned()
                    });
                });
                if selected && self.focus_cursor && state.is_some() && ui.is_enabled() {
                    response.request_focus();
                    self.focus_cursor = false;
                }
                if response.has_focus() {
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            response.id,
                            egui::EventFilter {
                                vertical_arrows: true,
                                ..Default::default()
                            },
                        )
                    });
                }
                if selected || response.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        3.,
                        if selected {
                            egui::Color32::from_rgb(73, 48, 36)
                        } else {
                            ui.visuals().widgets.hovered.weak_bg_fill
                        },
                    );
                }
                if response.has_focus() {
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        3.,
                        Stroke::new(1., controls::MUTED),
                        egui::StrokeKind::Inside,
                    );
                }
                let side = ui.painter().text(
                    pos2(rect.right() - 6., rect.center().y),
                    Align2::RIGHT_CENTER,
                    status,
                    egui::FontId::proportional(13.),
                    if in_use {
                        controls::TEXT
                    } else {
                        controls::MUTED
                    },
                );
                let text_rect = Rect::from_min_max(
                    rect.min + vec2(6., 3.),
                    pos2((side.left() - 8.).max(rect.left() + 7.), rect.bottom()),
                );
                let mut labels = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(index)
                        .max_rect(text_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                labels.spacing_mut().item_spacing.y = 1.;
                labels.add(
                    egui::Label::new(RichText::new(name).color(if state.is_some() {
                        controls::TEXT
                    } else {
                        controls::MUTED
                    }))
                    .truncate()
                    .selectable(false),
                );
                let fits = |s: &str| {
                    labels
                        .painter()
                        .layout_no_wrap(
                            s.to_owned(),
                            egui::FontId::proportional(12.),
                            controls::MUTED,
                        )
                        .size()
                        .x
                        <= text_rect.width()
                };
                let sub = if folder.is_empty() {
                    if preferred {
                        tr("Para este archivo").into()
                    } else {
                        String::new()
                    }
                } else {
                    let path = crate::library_ui::compact_path(std::path::Path::new(folder), fits);
                    let suggested = format!("{path} · {}", tr("Para este archivo"));
                    if preferred && fits(&suggested) {
                        suggested
                    } else {
                        path
                    }
                };
                if !sub.is_empty() {
                    labels.add(
                        egui::Label::new(RichText::new(sub).size(12.).color(controls::MUTED))
                            .truncate()
                            .selectable(false),
                    );
                }
                if response.clicked() || response.gained_focus() {
                    self.cursor = Some(row);
                    if response.clicked() {
                        response.request_focus();
                    }
                }
                if (response.clicked() || (activate && selected))
                    && !waiting
                    && !loading
                    && !in_use
                    && state.is_some_and(|s| s.ready() || s.wanted)
                {
                    use_index = Some(index);
                }
                response.on_hover_text(&entry.path);
            }
        });
        use_index
    }
}
