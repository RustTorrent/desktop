use super::*;
use crate::library_ui::categories::Navigation;
use std::path::{Component, Path};

const HISTORY_LIMIT: usize = 5;
pub(super) const INLINE_CATEGORY_WIDTH: f32 = 525.;

pub(in crate::library_ui) struct RecentFolders(Vec<PathBuf>);

impl RecentFolders {
    pub(super) fn last_available(&self) -> Option<PathBuf> {
        self.0.first().filter(|path| path.is_dir()).cloned()
    }

    pub(super) fn load(state: &Path) -> Self {
        let paths = std::fs::File::open(state.join("recent-folders.json"))
            .ok()
            .and_then(|file| serde_json::from_reader::<_, Vec<PathBuf>>(file).ok())
            .unwrap_or_default();
        let mut recent = Self(Vec::new());
        for path in paths {
            if path.is_absolute() && !recent.0.contains(&path) {
                recent.0.push(path);
                if recent.0.len() == HISTORY_LIMIT {
                    break;
                }
            }
        }
        recent
    }

    pub(super) fn remember(&mut self, state: &Path, path: &Path) {
        if !path.is_absolute() || self.0.first().is_some_and(|p| p == path) {
            return;
        }
        self.0.retain(|p| p != path);
        self.0.insert(0, path.to_owned());
        self.0.truncate(HISTORY_LIMIT);
        // A history write is optional. The transfer has already been saved by the engine.
        let _ = crate::folders::write_json(&state.join("recent-folders.json"), &self.0);
    }
}

// Prefer whole trailing folder names. When even the leaf is too long, keep its ending.
pub(crate) fn compact_path(path: &Path, fits: impl Fn(&str) -> bool) -> String {
    let full = path.display().to_string();
    if fits(&full) {
        return full;
    }
    let root: PathBuf = path
        .components()
        .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    let parts: Vec<_> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy()),
            _ => None,
        })
        .collect();
    let sep = std::path::MAIN_SEPARATOR_STR;
    let mut prefix = format!("{}…{sep}", root.display());
    if !fits(&prefix) {
        prefix = "…".into();
    }
    let mut tail = String::new();
    for part in parts.iter().rev() {
        let candidate = if tail.is_empty() {
            part.to_string()
        } else {
            format!("{part}{sep}{tail}")
        };
        if !fits(&format!("{prefix}{candidate}")) {
            break;
        }
        tail = candidate;
    }
    if !tail.is_empty() {
        return format!("{prefix}{tail}");
    }
    let leaf = parts.last().map(|p| p.as_ref()).unwrap_or(&full);
    let offsets: Vec<_> = leaf.char_indices().map(|(i, _)| i).collect();
    let first = offsets.partition_point(|&i| !fits(&format!("{prefix}{}", &leaf[i..])));
    format!(
        "{prefix}{}",
        &leaf[offsets.get(first).copied().unwrap_or(leaf.len())..]
    )
}

fn compact_download_path(path: &Path, fits: impl Fn(&str) -> bool) -> String {
    let full = path.display().to_string();
    // On narrow panels preserve the drive and parent folder before the hash.
    if fits(&full) {
        return full;
    }
    if let (Some(parent), Some(leaf)) = (path.parent(), path.file_name().and_then(|s| s.to_str()))
        && leaf.len() == 40 && leaf.bytes().all(|b| b.is_ascii_hexdigit()) {
        let suffix = format!("{}{}…{}", std::path::MAIN_SEPARATOR, &leaf[..8], &leaf[36..]);
        let prefix = compact_path(parent, |text| fits(&format!("{text}{suffix}")));
        let short = format!("{}{suffix}", prefix.trim_end_matches(std::path::MAIN_SEPARATOR));
        if fits(&short) { return short; }
    }
    compact_path(path, fits)
}

pub(in crate::library_ui) fn copyable_download_path(ui: &mut Ui, path: &Path, caption: Option<&str>, color: Color32) {
    let full = path.display().to_string();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = ui.available_width().max(1.);
    let short = compact_download_path(path, |text| {
        ui.painter().layout_no_wrap(text.to_owned(), font.clone(), color).size().x <= width
    });
    let value = ui.add(egui::Label::new(RichText::new(short).color(color)).sense(Sense::click()).truncate());
    let label = caption.unwrap_or(&full);
    value.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    ui.ctx().accesskit_node_builder(value.id, |node| {
        node.set_label(label);
        node.set_description(if caption.is_some() { full.as_str() } else { tr("Copiar ubicación") });
    });
    if value.on_hover_text(format!("{full}\n{}", tr("Copiar ubicación")))
        .on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        ui.ctx().copy_text(full);
    }
}

pub(super) fn settings_folder_button(ui: &mut Ui, path: &Path) -> egui::Response {
    let width = ui.available_width();
    folder_button(ui, path, width)
}

// Callers reserve the trailing menu or clear button before sizing the field.
// Only the path text can shrink when the user chooses another directory.
pub(in crate::library_ui) fn folder_button(ui: &mut Ui, path: &Path, width: f32) -> egui::Response {
    let width = width.max(1.);
    let colors = Palette::of(ui);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), colors.ink)
    };
    let browse = measure(tr("Cambiar…"));
    let end_width = browse.size().x + 20.;
    let name_width = (width - end_width - 35.).max(1.);
    let short = compact_path(path, |text| measure(text).size().x <= name_width);
    let name = measure(&short);
    let (rect, response) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::click());
    let full = path.display().to_string();
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            tr("Cambiar carpeta de destino"),
        )
    });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_description(full.as_str()));
    let active = response.hovered() || response.has_focus();
    ui.painter()
        .rect_filled(rect, 4., if active { colors.hover } else { colors.field });
    ui.painter().rect_stroke(
        rect,
        4.,
        Stroke::new(
            1.,
            if response.has_focus() {
                colors.oxide
            } else {
                colors.line
            },
        ),
        egui::StrokeKind::Inside,
    );
    let middle = rect.center().y;
    let end = (rect.right() - end_width).max(rect.left());
    icon(
        ui,
        Rect::from_center_size(pos2(rect.left() + 16., middle), vec2(19., 19.)),
        Icon::Open,
        colors.oxide,
    );
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter
        .with_clip_rect(
            Rect::from_min_max(pos2(rect.left(), rect.top()), pos2(end, rect.bottom()))
                .intersect(ui.clip_rect()),
        )
        .galley(
            pos2(rect.left() + 30., middle - name.size().y / 2.),
            name,
            colors.ink,
        );
    painter.line_segment(
        [pos2(end, middle - 7.), pos2(end, middle + 7.)],
        Stroke::new(1., colors.line),
    );
    painter.galley(
        pos2(end + 10., middle - browse.size().y / 2.),
        browse,
        colors.ink,
    );
    response
        .on_hover_text(full)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Default)]
pub(super) struct ImportDestination {
    pub(super) category: Option<String>,
    pub(super) last: Option<PathBuf>,
    pub(super) chosen: Option<PathBuf>,
}

impl ImportDestination {
    fn automatic<'a>(&'a self, nav: &'a Navigation, default: &'a Path) -> &'a Path {
        self.category.as_deref().and_then(|name| nav.folder(name))
            .or(self.last.as_deref())
            .unwrap_or(default)
    }

    pub(super) fn root<'a>(&'a self, nav: &'a Navigation, default: &'a Path) -> &'a Path {
        self.chosen.as_deref().unwrap_or_else(|| self.automatic(nav, default))
    }

    pub(super) fn category_exists(&self, nav: &Navigation) -> bool {
        self.category.as_deref().is_none_or(|name| nav.names().any(|other| other == name))
    }
}

fn category_control(ui: &mut Ui, nav: &Navigation, destination: &mut ImportDestination, own_row: bool) {
    let label = tr("Categoría de la descarga");
    let none = tr("Sin categoría");
    let current = destination.category.as_deref().unwrap_or(none).to_owned();
    let available = ui.available_width();
    let width = if own_row { available } else { (available * 0.24).clamp(100., 162.).min(available) };
    let combo = ui.scope(|ui| {
        // ComboBox::width is only a minimum. Bound the child before the
        // selected name is laid out so the folder keeps its share of the row.
        ui.set_width(width);
        align_choice_contents(ui, 10., ui.text_style_height(&egui::TextStyle::Button));
        let spacing = ui.spacing();
        let font = egui::TextStyle::Button.resolve(ui.style());
        let caption = middle_ellipsis(ui, &current, &font, width - 2. * spacing.button_padding.x - spacing.icon_spacing - spacing.icon_width);
        egui::ComboBox::from_id_salt("import-category")
            .selected_text(caption)
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                let available = (ui.ctx().screen_rect().width() - 32.).max(1.);
                let limit = ui.available_width().max(340.).min(available);
                let font = egui::TextStyle::Button.resolve(ui.style());
                let padding = 2. * ui.spacing().button_padding.x;
                let mut menu_width = ui.available_width().min(limit);
                for name in std::iter::once(none).chain(nav.names()) {
                    if menu_width >= limit { break; }
                    let line = ui.painter().layout_no_wrap(name.to_owned(), font.clone(), ui.visuals().text_color());
                    menu_width = menu_width.max(line.size().x.ceil() + padding).min(limit);
                }
                ui.set_width(menu_width);
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                    for category in std::iter::once(None).chain(nav.names().map(Some)) {
                        let selected = destination.category.as_deref() == category;
                        if ui.add(egui::Button::selectable(selected, category.unwrap_or(none)).wrap()).clicked() {
                            destination.category = category.map(str::to_owned);
                            ui.close();
                        }
                    }
                });
            }).response
    }).inner;
    ui.ctx().accesskit_node_builder(combo.id, |node| {
        node.set_label(label);
        node.set_value(current.as_str());
        node.set_description(current.as_str());
    });
    combo.on_hover_text(format!("{label} · {current}"));
}

fn copy_transfer_folder(ui: &mut Ui, path: &Path) {
    const INSET_X: f32 = 10.;
    const INSET_Y: f32 = 7.;
    const GAP: f32 = 4.;
    let label = tr("Copiar ruta de la transferencia");
    let colors = Palette::of(ui);
    let full = path.display().to_string();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = (ui.available_width() - 2. * INSET_X).max(1.);
    let title = ui.painter().layout(label.to_owned(), font.clone(), colors.ink, width);
    let detail = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), colors.secondary);
    let short = compact_download_path(path, |text| detail(text).size().x <= width);
    let detail = detail(&short);
    let block_height = title.size().y + GAP + detail.size().y;
    let size = vec2(title.size().x.max(detail.size().x) + 2. * INSET_X, block_height + 2. * INSET_Y);
    let copy = ui.add(egui::Button::new("").min_size(size));
    let top = pos2(copy.rect.left() + INSET_X, copy.rect.center().y - block_height / 2.);
    let below = top + vec2(0., title.size().y + GAP);
    ui.painter().galley(top, title, colors.ink);
    ui.painter().galley(below, detail, colors.secondary);
    ui.ctx().accesskit_node_builder(copy.id, |node| {
        node.set_label(label);
        node.set_description(full.as_str());
    });
    if copy.on_hover_text(&full).clicked() {
        ui.ctx().copy_text(full);
        ui.close();
    }
}

pub(super) fn controls(ui: &mut Ui, nav: &Navigation, default: &Path, destination: &mut ImportDestination, recent: &RecentFolders, hash: &str) -> bool {
    let colors = Palette::of(ui);
    let mut next = None;
    let mut browse = false;
    let categories = nav.names().next().is_some() || destination.category.is_some();
    let separate = categories && ui.available_width() < INLINE_CATEGORY_WIDTH;
    if separate {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            ui.label(RichText::new(tr("Categoría")).color(colors.secondary));
            category_control(ui, nav, destination, true);
        });
    }
    ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.;
        ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        if categories && !separate {
            ui.label(RichText::new(tr("Categoría")).color(colors.secondary));
            category_control(ui, nav, destination, false);
        }
        ui.label(RichText::new(tr("Guardar en")).color(colors.secondary));
        let path = destination.root(nav, default);
        let automatic = destination.automatic(nav, default);
        let can_reset = destination.chosen.is_some();
        let choices = std::iter::once(default)
            .chain(
                recent
                    .0
                    .iter()
                    .map(PathBuf::as_path)
                    .filter(|p| *p != default),
            )
            .filter(|p| *p != path && !(can_reset && *p == automatic))
            .collect::<Vec<_>>();
        let menu_width = CONTROL_HEIGHT + ui.spacing().item_spacing.x;
        let width = (ui.available_width() - menu_width).max(1.);
        browse = folder_button(ui, path, width).clicked();
        let menu = menu_control(ui, "", |ui| {
            ui.set_max_width((ui.ctx().screen_rect().width() - 70.).clamp(195., 470.));
            copy_transfer_folder(ui, &path.join(hash));
            if can_reset || !choices.is_empty() {
                ui.separator();
            }
            if can_reset {
                let label = if destination.category.as_deref().and_then(|name| nav.folder(name)).is_some() {
                    tr("Usar carpeta de la categoría")
                } else {
                    tr("Usar carpeta sugerida")
                };
                if ui.button(label).on_hover_text(automatic.display().to_string()).clicked() {
                    next = Some(None);
                    ui.close();
                }
            }
            for dir in choices {
                let full = dir.display().to_string();
                let font = egui::TextStyle::Button.resolve(ui.style());
                let width = ui.available_width() - 2. * ui.spacing().button_padding.x;
                let short = compact_path(dir, |s| {
                    ui.painter().layout_no_wrap(s.to_owned(), font.clone(), colors.ink).size().x <= width
                });
                let choice = ui.add(egui::Button::new(short).truncate());
                ui.ctx().accesskit_node_builder(choice.id, |node| node.set_label(full.as_str()));
                if choice.on_hover_text(full).clicked() {
                    next = Some(Some(dir.to_owned()));
                    ui.close();
                }
            }
        });
        ui.ctx()
            .accesskit_node_builder(menu.id, |node| node.set_label(tr("Opciones de destino")));
        menu.on_hover_text(tr("Opciones de destino"));
    });
    if let Some(dir) = next {
        destination.chosen = dir;
    }
    browse
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_choices_share_the_painted_baseline_of_their_captions() {
        for (scale, width) in [1., 1.25, 1.5, 2.].into_iter().flat_map(|scale| [(scale, 420.), (scale, 660.)]) {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))),
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut destination = ImportDestination { category: Some("Documentos".into()), ..Default::default() };
                    controls(ui, &Navigation::default(), Path::new("Downloads"), &mut destination, &RecentFolders(vec![]), "abc");
                    super::super::settings::choice_row(ui, "Idioma", "Português", false, |_| {});
                });
            });
            let baseline = |label: &str| {
                let text = output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(text),
                    _ => None,
                }).unwrap_or_else(|| panic!("missing painted text: {label}"));
                let row = &text.galley.rows[0];
                ((text.pos.y + row.pos.y + row.glyphs[0].pos.y) * scale).round()
            };
            for (caption, value) in [(tr("Categoría"), "Documentos"), ("Idioma", "Português")] {
                let offset = baseline(caption) - baseline(value);
                assert!(offset.abs() <= 1., "{caption} and {value} are offset by {offset} physical pixels at {scale}×, width {width}");
            }
        }
    }

    #[test]
    fn long_import_categories_keep_the_destination_visible_and_wrap_the_full_choices() {
        use egui::accesskit::{Action, ActionRequest};

        let temp = tempfile::tempdir().unwrap();
        let first = "Cartografía histórica y seguimiento de las estaciones de observación del litoral · Costa Norte";
        let second = "Cartografía histórica y seguimiento de las estaciones de observación del litoral · Costa Sur";
        let mut nav = Navigation::default();
        nav.load(temp.path()).unwrap();
        for (name, folder) in [(first, "Norte"), (second, "Sur")] {
            nav.edit(temp.path(), &[], crate::library_ui::categories::Edit::Create {
                name: name.into(), assign: vec![], folder: Some(temp.path().join(folder)),
            }).unwrap();
        }
        let hash = "0123456789abcdef0123456789abcdef01234567";
        for width in [420., 660.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut destination = ImportDestination::default();
            let draw = |dest: &mut ImportDestination, events| ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))), events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls(ui, &nav, temp.path(), dest, &RecentFolders(vec![]), hash);
                });
            });
            let button = |frame: &egui::FullOutput, name: &str| {
                let (id, node) = frame.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
                    .find(|(_, n)| n.label() == Some(name)).unwrap();
                (*id, node.bounds().unwrap())
            };
            let click = |target| vec![egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })];
            let label = tr("Categoría de la descarga");
            let initial = draw(&mut destination, vec![]);
            let (selector, bounds) = button(&initial, label);
            draw(&mut destination, click(selector));
            draw(&mut destination, vec![]);
            let menu = draw(&mut destination, vec![]);
            for name in [first, second] {
                let item = button(&menu, name).1;
                assert!(item.x0 >= 0. && item.x1 <= f64::from(width));
                assert!(menu.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text() == name && !text.galley.elided && text.galley.rows.len() >= 2
                       && shape.clip_rect.contains_rect(text.visual_bounding_rect()))), "incomplete open choice: {name} at {width}");
            }
            draw(&mut destination, click(button(&menu, second).0));
            let selected = draw(&mut destination, vec![]);
            assert_eq!(destination.root(&nav, temp.path()), temp.path().join("Sur"));
            assert_eq!(button(&selected, label).1, bounds, "selecting a category moved the field");
            let folder = button(&selected, tr("Cambiar carpeta de destino")).1;
            let options = button(&selected, tr("Opciones de destino")).1;
            assert!(folder.width() >= 118. && folder.x1 < options.x0 && options.x1 <= f64::from(width));
            assert!(selected.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
                if text.galley.text().starts_with("Car") && text.galley.text().ends_with("Sur") && !text.galley.elided)));
        }
    }

    #[test]
    fn import_and_category_folder_actions_stay_at_the_right_edge_when_paths_change() {
        use crate::library_ui::navigation::category_folder_control;
        let short = Path::new("media");
        let long = short.join("exports".repeat(18));
        for width in [390., 504., 555., 700.] {
            for scale in [1., 1.25, 1.5, 2.] {
                for category_editor in [false, true] {
                    let ctx = egui::Context::default();
                    ctx.enable_accesskit();
                    let mut previous = None;
                    for path in [short, long.as_path()] {
                        let mut input = egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 320.))),
                            ..Default::default()
                        };
                        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                        let frame = ctx.run(input, |ctx| {
                            egui::CentralPanel::default().frame(Frame::NONE.inner_margin(15)).show(ctx, |ui| {
                                if category_editor {
                                    category_folder_control(ui, &mut Some(path.to_owned()));
                                } else {
                                    let mut dest = ImportDestination { category: Some("Documentos".into()), ..Default::default() };
                                    controls(ui, &Navigation::default(), path, &mut dest, &RecentFolders(vec![]), "abc");
                                }
                            });
                        });
                        let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
                        let bounds = |label: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
                            .unwrap_or_else(|| panic!("missing {label}")).1.bounds().unwrap();
                        let field = bounds(tr("Cambiar carpeta de destino"));
                        let action = bounds(tr(if category_editor { "Quitar carpeta de la categoría" } else { "Opciones de destino" }));
                        assert_eq!(*previous.get_or_insert((field, action)), (field, action));
                        let near = |a: f64, b: f64| ((a - b) * f64::from(scale)).abs() <= 1.;
                        assert!(field.x1 < action.x0 && near(field.y0, action.y0) && near(field.y1, action.y1));
                        assert!(near(action.width(), f64::from(CONTROL_HEIGHT)));
                        assert!(near(action.x1, f64::from(width - 15.)), "{width} at {scale}x: {action:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn settings_folder_fills_the_column_for_any_path() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(380.);
                let short = Path::new("media");
                let long = short.join("exports".repeat(12));
                let expected = ui.available_width();
                for path in [short, long.as_path()] {
                    let rect = settings_folder_button(ui, path).rect;
                    assert!((rect.width() - expected).abs() < 1.);
                    assert_eq!(rect.height(), CONTROL_HEIGHT);
                }
            });
        });
    }

    #[test]
    fn long_paths_keep_the_last_directory_and_fit_without_splitting_unicode() {
        let dir = std::env::temp_dir()
            .join("Biblioteca de grabaciones")
            .join("Películas")
            .join("Rodaje 🎬");
        let full = dir.display().to_string();
        assert_eq!(compact_path(&dir, |_| true), full);
        let short = compact_path(&dir, |s| s.chars().count() <= 22);
        assert!(short.contains('…') && short.ends_with("Rodaje 🎬") && short.chars().count() <= 22);
        let narrow = compact_path(&dir, |s| s.chars().count() <= 7);
        assert!(narrow.ends_with('🎬') && narrow.chars().count() <= 7);
    }

    #[test]
    fn transfer_path_keeps_the_folder_and_identifiable_ends_of_the_hash() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let path = std::env::temp_dir().join("Expediciones").join("Rodaje 🎬").join(hash);
        assert_eq!(compact_download_path(&path, |_| true), path.display().to_string());
        let short = compact_download_path(&path, |s| s.chars().count() <= 35);
        assert!(short.contains("Rodaje 🎬") && short.ends_with("01234567…4567"), "{short}");
        let narrow = compact_download_path(&path, |s| s.chars().count() <= 9);
        assert!(narrow.chars().count() <= 9 && narrow.ends_with("67"), "{narrow}");
    }

    #[test]
    fn import_copies_the_current_transfer_path_without_creating_it_or_changing_the_choice() {
        use egui::accesskit::{Action, ActionRequest, NodeId};

        let dir = tempfile::tempdir().unwrap();
        let default = dir.path().join("Descargas");
        let other = dir.path().join("Sesión de rodaje");
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let nav = Navigation::default();
        for (width, chosen, recent) in [
            (440., None, RecentFolders(vec![])),
            (720., Some(other.clone()), RecentFolders(vec![other.clone()])),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut dest = ImportDestination { chosen: chosen.clone(), ..Default::default() };
            let expected = chosen.as_deref().unwrap_or(&default).join(hash);
            let mut draw = |events| ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 330.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!controls(ui, &nav, &default, &mut dest, &recent, hash));
                });
            }).platform_output;
            let button = |frame: &egui::PlatformOutput, name| -> NodeId {
                frame.accesskit_update.as_ref().unwrap().nodes.iter()
                    .find(|(_, n)| n.label() == Some(tr(name))).unwrap().0
            };
            let click = |target| vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target, action: Action::Click, data: None,
            })];
            draw(vec![]);
            let menu = button(&draw(vec![]), "Opciones de destino");
            draw(click(menu));
            // The popup measures its content before egui positions it against the viewport.
            draw(vec![]);
            let opened = draw(vec![]);
            let copy = button(&opened, "Copiar ruta de la transferencia");
            let node = &opened.accesskit_update.as_ref().unwrap().nodes.iter()
                .find(|(id, _)| *id == copy).unwrap().1;
            assert_eq!(node.description(), expected.to_str());
            let bounds = node.bounds().unwrap();
            assert!(
                bounds.x0 >= 0. && bounds.x1 <= f64::from(width)
                    && bounds.y0 >= 0. && bounds.y1 <= 330. && bounds.height() > f64::from(CONTROL_HEIGHT),
                "Copy button {bounds:?} outside the {width} × 330 viewport"
            );
            let copied = draw(click(copy));
            assert!(copied.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(s) if Some(s.as_str()) == expected.to_str())));
            assert!(!draw(vec![]).accesskit_update.unwrap().nodes.iter()
                .any(|(_, n)| n.label() == Some(tr("Copiar ruta de la transferencia"))));
            assert_eq!(dest.chosen, chosen);
            assert!(!expected.exists());
        }
    }

    #[test]
    fn recent_destinations_are_bounded_and_move_to_front_on_reuse() {
        let tmp = tempfile::tempdir().unwrap();
        let mut recent = RecentFolders::load(tmp.path());
        let paths: Vec<_> = (0..7).map(|i| tmp.path().join(i.to_string())).collect();
        for p in &paths {
            recent.remember(tmp.path(), p);
        }
        recent.remember(tmp.path(), &paths[3]);
        let restored = RecentFolders::load(tmp.path());
        assert_eq!(restored.0, [3, 6, 5, 4, 2].map(|i| paths[i].clone()));
    }
}
