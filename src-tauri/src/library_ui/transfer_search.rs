use super::*;
use crate::path_search::search_key;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

mod paste;
pub(super) use paste::field;

#[derive(Default)]
pub(super) struct Query {
    raw: String,
    terms: Vec<String>,
    identities: HashSet<String>,
}

fn full_hash(term: &str) -> bool {
    term.len() == 40 && term.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Query {
    // Selection, notices and the table may all consult the same edit in one frame.
    pub(super) fn update(&mut self, text: &str) {
        if self.raw != text {
            text.clone_into(&mut self.raw);
            self.terms.clear();
            self.identities.clear();
            for term in search_key(text).split_whitespace() {
                if full_hash(term) {
                    self.identities.insert(term.to_ascii_lowercase());
                } else {
                    self.terms.push(term.to_owned());
                }
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.identities.is_empty() && self.terms.is_empty()
    }

    // Pasted IDs are alternatives. Other search terms narrow the resulting set.
    // Never match a title that happens to contain another torrent's full hash.
    fn accepts_hash(&self, hash: &str) -> bool {
        self.identities.is_empty() || self.identities.contains(hash)
            || (hash.bytes().any(|b| b.is_ascii_uppercase())
                && self.identities.contains(&hash.to_ascii_lowercase()))
    }

    #[cfg(test)]
    fn matches(&self, key: &str, hash: &str, recovery_id: Option<usize>) -> bool {
        self.accepts_hash(hash) && self.matches_terms(key, hash, recovery_id)
    }

    fn matches_terms(&self, key: &str, hash: &str, recovery_id: Option<usize>) -> bool {
        self.terms.iter().all(|term| {
            if (8..=40).contains(&term.len()) && term.bytes().all(|b| b.is_ascii_hexdigit()) {
                if hash.get(..term.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(term)) {
                    return true;
                }
            }
            key.contains(term) || recovery_id.is_some_and(|id| {
                // Recovery rows also identify a missing torrent by slot or partial hash.
                hash.contains(term) || (self.identities.is_empty() && self.terms.len() == 1 && id.to_string() == *term)
            })
        })
    }
}

struct Title {
    original: Box<str>,
    key: String,
}

// Populate lazily on the first search. An ordinary speed refresh can replace
// every TorrentRow without changing the names. Category and alias edits clear
// this index only after saving succeeds.
#[derive(Default)]
pub(super) struct Index(RefCell<HashMap<String, Title>>);

impl Index {
    pub(super) fn clear(&mut self) {
        self.0.get_mut().clear();
    }

    pub(super) fn is_empty(&mut self) -> bool {
        self.0.get_mut().is_empty()
    }

    pub(super) fn retain(&mut self, live: &HashSet<&str>) {
        self.0.get_mut().retain(|hash, _| live.contains(hash.as_str()));
    }

    pub(super) fn matches<'a>(
        &self, query: &Query, hash: &str, name: &str, recovery_id: Option<usize>,
        local_names: impl FnOnce() -> (Option<&'a str>, Option<&'a str>),
    ) -> bool {
        let accepted = query.accepts_hash(hash);
        if !accepted || query.terms.is_empty() {
            return accepted;
        }
        let mut index = self.0.borrow_mut();
        if let Some(title) = index.get(hash) && title.original.as_ref() == name {
            return query.matches_terms(&title.key, hash, recovery_id);
        }
        let (alias, category) = local_names();
        let mut key = search_key(name);
        for field in [alias, category].into_iter().flatten() {
            key.push(' ');
            key.push_str(&search_key(field));
        }
        let matched = query.matches_terms(&key, hash, recovery_id);
        index.insert(hash.to_owned(), Title { original: name.into(), key });
        matched
    }
}

impl LibraryUi {
    pub(super) fn transfer_visible(&self, row: &TorrentRow) -> bool {
        !self.removing.contains(&row.info_hash)
            && self.scope_matches(row)
            && self.nav.matches_name(row, &self.search_query)
    }

    pub(super) fn transfer_count_label(&self, shown: usize) -> String {
        let total = self.rows.len() + self.nav.missing.len();
        if self.nav.scope != categories::Scope::default() || !self.search_query.is_empty() {
            tf("Mostrando {0} de {1}", &[&shown, &total])
        } else if shown == 1 {
            tf("{0} transferencia", &[&shown])
        } else {
            tf("{0} transferencias", &[&shown])
        }
    }

    // Only look outside the current scope when it has no results. Keep both
    // ordinary and recoverable transfers in the count on the action.
    fn matches_elsewhere(&self) -> usize {
        if self.search_query.is_empty() || self.nav.scope == categories::Scope::default() {
            return 0;
        }
        let rows = self.rows.iter().filter(|r| {
            !self.removing.contains(&r.info_hash) && self.nav.matches_name(r, &self.search_query)
        });
        let missing = self.nav.missing.iter().filter(|item| {
            !self.removing.contains(&item.hash) && self.nav.matches_missing(item, &self.search_query)
        });
        rows.count() + missing.count()
    }

    pub(super) fn empty_transfer_list(&mut self, ui: &mut Ui, top: f32) {
        let clip = ui.clip_rect();
        let space = Rect::from_min_max(pos2(clip.left(), top), clip.max);
        if space.height() < CONTROL_HEIGHT { return; }
        let matches = self.matches_elsewhere();
        let action = if matches > 0 {
            tf("Buscar en toda la biblioteca ({0})", &[&matches])
        } else {
            tr("Ver todas las transferencias").to_owned()
        };
        let colors = Palette::of(ui);
        let font = egui::TextStyle::Button.resolve(ui.style());
        let width = ui.painter().layout_no_wrap(action.clone(), font, colors.ink).size().x.ceil()
            + 2. * TEXT_BUTTON_INSET;
        let center = space.center();
        let show_message = space.height() >= CONTROL_HEIGHT + 38.;
        if show_message {
            let label = if self.nav.scope == categories::Scope::State(Filter::Space)
                && self.nav.count(&self.nav.scope) == 0 {
                tr("No quedan transferencias pendientes por espacio.")
            } else {
                tr("Ninguna transferencia coincide")
            };
            let text = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(15.), colors.secondary);
            let line = Rect::from_center_size(center - vec2(0., 21.), text.size());
            ui.put(line, egui::Label::new(text));
        }
        let offset = if show_message { 14. } else { 0. };
        let rect = Rect::from_center_size(center + vec2(0., offset), vec2(width.min(space.width()), CONTROL_HEIGHT));
        if ui.put(rect, egui::Button::new(action)).clicked() {
            self.nav.scope = categories::Scope::default();
            if matches == 0 {
                self.search.clear();
            }
            self.sync_transfer_selection();
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_ids_skip_title_indexing_and_other_terms_narrow_the_set() {
        let first = "ab".repeat(20);
        let second = "0f".repeat(20);
        let fake = "ff".repeat(20);
        let mut query = Query::default();
        let mut index = Index::default();
        query.update(&format!("{} {second} {first}", first.to_ascii_uppercase()));
        assert_eq!(query.identities.len(), 2);
        assert!(!query.is_empty());
        assert!(index.matches(&query, &first, "Atlas", None, || unreachable!()));
        assert!(index.matches(&query, &second.to_ascii_uppercase(), "", Some(2), || unreachable!()));
        assert!(!index.matches(&query, &fake, &first, Some(1), || unreachable!()));
        assert!(index.is_empty());
        query.update(&format!("rio {first} {second}"));
        assert!(index.matches(&query, &second, "Atlas", None, || (None, Some("Río"))));
        assert!(!index.matches(&query, &first, "Atlas", None, || (None, None)));
        assert!(!index.matches(&query, &fake, "Río", None, || unreachable!()));
        query.update("");
        assert!(query.is_empty());
    }

    #[test]
    fn names_are_indexed_once_and_distinguish_non_latin_marks() {
        let mut query = Query::default();
        let index = Index::default();
        let name = "Costa Guía が й";
        query.update("   ");
        assert!(index.matches(&query, "a", name, None, || unreachable!()));
        query.update("guia  COSTA  Tokio  Oce\u{301}an");
        assert!(index.matches(&query, "a", name, None, || (Some("Tokio"), Some("Océan"))));
        for (input, expected) in [("か", false), ("か\u{3099} и\u{306}", true), ("и", false)] {
            query.update(input);
            assert_eq!(index.matches(&query, "a", name, None, || unreachable!()), expected);
        }
        query.update("costa");
        assert!(!index.matches(&query, "a", "Río", None, || (None, None)));
    }

    #[test]
    fn a_full_info_hash_cannot_select_an_impostor_or_a_short_hex_word() {
        let hash = "abcd1234".repeat(5);
        let mut query = Query::default();
        query.update(&format!(" {} ", hash.to_ascii_uppercase()));
        assert!(query.matches("movie", &hash, None));
        assert!(!query.matches(&hash, &"9".repeat(40), None));
        query.update("MOVIE aBCd1234");
        assert!(query.matches("movie", &hash, None));
        query.update("abc");
        assert!(!query.matches("movie", &hash, None));
        assert!(query.matches("movie", &hash, Some(3)));
    }
}
