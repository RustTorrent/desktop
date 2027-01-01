use super::*;
use egui::{Popup, Response, accesskit::Action};

pub(super) fn subtitles_for<'a>(
    cache: &'a mut Option<(usize, Vec<usize>)>, files: &[PreviewFile], video: usize,
) -> &'a [usize] {
    if cache.as_ref().is_some_and(|(previous, _)| *previous != video) {
        *cache = None;
    }
    &cache.get_or_insert_with(|| (video, crate::subtitle_match::companions_for_video(files, video))).1
}

fn only_video_label(count: usize) -> String {
    match count {
        0 => tr("Seleccionar solo este vídeo").to_owned(),
        1 => tr("Seleccionar solo este vídeo y 1 subtítulo").to_owned(),
        n => tf("Seleccionar solo este vídeo y {0} subtítulos", &[&n]),
    }
}

impl Selection {
    pub(super) fn single_video_with_subtitles(&mut self) -> Option<(usize, String)> {
        if self.flat_view() || self.all_kind_counts[media_slot(MediaKind::Video)] != 1 {
            return None;
        }
        let pos = self.video_subtitles.as_ref().map(|(pos, _)| *pos)
            .or_else(|| self.kinds.iter().position(|kind| *kind == Some(MediaKind::Video)))?;
        let count = subtitles_for(&mut self.video_subtitles, &self.files, pos).len();
        (count > 0).then(|| (pos, only_video_label(count)))
    }

    pub(super) fn select_only_video(&mut self, video: usize) {
        let subtitles = subtitles_for(&mut self.video_subtitles, &self.files, video);
        let positions: HashSet<_> = subtitles.iter().copied().chain(std::iter::once(video)).collect();
        self.check_anchor = None;
        self.edit_tree(Entry::Folder(0), Choice::Positions(&positions));
        if self.flat_view() {
            self.rebuild();
        }
    }
}

pub(super) fn row_menu(
    ui: &Ui, check: &Response, path: &str, play: Option<usize>, video: Option<usize>,
    subtitle_count: impl FnOnce(usize) -> usize,
) -> Option<RowAction> {
    let ctx = ui.ctx();
    let popup_id = Popup::default_response_id(check);
    if (play.is_none() && video.is_none()) || !check.enabled() {
        if Popup::is_id_open(ctx, popup_id) {
            Popup::close_id(ctx, popup_id);
        }
        return None;
    }
    ctx.accesskit_node_builder(check.id, |node| node.add_action(Action::ShowContextMenu));
    // UI Automation can focus the checkbox before Windows activates its
    // viewport. Dispatch a delivered shortcut to the same row the table marks.
    let row_focused = ctx.memory(|m| m.has_focus(check.id));
    let requested = !Popup::is_any_open(ctx)
        && ((row_focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10)))
            || ui.input(|i| i.has_accesskit_action_request(check.id, Action::ShowContextMenu)));
    if requested {
        Popup::open_id(ctx, popup_id);
    } else if check.secondary_clicked() {
        check.request_focus();
    }
    let open = Popup::is_id_open(ctx, popup_id);
    let anchored = open && !check.secondary_clicked() && Popup::position_of_id(ctx, popup_id).is_none();
    let escape = open && ui.input(|i| i.key_pressed(Key::Escape));
    let mut popup = Popup::context_menu(check);
    if anchored {
        popup = popup.at_position(check.rect.left_bottom());
    }
    let result = popup.show(|ui| {
        let selection_label = video.map(|pos| only_video_label(subtitle_count(pos)));
        let commands = [
            play.map(|index| (tr("Añadir y reproducir este archivo"), RowAction::Play(index))),
            video.zip(selection_label.as_deref()).map(|(pos, label)| (label, RowAction::OnlyVideo(pos))),
        ];
        let small = egui::TextStyle::Small.resolve(ui.style());
        let color = ui.visuals().weak_text_color();
        let text_width = |text: &str, font: &FontId| {
            ui.painter().layout_no_wrap(text.into(), font.clone(), color).size().x
        };
        let inset = ui.spacing().button_padding.x;
        let full_width = text_width(path, &small);
        let available = (ctx.screen_rect().width() - 24.).clamp(1., 330.);
        let font = egui::TextStyle::Button.resolve(ui.style());
        let widest = commands.iter().flatten().map(|(label, _)| text_width(label, &font))
            .fold(full_width, f32::max);
        let width = (widest + 2. * inset).min(available);
        ui.set_width(width);
        let text_room = (width - 2. * inset).max(1.);
        ui.horizontal(|ui| {
            ui.add_space(inset);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                let mut caption = |part: &str| {
                    let short = crate::library_ui::compact_path(Path::new(part), |s| {
                        ui.painter().layout_no_wrap(s.into(), small.clone(), color).size().x <= text_room
                    });
                    ui.label(RichText::new(short).font(small.clone()).color(color)).on_hover_text(path);
                };
                if let Some((folder, name)) = path.rsplit_once('/') && full_width > text_room {
                    caption(folder);
                    caption(name);
                } else {
                    caption(path);
                }
            });
        });
        let mut focus_first = anchored && !escape
            && (requested || row_focused || ctx.memory(|m| m.focused().is_none()));
        for (slot, command) in commands.into_iter().enumerate() {
            let Some((label, action)) = command else { continue };
            let button = ui.push_id(slot, |ui| {
                ui.add_sized(vec2(width, CONTROL_HEIGHT), egui::Button::new(label).wrap())
            }).inner.on_hover_text(path);
            ctx.accesskit_node_builder(button.id, |node| node.set_description(path));
            if focus_first {
                button.request_focus();
                focus_first = false;
            }
            if button.clicked() {
                ui.close();
                return Some(action);
            }
        }
        None
    });
    if escape {
        check.request_focus();
    }
    result.and_then(|result| result.inner)
}

#[cfg(test)]
mod tests;
