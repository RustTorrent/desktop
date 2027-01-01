use super::Browser;
use crate::{
    i18n::{tf, tr},
    player::{Track, Tracks},
    watch::{controls, decoder::Command},
};
use eframe::egui::{
    self, Event, Key,
    accesskit::{Action, ActionRequest, Node, NodeId, Role, Toggled, TreeUpdate},
};

fn track(id: i32, name: String) -> Track {
    Track { id, name, description: None, language: None, format: None }
}

fn fixture() -> Tracks {
    let mut audio: Vec<_> = (0..40).map(|i| track(12 + 5 * i, format!("Audio {i:02}"))).collect();
    for index in [3, 32] {
        audio[index].name = "Crónica".into();
        audio[index].format = Some("AAC".into());
    }
    let subtitles = (0..37).map(|i| track(80 + 7 * i, format!("Texto {i:02}"))).collect();
    Tracks { audio, subtitles, audio_id: 12 + 5 * 37, subtitle_id: 80 + 7 * 34, ..Default::default() }
}

fn event(target: NodeId, action: Action) -> Vec<Event> {
    vec![Event::AccessKitActionRequest(ActionRequest { target, action, data: None })]
}

fn key(key: Key) -> Vec<Event> {
    key_with(key, egui::Modifiers::NONE)
}

fn key_with(key: Key, modifiers: egui::Modifiers) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key {
        key, physical_key: Some(key), pressed, repeat: false, modifiers,
    }).into()
}

#[derive(Debug, PartialEq, Eq)]
enum Selection { Audio(i32), Subtitle(i32) }

struct BrowserTest {
    ctx: egui::Context,
    browser: Browser,
    tracks: Tracks,
    height: f32,
    menu: bool,
    commands: Vec<Selection>,
}

struct Frame {
    tree: TreeUpdate,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Frame {
    fn item(&self, label: &str) -> &(NodeId, Node) {
        self.tree.nodes.iter().find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label} in {:?}", self.tree.nodes.iter()
                .filter_map(|(_, node)| node.label()).collect::<Vec<_>>()))
    }

    fn assert_checked_and_visible(&self, label: &str) {
        let (_, row) = self.item(label);
        assert_eq!((row.role(), row.toggled()), (Role::RadioButton, Some(Toggled::True)));
        let bounds = row.bounds().unwrap();
        let footer = self.item(tr("Añadir desde archivo…")).1.bounds().unwrap();
        assert!(bounds.y1 <= footer.y0 && footer.y1 <= 350. && bounds.width() <= 300.5,
            "{label}: {bounds:?}, footer {footer:?}");
        assert!(self.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
            if text.galley.text() == label && !text.galley.elided
                && shape.clip_rect.expand(0.5).contains_rect(text.visual_bounding_rect())
                && text.visual_bounding_rect().bottom() <= footer.y0 as f32)),
            "{label} should be entirely painted above the footer");
    }
}

impl BrowserTest {
    fn new(height: f32) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        Self { ctx, browser: Browser::default(), tracks: fixture(), height, menu: false, commands: vec![] }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        ui.set_width(300.);
        controls::set_style(ui);
        ui.label(tr("Recordar idiomas para este torrent"));
        ui.separator();
        if let Some(command) = self.browser.show(ui, &self.tracks, self.height) {
            self.commands.push(match command {
                Command::Audio(id) => Selection::Audio(id),
                Command::Subtitle(id) => Selection::Subtitle(id),
                _ => panic!("Unexpected track action"),
            });
        }
        ui.separator();
        let _ = ui.button(tr("Añadir desde archivo…"));
    }

    fn frame(&mut self, events: Vec<Event>) -> Frame {
        let ctx = self.ctx.clone();
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 350.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if self.menu {
                    let (_, open) = egui::containers::menu::MenuButton::new(tr("Pistas"))
                        .config(egui::containers::menu::MenuConfig::default()
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
                        .ui(ui, |ui| self.contents(ui));
                    if open.is_none() { self.browser.closed(); }
                } else {
                    let bounds = egui::Rect::from_min_size(ui.next_widget_position(), egui::vec2(300., ui.available_height()));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| self.contents(ui));
                }
            });
        });
        Frame { tree: output.platform_output.accesskit_update.unwrap(), shapes: output.shapes }
    }

    fn draw(&mut self, events: Vec<Event>) -> Frame {
        self.frame(events);
        self.frame(vec![]);
        self.frame(vec![])
    }
}

#[test]
fn compact_browser_reveals_the_active_audio_and_subtitle_on_open_tab_change_and_reopen() {
    for height in [190., 225.] {
        let mut ui = BrowserTest::new(height);
        let audio = ui.draw(vec![]);
        audio.assert_checked_and_visible("Audio 37");
        let subtitles = ui.draw(event(audio.item(tr("Subtítulos")).0, Action::Click));
        subtitles.assert_checked_and_visible("Texto 34");
        let off = subtitles.item(tr("Desactivados")).1.bounds().unwrap();
        assert!(off.y1 <= subtitles.item("Texto 34").1.bounds().unwrap().y0);
        let audio = ui.draw(event(subtitles.item(tr("Audio")).0, Action::Click));
        audio.assert_checked_and_visible("Audio 37");
        ui.browser.closed();
        ui.tracks.audio_id = ui.tracks.audio[7].id;
        let reopened = ui.draw(vec![]);
        reopened.assert_checked_and_visible("Audio 07");
        assert!(ui.commands.is_empty(), "Opening a list or changing sections must not switch tracks");
    }
}

#[test]
fn typing_and_navigating_duplicate_track_names_only_selects_the_original_id_on_enter() {
    let mut ui = BrowserTest::new(190.);
    let initial = ui.draw(vec![]);
    let search = initial.item(tr("Buscar pistas")).0;
    assert_eq!(ui.draw(event(search, Action::Focus)).tree.focus, search);
    let mut type_and_down = vec![Event::Text("aaC cronica".into())];
    type_and_down.extend(key(Key::ArrowDown));
    let first = ui.draw(type_and_down);
    let duplicate = |ordinal: usize| format!("Crónica · {} · AAC", tf("Pista {0}", &[&ordinal]));
    assert_eq!(first.tree.focus, first.item(&duplicate(4)).0);
    let second = ui.draw(key(Key::ArrowDown));
    assert_eq!(second.tree.focus, second.item(&duplicate(33)).0);
    assert_eq!(second.item(&duplicate(33)).1.toggled(), Some(Toggled::False));
    let first = ui.draw(key(Key::ArrowUp));
    assert_eq!(first.tree.focus, first.item(&duplicate(4)).0);
    let second = ui.draw(key(Key::ArrowDown));
    assert_eq!(second.tree.focus, second.item(&duplicate(33)).0);
    let editing = ui.draw(key_with(Key::F, egui::Modifiers::COMMAND));
    assert_eq!(editing.tree.focus, search);
    let replaced = ui.draw(vec![Event::Text("AAC 33".into())]);
    assert_eq!(replaced.tree.focus, search);
    assert_eq!(replaced.item(tr("Buscar pistas")).1.value(), Some("AAC 33"));
    assert!(!replaced.tree.nodes.iter().any(|(_, node)| node.label() == Some(duplicate(4).as_str())));
    let only = ui.draw(key(Key::ArrowDown));
    assert_eq!(only.tree.focus, only.item(&duplicate(33)).0);
    assert!(ui.commands.is_empty());
    ui.draw(key(Key::Enter));
    assert_eq!(ui.commands, [Selection::Audio(ui.tracks.audio[32].id)]);
}

#[test]
fn an_empty_subtitle_search_keeps_off_available_and_escape_recovers_the_list() {
    let mut ui = BrowserTest::new(190.);
    ui.menu = true;
    let closed = ui.draw(vec![]);
    let audio = ui.draw(event(closed.item(tr("Pistas")).0, Action::Click));
    let subtitles = ui.draw(event(audio.item(tr("Subtítulos")).0, Action::Click));
    let pinned = subtitles.item(tr("Desactivados")).1.bounds().unwrap();
    let search = subtitles.item(tr("Buscar pistas")).0;
    ui.draw(event(search, Action::Focus));
    let mut type_and_down = vec![Event::Text("voix introuvable".into())];
    type_and_down.extend(key(Key::ArrowDown));
    let empty = ui.draw(type_and_down);
    assert_eq!(empty.tree.focus, search);
    assert_eq!(empty.item(tr("Buscar pistas")).1.value(), Some("voix introuvable"));
    assert!(empty.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
        if text.galley.text() == tr("Ninguna pista coincide."))));
    assert!(!empty.tree.nodes.iter().any(|(_, node)|
        node.role() == Role::RadioButton && node.label().is_some_and(|s| s.starts_with("Texto "))));
    assert_eq!(empty.item(tr("Desactivados")).1.bounds(), Some(pinned));
    assert!(ui.commands.is_empty());
    let recovered = ui.draw(key(Key::Escape));
    assert!(egui::Popup::is_any_open(&ui.ctx));
    let (_, field) = recovered.item(tr("Buscar pistas"));
    assert!(field.value().unwrap_or_default().is_empty());
    assert!(recovered.tree.nodes.iter().any(|(_, node)|
        node.role() == Role::RadioButton && node.label().is_some_and(|s| s.starts_with("Texto "))));
    assert!(ui.commands.is_empty());
    let closed = ui.draw(key(Key::Escape));
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    assert!(ui.commands.is_empty());
    let open = ui.draw(event(closed.item(tr("Pistas")).0, Action::Click));
    ui.draw(event(open.item(tr("Desactivados")).0, Action::Click));
    assert_eq!(ui.commands, [Selection::Subtitle(-1)]);
}

#[test]
fn short_and_searchable_tracks_paint_titles_details_and_checkmarks_in_the_menu_palette() {
    use egui::{Color32, Shape, Visuals, epaint::ColorMode};
    for (mut palette, title, detail) in [
        (Visuals::light(), Color32::from_rgb(28, 37, 47), Color32::from_rgb(76, 69, 55)),
        (Visuals::dark(), Color32::from_rgb(236, 241, 247), Color32::from_rgb(202, 184, 163)),
    ] {
        palette.override_text_color = Some(title);
        palette.weak_text_color = Some(detail);
        for many in [false, true] {
            let mut tracks = fixture();
            if !many { tracks.audio.truncate(1); tracks.subtitles.clear(); }
            tracks.audio_id = tracks.audio[0].id;
            tracks.audio[0].format = Some("FLAC".into());
            let ctx = egui::Context::default();
            ctx.set_visuals(palette.clone());
            ctx.enable_accesskit();
            let mut browser = Browser::default();
            let out = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320., 300.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let selection = if many { browser.show(ui, &tracks, 190.) }
                        else { super::super::track_list(ui, Some(&tracks), 190.) };
                    assert!(selection.is_none());
                });
            });
            let frame = Frame { tree: out.platform_output.accesskit_update.unwrap(), shapes: out.shapes };
            let row = frame.item("Audio 00 · FLAC").1.bounds().unwrap();
            for (name, ink) in [("Audio 00", title), ("FLAC", detail)] {
                assert!(frame.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
                    if t.galley.text() == name && t.override_text_color.unwrap_or(t.galley.job.sections[0].format.color) == ink)),
                    "{name}: expected {ink:?}, long list={many}");
            }
            assert!(frame.shapes.iter().any(|s| matches!(&s.shape, Shape::Path(p)
                if p.points.len() == 3 && p.stroke.color == ColorMode::Solid(title) && p.points.iter().all(|pt|
                    (row.x1 - 24. ..=row.x1).contains(&f64::from(pt.x)) && (row.y0..=row.y1).contains(&f64::from(pt.y))))),
                "Wrong or missing checkmark in {row:?}, long list={many}");
        }
    }
}
