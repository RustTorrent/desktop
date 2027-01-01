use crate::{i18n::tr, shell_open::OpenItem};

pub(super) fn describe(item: &OpenItem) -> (String, String) {
    match item {
        OpenItem::File(path) => {
            let name = path.file_name().map(|name| single_line(&name.to_string_lossy()))
                .filter(|name| !name.is_empty()).unwrap_or_else(|| tr("Archivo .torrent").into());
            let folder = path.parent().map(|p| single_line(&p.to_string_lossy())).unwrap_or_default();
            (name, folder)
        }
        OpenItem::Magnet(link) => {
            let generic = tr("Enlace magnet");
            let url = url::Url::parse(link).ok().filter(|url| url.scheme() == "magnet");
            let name = url.as_ref().and_then(|url| url.query_pairs().find_map(|(key, value)| {
                (key == "dn").then(|| display_name(&value)).flatten()
            }));
            let hash = crate::imports::magnet_identity(link).map(|id| {
                let hex = id.as_string();
                format!("{}…{}", &hex[..8], &hex[hex.len() - 6..])
            });
            let detail = hash.unwrap_or_else(|| if name.is_some() { generic.into() } else { String::new() });
            (name.unwrap_or_else(|| generic.into()), detail)
        }
    }
}

// A publisher can supply visible text directly or through a percent-encoded dn.
// Remove direction overrides while preserving joiners used in names and emoji.
fn single_line(text: &str) -> String {
    text.chars().filter(|ch| !matches!(ch,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{206f}'
    )).map(|ch| {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') { ' ' } else { ch }
    }).collect::<String>().trim().to_owned()
}

fn display_name(value: &str) -> Option<String> {
    let text = single_line(value);
    let lower = text.to_ascii_lowercase();
    // Some links put an entire magnet or tracker query into the display name.
    if text.is_empty() || ["://", "magnet:", "%3a%2f%2f", "magnet%3a", "&tr=", "?tr="]
        .iter().any(|part| lower.contains(part)) || lower.starts_with("tr=") {
        return None;
    }
    // Bound the layout and accessible text even when a magnet has a 32 KiB dn.
    let mut letters = text.chars();
    let mut title: String = letters.by_ref().take(256).collect();
    if letters.next().is_some() { title.push('…'); }
    Some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_and_folders_stay_separate_and_single_line() {
        let folder = std::path::Path::new("Atlas").join("Eu\u{2066}rope\u{2069}");
        let item = OpenItem::File(folder.join("Plan\u{202e}s\n2026.torrent"));
        assert_eq!(describe(&item), ("Plans 2026.torrent".into(), std::path::Path::new("Atlas")
            .join("Europe").to_string_lossy().into_owned()));
        assert_eq!(single_line("ملف 👩\u{200d}🔬"), "ملف 👩\u{200d}🔬");
    }

    #[test]
    fn magnet_names_exclude_sources_and_preserve_legitimate_unicode() {
        let base = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789&tr=https%3A%2F%2Fprivate.test%2Fpasskey";
        let short = "01234567…456789".to_owned();
        let item = |suffix| OpenItem::Magnet(format!("{base}{suffix}"));
        assert_eq!(describe(&item("&dn=C%C3%B4te%0A%E2%80%AE2026")), ("Côte 2026".into(), short.clone()));
        for hint in ["", "&dn=", "&dn=%20%09%E2%80%A9", "&dn=https%3A%2F%2Fprivate.test%2Fpasskey",
            "&dn=prefix%26tr%3Dsecret", "&dn=MAGNET%3A%3Fxt%3Dsecret"] {
            assert_eq!(describe(&item(hint)), (tr("Enlace magnet").into(), short.clone()));
        }
        assert_eq!(describe(&OpenItem::Magnet("magnet:?dn=Atlas".into())), ("Atlas".into(), tr("Enlace magnet").into()));
        assert_eq!(describe(&OpenItem::Magnet("magnet:?tr=private".into())), (tr("Enlace magnet").into(), String::new()));
        let long = "海".repeat(300);
        assert_eq!(display_name(&long).unwrap().chars().count(), 257);
    }
}
