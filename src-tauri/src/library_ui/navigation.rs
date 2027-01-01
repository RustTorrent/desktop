use super::{
    categories::{Edit, Navigation, Scope},
    *,
};
use std::path::Path;

pub(super) enum CategoryEditor {
    Name {
        previous: Option<String>,
        name: String,
        assign: Vec<String>,
        folder: Option<PathBuf>,
    },
    Remove(String),
}

impl CategoryEditor {
    pub(super) fn new(assign: Vec<String>) -> Self {
        Self::Name {
            previous: None,
            name: String::new(),
            assign,
            folder: None,
        }
    }
    fn existing(value: &str, folder: Option<&Path>) -> Self {
        Self::Name {
            previous: Some(value.to_owned()),
            name: value.to_owned(),
            assign: vec![],
            folder: folder.map(Path::to_owned),
        }
    }
    pub(super) fn caption(&self) -> &'static str {
        match self {
            Self::Name { previous: None, .. } => tr("Nueva categoría"),
            Self::Name { .. } => tr("Editar categoría"),
            Self::Remove(_) => tr("Eliminar categoría"),
        }
    }
    pub(super) fn controls(&mut self, ui: &mut Ui, opening: bool) -> (bool, bool) {
        match self {
            Self::Name { name, assign, .. } => {
                if assign.len() > 1 {
                    ui.weak(tf("{0} transferencias seleccionadas", &[&assign.len()]));
                }
                let caption = ui.label(tr("Nombre de la categoría"));
                let field = ui
                    .add(
                        egui::TextEdit::singleline(name)
                            .desired_width(f32::INFINITY)
                            .min_size(vec2(0., CONTROL_HEIGHT))
                            .vertical_align(Align::Center)
                            .id_salt("nombre-categoria"),
                    )
                    .labelled_by(caption.id);
                ui.ctx().accesskit_node_builder(field.id, |node| {
                    node.set_label(tr("Nombre de la categoría"))
                });
                if opening {
                    field.request_focus();
                }
                (
                    !name.trim().is_empty(),
                    field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)),
                )
            }
            Self::Remove(name) => {
                ui.strong(name.as_str());
                ui.label(tr("Sus transferencias se conservarán sin categoría."));
                (true, false)
            }
        }
    }
    pub(super) fn edit(&self) -> Edit {
        match self {
            Self::Name {
                previous: Some(old),
                name,
                folder,
                ..
            } => Edit::Update {
                previous: old.clone(),
                name: name.clone(),
                folder: folder.clone(),
            },
            Self::Name { name, assign, folder, .. } => Edit::Create {
                name: name.clone(),
                assign: assign.clone(),
                folder: folder.clone(),
            },
            Self::Remove(name) => Edit::Remove(name.clone()),
        }
    }
}

pub(super) fn category_folder_control(ui: &mut Ui, folder: &mut Option<PathBuf>) -> bool {
    ui.add_space(4.);
    ui.label(tr("Carpeta para nuevas descargas"));
    ui.horizontal(|ui| {
        if let Some(path) = folder.as_ref() {
            let width = ui.available_width() - CONTROL_HEIGHT - ui.spacing().item_spacing.x;
            let browse = dialogs::folder_button(ui, path, width);
            if inspector::glyph_button(ui, Icon::Close, tr("Quitar carpeta de la categoría"), true).clicked() {
                *folder = None;
            }
            browse.clicked()
        } else {
            let browse = ui.add(
                egui::Button::new(tr("Elegir carpeta…")).min_size(vec2(0., CONTROL_HEIGHT)),
            );
            ui.weak(tr("Según los ajustes de importación"));
            browse.clicked()
        }
    }).inner
}

pub(super) enum NavAction {
    Select(Scope),
    Edit(CategoryEditor),
    Assign(Edit),
}

pub(super) const STATES: [(Filter, Icon, &str); 7] = [
    (Filter::All, Icon::Library, "Todas"),
    (Filter::Active, Icon::Download, "En curso"),
    (Filter::Queued, Icon::Queue, "En cola"),
    (Filter::Paused, Icon::Pause, "En pausa"),
    (Filter::Done, Icon::Check, "Completadas"),
    (Filter::Failed, Icon::Retry, "Con errores"),
    (Filter::Space, Icon::Drive, "Espacio en disco"),
];

fn visible_states(queue_enabled: bool, errors: bool, space: bool) -> impl Iterator<Item = (Filter, Icon, &'static str)> {
    STATES.into_iter().filter(move |(state, _, _)| match state {
        Filter::Queued => queue_enabled,
        Filter::Failed => errors,
        Filter::Space => space,
        _ => true,
    })
}

fn nav_row(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    icon_kind: Icon,
    count: usize,
    active: bool,
) -> egui::Response {
    let c = Palette::of(ui);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 31.));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            active,
            label,
        )
    });
    ui.ctx().accesskit_node_builder(id, |n| {
        n.set_description(if count == 1 {
            tf("{0} transferencia", &[&count])
        } else {
            tf("{0} transferencias", &[&count])
        })
    });
    if active || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect.shrink2(vec2(0., 1.)),
            4.,
            if active { c.selected } else { c.hover },
        );
    }
    if active {
        ui.painter().rect_filled(
            Rect::from_center_size(pos2(rect.left() + 2., rect.center().y), vec2(3., 16.)),
            1.5,
            c.oxide,
        );
    }
    let color = if active { c.oxide } else { c.secondary };
    icon(
        ui,
        Rect::from_center_size(pos2(rect.left() + 18., rect.center().y), vec2(17., 17.)),
        icon_kind,
        color,
    );
    let count_text = count.to_string();
    let count = ui.painter().text(
        pos2(rect.right() - 8., rect.center().y),
        Align2::RIGHT_CENTER,
        count_text,
        FontId::proportional(12.),
        c.secondary,
    );
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(),
        FontId::proportional(13.5),
        c.ink,
    );
    job.wrap.max_width = (count.left() - rect.left() - 42.).max(1.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let text = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(rect.left() + 34., rect.center().y - text.size().y * 0.5),
        text,
        c.ink,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.),
            4.,
            Stroke::new(1., c.oxide),
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(label)
}

fn manage(ui: &mut Ui, name: &str, folder: Option<&Path>) -> Option<NavAction> {
    let action = if ui.button(tr("Editar categoría…")).clicked() {
        Some(NavAction::Edit(CategoryEditor::existing(name, folder)))
    } else if ui.button(tr("Eliminar categoría…")).clicked() {
        Some(NavAction::Edit(CategoryEditor::Remove(name.to_owned())))
    } else {
        None
    };
    if action.is_some() {
        ui.close();
    }
    action
}

impl Navigation {
    fn show_filter(&self, state: Filter) -> bool {
        let scope = Scope::State(state);
        self.scope == scope || self.count(&scope) > 0
    }

    pub(super) fn sidebar(&self, ui: &mut Ui, queue_enabled: bool) -> Option<NavAction> {
        let colors = Palette::of(ui);
        let mut action = None;
        ScrollArea::vertical()
            .id_salt("nav-biblioteca")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(3.);
                ui.horizontal(|ui| {
                    ui.add_space(6.);
                    ui.label(
                        RichText::new(tr("Biblioteca"))
                            .strong()
                            .size(15.)
                            .color(colors.ink),
                    );
                });
                ui.add_space(8.);
                ui.spacing_mut().item_spacing.y = 1.;
                for (filter, kind, source) in visible_states(
                    queue_enabled, self.show_filter(Filter::Failed), self.show_filter(Filter::Space),
                ) {
                    let scope = Scope::State(filter);
                    let id = ui.make_persistent_id(("nav-estado", filter as u8));
                    if nav_row(
                        ui,
                        id,
                        tr(source),
                        kind,
                        self.count(&scope),
                        scope == self.scope,
                    )
                    .clicked()
                    {
                        action = Some(NavAction::Select(scope));
                    }
                }
                ui.add_space(13.);
                ui.separator();
                ui.add_space(9.);
                ui.horizontal(|ui| {
                    ui.add_space(6.);
                    ui.label(
                        RichText::new(tr("Categorías"))
                            .size(13.5)
                            .strong()
                            .color(colors.ink),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (_, rect) = ui.allocate_space(vec2(27., 24.));
                        let button = ui.interact(
                            rect,
                            ui.make_persistent_id("nueva-categoria"),
                            Sense::click(),
                        );
                        button.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                ui.is_enabled(),
                                tr("Nueva categoría"),
                            )
                        });
                        if button.hovered() || button.has_focus() {
                            ui.painter().rect_filled(rect, 3., colors.hover);
                        }
                        icon(ui, rect, Icon::Plus, colors.secondary);
                        if button.on_hover_text(tr("Nueva categoría")).clicked() {
                            action = Some(NavAction::Edit(CategoryEditor::new(vec![])));
                        }
                    });
                });
                ui.add_space(4.);
                let none = Scope::Unassigned;
                if nav_row(
                    ui,
                    ui.make_persistent_id("sin-categoria"),
                    tr("Sin categoría"),
                    Icon::Tag,
                    self.count(&none),
                    self.scope == none,
                )
                .clicked()
                {
                    action = Some(NavAction::Select(none));
                }
                for name in self.names() {
                    let category = Scope::Category(name.to_owned());
                    let row = nav_row(
                        ui,
                        ui.make_persistent_id(("categoria", name)),
                        name,
                        Icon::Tag,
                        self.count(&category),
                        self.scope == category,
                    );
                    if row.clicked() {
                        action = Some(NavAction::Select(category));
                    }
                    row.context_menu(|ui| {
                        if let Some(chosen) = manage(ui, name, self.folder(name)) {
                            action = Some(chosen);
                        }
                    });
                }
            });
        action
    }

    pub(super) fn compact_bar(&self, ui: &mut Ui, queue_enabled: bool) -> Option<NavAction> {
        let mut action = None;
        let response = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            for (filter, _, label) in visible_states(queue_enabled, false, false) {
                let scope = Scope::State(filter);
                if tab_label(ui, tr(label), self.scope == scope).clicked() {
                    action = Some(NavAction::Select(scope));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let issues = self.show_filter(Filter::Failed) || self.show_filter(Filter::Space);
                let caption: String = match &self.scope {
                    Scope::State(Filter::Failed) => tr("Con errores").into(),
                    Scope::State(Filter::Space) => tr("Espacio en disco").into(),
                    Scope::State(_) if issues => tr("Filtros").into(),
                    Scope::State(_) => tr("Categorías").into(),
                    Scope::Unassigned => tr("Sin categoría").into(),
                    Scope::Category(name) if name.chars().count() > 22 => {
                        format!("{}…", name.chars().take(21).collect::<String>())
                    }
                    Scope::Category(name) => name.clone(),
                };
                menu_control(ui, &caption, |ui| {
                    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                    // A full-width navigation row otherwise inherits the
                    // popup's 600 point maximum even for two short filters.
                    ui.set_width(224.);
                    if issues {
                        for (filter, kind, label) in STATES {
                            if !matches!(filter, Filter::Failed | Filter::Space) || !self.show_filter(filter) {
                                continue;
                            }
                            let scope = Scope::State(filter);
                            let id = ui.make_persistent_id(("filtro-estado", filter as u8));
                            if nav_row(ui, id, tr(label), kind, self.count(&scope), self.scope == scope).clicked() {
                                action = Some(NavAction::Select(scope));
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    if ui
                        .selectable_label(self.scope == Scope::Unassigned, tr("Sin categoría"))
                        .clicked()
                    {
                        action = Some(NavAction::Select(Scope::Unassigned));
                        ui.close();
                    }
                    ScrollArea::vertical().max_height(235.).show(ui, |ui| {
                        for name in self.names() {
                            let scope = Scope::Category(name.to_owned());
                            if ui.selectable_label(self.scope == scope, name).clicked() {
                                action = Some(NavAction::Select(scope));
                                ui.close();
                            }
                        }
                    });
                    ui.separator();
                    if ui.button(tr("Nueva categoría…")).clicked() {
                        action = Some(NavAction::Edit(CategoryEditor::new(vec![])));
                        ui.close();
                    }
                    if let Scope::Category(selected) = &self.scope
                        && let Some(chosen) = manage(ui, selected, self.folder(selected))
                    {
                        action = Some(chosen);
                    }
                });
            });
        });
        crate::guide::mark(
            ui.ctx(),
            crate::guide::Spot::Navigation,
            response.response.rect,
        );
        action
    }

    pub(super) fn assignment_menu(&self, ui: &mut Ui, hashes: &[&str]) -> Option<NavAction> {
        let mut action = None;
        let category_button = ui.next_auto_id();
        let enter_submenu = category_button.with("focus-first-category");
        if ui.memory(|m| m.has_focus(category_button))
            && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space))
        {
            ui.data_mut(|d| d.insert_temp(enter_submenu, true));
        }
        let menu = transfer_menu::branch(ui, Icon::Tag, tr("Categoría"), |ui| {
            let mut categories = hashes.iter().map(|hash| self.category(hash));
            let first = categories.next().flatten();
            let same_category = categories.all(|category| category == first);
            let targets = || hashes.iter().map(|hash| (*hash).to_owned()).collect();
            let unassigned = ui.selectable_label(same_category && first.is_none(), tr("Sin categoría"));
            if unassigned.enabled()
                && ui.data_mut(|d| d.remove_temp::<bool>(enter_submenu)).unwrap_or(false)
            {
                unassigned.request_focus();
            }
            if unassigned.clicked() {
                action = Some(NavAction::Assign(Edit::Assign {
                    hashes: targets(),
                    name: None,
                }));
                ui.close();
            }
            ScrollArea::vertical().max_height(246.).show(ui, |ui| {
                for name in self.names() {
                    if ui.selectable_label(same_category && first == Some(name), name).clicked() {
                        action = Some(NavAction::Assign(Edit::Assign {
                            hashes: targets(),
                            name: Some(name.to_owned()),
                        }));
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button(tr("Nueva categoría…")).clicked() {
                action = Some(NavAction::Edit(CategoryEditor::new(targets())));
                ui.close();
            }
        });
        if menu.inner.is_none() {
            ui.data_mut(|d| d.remove::<bool>(enter_submenu));
        }
        action
    }
}

impl LibraryUi {
    pub(super) fn category_action(&mut self, action: NavAction, desktop: &Desktop) {
        match action {
            NavAction::Select(scope) => {
                if scope != self.nav.scope && scope == Scope::State(Filter::Queued) {
                    self.queue_preview = Some(scope.clone());
                }
                self.nav.scope = scope;
                if self.nav.scope == Scope::State(Filter::Space) {
                    self.recovery_view.prefer_recovery();
                    if self.search.trim().is_empty() && self.nav.count(&self.nav.scope) == 1
                        && let Some(row) = self.rows.iter().find(|r| self.nav.matches(r) && !self.removing.contains(&r.info_hash))
                    {
                        self.select(row.id);
                    }
                }
            }
            NavAction::Edit(editor) => {
                self.error = None;
                self.dialog = Some(Dialog::Category(editor));
            }
            NavAction::Assign(edit) => match self.nav.edit(&desktop.state_dir, &self.rows, edit) {
                Ok(()) => {
                    self.dialog = None;
                    self.error = None;
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            },
        }
        self.sync_transfer_selection();
    }
}
