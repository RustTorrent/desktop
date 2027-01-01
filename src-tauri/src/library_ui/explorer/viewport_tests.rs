use super::*;
use egui::{Event, Modifiers};

struct Files {
    ctx: Context,
    detail: Detail,
    view: Explorer,
    scale: f32,
    height: f32,
    compact: bool,
}

impl Files {
    fn new(scale: f32, height: f32, count: usize) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut detail = tests::detail();
        detail.files = (0..count).map(|i| tests::file(i, &format!("clip-{i:02}.mp4"), 20, Some(0), true)).collect();
        let mut view = Explorer::default();
        view.update(&detail);
        Self { ctx, detail, view, scale, height, compact: false }
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            events,
            ..Default::default()
        };
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(self.scale);
        let output = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 3.;
                ui.add_space(470. - self.height);
                let _ = self.view.show(ui, &self.detail, self.compact, true, None, &mut false);
            });
        });
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        assert!(tree.nodes.iter().any(|(id, _)| *id == tree.focus));
        output
    }

    fn rows(&mut self, expected: std::ops::Range<usize>) {
        self.frame(vec![]);
        let output = self.frame(vec![]);
        let mut hit = Vec::new();
        for i in 0..self.detail.files.len() {
            let id = self.detail.file_row_id(Entry::File(i));
            let Some(row) = self.ctx.read_response(id) else { continue };
            if row.interact_rect.height() <= 0.5 { continue; }
            assert!(row.rect.bottom() <= 470.5 && row.rect.top() >= 470. - self.height + 64.);
            assert!((row.rect.height() - row.interact_rect.height()).abs() <= 0.5);
            hit.push(i);
        }
        assert_eq!(hit, expected.clone().collect::<Vec<_>>());
        let painted: Vec<_> = output.shapes.iter().filter_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else { return None };
            if !text.galley.text().starts_with("clip-") || shape.clip_rect.height() <= 0.5 { return None; }
            let ink = text.visual_bounding_rect();
            assert!(ink.top() >= shape.clip_rect.top() - 0.5 && ink.bottom() <= shape.clip_rect.bottom() + 0.5);
            Some(text.galley.text())
        }).collect();
        assert_eq!(painted, expected.map(|i| self.detail.files[i].path.as_str()).collect::<Vec<_>>());
    }

    fn key(&mut self, key: Key, index: usize) {
        let event = |pressed| Event::Key {
            key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE,
        };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        let entry = Entry::File(index);
        assert_eq!(self.view.selected.single(), Some(entry));
        assert!(self.ctx.memory(|m| m.has_focus(self.detail.file_row_id(entry))));
    }
}

#[test]
fn a_wheel_can_move_freely_and_reach_the_last_file_with_only_45_points_left() {
    for scale in [1., 1.25, 1.5, 2.] {
        // Two 32-point controls and their 3-point gaps precede the file list.
        let mut files = Files::new(scale, 115., 2);
        files.rows(0..1);
        let first = files.detail.file_row_id(Entry::File(0));
        let pointer = files.ctx.read_response(first).unwrap().rect.center();
        let wheel = |dy| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point, delta: vec2(0., dy), modifiers: Modifiers::NONE,
        };
        files.frame(vec![Event::PointerMoved(pointer)]);
        files.frame(vec![wheel(-6.)]);
        files.frame(vec![]);
        let (top, fraction) = files.view.top_row.unwrap();
        assert_eq!(top, Entry::File(0));
        assert!(fraction > 0. && fraction < 1.);
        files.frame(vec![wheel(-160.)]);
        for _ in 0..8 { files.frame(vec![]); }
        files.rows(1..2);
    }
}

#[test]
fn file_keys_use_the_visible_page_and_keep_focus_when_search_changes_the_row_height() {
    for scale in [1., 1.25, 1.5, 2.] {
        for (height, compact, page) in [(115., false, 1), (137., false, 2), (172., false, 3), (137., true, 2)] {
            let mut files = Files::new(scale, height, 9);
            files.compact = compact;
            files.rows(0..page);
            let first = files.detail.file_row_id(Entry::File(0));
            files.ctx.memory_mut(|m| m.request_focus(first));
            files.frame(vec![]);
            files.key(Key::PageDown, page);
            files.rows(1..page + 1);
            files.key(Key::PageUp, 0);
            files.rows(0..page);
            files.key(Key::End, 8);
            files.rows(9 - page..9);
            let search = egui::Id::new(("buscar-en-torrent", &files.detail.hash));
            files.ctx.memory_mut(|m| m.request_focus(search));
            files.view.query = "clip".into();
            files.view.change_query(false, &files.detail, false);
            files.frame(vec![]);
            files.view.query.clear();
            files.view.change_query(true, &files.detail, true);
            files.rows(9 - page..9);
            files.height = 115.;
            files.rows(8..9);
            let last = files.detail.file_row_id(Entry::File(8));
            assert!(files.ctx.memory(|m| m.has_focus(last)));
        }
    }
}
