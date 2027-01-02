use super::*;
pub(super) mod diagnostics;
pub(super) mod releases;
pub(super) mod library;
pub(super) mod playback;
pub(super) mod save;
mod schedule;
pub(super) mod rows;
mod visibility;
#[cfg(test)]
mod choice_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod layout_tests;

// Keep the same frame for every page and both states of the schedule.
// The expanded week, the live profile and the last connection row need 426 pt
// at the default type size. Leave a gutter above the footer.
const PAGE_HEIGHT: f32 = 438.;
pub(super) const WINDOW_HEIGHT: f32 = PAGE_HEIGHT + 131.;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Values {
    #[cfg(windows)]
    pub(super) startup: Option<bool>,
    pub(super) folder: PathBuf,
    pub(super) language: crate::i18n::Preference,
    pub(super) view: ViewPrefs,
    pub(super) playback: crate::watch::ViewingOptions,
    pub(super) limits: Bandwidth,
    pub(super) queue_limit: u16,
    pub(super) incoming: bool,
    pub(super) usage: bool,
    pub(super) updates: UpdatePrefs,
}

pub(in crate::library_ui) struct Editor {
    pub(super) nav: Navigation,
    pub(super) disk: DiskSpace,
    pub(super) log_action: LogAction,
    pub(super) schedule: schedule::TimeFields,
    pub(super) expanded_release: Option<String>,
    pub(super) draft: Values,
    pub(super) saved: Values,
}

impl Editor {
    pub(super) fn new(saved: Values, live: crate::bandwidth::BandwidthStatus) -> Self {
        let mut schedule = schedule::TimeFields::new(saved.limits);
        // Initialize only when opening a new editor. Other entry points can
        // focus this draft later without switching the profile being edited.
        schedule.edit_alternative = live.alternative;
        schedule.edit_limits_only = live.temporary.is_some();
        Self {
            nav: Default::default(),
            disk: Default::default(),
            log_action: LogAction::Idle,
            schedule,
            expanded_release: None,
            draft: saved.clone(),
            saved,
        }
    }

    pub(in crate::library_ui) fn theme(&self) -> ThemeChoice {
        self.draft.view.theme
    }

    pub(in crate::library_ui) fn focus_bandwidth_schedule(&mut self) {
        self.nav.select_section(Section::Connection);
        self.nav.target = Some(schedule::LABEL);
    }

    #[cfg(any(windows, test))]
    pub(super) fn focus_bandwidth_limits(&mut self) {
        self.nav = Navigation {
            section: Section::Connection,
            target: Some("Límites de velocidad"),
            ..Default::default()
        };
    }

    pub(in crate::library_ui) fn focus_updates(&mut self) {
        self.nav = Navigation {
            section: Section::Updates,
            target: Some("Buscar actualización"),
            ..Default::default()
        };
    }

    pub(super) fn valid_schedule(&self) -> bool {
        self.schedule.error(&self.draft.limits.schedule).is_none()
    }

    pub(super) fn schedule_error_offscreen(&self) -> bool {
        !self.valid_schedule() && (self.nav.section != Section::Connection || !self.nav.query.is_empty())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LogAction {
    Idle,
    Confirm { first_frame: bool },
    Cleared,
    OpenFailed,
    ClearFailed,
}

type DiskSpace = space::SpaceProbe<(u64, u64)>;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Section {
    #[default]
    Appearance,
    Library,
    Downloads,
    Connection,
    Playback,
    #[cfg(windows)]
    Windows,
    Updates,
    Diagnostics,
}

impl Section {
    const ALL: [Self; 7 + cfg!(windows) as usize] = [
        Self::Appearance,
        Self::Library,
        Self::Downloads,
        Self::Connection,
        Self::Playback,
        #[cfg(windows)]
        Self::Windows,
        Self::Updates,
        Self::Diagnostics,
    ];

    fn label(self) -> &'static str {
        tr(match self {
            Self::Appearance => "Apariencia",
            Self::Library => "Biblioteca",
            Self::Downloads => "Descargas",
            Self::Connection => "Conexión",
            Self::Playback => "Reproducción",
            #[cfg(windows)]
            Self::Windows => "Windows",
            Self::Updates => "Actualizaciones",
            Self::Diagnostics => "Diagnóstico",
        })
    }

    fn symbol(self) -> Icon {
        match self {
            Self::Appearance => Icon::Appearance,
            Self::Library => Icon::Library,
            Self::Downloads => Icon::Folder,
            Self::Connection => Icon::Connection,
            Self::Playback => Icon::Play,
            #[cfg(windows)]
            Self::Windows => Icon::Dock,
            Self::Updates => Icon::Download,
            Self::Diagnostics => Icon::Document,
        }
    }

    fn settings(self) -> &'static [&'static str] {
        match self {
            Self::Appearance => &["Tema", "Idioma"],
            Self::Library => &["Densidad de filas", "Mostrar seeders y leechers"],
            Self::Playback => playback::FIELDS,
            #[cfg(windows)]
            Self::Windows => &[
                "Seguir descargando al cerrar la ventana",
                "Iniciar con Windows",
                "Aplicaciones de inicio",
                "Mostrar avisos en Windows",
                "Incluir el nombre de la transferencia en los avisos",
                "Archivos .torrent y enlaces magnet",
            ],
            Self::Downloads => &[
                "Carpeta de descargas",
                "Descargas simultáneas",
                "Añadir en pausa de forma predeterminada",
                "Usar la última carpeta de destino",
                "Archivos seleccionados al añadir",
                library::AUTO_PAUSE,
            ],
            Self::Connection => &[
                "Perfil de velocidad",
                schedule::LABEL,
                "Límites de velocidad",
                "Bajada",
                "Subida",
                "Aceptar conexiones entrantes y usar DHT",
            ],
            Self::Updates if crate::updates::configured() => &[
                "Versión instalada",
                "Buscar actualización",
                "Buscar actualizaciones al iniciar y cada día",
                "Instalar en segundo plano al dejar RustTorrent en la bandeja",
            ],
            Self::Updates if crate::updates::catalogue::available() => &[
                "Versión instalada",
                "Buscar actualización",
                "Buscar actualizaciones al iniciar y cada día",
            ],
            Self::Updates => &["Versión instalada"],
            Self::Diagnostics => &[
                diagnostics::USAGE,
                "Abrir carpeta de registros",
                "Borrar registros…",
            ],
        }
    }
}

#[derive(Default)]
pub(in crate::library_ui) struct Navigation {
    section: Section,
    pub(super) query: String,
    submit_search: bool,
    result_index: usize,
    reveal_result: bool,
    refocus_after_back: bool,
    target: Option<&'static str>,
    previous_results: Option<SearchLocation>,
    problem: Option<String>,
    reveal_problem: bool,
}

struct SearchLocation {
    query: String,
    section: Section,
    index: usize,
}

pub(super) fn focus_match(response: &egui::Response, selected: bool) {
    if selected && response.enabled() {
        response.request_focus();
    }
    if response.enabled() && (selected || response.gained_focus()) {
        response.scroll_to_me(None);
    }
}

fn setting_option<T: PartialEq>(ui: &mut Ui, value: &mut T, option: T, label: impl Into<egui::WidgetText>) -> bool {
    let selected = ui.selectable_value(value, option, label).clicked();
    if selected {
        ui.close();
    }
    selected
}

pub(super) fn choice_row(
    ui: &mut Ui,
    label: &str,
    current: &str,
    focus: bool,
    choices: impl FnOnce(&mut Ui),
) -> egui::Response {
    choice_row_with_hint(ui, label, None, current, focus, choices)
}

fn choice_row_with_hint(
    ui: &mut Ui,
    label: &str,
    hint: Option<&str>,
    current: &str,
    focus: bool,
    choices: impl FnOnce(&mut Ui),
) -> egui::Response {
    let row = ui.scope(|ui| rows::control_row_with_hint(ui, label, hint, 208., |ui, width| {
        choice_control(ui, label, current, width, choices)
    }));
    focus_control_row(row, focus)
}

fn focus_control_row(row: egui::InnerResponse<egui::Response>, focus: bool) -> egui::Response {
    if focus && row.inner.enabled() {
        row.inner.request_focus();
    }
    if row.inner.enabled() && (focus || row.inner.gained_focus()) {
        // A field can already fit while its title and hint still cross
        // the viewport edge. Reveal the complete row on a keyboard jump.
        row.response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
    row.inner
}

fn choice_control(
    ui: &mut Ui,
    label: &str,
    current: &str,
    width: f32,
    choices: impl FnOnce(&mut Ui),
) -> egui::Response {
    choice_field(ui, label, label, current, width, f32::from(rows::ROW_INSET), choices)
        .on_hover_text(current)
}

pub(super) fn switch(ui: &mut Ui, enabled: &mut bool, label: &str) -> egui::Response {
    rows::switch_with_hint(ui, enabled, label, None)
}

fn searchable(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' => 'a',
            'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ó' | 'ô' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            other => other,
        })
        .collect()
}

fn results(query: &str) -> Vec<(Section, &'static str)> {
    let query = searchable(query);
    Section::ALL
        .into_iter()
        .flat_map(|section| section.settings().iter().map(move |&key| (section, key)))
        .filter(|(section, key)| {
            let extra = match *key {
                "Tema" => [tr("Claro"), tr("Oscuro"), tr("Sistema")].join(" "),
                "Abrir carpeta de registros" => {
                    format!(
                        "debug.log debug.1.log crash {}",
                        tr("Privacidad e historial de fallos")
                    )
                }
                "Borrar registros…" => tr("Privacidad e historial de fallos").to_owned(),
                "Seguir descargando al cerrar la ventana" => tr("Área de notificación").to_owned(),
                "Iniciar con Windows" => tr("Inicio de sesión").to_owned(),
                "Aplicaciones de inicio" => [tr("Inicio de sesión"), tr("Configuración de Windows")].join(" "),
                "Archivos .torrent y enlaces magnet" => [
                    tr("Aplicaciones predeterminadas"), tr("Configuración de Windows"),
                ].join(" "),
                "Al reabrir un archivo" => crate::watch::Reopen::ALL
                    .map(|choice| choice.label())
                    .join(" "),
                "Salto corto" => "← → J L 5 s 10 s 15 s 30 s".to_owned(),
                "Encuadre" => [tr("Ajustar a la ventana"), tr("Llenar y recortar")].join(" "),
                "Idioma" => "Español English Français".to_owned(),
                "Densidad de filas" => [tr("Cómoda"), tr("Compacta")].join(" "),
                "Archivos seleccionados al añadir" => crate::library_ui::view::InitialContent::ALL
                    .map(|choice| choice.label())
                    .join(" "),
                library::AUTO_PAUSE => library::auto_pause_keywords(),
                "Carpeta de descargas" => tr("Espacio disponible").to_owned(),
                "Descargas simultáneas" => tr("Cola de descargas").to_owned(),
                "Bajada" | "Subida" => tr("Límites de velocidad").to_owned(),
                schedule::LABEL => schedule::keywords(),
                _ => String::new(),
            };
            let candidate = searchable(&format!("{} {} {extra}", section.label(), tr(key)));
            query
                .split_whitespace()
                .all(|word| candidate.contains(word))
        })
        .collect()
}

impl Navigation {
    fn select_section(&mut self, section: Section) {
        self.section = section;
        self.query.clear();
        self.target = None;
        self.previous_results = None;
    }

    pub(super) fn clear_query(&mut self, ctx: &Context) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.result_index = 0;
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("buscar-en-ajustes")));
        true
    }

    fn focus_search(&mut self, ctx: &Context, select_text: bool) {
        if let Some(previous) = self.previous_results.take() {
            self.query = previous.query;
            self.section = previous.section;
            self.result_index = previous.index;
            self.reveal_result = true;
            self.target = None;
        }
        let id = egui::Id::new("buscar-en-ajustes");
        let end = egui::text::CCursor::new(self.query.chars().count());
        let selection = if select_text {
            egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)
        } else {
            egui::text::CCursorRange::one(end)
        };
        let mut edit = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        edit.cursor.set_char_range(Some(selection));
        edit.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }

    pub(super) fn header(&mut self, ui: &mut Ui) {
        let colors = Palette::of(ui);
        let toolbar_sections = Self::sections_in_titlebar_row(ui);
        ui.horizontal(|ui| {
            if !toolbar_sections || ui.ctx().viewport_id() == egui::ViewportId::ROOT {
                ui.label(RichText::new(tr("Ajustes")).size(24.).strong().color(colors.ink));
            }
            if toolbar_sections {
                // The compact attached header keeps the title beside the section
                // selector. A floating editor has the title in its native caption.
                let width = (ui.available_width() * 0.40).clamp(132., 188.);
                let gap = fit_choice_popup(ui, Section::ALL.len());
                choice_control(ui, tr("Sección de ajustes"), self.section.label(), width, |ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    self.section_choices(ui);
                });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let id = egui::Id::new("buscar-en-ajustes");
                if std::mem::take(&mut self.refocus_after_back) {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                let focused = ui.memory(|m| m.has_focus(id));
                self.submit_search =
                    focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                if focused && !self.query.trim().is_empty() {
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                        self.result_index = self.result_index.saturating_add(1);
                        self.reveal_result = true;
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                        self.result_index = self.result_index.saturating_sub(1);
                        self.reveal_result = true;
                    }
                }
                if ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx()) {
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
                        self.focus_search(ui.ctx(), true);
                    } else if self.previous_results.is_some()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowLeft))
                    {
                        self.focus_search(ui.ctx(), false);
                        // egui also uses Left for spatial navigation at the end of this pass.
                        // Restore typing focus once that navigation has finished.
                        self.refocus_after_back = true;
                        ui.ctx().request_discard("restore the settings search focus after Alt+Left");
                    }
                }
                let available = ui.available_width();
                let back_space = if self.previous_results.is_some() {
                    CONTROL_HEIGHT + ui.spacing().item_spacing.x
                } else { 0. };
                let desired = if toolbar_sections { available } else { (available * 0.62).clamp(110., 265.) };
                let width = desired.min((available - back_space).max(40.));
                if search_field(ui, id, &mut self.query, width, tr("Buscar un ajuste"))
                    .on_hover_text("Ctrl+F")
                    .changed()
                {
                    self.result_index = 0;
                    self.reveal_result = true;
                    self.previous_results = None;
                }
                if self.previous_results.is_some() {
                    let back = crate::library_ui::inspector::glyph_button(
                        ui, Icon::ChevronBack, tr("Volver a los resultados (Alt+←)"), true,
                    );
                    if back.clicked() {
                        self.focus_search(ui.ctx(), false);
                    }
                }
            });
        });
    }

    // Derive the breakpoint from the viewport. Header tools have already been
    // reserved when header() runs, so its available width differs from body().
    fn sections_in_titlebar_row(ui: &Ui) -> bool {
        let width = ui.ctx().screen_rect().width();
        if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
            // The dialog has 56 pt of horizontal chrome and uses a sidebar
            // when the inner content reaches 646 pt.
            (610.0..702.0).contains(&width)
        } else {
            (440.0..=640.0).contains(&width)
        }
    }

    fn section_choices(&mut self, ui: &mut Ui) {
        for section in Section::ALL {
            if setting_option(ui, &mut self.section, section, section.label()) {
                self.select_section(section);
            }
        }
    }

    pub(super) fn set_problem(&mut self, problem: Option<&str>) {
        if self.problem.as_deref() != problem {
            self.problem = problem.map(str::to_owned);
            self.reveal_problem = problem.is_some();
        }
    }

    pub(super) fn body(
        &mut self,
        ui: &mut Ui,
        mut page: impl FnMut(&mut Ui, Section, Option<&'static str>),
    ) {
        let extra_footer = if super::settings_footer::split(ui) {
            CONTROL_HEIGHT + ui.spacing().item_spacing.y
        } else { 0. };
        let height = if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
            (ui.ctx().screen_rect().height() - 155. - extra_footer).clamp(110., PAGE_HEIGHT)
        } else {
            (ui.available_height() - CONTROL_HEIGHT - 29. - extra_footer).max(80.)
        };
        let colors = Palette::of(ui);
        ui.separator();

        if Self::sections_in_titlebar_row(ui) {
            self.page(ui, height, false, &mut page);
        } else if ui.available_width() < 646. {
            let nav_top = ui.next_widget_position().y;
            let width = (ui.available_width() - egui::style::ScrollStyle::solid().allocated_width()).max(1.);
            ui.add_space(5.);
            let tabs_width: f32 = Section::ALL
                .iter()
                .map(|section| {
                    ui.painter()
                        .layout_no_wrap(
                            section.label().to_owned(),
                            FontId::proportional(13.),
                            colors.ink,
                        )
                        .size()
                        .x
                        + 20.
                })
                .sum();
            ui.scope(|ui| {
                ui.set_width(width);
                if width - 2. * f32::from(rows::ROW_INSET) >= tabs_width {
                    rows::content(ui, |ui| ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.;
                        for section in Section::ALL {
                            if tab_label(ui, section.label(), self.section == section).clicked() {
                                self.select_section(section);
                            }
                        }
                    }));
                } else {
                    choice_row(
                        ui,
                        tr("Sección de ajustes"),
                        self.section.label(),
                        false,
                        |ui| self.section_choices(ui),
                    );
                }
            });
            ui.add_space(5.);
            ui.separator();
            let nav_height = ui.next_widget_position().y - nav_top;
            self.page(ui, (height - nav_height).max(1.), false, &mut page);
        } else {
            ui.horizontal_top(|ui| {
                // The inset inside each row already separates its text from the sidebar.
                let spacing = ui.spacing().item_spacing.x;
                ui.spacing_mut().item_spacing.x = 0.;
                egui::Frame::new()
                    .fill(colors.toolbar)
                    .corner_radius(5)
                    .inner_margin(6)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        ui.vertical(|ui| {
                            ui.set_width(152.);
                            ui.spacing_mut().item_spacing.y = 3.;
                            let row_height =
                                ((height - 12. - 3. * (Section::ALL.len() - 1) as f32)
                                    / Section::ALL.len() as f32)
                                    .clamp(CONTROL_HEIGHT, 35.);
                            ScrollArea::vertical()
                                .id_salt("navegacion-ajustes")
                                .max_height(height - 12.)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for section in Section::ALL {
                                        let active = self.section == section;
                                        let (rect, response) = ui.allocate_exact_size(
                                            vec2(ui.available_width(), row_height),
                                            Sense::click(),
                                        );
                                        response.widget_info(|| {
                                            egui::WidgetInfo::selected(
                                                egui::WidgetType::SelectableLabel,
                                                ui.is_enabled(),
                                                active,
                                                section.label(),
                                            )
                                        });
                                        if active || response.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                4.,
                                                if active {
                                                    colors.selected
                                                } else {
                                                    colors.hover
                                                },
                                            );
                                        }
                                        if active {
                                            let mark = Rect::from_center_size(
                                                pos2(rect.left() + 2., rect.center().y),
                                                vec2(3., 16.),
                                            );
                                            ui.painter().rect_filled(mark, 2., colors.oxide);
                                        }
                                        if response.has_focus() {
                                            ui.painter().rect_stroke(
                                                rect,
                                                4.,
                                                Stroke::new(1., colors.oxide),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        let ink = if active { colors.oxide } else { colors.ink };
                                        icon(
                                            ui,
                                            Rect::from_center_size(
                                                pos2(rect.left() + 19., rect.center().y),
                                                vec2(18., 18.),
                                            ),
                                            section.symbol(),
                                            ink,
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 36., rect.center().y),
                                            Align2::LEFT_CENTER,
                                            section.label(),
                                            FontId::proportional(14.),
                                            ink,
                                        );
                                        if response
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            self.select_section(section);
                                        }
                                    }
                                });
                        })
                    });
                ui.spacing_mut().item_spacing.x = spacing;
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    self.page(ui, height, true, &mut page);
                });
            });
        }
    }

    fn page(
        &mut self,
        ui: &mut Ui,
        height: f32,
        show_heading: bool,
        page: &mut impl FnMut(&mut Ui, Section, Option<&'static str>),
    ) {
        let searching = !self.query.trim().is_empty();
        ui.scope(|ui| {
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            let content_width = (ui.available_width() - ui.spacing().scroll.allocated_width()).max(1.);
            let mut scroll = ScrollArea::vertical()
                .id_salt(("contenido-ajuste", self.section as u8, searching))
                .max_height(height)
                .auto_shrink([false, false]);
            // Returning from the schedule must reveal both fields together.
            if self.target == Some("Límites de velocidad") || std::mem::take(&mut self.reveal_problem) {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show(ui, |ui| {
                let width = content_width.min(ui.available_width());
                ui.scope(|ui| {
                    ui.set_width(width);
                    ui.add_space(5.);
                    // Keep errors and their expandable details in the scrollable
                    // page. A failed write must never push Save below the window.
                    if let Some(problem) = &self.problem {
                        rows::content(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                let (rect, _) = ui.allocate_exact_size(vec2(16., 16.), Sense::hover());
                                icon(ui, rect, Icon::Warning, Palette::of(ui).oxide);
                                ui.vertical(|ui| crate::library_ui::notifications::action_error(ui, problem));
                            });
                            ui.separator();
                        });
                    }
                    if searching {
                        self.search_results(ui);
                        return;
                    }
                    if show_heading {
                        rows::content(ui, |ui| ui.heading(self.section.label()));
                        ui.add_space(4.);
                    }
                    // A sizing pass or an editor waiting for a save cannot
                    // accept keyboard focus. Keep the request for its next frame.
                    let target = if ui.is_visible() && ui.is_enabled() { self.target.take() } else { None };
                    page(ui, self.section, target);
                });
            });
        });
    }

    fn search_results(&mut self, ui: &mut Ui) {
        let found = results(&self.query);
        self.result_index = self.result_index.min(found.len().saturating_sub(1));
        if found.is_empty() {
            rows::content(ui, |ui| ui.weak(tr("Ningún ajuste coincide con la búsqueda.")));
            return;
        }
        let colors = Palette::of(ui);
        let reveal = std::mem::take(&mut self.reveal_result);
        let enter = std::mem::take(&mut self.submit_search);
        let mut selected = None;
        for (index, (section, key)) in found.into_iter().enumerate() {
            let active = index == self.result_index;
            let inset = f32::from(rows::ROW_INSET);
            let width = ui.available_width();
            let category = ui.painter().layout_no_wrap(
                section.label().to_owned(), FontId::proportional(12.), colors.secondary,
            );
            let title = ui.painter().layout(
                tr(key).to_owned(), FontId::proportional(14.), colors.ink,
                (width - 2. * inset - category.size().x - 16.).max(1.),
            );
            let height = (title.size().y.max(category.size().y) + 2. * rows::ROW_VERTICAL_INSET).max(CONTROL_HEIGHT);
            let label = format!("{} · {}", tr(key), section.label());
            let (id, slot) = ui.allocate_space(vec2(width, height));
            let rect = visibility::padded_surface(slot, ui.clip_rect(), rows::ROW_VERTICAL_INSET);
            let r = visibility::whole_row(ui, rect, |ui| {
                let r = ui.interact(rows::interaction_bounds(slot), id, Sense::click());
                let highlight = rows::interaction_bounds(rect);
                r.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), active, &label)
                });
                if active || r.hovered() {
                    ui.painter().rect_filled(highlight, 4., if active { colors.selected } else { colors.hover });
                }
                if r.has_focus() {
                    ui.painter().rect_stroke(highlight, 4., Stroke::new(1., colors.oxide), egui::StrokeKind::Inside);
                }
                ui.painter().galley(
                    pos2(rect.right() - inset - category.size().x, rect.center().y - category.size().y * 0.5),
                    category,
                    colors.secondary,
                );
                ui.painter().galley(
                    pos2(rect.left() + inset, rect.center().y - title.size().y * 0.5),
                    title,
                    colors.ink,
                );
                r
            });
            if (reveal && active) || r.gained_focus() {
                r.scroll_to_me(None);
            }
            if r.on_hover_text(&label).clicked() || (enter && active) {
                selected = Some((index, section, key));
            }
        }
        if let Some((index, section, key)) = selected {
            self.previous_results = Some(SearchLocation {
                query: std::mem::take(&mut self.query),
                section: self.section,
                index,
            });
            self.section = section;
            self.target = Some(key);
            ui.memory_mut(|m| m.surrender_focus(egui::Id::new("buscar-en-ajustes")));
        }
    }
}

pub(super) fn appearance_page(
    ui: &mut Ui,
    theme: &mut ThemeChoice,
    language: &mut crate::i18n::Preference,
    target: Option<&str>,
) {
    rows::content(ui, |ui| {
        ui.strong(tr("Tema"));
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
            for (choice, label) in [
                (ThemeChoice::System, tr("Sistema")),
                (ThemeChoice::Light, tr("Claro")),
                (ThemeChoice::Dark, tr("Oscuro")),
            ] {
                let tile = theme_tile(ui, choice, label, *theme == choice, width);
                focus_match(&tile, target == Some("Tema") && *theme == choice);
                if tile.clicked() {
                    *theme = choice;
                }
            }
        });
    });
    ui.add_space(9.);
    rows::divider(ui);
    ui.add_space(6.);
    choice_row(
        ui,
        tr("Idioma"),
        language.label(),
        target == Some("Idioma"),
        |ui| {
            for choice in crate::i18n::Preference::ALL {
                setting_option(ui, language, choice, choice.label());
            }
        },
    );
}

fn theme_tile(
    ui: &mut Ui,
    choice: ThemeChoice,
    label: &str,
    active: bool,
    width: f32,
) -> egui::Response {
    let colors = Palette::of(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 86.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            ui.is_enabled(),
            active,
            label,
        )
    });
    ui.painter().rect_filled(
        rect,
        5.,
        if active {
            colors.selected
        } else {
            colors.field
        },
    );
    let preview = Rect::from_min_max(rect.min + vec2(7., 7.), rect.right_top() + vec2(-7., 54.));
    let paint = |theme, clip: Rect| {
        let palette = Palette::for_theme(theme);
        let p = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
        p.rect_filled(preview, 2., palette.paper);
        let rail = preview.width() * 0.24;
        let header = 9.;
        let rail_start = preview.min + vec2(0., header);
        p.rect_filled(
            Rect::from_min_size(preview.min, vec2(preview.width(), header)),
            1.,
            palette.toolbar,
        );
        p.rect_filled(
            Rect::from_min_size(preview.min + vec2(4., 2.), vec2(12., 5.)),
            1.,
            palette.oxide,
        );
        p.rect_filled(
            Rect::from_min_size(rail_start, vec2(rail, preview.height() - header)),
            1.,
            palette.toolbar,
        );
        for row in 0..3 {
            let origin = rail_start + vec2(4., 6. + row as f32 * 8.);
            if row == 0 {
                p.rect_filled(
                    Rect::from_min_size(origin - vec2(2., 2.), vec2(rail - 4., 6.)),
                    1.,
                    palette.selected,
                );
            }
            p.rect_filled(Rect::from_min_size(origin, vec2(2., 2.)), 1., palette.oxide);
            p.rect_filled(
                Rect::from_min_size(origin + vec2(5., 0.), vec2(rail * 0.42, 2.)),
                1.,
                palette.secondary,
            );
        }
        let start = preview.left() + rail + 5.;
        for (index, fraction) in [0.85, 0.5, 0.68].into_iter().enumerate() {
            let y = preview.top() + header + 6. + index as f32 * 9.;
            let inner = preview.right() - start - 5.;
            p.rect_filled(
                Rect::from_min_size(pos2(start, y), vec2(inner * 0.49 * fraction, 2.5)),
                1.,
                palette.secondary,
            );
            let bar = pos2(start + inner * 0.61, y);
            p.rect_filled(
                Rect::from_min_size(bar, vec2(inner * 0.36, 3.)),
                1.,
                palette.line,
            );
            p.rect_filled(
                Rect::from_min_size(bar, vec2(inner * 0.36 * fraction, 3.)),
                1.,
                palette.oxide,
            );
        }
    };
    match choice {
        ThemeChoice::Light => paint(egui::Theme::Light, preview),
        ThemeChoice::Dark => paint(egui::Theme::Dark, preview),
        ThemeChoice::System => {
            paint(egui::Theme::Light, preview);
            paint(
                egui::Theme::Dark,
                Rect::from_min_max(pos2(preview.center().x, preview.top()), preview.max),
            );
        }
    }
    ui.painter().rect_stroke(
        preview,
        2.,
        Stroke::new(1., colors.line),
        egui::StrokeKind::Inside,
    );
    let ink = if active { colors.oxide } else { colors.ink };
    ui.painter().text(
        rect.left_bottom() + vec2(9., -14.),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.),
        ink,
    );
    if active {
        icon(
            ui,
            Rect::from_center_size(rect.right_bottom() + vec2(-14., -14.), vec2(14., 14.)),
            Icon::Check,
            ink,
        );
    }
    let focus = response.has_focus();
    let border = if active || focus || response.hovered() {
        colors.oxide
    } else {
        colors.line
    };
    ui.painter().rect_stroke(
        rect,
        5.,
        Stroke::new(if active || focus { 2. } else { 1. }, border),
        egui::StrokeKind::Inside,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn dependent_switches(
    ui: &mut Ui,
    target: Option<&str>,
    (parent, enabled): (&'static str, &mut bool),
    dependent: Option<(&'static str, &mut bool)>,
    explanation: &'static str,
) {
    let hint = (dependent.is_some() && !*enabled).then(|| tr(explanation));
    let parent_row = rows::switch_with_hint(ui, enabled, tr(parent), hint);
    let Some((child, value)) = dependent else {
        focus_match(&parent_row, target == Some(parent));
        return;
    };
    let show_prerequisite = !*enabled && target == Some(child);
    focus_match(&parent_row, target == Some(parent) || show_prerequisite);
    let child_row = ui.add_enabled_ui(*enabled, |ui| switch(ui, value, tr(child))).inner;
    focus_match(&child_row, target == Some(child));
    let pair = parent_row.rect.union(child_row.rect);
    if show_prerequisite && pair.height() <= ui.clip_rect().height() {
        ui.scroll_to_rect(pair, None);
    }
}

#[cfg(windows)]
pub(super) fn windows_page(
    ui: &mut Ui,
    startup: &mut Option<bool>,
    view: &mut ViewPrefs,
    target: Option<&str>,
) -> anyhow::Result<()> {
    let close = "Seguir descargando al cerrar la ventana";
    focus_match(
        &rows::switch_with_hint(
            ui, &mut view.close_to_tray, tr(close),
            Some(tr("Para salir de RustTorrent, usa el menú del icono junto al reloj.")),
        ),
        target == Some(close),
    );
    let logon = "Iniciar con Windows";
    let startup_switch = if let Some(value) = startup {
        rows::switch_with_hint(
            ui, value, tr(logon), Some(tr("Se abre en el área de notificación al iniciar sesión.")),
        )
    } else {
        ui.add_enabled_ui(false, |ui| {
            rows::switch_with_hint(
                ui, &mut false, tr(logon), Some(tr("Windows no permite consultar el inicio de sesión.")),
            )
        }).inner
    };
    focus_match(&startup_switch, target == Some(logon));

    rows::divider(ui);
    dependent_switches(
        ui, target,
        ("Mostrar avisos en Windows", &mut view.desktop_notifications),
        Some(("Incluir el nombre de la transferencia en los avisos", &mut view.notification_transfer_names)),
        "Activa los avisos para elegir si incluyen el nombre de la transferencia.",
    );

    rows::divider(ui);
    let startup_apps = "Aplicaciones de inicio";
    let file_types = "Archivos .torrent y enlaces magnet";
    let manage = rows::system_shortcut(
        ui, Some(tr("Configuración de Windows")), tr(startup_apps),
        tr("Comprueba si Windows permite iniciar RustTorrent."),
    );
    focus_match(&manage, target == Some(startup_apps));
    if manage.clicked() {
        open::that("ms-settings:startupapps")?;
    }
    let open = rows::system_shortcut(ui, None, tr("Aplicaciones predeterminadas"), tr(file_types));
    focus_match(&open, target == Some(file_types));
    if open.clicked() {
        open::that("ms-settings:defaultapps?registeredAppUser=RustTorrent")
            .or_else(|_| open::that("ms-settings:defaultapps"))?;
    }
    Ok(())
}

pub(super) fn downloads(
    ui: &mut Ui,
    folder: &mut PathBuf,
    desktop: &Desktop,
    paused: &mut bool,
    queue_limit: &mut u16,
    disk: &mut DiskSpace,
    target: Option<&str>,
) -> bool {
    let browse = rows::content(ui, |ui| {
        ui.strong(tr("Carpeta de descargas"));
        ui.weak(tr("Se usará para las nuevas transferencias."));
        let field = Rect::from_min_size(ui.next_widget_position(), vec2(ui.available_width(), CONTROL_HEIGHT));
        let browse = visibility::whole_row(ui, field, |ui| destination::settings_folder_button(ui, folder));
        focus_match(&browse, target == Some("Carpeta de descargas"));
        browse
    });
    let free = disk.poll(ui, folder, &desktop.runtime, space::volume_space)
        .map(|(available, total)| tf("{0} libres de {1}", &[&bytes(available), &bytes(total)]));
    if *folder != desktop.downloads {
        let caption = tr("Restablecer");
        let help = tr("Usar la carpeta predeterminada");
        let text = ui.painter().layout_no_wrap(
            caption.to_owned(), egui::TextStyle::Button.resolve(ui.style()), Palette::of(ui).ink,
        );
        let width = (text.size().x + 2. * ui.spacing().button_padding.x).ceil().max(104.);
        let reset = rows::control_row(ui, free.as_deref().unwrap_or_default(), width, |ui, width| {
            ui.add_sized(vec2(width, CONTROL_HEIGHT), egui::Button::new(caption))
        });
        ui.ctx().accesskit_node_builder(reset.id, |node| node.set_description(help));
        if reset.on_hover_text(help).clicked() {
            folder.clone_from(&desktop.downloads);
        }
    } else {
        // Search can reveal the last control before the drive answers. Keep
        // this line at the same height on the first, failed and ready frames.
        rows::content(ui, |ui| volume_status(ui, free.as_deref(), disk.reading()));
    }
    ui.add_space(7.);
    rows::divider(ui);
    ui.add_space(5.);
    queue_control(ui, queue_limit, target == Some("Descargas simultáneas"));
    ui.add_space(5.);
    rows::divider(ui);
    let hint = tr("Puedes cambiarlo al añadir cada torrent.");
    let pause = switch(ui, paused, tr("Añadir en pausa de forma predeterminada"))
        .on_hover_text(hint);
    ui.ctx().accesskit_node_builder(pause.id, |node| node.set_description(hint));
    focus_match(
        &pause,
        target == Some("Añadir en pausa de forma predeterminada"),
    );
    browse.clicked()
}

fn volume_status(ui: &mut Ui, free: Option<&str>, reading: bool) {
    let status = free.unwrap_or_else(|| if reading {
        tr("Comprobando el espacio en el destino…")
    } else {
        tr("No se pudo comprobar el espacio en la carpeta de descarga.")
    });
    let height = ui.text_style_height(&egui::TextStyle::Body).max(ui.spacing().interact_size.y);
    let line = Rect::from_min_size(ui.next_widget_position(), vec2(ui.available_width(), height));
    visibility::whole_row(ui, line, |ui| {
        ui.add(egui::Label::new(RichText::new(status).weak()).truncate());
    });
}

fn queue_control(ui: &mut Ui, limit: &mut u16, focus: bool) {
    let label = tr("Descargas simultáneas");
    let hint = tr("Las demás esperan en la cola. Usa 0 para descargar sin límite.");
    let row = ui.scope(|ui| rows::control_row_with_hint(ui, label, Some(hint), 104., |ui, width| {
        crate::field_input::unsigned(ui, vec2(width, CONTROL_HEIGHT), limit, u16::MAX.into(), |n| {
            if n == 0 { tr("Sin límite").to_owned() } else { n.to_string() }
        })
    }));
    let field = focus_control_row(row, focus);
    ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(label));
}

fn rate_value_width(ui: &Ui) -> f32 {
    let font = ui.style().drag_value_text_style.resolve(ui.style());
    let color = Palette::of(ui).ink;
    [0, crate::bandwidth::MAX_RATE_KIB].into_iter().map(|rate| {
        let text = crate::library_ui::bandwidth::limit_label(rate);
        ui.painter().layout_no_wrap(text, font.clone(), color).size().x.ceil()
    }).fold(0., f32::max) + 2. * ui.spacing().button_padding.x.max(10.)
}

fn rate_field(
    ui: &mut Ui,
    label: &'static str,
    rate: &mut u32,
    target: Option<&str>,
) {
    let colors = Palette::of(ui);
    egui::Frame::new()
        .fill(colors.toolbar)
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            let caption_font = egui::TextStyle::Body.resolve(ui.style());
            let caption_width = ["Bajada", "Subida"].into_iter()
                .map(|name| ui.painter().layout_no_wrap(tr(name).into(), caption_font.clone(), colors.ink).size().x.ceil())
                .fold(0., f32::max);
            let field_width = rate_value_width(ui);
            ui.visuals_mut().widgets.inactive.weak_bg_fill = colors.field;
            if width >= caption_width + 8. + field_width {
                ui.allocate_ui_with_layout(vec2(width, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    let caption = ui.label(tr(label));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        rate_input(ui, label, rate, target, caption.id, field_width);
                    });
                });
            } else {
                ui.spacing_mut().item_spacing.y = 4.;
                let caption = ui.label(tr(label));
                rate_input(ui, label, rate, target, caption.id, width);
            }
        });
}

fn rate_input(ui: &mut Ui, label: &'static str, rate: &mut u32, target: Option<&str>, caption: egui::Id, width: f32) {
    let colors = Palette::of(ui);
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.inactive.bg_stroke = Stroke::new(1., colors.line);
    widgets.hovered.bg_stroke = Stroke::new(1., colors.secondary);
    widgets.active.bg_stroke = Stroke::new(1., colors.oxide);
    let response = crate::field_input::unsigned(
        ui, vec2(width, CONTROL_HEIGHT), rate, crate::bandwidth::MAX_RATE_KIB,
        crate::library_ui::bandwidth::limit_label,
    ).labelled_by(caption);
    if response.has_focus() {
        ui.painter().rect_stroke(response.rect, 3., Stroke::new(1., Palette::of(ui).oxide), egui::StrokeKind::Inside);
    }
    let hint = tr("Introduce un límite en KiB/s. Usa 0 para quitarlo.");
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(tr(label));
        node.set_description(hint);
    });
    focus_match(&response, target == Some(label) || target == Some("Límites de velocidad") && label == "Bajada");
    response.on_hover_text(hint);
}

fn live_profile(ui: &mut Ui, live: &crate::bandwidth::BandwidthStatus) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(12., 4.);
        if let Some(timer) = live.temporary {
            ui.strong(tf("En uso · {0}", &[&timer.label()]));
        } else {
            let active = if live.alternative { tr("Alternativo") } else { tr("Normal") };
            ui.strong(tf("En uso · {0}", &[&active]));
        }
        if let Some(change) = &live.next {
            ui.weak(crate::bandwidth::next_change_label(change));
        }
    });
}

pub(super) fn connection(
    ui: &mut Ui,
    limits: &mut Bandwidth,
    times: &mut schedule::TimeFields,
    live: crate::bandwidth::BandwidthStatus,
    incoming: &mut bool,
    active: bool,
    target: Option<&str>,
) {
    let colors = Palette::of(ui);
    times.temporary = live.temporary;
    speed_profile(ui, limits, times, live, target);
    ui.add_space(8.);
    // Keep the weekly editor on the same grid as the speed fields above it.
    let schedule = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(0, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            times.show(ui, limits, live.settings, target);
        });
    let bounds = schedule.response.rect.shrink2(vec2(f32::from(rows::ROW_INSET), 0.));
    for y in [bounds.top() + 0.5, bounds.bottom() - 0.5] {
        ui.painter().hline(bounds.x_range(), y, Stroke::new(1., colors.line));
    }
    ui.add_space(8.);
    incoming_connections(ui, incoming, active, target);
}

fn speed_profile(
    ui: &mut Ui, limits: &mut Bandwidth, times: &mut schedule::TimeFields,
    live: crate::bandwidth::BandwidthStatus, target: Option<&str>,
) {
    let scheduling = limits.schedule.enabled;
    // A running timer can expire during an edit. Keep the fields bound to
    // the same profile until the user changes the selector or closes Settings.
    let edit_limits_only = scheduling || times.edit_limits_only;
    let editing_alternative = if edit_limits_only { times.edit_alternative } else { limits.alternative };
    let show_live = live.next.is_some() || live.temporary.is_some();
    let short_page = ui.clip_rect().height() < 175. && ui.available_width() >= 420.
        && (show_live || edit_limits_only || live.settings.schedule.enabled || live.alternative != editing_alternative);
    let colors = Palette::of(ui);
    let selected = if edit_limits_only { &mut times.edit_alternative } else { &mut limits.alternative };
    let help = if scheduling && live.temporary.is_none() {
        tr("El horario elige el perfil activo.")
    } else {
        tr("Límites para todas las transferencias.")
    };
    let label = if edit_limits_only { tr("Editar límites del perfil") } else { tr("Perfil de velocidad") };
    let options = [tr("Normal"), tr("Alternativo")];
    let font = egui::TextStyle::Button.resolve(ui.style());
    let option_width = options.iter().map(|name| {
        ui.painter().layout_no_wrap((*name).into(), font.clone(), colors.ink).size().x
    }).fold(0., f32::max);
    let spacing = ui.spacing();
    let profile_min = option_width + 2. * f32::from(rows::ROW_INSET) + spacing.icon_width + spacing.icon_spacing;
    let profile = |ui: &mut Ui, width, selected: &mut bool| {
        let response = choice_control(ui, label, options[usize::from(*selected)], width, |ui| {
            for (value, name) in [false, true].into_iter().zip(options) {
                setting_option(ui, selected, value, name);
            }
        });
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(help));
        focus_match(&response, target == Some("Perfil de velocidad"));
        response
    };
    let gap = 12.;
    let column_width = (ui.available_width() - 2. * f32::from(rows::ROW_INSET) - 2. * gap) / 3.;
    let inline = column_width >= rate_value_width(ui).max(profile_min);
    if inline {
        rows::inset_controls(ui, 0, |ui| {
            ui.spacing_mut().item_spacing = vec2(gap, 6.);
            let captions = ui.columns(3, |cols| [
                cols[0].label(label).id, cols[1].label(tr("Bajada")).id, cols[2].label(tr("Subida")).id,
            ]);
            ui.columns(3, |cols| {
                let width = cols[0].available_width();
                profile(&mut cols[0], width, selected).labelled_by(captions[0]);
                let (download, upload) = if *selected {
                    (&mut limits.alternative_download_kib, &mut limits.alternative_upload_kib)
                } else {
                    (&mut limits.download_kib, &mut limits.upload_kib)
                };
                for (i, (key, rate)) in [("Bajada", download), ("Subida", upload)].into_iter().enumerate() {
                    let col = &mut cols[i + 1];
                    col.visuals_mut().widgets.inactive.weak_bg_fill = colors.toolbar;
                    rate_input(col, key, rate, target, captions[i + 1], width);
                }
            });
            if !show_live && (edit_limits_only || live.settings.schedule.enabled || live.alternative != *selected) {
                // Keep the schedule switch under the pointer as the user tries
                // an automatic profile while the saved policy is still manual.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.;
                    ui.weak(help);
                    let current = if live.alternative { tr("Alternativo") } else { tr("Normal") };
                    ui.strong(tf("En uso · {0}", &[&current]));
                });
            } else {
                ui.weak(help);
            }
        });
    } else {
        rows::control_row_with_hint(ui, label, (!short_page).then_some(help), profile_min.max(128.), |ui, width| profile(ui, width, selected));
        let (download, upload) = if *selected {
            (&mut limits.alternative_download_kib, &mut limits.alternative_upload_kib)
        } else {
            (&mut limits.download_kib, &mut limits.upload_kib)
        };
        rows::inset_controls(ui, 0, |ui| {
            ui.spacing_mut().item_spacing.x = 16.;
            ui.columns(2, |cols| {
                rate_field(&mut cols[0], "Bajada", download, target);
                rate_field(&mut cols[1], "Subida", upload, target);
            });
        });
    }
    if show_live || (!inline && (edit_limits_only || live.settings.schedule.enabled || live.alternative != *selected)) {
        rows::inset_controls(ui, 0, |ui| {
            ui.add_space(4.);
            live_profile(ui, &live);
        });
    }
}

fn incoming_connections(ui: &mut Ui, incoming: &mut bool, active: bool, target: Option<&str>) {
    let hint = match (active, *incoming) {
        (false, false) => tr("Solo tu equipo inicia conexiones con otros pares."),
        (true, true) => tr("Otros pares pueden iniciar conexiones con este equipo."),
        (false, true) => tr("Al reiniciar, otros pares podrán conectarse a tu equipo."),
        (true, false) => tr("Al reiniciar, tu equipo solo usará conexiones salientes."),
    };
    let peers = rows::switch_with_hint(
        ui,
        incoming,
        tr("Aceptar conexiones entrantes y usar DHT"),
        Some(hint),
    );
    focus_match(
        &peers,
        target == Some("Aceptar conexiones entrantes y usar DHT"),
    );
    let reveal = peers.id.with("reveal-incoming-help");
    if ui.data_mut(|data| data.remove_temp::<()>(reveal)).is_some() {
        // The new caption has its final wrapped height on this pass. With no
        // alignment egui moves only far enough to reveal a clipped edge.
        peers.scroll_to_me(None);
    }
    if peers.changed() {
        ui.data_mut(|data| data.insert_temp(reveal, ()));
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_for_a_dependent_switch_focuses_the_control_that_can_be_changed() {
        let parent = "Buscar actualizaciones al iniciar y cada día";
        let child = "Instalar en segundo plano al dejar RustTorrent en la bandeja";
        let hint = "Activa la búsqueda periódica para poder elegir la instalación automática.";
        for (available, enabled) in [(true, false), (true, true), (false, false)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut check = enabled;
            let mut install = true;
            let target = if available { child } else { parent };
            let tree = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    dependent_switches(
                        ui, Some(target), (parent, &mut check),
                        available.then_some((child, &mut install)), hint,
                    );
                });
            }).platform_output.accesskit_update.unwrap();
            let focused = tree.nodes.iter().find(|(id, _)| *id == tree.focus).unwrap();
            assert_eq!(focused.1.label(), Some(tr(if available && enabled { child } else { parent })));
            let parent_node = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(parent))).unwrap();
            assert_eq!(parent_node.1.description(), (available && !enabled).then(|| tr(hint)));
            let child_node = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(child)));
            assert_eq!(child_node.map(|(_, n)| n.is_disabled()), available.then_some(!enabled));
            assert_eq!((check, install), (enabled, true));
        }
    }

    #[test]
    fn a_bandwidth_field_keeps_zero_unlimited_and_accepts_numeric_edits() {
        use egui::accesskit::{Action, ActionData, ActionRequest};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut rate = 0;
        let mut render = |events| {
            ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| rate_field(ui, "Bajada", &mut rate, None));
            }).platform_output.accesskit_update.unwrap()
        };
        let first = render(vec![]);
        let (id, initial) = first.nodes.iter().find(|(_, node)| node.label() == Some(tr("Bajada"))).unwrap();
        assert_eq!(initial.numeric_value(), Some(0.));
        assert!(initial.description().unwrap().contains(tr(" KiB/s").trim()));
        for value in [768., 0.] {
            render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target: *id, action: Action::SetValue, data: Some(ActionData::NumericValue(value)),
            })]);
            assert!(render(vec![]).nodes.iter().any(|(node_id, node)|
                node_id == id && node.numeric_value() == Some(value)));
        }
        let max = f64::from(crate::bandwidth::MAX_RATE_KIB);
        let action = |action, data| egui::Event::AccessKitActionRequest(ActionRequest {
            target: *id, action, data,
        });
        // Inspect this frame. A subsequent repaint could conceal an out-of-range step.
        let stepped = render(vec![
            action(Action::SetValue, Some(ActionData::NumericValue(max))),
            action(Action::Increment, None),
        ]);
        assert!(stepped.nodes.iter().any(|(target, node)| target == id && node.numeric_value() == Some(max)));
        assert_eq!(rate, crate::bandwidth::MAX_RATE_KIB);
    }

    #[test]
    fn incoming_switch_explains_the_draft_against_the_running_session() {
        for (active, mut incoming, expected) in [
            (false, false, "Solo tu equipo inicia conexiones con otros pares."),
            (false, true, "Al reiniciar, otros pares podrán conectarse a tu equipo."),
            (true, false, "Al reiniciar, tu equipo solo usará conexiones salientes."),
            (true, true, "Otros pares pueden iniciar conexiones con este equipo."),
        ] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut limits = Bandwidth::default();
            let live = crate::bandwidth::BandwidthStatus { settings: limits, alternative: false, next: None, temporary: None };
            let mut times = schedule::TimeFields::new(limits);
            let tree = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    connection(ui, &mut limits, &mut times, live, &mut incoming, active, None);
                });
            }).platform_output.accesskit_update.unwrap();
            let peers = tree.nodes.iter().map(|(_, node)| node)
                .find(|node| node.label() == Some(tr("Aceptar conexiones entrantes y usar DHT"))).unwrap();
            assert_eq!(peers.description(), Some(tr(expected)));
        }
    }

    #[test]
    fn search_accepts_setting_values_and_words_without_accents() {
        assert!(results("oscuro").contains(&(Section::Appearance, "Tema")));
        assert!(results("espacio").contains(&(Section::Downloads, "Carpeta de descargas")));
        assert!(results("cola").contains(&(Section::Downloads, "Descargas simultáneas")));
        assert!(results("videos subtitulos").contains(&(Section::Downloads, "Archivos seleccionados al añadir")));
        for query in ["pausa automatica", "al completar", "ratio", "ratio 1,50", "compartir ratio"] {
            assert!(results(query).contains(&(Section::Downloads, library::AUTO_PAUSE)), "{query}");
        }
        assert_eq!(
            results("debug.log"),
            [(Section::Diagnostics, "Abrir carpeta de registros")]
        );
        assert_eq!(
            results("borrar registro"),
            [(Section::Diagnostics, "Borrar registros…")]
        );
        assert!(
            results("privacidad")
                .iter()
                .all(|(section, _)| *section == Section::Diagnostics)
        );
        assert!(results("limite subida").contains(&(Section::Connection, "Subida")));
        #[cfg(windows)]
        {
            assert!(results("inicio de sesion").contains(&(Section::Windows, "Aplicaciones de inicio")));
            assert_eq!(results("aplicaciones predeterminadas"), [(Section::Windows, "Archivos .torrent y enlaces magnet")]);
        }
        assert!(results("actualizaciones idioma").is_empty());
    }

    #[test]
    fn queue_limit_steps_from_unlimited_and_accepts_a_typed_number() {
        use egui::accesskit::{Action, ActionData, ActionRequest};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut limit = 0;
        let mut render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(290., 100.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| queue_control(ui, &mut limit, false));
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let tree = render(vec![]);
        let (id, field) = tree
            .nodes
            .iter()
            .find(|(_, n)| {
                n.label() == Some(tr("Descargas simultáneas")) && n.numeric_value() == Some(0.)
            })
            .unwrap();
        assert!(
            field
                .bounds()
                .is_some_and(|r| r.height() >= 32. && r.x1 <= 290.)
        );
        let edit = |action, data| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                target: *id,
                action,
                data,
            })
        };
        for (action, data, expected) in [
            (Action::Increment, None, 1.),
            (Action::SetValue, Some(ActionData::NumericValue(19.)), 19.),
            (Action::SetValue, Some(ActionData::NumericValue(0.)), 0.),
        ] {
            render(vec![edit(action, data)]);
            assert!(
                render(vec![])
                    .nodes
                    .iter()
                    .any(|(target, n)| { target == id && n.numeric_value() == Some(expected) })
            );
        }
    }

    #[test]
    fn a_new_download_folder_uses_the_volume_of_its_existing_parent() -> anyhow::Result<()> {
        let parent = tempfile::tempdir()?;
        let new_folder = parent.path().join("nueva").join("sesion");
        let (available, capacity) =
            space::volume_space(&new_folder).expect("volume for future folder");
        assert!(available <= capacity);
        assert_eq!(capacity, fs2::total_space(parent.path())?);
        assert!(!new_folder.exists());
        Ok(())
    }
}
