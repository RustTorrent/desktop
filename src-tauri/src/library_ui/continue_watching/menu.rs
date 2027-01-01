use super::{Action, Media, history_folders};
use crate::{
    i18n::tr,
    library_ui::{
        appearance::{ListFocus, configured_menu_control, down_from_search, list_key_target, search_field, select_search_text},
        dialogs::FolderLabels,
    },
    path_search::PathIndex,
};
use eframe::egui::{self, Key, Modifiers, Ui};

const ROW_HEIGHT: f32 = 46.;
const VISIBLE_ROWS: usize = 5;

struct Index {
    // Within one info hash the path for a file index is immutable. The display name can change.
    members: Vec<(String, usize, String)>,
    folders: FolderLabels,
    paths: PathIndex,
    matches: Vec<usize>,
}

impl Index {
    fn new(entries: &[Media]) -> Self {
        let paths: Vec<_> = entries.iter().map(|item| format!("{}/{}", item.torrent, item.path)).collect();
        Self {
            members: entries.iter().map(|item| (item.hash.clone(), item.index, item.torrent.clone())).collect(),
            folders: history_folders(entries),
            paths: PathIndex::new(paths.iter().map(String::as_str)),
            matches: Vec::new(),
        }
    }

    fn current(&self, entries: &[Media]) -> bool {
        self.members.len() == entries.len() && self.members.iter().zip(entries).all(|((hash, index, name), item)| {
            *index == item.index && hash == &item.hash && name == &item.torrent
        })
    }

    fn filter(&mut self, query: &str) {
        self.matches.clear();
        self.matches.extend(self.paths.search(query, 0..self.members.len()));
    }
}

#[derive(Default)]
pub(in crate::library_ui) struct ContinueMenu {
    index: Option<Index>,
    query: String,
    searchable: bool,
    composing: bool,
    focus: Option<(String, usize)>,
    offset: f32,
}

impl ContinueMenu {
    pub(super) fn show(&mut self, ui: &mut Ui, entries: &[Media]) -> Option<(Action, Media)> {
        if entries.is_empty() {
            *self = Self::default();
            return None;
        }
        let was_open = self.index.is_some();
        let mut shown = false;
        let mut choice = None;
        let config = egui::containers::menu::MenuConfig::find(ui)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let button = configured_menu_control(ui, tr("Continuar viendo"), config, |ui| {
            shown = true;
            ui.set_width((ui.ctx().screen_rect().width() - 40.).clamp(160., 380.));
            let changed_list = self.index.as_ref().is_none_or(|index| !index.current(entries));
            if changed_list { self.index = Some(Index::new(entries)); }
            let index = self.index.as_mut().unwrap();
            // Keep a search available if the library changes while the user is typing.
            self.searchable |= entries.len() > VISIBLE_ROWS;
            let search_id = ui.make_persistent_id("continue-search");
            let mut edited = false;
            let mut down = false;
            if self.searchable {
                down = down_from_search(ui, search_id, &mut self.composing);
                let field = search_field(ui, search_id, &mut self.query, ui.available_width(), tr("Buscar por archivo, carpeta o torrent"));
                let find = ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::F));
                if !was_open || find { field.request_focus(); }
                if find { select_search_text(ui.ctx(), search_id, &self.query); }
                edited = field.changed();
            }
            if edited || changed_list { index.filter(&self.query); }
            if edited { self.focus = None; }
            if index.matches.is_empty() {
                ui.weak(tr("Ningún archivo coincide."));
                return;
            }

            let gap = ui.spacing().item_spacing.y;
            let step = ROW_HEIGHT + gap;
            let height = (step * index.matches.len().min(VISIBLE_ROWS) as f32 - gap)
                .min((ui.ctx().screen_rect().height() - 110.).max(ROW_HEIGHT));
            let page = ((height + gap) / step).floor().max(1.) as usize;
            let focus = self.focus.take().and_then(|(hash, file)| index.matches.iter().position(|&pos| {
                let item = &entries[pos];
                item.hash == hash && item.index == file
            }));
            let mut scroll = egui::ScrollArea::vertical().id_salt("continue-results")
                .min_scrolled_height(height).max_height(height).auto_shrink([false, true]);
            if let Some(row) = focus {
                let top = row as f32 * step;
                scroll = scroll.vertical_scroll_offset(self.offset.clamp((top + ROW_HEIGHT - height).max(0.), top));
            } else if !was_open || edited {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            let mut next = down.then_some(ListFocus::Row(0));
            let output = scroll.show_rows(ui, ROW_HEIGHT, index.matches.len(), |ui, rows| {
                for row in rows {
                    let pos = index.matches[row];
                    let item = &entries[pos];
                    let (response, action) = item.row(ui, pos, &index.folders);
                    if focus == Some(row) { response.request_focus(); }
                    if self.searchable && let Some(target) = list_key_target(ui, &response, row, index.matches.len() - 1, page) {
                        next = Some(target);
                    }
                    if let Some(action) = action {
                        choice = Some((action, item.clone()));
                        ui.close();
                    }
                }
            });
            self.offset = output.state.offset.y;
            match next {
                Some(ListFocus::Search) => ui.memory_mut(|m| m.request_focus(search_id)),
                Some(ListFocus::Row(row)) => {
                    let item = &entries[index.matches[row]];
                    self.focus = Some((item.hash.clone(), item.index));
                    ui.ctx().request_repaint();
                }
                None => {}
            }
        });
        if was_open && ui.input(|i| i.key_pressed(Key::Escape)) { button.request_focus(); }
        if !shown || choice.is_some() { *self = Self::default(); }
        choice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_library_reorder_keeps_a_query_on_the_same_transfer_and_member() {
        let entry = |series: &str, hash: &str, index, season| Media {
            id: 0, source: Default::default(), hash: hash.into(), index, torrent: series.into(),
            path: format!("{season}/Máster/Piloto.mkv"), at: 37_000, playable: true,
        };
        let mut entries = vec![
            entry("Crónicas", "primary", 2, "Verano"),
            entry("Antología", "other", 2, "Otoño"),
            entry("Crónicas", "primary", 9, "Otoño"),
        ];
        let query = "cronicas otono *.mkv";
        let mut index = Index::new(&entries);
        index.filter(query);
        assert_eq!(index.matches, [2]);
        entries[2].at += 15_000;
        entries[2].playable = false;
        assert!(index.current(&entries));
        entries.swap(0, 2);
        assert!(!index.current(&entries));
        let mut changed = Index::new(&entries);
        changed.filter(query);
        assert_eq!(changed.matches, [0]);
        assert_eq!(entries[changed.matches[0]].index, 9);
        entries[0].torrent = "Histórico".into();
        assert!(!changed.current(&entries));
        let mut renamed = Index::new(&entries);
        renamed.filter(query);
        assert!(renamed.matches.is_empty());
    }
}
