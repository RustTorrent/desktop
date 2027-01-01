use super::{Queue, QueueAction, Search};
use crate::engine::FileRow;
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, accesskit::TreeUpdate};
use std::collections::HashSet;

struct Playlist {
    ctx: egui::Context,
    queue: Queue,
    search: Search,
}

impl Playlist {
    fn new(count: usize) -> Self {
        let files = (0..count).map(|pos| {
            let folder = if pos % 2 == 0 { "atelier" } else { "quai" };
            FileRow {
                index: 1000 + 5 * pos, path: format!("{folder}/{pos:03}.avi"),
                bytes: 42, mime: "video/avi".into(), playable: true, wanted: true,
                progress_bytes: Some(42), priority: Default::default(),
            }
        }).collect::<Vec<_>>();
        let order = (0..count).collect::<Vec<_>>();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let requested = files.get(7).map(|file| file.index);
        let queue = Queue::from_files(2, "queue", &files, &order, requested).unwrap();
        let mut list = Self { ctx, queue, search: Search::default() };
        list.frame(vec![]);
        list.ctx.memory_mut(|m| m.request_focus(Search::id()));
        list.frame(vec![]);
        list
    }

    fn frame(&mut self, events: Vec<Event>) -> (Option<usize>, TreeUpdate) {
        let mut choice = None;
        let output = self.ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260., 220.))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(QueueAction::Play(position)) = self.queue.show(ui, &mut self.search, false, &Default::default()) {
                    choice = Some(self.queue.items[position].index);
                }
            });
        });
        (choice, output.platform_output.accesskit_update.unwrap())
    }

    fn focused_row(&mut self, name: &str) {
        let (choice, tree) = self.frame(vec![]);
        assert_eq!(choice, None);
        assert!(tree.nodes.iter().any(|(id, node)| *id == tree.focus && node.label() == Some(name)),
                "expected the visible, focused playlist row {name}");
    }
}

fn tap(key: Key) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key {
        key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE,
    }).into()
}

#[test]
fn overlay_background_hugs_the_last_row_in_short_and_filtered_playlists() {
    let video = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 580.));
    let bounds = egui::Rect::from_min_max(egui::pos2(586., 42.), egui::pos2(892., 525.));
    let background = egui::Color32::from_black_alpha(222);
    let paint = |list: &mut Playlist| {
        let output = list.ctx.run(egui::RawInput {
            screen_rect: Some(video), ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                super::controls::set_style(ui);
                assert_eq!(ui.max_rect(), video);
                let mut pane = ui.new_child(egui::UiBuilder::new().id_salt("playback-queue").max_rect(bounds));
                pane.set_clip_rect(bounds.intersect(ui.clip_rect()));
                egui::Frame::new().fill(background).inner_margin(10).corner_radius(6).show(&mut pane, |ui| {
                    ui.horizontal(|ui| {
                        ui.heading("Lista de reproducción");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("1 / {}", list.queue.items.len()));
                        });
                    });
                    let mut autoplay = false;
                    let _ = ui.checkbox(&mut autoplay, "Reproducir el siguiente");
                    ui.add_space(4.);
                    ui.separator();
                    list.queue.show(ui, &mut list.search, false, &Default::default());
                });
                assert_eq!(ui.max_rect(), video);
            });
        });
        let card = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == background => Some(rect.rect),
            _ => None,
        }).expect("painted playlist background");
        (card, output.platform_output.accesskit_update.unwrap())
    };
    let compact = |list: &mut Playlist, last: &str| {
        paint(list);
        let (card, tree) = paint(list);
        let bottom = tree.nodes.iter().find(|(_, node)| node.label() == Some(last))
            .and_then(|(_, node)| node.bounds()).unwrap().y1 as f32;
        let gap = card.bottom() - bottom;
        assert!((9. ..=11.).contains(&gap), "bottom gap {gap} in {card:?} after {last}");
        assert!(card.bottom() < bounds.bottom() - 40.);
        card.height()
    };
    let short = compact(&mut Playlist::new(4), "quai/003.avi");
    let mut eight = Playlist::new(8);
    let (full, _) = paint(&mut eight);
    assert!((full.bottom() - bounds.bottom()).abs() <= 1.);
    eight.search.text = "atelier".into();
    eight.search.dirty = true;
    let filtered = compact(&mut eight, "atelier/006.avi");
    assert_eq!(eight.search.matches.len(), 4);
    assert!(filtered > short && filtered < full.height());
    eight.search.text = "atelier/002".into();
    eight.search.dirty = true;
    assert!(compact(&mut eight, "atelier/002.avi") < filtered - 140.);
}

#[test]
fn end_and_home_reveal_the_focused_row_in_a_virtualized_playlist() {
    let mut list = Playlist::new(240);
    let (_, tree) = list.frame(vec![]);
    assert!(!tree.nodes.iter().any(|(_, n)| n.label() == Some("quai/239.avi")));
    assert_eq!(list.frame(tap(Key::ArrowDown)).0, None);
    list.focused_row("atelier/000.avi");
    assert_eq!(list.frame(tap(Key::End)).0, None);
    list.focused_row("quai/239.avi");
    assert_eq!(list.frame(tap(Key::Enter)).0, Some(1000 + 5 * 239));
    assert_eq!(list.frame(tap(Key::Home)).0, None);
    list.focused_row("atelier/000.avi");
    assert_eq!(list.frame(tap(Key::ArrowUp)).0, None);
    assert!(list.ctx.memory(|m| m.has_focus(Search::id())));
    assert_eq!(list.queue.current, 7);
}

#[test]
fn enter_uses_the_final_text_and_keeps_focus_when_the_query_has_no_matches() {
    let mut list = Playlist::new(30);
    let mut events = vec![Event::Text("missing".into())];
    events.extend(tap(Key::Enter));
    assert_eq!(list.frame(events).0, None);
    assert!(list.search.matches.is_empty());
    assert!(list.ctx.memory(|m| m.has_focus(Search::id())));

    let mut list = Playlist::new(30);
    list.frame(vec![Event::Text("atelier".into())]);
    let mut events = vec![Event::Text(" 012".into())];
    events.extend(tap(Key::Enter));
    assert_eq!(list.frame(events).0, Some(1060));
    assert_eq!(list.search.matches, [12]);
}

#[test]
fn filtered_focus_survives_a_library_edit_before_the_highlighted_file() {
    let mut list = Playlist::new(30);
    assert_eq!(list.frame(vec![Event::Text("atelier".into())]).0, None);
    assert_eq!(list.frame(tap(Key::ArrowDown)).0, None);
    assert_eq!(list.frame(tap(Key::ArrowDown)).0, None);
    list.focused_row("atelier/002.avi");
    let wanted = list.queue.items.iter().skip(1).map(|f| f.index).collect::<HashSet<_>>();
    assert!(list.queue.apply_selection(Some(&wanted)));
    list.search.invalidate();
    list.focused_row("atelier/002.avi");
    assert_eq!(list.frame(tap(Key::Enter)).0, Some(1010));
    assert_eq!(list.queue.items[list.queue.current].index, 1035);
}

#[test]
fn enter_in_an_ime_composition_confirms_text_before_it_can_play_a_match() {
    let mut list = Playlist::new(30);
    list.frame(vec![Event::Ime(ImeEvent::Enabled)]);
    let mut preedit = vec![Event::Ime(ImeEvent::Preedit("atelier".into()))];
    preedit.extend(tap(Key::Enter));
    assert_eq!(list.frame(preedit).0, None);
    assert!(list.ctx.memory(|m| m.has_focus(Search::id())));
    let mut commit = vec![Event::Ime(ImeEvent::Commit("atelier".into()))];
    commit.extend(tap(Key::Enter));
    assert_eq!(list.frame(commit).0, None);
    assert!(list.ctx.memory(|m| m.has_focus(Search::id())));
    assert_eq!(list.search.text, "atelier");
    list.frame(vec![Event::Ime(ImeEvent::Disabled)]);
    assert_eq!(list.frame(tap(Key::Enter)).0, Some(1000));
}
