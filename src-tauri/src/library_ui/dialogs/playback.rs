use super::*;

#[derive(Default)]
pub(super) struct PlaybackPicker {
    query: String,
    positions: Vec<usize>,
    revision: Option<u64>,
    open: bool,
    composing: bool,
    focus_first: bool,
}

/// Returns the manifest index only on an explicit press or menu selection.
pub(super) fn import_play_button(ui: &mut Ui, import: &mut Import) -> Option<usize> {
    let mut media = import.selection.wanted_media();
    if media.len() < 2 { import.playback.open = false; }
    let first = media.next()?;
    let mut chosen = None;
    ui.add_enabled_ui(!import.paused, |ui| {
        if media.next().is_none() {
            let play =
                egui::Button::new(tr("Añadir y reproducir")).min_size(vec2(0., CONTROL_HEIGHT));
            if ui.add(play).on_hover_text(&first.path).clicked() {
                chosen = Some(first.index);
            }
        } else {
            chosen = import.playback.menu(ui, &import.selection);
        }
    })
    .response
    .on_disabled_hover_text(tr("Desmarca «Añadir en pausa» para reproducir."));
    chosen
}

impl PlaybackPicker {
    fn menu(&mut self, ui: &mut Ui, selection: &Selection) -> Option<usize> {
        let mut shown = false;
        let mut chosen = None;
        let config = egui::containers::menu::MenuConfig::find(ui)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let button = configured_menu_control(ui, tr("Añadir y reproducir…"), config, |ui| {
            shown = true;
            let opening = !self.open;
            ui.set_width((ui.ctx().screen_rect().width() - 34.).clamp(175., 390.));
            if opening {
                self.query.clear();
                self.focus_first = false;
                self.composing = false;
            }
            let mut refresh = opening || self.revision != Some(selection.wanted_revision());
            let mut down = false;
            if selection.wanted_media().len() > 8 {
                let id = ui.make_persistent_id("buscar-multimedia");
                down = down_from_search(ui, id, &mut self.composing);
                let field = search_field(ui, id, &mut self.query, ui.available_width(), tr("Buscar episodio o pista"));
                refresh |= field.changed();
                if opening { field.request_focus(); }
                file_search_hint(field, tr("Busca por nombre o carpeta. Para ver ambos formatos, usa *.mkv *.mp4."));
            } else {
                self.query.clear();
            }
            if refresh {
                selection.matching_media(&self.query, &mut self.positions);
                self.revision = Some(selection.wanted_revision());
            }
            if self.positions.is_empty() {
                ui.weak(tr("Ningún archivo coincide."));
                return;
            }
            // Opening above the import footer can leave very little room below its
            // old anchor. Size from the new results so the popup can place itself.
            let row_height = 27.;
            let spacing = ui.spacing().item_spacing.y;
            let height = ((row_height + spacing) * self.positions.len().min(8) as f32 - spacing)
                .min((ui.ctx().screen_rect().height() - 96.).clamp(row_height, 240.));
            let mut scroll = ScrollArea::vertical().min_scrolled_height(height).max_height(height);
            if refresh || down || self.focus_first { scroll = scroll.vertical_scroll_offset(0.); }
            scroll.show_rows(ui, row_height, self.positions.len(), |ui, rows| {
                for pos in &self.positions[rows] {
                    let file = selection.preview_file(*pos);
                    let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
                    let item = egui::Button::new(name).shortcut_text(folder).truncate().frame_when_inactive(false);
                    let response = ui.push_id(file.index, |ui| {
                        ui.add_sized(vec2(ui.available_width(), row_height), item)
                    }).inner;
                    ui.ctx().accesskit_node_builder(response.id, |node| {
                        if folder.is_empty() { node.set_label(name); }
                        else { node.set_label(format!("{name}  ·  {folder}")); }
                        node.set_description(file.path.as_str());
                    });
                    if self.focus_first && self.positions.first() == Some(pos) {
                        response.request_focus();
                        self.focus_first = false;
                    }
                    if response.on_hover_text(&file.path).clicked() {
                        chosen = Some(file.index);
                        ui.close();
                    }
                }
            });
            if down {
                self.focus_first = true;
                ui.ctx().request_repaint();
            }
        });
        if self.open && ui.input(|input| input.key_pressed(Key::Escape)) {
            button.request_focus();
        }
        self.open = shown;
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, TreeUpdate};

    #[test]
    fn search_requires_an_explicit_choice_and_returns_the_original_manifest_index() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let files = (1..=20).map(|disc| PreviewFile {
            index: disc * 3,
            path: format!("Colección/Disco {disc}/Tema.{}", if disc > 16 { "flac" } else { "ogg" }),
            bytes: 128,
        }).collect();
        let selection = Selection::for_import(files, view::InitialContent::All);
        let mut picker = PlaybackPicker::default();
        let mut render = |events| {
            let mut selected = None;
            let frame = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(540., 360.))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_space(292.);
                    selected = picker.menu(ui, &selection);
                });
            });
            (frame.platform_output.accesskit_update.unwrap(), selected)
        };
        let click = |tree: &TreeUpdate, name: &str| {
            let (id, _) = tree.nodes.iter().find(|(_, n)| n.label() == Some(name)).unwrap();
            egui::Event::AccessKitActionRequest(ActionRequest { target: *id, action: Action::Click, data: None })
        };
        let menu = tr("Añadir y reproducir…");
        let (closed, _) = render(vec![]);
        render(vec![click(&closed, menu)]);
        render(vec![]);
        let (_, chosen) = render(vec![egui::Event::Text("coleccion *.flac".into())]);
        assert!(chosen.is_none());
        render(vec![]);
        let (four, _) = render(vec![]);
        let area = ctx.memory(|m| m.area_rect(m.areas().top_layer_id(egui::Order::Foreground).unwrap().id).unwrap());
        for disc in 17..=20 {
            let path = format!("Colección/Disco {disc}/Tema.flac");
            let row = four.nodes.iter().find(|(_, n)| n.description() == Some(path.as_str())).unwrap();
            let bounds = row.1.bounds().unwrap();
            assert!(bounds.y0 >= f64::from(area.top()) && bounds.y1 <= f64::from(area.bottom()),
                "result {disc} at {bounds:?} exceeds popup {area:?}");
        }
        let (_, chosen) = render(vec![egui::Event::Text(" 20".into())]);
        assert!(chosen.is_none());
        let (filtered, _) = render(vec![]);
        assert!(filtered.nodes.iter().any(|(_, n)| n.description() == Some("Colección/Disco 20/Tema.flac")));
        assert!(!filtered.nodes.iter().any(|(_, n)| n.description() == Some("Colección/Disco 2/Tema.flac")));
        let (_, chosen) = render(vec![click(&filtered, "Tema.flac  ·  Colección/Disco 20")]);
        assert_eq!(chosen, Some(60));
        let (closed, _) = render(vec![]);
        render(vec![click(&closed, menu)]);
        let (fresh, _) = render(vec![]);
        assert!(fresh.nodes.iter().any(|(_, n)| n.description() == Some("Colección/Disco 1/Tema.ogg")));
    }
}
