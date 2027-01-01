use super::{catalog::Catalog, track_row, Command, Tracks};
use crate::{
    i18n::tr,
    library_ui::{down_from_search, list_key_target, search_field, select_search_text, ListFocus},
};
use eframe::egui::{self, vec2, Key, Modifiers, Ui};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Section {
    #[default]
    Audio,
    Subtitles,
}

#[derive(Default)]
pub(in crate::watch) struct Browser {
    section: Section,
    queries: [String; 2],
    catalog: Option<Catalog>,
    matches: Vec<usize>,
    pending_focus: Option<ListFocus>,
    scroll_y: f32,
    composing: bool,
    open: bool,
}

impl Browser {
    pub(super) fn needed(tracks: &Tracks) -> bool {
        tracks.audio.iter().chain(&tracks.subtitles).filter(|t| t.id >= 0).nth(8).is_some()
    }

    pub(in crate::watch) fn invalidate(&mut self) {
        self.catalog = None;
        self.pending_focus = None;
        self.scroll_y = 0.;
        self.composing = false;
    }

    pub(super) fn closed(&mut self) {
        if std::mem::take(&mut self.open) {
            self.invalidate();
            self.matches.clear();
            self.queries.iter_mut().for_each(String::clear);
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, tracks: &Tracks, height: f32) -> Option<Command> {
        let top = ui.next_widget_position().y;
        let opening = !std::mem::replace(&mut self.open, true);
        let audio = tracks.audio.iter().any(|t| t.id >= 0);
        let subs = tracks.subtitles.iter().any(|t| t.id >= 0);
        let previous = self.section;
        if !audio { self.section = Section::Subtitles; }
        else if !subs { self.section = Section::Audio; }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
            for (section, label, enabled) in [(Section::Audio, tr("Audio"), audio), (Section::Subtitles, tr("Subtítulos"), subs)] {
                let active = self.section == section;
                let tab = ui.add_enabled(enabled, egui::Button::selectable(active, label)
                    .min_size(vec2(width, crate::CONTROL_HEIGHT)));
                ui.ctx().accesskit_node_builder(tab.id, |node| {
                    node.set_role(egui::accesskit::Role::Tab);
                    node.set_selected(active);
                });
                if tab.clicked() { self.section = section; }
            }
        });
        if self.section != previous { self.invalidate(); }
        let (streams, selected) = match self.section {
            Section::Audio => (&tracks.audio, tracks.audio_id),
            Section::Subtitles => (&tracks.subtitles, tracks.subtitle_id),
        };
        let rebuilding = self.catalog.is_none();
        let catalog = self.catalog.get_or_insert_with(|| Catalog::new(streams));
        let query = &mut self.queries[self.section as usize];
        let search_id = ui.make_persistent_id(("track-search", self.section));
        let top_menu = !egui::containers::menu::is_in_menu(ui) ||
            egui::containers::menu::MenuState::from_ui(ui, |state, _| state.open_item.is_none());
        let down = top_menu && down_from_search(ui, search_id, &mut self.composing);
        let find = top_menu && ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F));
        let clear = top_menu && ui.is_enabled() && !query.is_empty() && !self.composing &&
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if clear { query.clear(); }
        let search = search_field(ui, search_id, query, ui.available_width(), tr("Buscar pistas"));
        let pending = self.pending_focus.take().filter(|_| !find);
        if ui.is_enabled() && (opening || find || clear || matches!(pending, Some(ListFocus::Search))) { search.request_focus(); }
        if find { select_search_text(ui.ctx(), search_id, query); }
        let changed = clear || search.changed();
        if changed || rebuilding {
            self.matches = catalog.matches(query);
        }
        let mut command = None;
        if self.section == Section::Subtitles && track_row(ui, tr("Desactivados"), "", selected < 0, None).clicked() {
            command = Some(Command::Subtitle(-1));
        }
        let room = (height - (ui.next_widget_position().y - top)).max(1.);
        let title = egui::TextStyle::Button.resolve(ui.style());
        let detail = egui::FontId::new((title.size * 0.92).max(12.), title.family.clone());
        let min_row = (ui.text_style_height(&egui::TextStyle::Button) + 2. + ui.fonts(|f| f.row_height(&detail)) + 6.).ceil();
        let gap = ui.spacing().item_spacing.y;
        let page = (((room + gap) / (min_row + gap)).floor() as usize).max(1);
        // Size the viewport to whole two-line buttons. Opening on a late track
        // should not leave half a title between the search field and the list.
        let row = ((room + gap) / page as f32 - gap).clamp(min_row, min_row + 8.);
        let stride = row + gap;
        let height = room.min(stride * page as f32 - gap);
        let count = self.matches.len();
        let target = match pending {
            Some(ListFocus::Row(pos)) if pos < count && !changed => Some(pos),
            _ => None,
        };
        let mut scroll = egui::ScrollArea::vertical().id_salt(("track-results", self.section))
            .min_scrolled_height(height).max_height(height).auto_shrink([false, false]);
        if let Some(pos) = target {
            let y = pos as f32 * stride;
            scroll = scroll.vertical_scroll_offset(self.scroll_y.clamp((y + row.min(height) - height).max(0.), y));
        } else if changed || rebuilding {
            let active = self.matches.iter().position(|&i| catalog.rows[i].id == selected);
            let offset = if rebuilding && !changed {
                active.map_or(0., |i| i.saturating_sub(page / 2).min(count.saturating_sub(page)) as f32 * stride)
            } else { 0. };
            let max_offset = (count as f32 * stride - ui.spacing().item_spacing.y - height).max(0.);
            scroll = scroll.vertical_scroll_offset(offset.min(max_offset));
        }
        if count == 0 {
            scroll.show(ui, |ui| { ui.weak(tr("Ninguna pista coincide.")); });
        } else {
            let output = scroll.show_rows(ui, row, count, |ui, range| {
                for pos in range {
                    let result = &catalog.rows[self.matches[pos]];
                    let response = ui.push_id((self.section, result.id), |ui| {
                        track_row(ui, &result.title, &result.detail, selected == result.id, Some(row))
                    }).inner;
                    if target == Some(pos) && response.rect.intersects(ui.clip_rect()) { response.request_focus(); }
                    if top_menu && let Some(next) = list_key_target(ui, &response, pos, count - 1, page) {
                        self.pending_focus = Some(next);
                    }
                    if response.clicked() {
                        command = Some(match self.section {
                            Section::Audio => Command::Audio(result.id),
                            Section::Subtitles => Command::Subtitle(result.id),
                        });
                    }
                }
            });
            self.scroll_y = output.state.offset.y;
        }
        if down { self.pending_focus = Some(if count == 0 { ListFocus::Search } else { ListFocus::Row(0) }); }
        if self.pending_focus.is_some() {
            ui.ctx().request_discard("reveal the track after directional navigation");
            ui.ctx().request_repaint();
        }
        command
    }
}

#[cfg(test)]
mod tests;
