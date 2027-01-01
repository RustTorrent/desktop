use super::{Track, track_text};
use crate::{i18n::tf, path_search::search_key};
use std::collections::HashMap;

pub(super) struct Catalog {
    pub(super) rows: Vec<Row>,
    keys: Vec<String>,
}

pub(super) struct Row {
    pub(super) id: i32,
    pub(super) title: String,
    pub(super) detail: String,
}

pub(super) fn display_rows(tracks: &[Track]) -> Vec<Row> {
    let offered: Vec<_> = tracks.iter().filter(|track| track.id >= 0)
        .map(|track| (track, track_text(track))).collect();
    let mut counts = HashMap::new();
    for (_, (title, detail)) in &offered {
        *counts.entry((*title, detail.as_str())).or_insert(0usize) += 1;
    }
    offered.iter().enumerate().map(|(index, (track, (title, detail)))| {
        let detail = if counts[&(*title, detail.as_str())] == 1 {
            detail.clone()
        } else {
            // Ordinals refer to the complete list even when only one track matches.
            let ordinal = tf("Pista {0}", &[&(index + 1)]);
            if detail.is_empty() { ordinal } else { format!("{ordinal} · {detail}") }
        };
        Row { id: track.id, title: (*title).to_owned(), detail }
    }).collect()
}

impl Catalog {
    pub(super) fn new(tracks: &[Track]) -> Self {
        let rows = display_rows(tracks);
        let keys = rows.iter().zip(tracks.iter().filter(|track| track.id >= 0)).map(|(row, track)| {
            let language_tag = track.language.as_deref().unwrap_or_default();
            let canonical = crate::player::language::language_tag(language_tag).unwrap_or_default();
            search_key(&format!("{} {} {language_tag} {canonical}", row.title, row.detail))
        }).collect();
        Self { rows, keys }
    }

    pub(super) fn matches(&self, query: &str) -> Vec<usize> {
        let query = search_key(query);
        let words: Vec<_> = query.split_whitespace().collect();
        self.keys.iter().enumerate().filter_map(|(i, key)| {
            words.iter().all(|word| key.contains(*word)).then_some(i)
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::tr;

    fn stream(id: i32, name: &str, language: Option<&str>, format: Option<&str>) -> Track {
        Track {
            id, name: name.into(), description: None,
            language: language.map(str::to_owned), format: format.map(str::to_owned),
        }
    }

    #[test]
    fn tracks_match_across_title_language_and_format_in_original_order() {
        let offered = [
            stream(-1, "Desactivar", None, None),
            stream(90, "Tradición oral", Some("spa"), Some("AAC")),
            stream(0, "Mezcla francesa", Some("fra"), Some("AC-3")),
            stream(17, "Tradición regional", Some("es-MX"), Some("AAC")),
        ];
        let catalog = Catalog::new(&offered);
        assert_eq!(catalog.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [90, 0, 17]);
        assert_eq!(catalog.matches(" \t "), [0, 1, 2]);
        assert_eq!(catalog.matches("aAc  TRADICION"), [0, 2]);
        assert_eq!(catalog.matches(&format!("ORAL {}", tr("Español").to_uppercase())), [0]);
        assert_eq!(catalog.matches("SPA oral"), [0]);
        assert_eq!(catalog.matches("AAC es-mx"), [2]);
        assert_eq!(catalog.matches("francesa ac-3"), [1]);
        assert!(catalog.matches("TRADICION ac-3").is_empty());
        assert!(catalog.matches("Desactivar").is_empty());
        assert!(catalog.matches("90").is_empty());
        let swedish = Catalog::new(&[stream(7, "Mix", Some("swe"), None)]);
        assert_eq!(swedish.matches("sv mix"), [0]);
        let empty = Catalog::new(&[]);
        assert!(empty.rows.is_empty() && empty.matches("").is_empty());
    }

    #[test]
    fn indistinguishable_tracks_keep_their_full_list_ordinals_after_filtering() {
        let offered = [
            stream(-1, "Off", None, None),
            stream(81, "Principal", Some("spa"), Some("AAC")),
            stream(4, "Comentario", None, None),
            stream(-7, "Unavailable", None, None),
            stream(19, "Principal", Some("spa"), Some("AAC")),
            stream(53, "Ambiente", None, None),
            stream(40, "Ambiente", None, None),
        ];
        let catalog = Catalog::new(&offered);
        let base_detail = track_text(&offered[1]).1;
        let ordinal = |index| tf("Pista {0}", &[&index]);
        assert_eq!(catalog.matches("principal AAC"), [0, 2]);
        assert_eq!(catalog.rows[0].detail, format!("{} · {base_detail}", ordinal(1)));
        assert_eq!(catalog.rows[2].detail, format!("{} · {base_detail}", ordinal(3)));
        assert_eq!(catalog.matches(&format!("AAC {}", ordinal(3))), [2]);
        assert_eq!(catalog.rows[2].id, 19);
        assert_eq!(catalog.rows[1].title, "Comentario");
        assert!(catalog.rows[1].detail.is_empty());
        assert_eq!(catalog.rows[3].detail, ordinal(4));
        assert_eq!(catalog.rows[4].detail, ordinal(5));
    }
}
