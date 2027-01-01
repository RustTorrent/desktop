use super::{Action, Edit, Scene, Scenes, SeekPicker, controls};
use crate::engine::scenes::NAME_LIMIT;
use crate::i18n::{tf, tr};
use eframe::egui::{self, Align, Id, Key, Layout, RichText, Ui, vec2};

pub(super) enum Editor {
    Name { at_ms: i64, original: Option<Scene>, name: String, focus: bool },
    Remove(Scene),
}

impl Editor {
    pub(super) fn at_ms(&self) -> i64 {
        match self { Self::Name { at_ms, .. } => *at_ms, Self::Remove(scene) => scene.at_ms }
    }

    pub(super) fn for_time(at_ms: i64, entries: &[Scene]) -> Self {
        match entries.binary_search_by_key(&at_ms, |scene| scene.at_ms) {
            Ok(index) => Self::rename(&entries[index]),
            Err(_) => Self::Name { at_ms, original: None, name: String::new(), focus: true },
        }
    }

    fn rename(scene: &Scene) -> Self {
        Self::Name { at_ms: scene.at_ms, original: Some(scene.clone()), name: scene.name.clone(), focus: true }
    }
}

impl SeekPicker {
    pub(super) fn scene_list(
        &mut self, ui: &mut Ui, scenes: &Scenes, current: Option<i64>, length: i64, seekable: bool,
    ) -> Action {
        if let Some(error) = &self.edit_error {
            ui.label(error);
        }
        if self.scene_editor.is_some() {
            return self.edit_scene(ui, scenes.editing());
        }
        let mut action = Action::Open;
        if let Some(error) = &scenes.load_error {
            ui.label(error);
            if ui.button(tr("Reintentar")).clicked() {
                action = Action::Reload;
            }
        } else if scenes.entries.is_empty() {
            if scenes.loading() {
                ui.spinner();
            } else {
                ui.weak(tr("Aún no has guardado escenas en este archivo."));
            }
        }
        let height = (ui.ctx().screen_rect().height() - 190.).clamp(50., 235.);
        let row_height = 30.;
        let focus = self.focus_scene.take();
        let index = focus.and_then(|at| scenes.entries.binary_search_by_key(&at, |s| s.at_ms).ok());
        let mut list = egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true])
            .id_salt("escenas-del-archivo");
        if let Some(index) = index {
            list = list.vertical_scroll_offset(index as f32 * (row_height + ui.spacing().item_spacing.y));
        }
        list.show_rows(ui, row_height, scenes.entries.len(), |ui, range| {
                for scene in &scenes.entries[range] {
                    ui.push_id(scene.at_ms, |ui| {
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), row_height), Layout::right_to_left(Align::Center), |ui| {
                            if scenes.editing() { ui.disable(); }
                            if controls::button(ui, controls::Icon::Remove, tr("Eliminar escena"), false).clicked() {
                                self.edit_error = None;
                                self.scene_editor = Some(Editor::Remove(scene.clone()));
                            }
                            if controls::button(ui, controls::Icon::Edit, tr("Renombrar escena"), false).clicked() {
                                self.edit_error = None;
                                self.scene_editor = Some(Editor::rename(scene));
                            }
                            let time = controls::time(scene.at_ms);
                            let (button, label) = if scene.name.is_empty() {
                                (egui::Button::new(RichText::new(&time).monospace()), tf("Ir a {0}", &[&time]))
                            } else {
                                (egui::Button::new(&scene.name).right_text(RichText::new(&time).monospace()),
                                    tf("Ir a {0} · {1}", &[&time, &scene.name]))
                            };
                            let button = button.truncate().min_size(vec2(ui.available_width(), row_height));
                            let enabled = seekable && (0..length).contains(&scene.at_ms);
                            let response = ui.add_enabled(enabled, button);
                            ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(label.as_str()));
                            if focus == Some(scene.at_ms) { response.request_focus(); }
                            if response.on_hover_text(label).clicked() {
                                action = Action::Seek(scene.at_ms);
                            }
                        });
                    });
                }
            });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(tr("Cerrar")).clicked() { action = Action::Close; }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = ui.add_enabled(current.is_some() && !scenes.editing(),
                    egui::Button::new(tr("Guardar escena")).min_size(vec2(82., 28.)));
                if focus.is_some() && index.is_none() { add.request_focus(); }
                if add.clicked() && let Some(at) = current {
                    self.edit_error = None;
                    self.scene_editor = Some(Editor::for_time(at, &scenes.entries));
                }
            });
        });
        action
    }

    fn edit_scene(&mut self, ui: &mut Ui, saving: bool) -> Action {
        let mut action = Action::Open;
        let cancel;
        match self.scene_editor.as_mut().unwrap() {
            Editor::Name { at_ms, original, name, focus } => {
                ui.label(RichText::new(controls::time(*at_ms)).monospace());
                let label = ui.label(tr("Nombre de la escena"));
                let id = Id::new("nombre-de-escena");
                let enter = !saving && ui.memory(|m| m.has_focus(id))
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                let entry = ui.add_enabled(!saving, egui::TextEdit::singleline(name)
                    .id(id).hint_text(tr("Nombre opcional")).char_limit(NAME_LIMIT)
                    .desired_width(f32::INFINITY)).labelled_by(label.id);
                ui.ctx().accesskit_node_builder(entry.id, |n| n.set_label(tr("Nombre de la escena")));
                if std::mem::take(focus) { entry.request_focus(); }
                let (submit, discard) = editor_buttons(ui, tr("Guardar"), saving);
                cancel = discard;
                if submit || enter {
                    action = Action::Edit(match original {
                        Some(scene) => Edit::Rename { expected: scene.clone(), name: name.clone() },
                        None => Edit::Add { at_ms: *at_ms, name: name.clone() },
                    });
                }
            }
            Editor::Remove(scene) => {
                ui.strong(tr("¿Eliminar esta escena?"));
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(controls::time(scene.at_ms));
                    if !scene.name.is_empty() { ui.label(&scene.name); }
                });
                let (remove, discard) = editor_buttons(ui, tr("Eliminar"), saving);
                cancel = discard;
                if remove { action = Action::Edit(Edit::Remove(scene.clone())); }
            }
        }
        if cancel {
            self.focus_scene = self.scene_editor.take().map(|editor| editor.at_ms());
            self.edit_error = None;
        }
        action
    }
}

fn editor_buttons(ui: &mut Ui, confirm: &str, saving: bool) -> (bool, bool) {
    ui.separator();
    ui.horizontal(|ui| {
        let cancel = ui.add_enabled(!saving, egui::Button::new(tr("Cancelar")).min_size(vec2(72., 28.)));
        let submit = ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled(!saving, egui::Button::new(RichText::new(confirm).color(controls::TEXT))
                .fill(controls::OXIDE).min_size(vec2(72., 28.)))
        }).inner;
        (submit.clicked(), cancel.clicked())
    }).inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{ActionRequest, NodeId};

    fn click(id: NodeId) -> Vec<egui::Event> {
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target: id, action: egui::accesskit::Action::Click, data: None,
        })]
    }

    #[test]
    fn scene_editor_keeps_the_captured_time_and_exposes_named_actions_in_a_small_player() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let scene = Scene { at_ms: 13_614, name: "Costa al amanecer".into() };
        let mut shelf = Scenes::default();
        shelf.entries = vec![scene.clone()];
        let mut picker = SeekPicker::new_scene(&ctx, scene.at_ms, &shelf.entries);
        let draw = |p: &mut SeekPicker, events| {
            let mut action = Action::Open;
            let frame = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 350.))),
                events, ..Default::default()
            }, |ctx| {
                action = p.show(ctx, 60_000, true, |p, ui| p.scene_list(ui, &shelf, Some(46_000), 60_000, true));
            });
            (action, frame.platform_output.accesskit_update.unwrap())
        };
        let control = |tree: &egui::accesskit::TreeUpdate, key: &str| {
            let (id, node) = tree.nodes.iter().find(|(_, n)| n.label() == Some(key))
                .unwrap_or_else(|| panic!("Missing {key}"));
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= 600. && bounds.y0 >= 0. && bounds.y1 <= 350.);
            *id
        };
        for _ in 0..3 { draw(&mut picker, vec![]); }
        let (_, edit) = draw(&mut picker, vec![]);
        assert!(edit.nodes.iter().any(|(_, n)| n.value() == Some("Costa al amanecer")));
        let save = control(&edit, tr("Guardar"));
        let (action, _) = draw(&mut picker, click(save));
        assert!(matches!(action, Action::Edit(Edit::Rename { expected, name }) if expected == scene && name == scene.name));
        let cancel = control(&edit, tr("Cancelar"));
        draw(&mut picker, click(cancel));
        let (_, list) = draw(&mut picker, vec![]);
        let jump = tf("Ir a {0} · {1}", &[&"0:13", &scene.name]);
        let go = control(&list, &jump);
        assert!(matches!(draw(&mut picker, click(go)).0, Action::Seek(13_614)));
        let (_, list) = draw(&mut picker, vec![]);
        let remove = control(&list, tr("Eliminar escena"));
        draw(&mut picker, click(remove));
        let (_, confirm) = draw(&mut picker, vec![]);
        let delete = control(&confirm, tr("Eliminar"));
        assert!(matches!(draw(&mut picker, click(delete)).0, Action::Edit(Edit::Remove(original)) if original == scene));

        let mut fresh = SeekPicker::new_scene(&ctx, 3_201, &[]);
        for _ in 0..2 { draw(&mut fresh, vec![]); }
        let (_, draft) = draw(&mut fresh, vec![]);
        assert!(matches!(draw(&mut fresh, click(control(&draft, tr("Guardar")))).0,
            Action::Edit(Edit::Add { at_ms: 3_201, name }) if name.is_empty()));
    }
}
