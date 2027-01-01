use librqbit::dht::Id20;
use url::Url;

use crate::engine::MAX_MAGNET_BYTES;

const INVALID: &str = "El enlace magnet no es válido";

/// Only retain the reason. A pasted link can contain a private tracker token.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MagnetIssue {
    Invalid,
    Scheme,
    TooLong,
    V2Only,
    Conflict,
}

impl MagnetIssue {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Invalid => INVALID,
            Self::Scheme => "Introduce un enlace magnet",
            Self::TooLong => "El enlace magnet es demasiado largo",
            Self::V2Only => "Este magnet solo incluye v2. Usa uno v1 o híbrido.",
            Self::Conflict => "El enlace tiene dos hashes distintos para la misma versión.",
        }
    }

    pub(crate) fn line_message(self, line: usize) -> String {
        use crate::i18n::tf;
        match self {
            Self::V2Only => tf("Línea {0} · Solo v2. Usa un magnet v1 o híbrido.", &[&line]),
            Self::Conflict => tf("Línea {0} · El enlace tiene dos hashes distintos.", &[&line]),
            Self::TooLong => tf("Línea {0} · El enlace supera los {1} KiB.", &[&line, &(MAX_MAGNET_BYTES / 1024)]),
            Self::Invalid | Self::Scheme => tf("Revisa el enlace de la línea {0}.", &[&line]),
        }
    }
}

impl std::fmt::Display for MagnetIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for MagnetIssue {}

pub(crate) fn magnet_identity(input: &str) -> Option<Id20> {
    parse_magnet(input).ok().map(|(_, hash)| hash)
}

/// Validate one complete link before looking up duplicates or starting discovery.
/// Keep error messages independent of the URL, which may carry private trackers.
pub(crate) fn parse_magnet(input: &str) -> Result<(Url, Id20), MagnetIssue> {
    use MagnetIssue::*;
    if input.len() > MAX_MAGNET_BYTES {
        return Err(TooLong);
    }
    // URL parsing removes tabs and newlines. Check the input before that can
    // merge two links, including a paste folded into a single display name.
    if input.chars().any(|c| c.is_control() || matches!(c, '"' | '\u{2028}' | '\u{2029}')) {
        return Err(Invalid);
    }
    let input = input.trim();
    let (scheme, query) = input.split_once(":?").ok_or(Invalid)?;
    if !scheme.eq_ignore_ascii_case("magnet") {
        return Err(Scheme);
    }
    if query.as_bytes().windows(b"magnet:?".len()).any(|part| part.eq_ignore_ascii_case(b"magnet:?")) {
        return Err(Invalid);
    }
    let url = Url::parse(input).map_err(|_| Invalid)?;
    // Parse only exact topics. The general magnet parser takes the last
    // repeated hash and expands file ranges, neither of which belongs in review.
    let mut v1 = None;
    let mut v2 = None;
    for (key, topic) in url.query_pairs() {
        if key != "xt" {
            continue;
        }
        if let Some(hash) = topic.strip_prefix("urn:btih:") {
            // A v1 identifier always decodes to exactly 20 bytes. Base32
            // padding can make a 32-character input decode to fewer bytes.
            let hex = hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
            let base32 = hash.len() == 32 && hash.bytes().all(|b| matches!(b, b'A'..=b'Z' | b'2'..=b'7'));
            if !hex && !base32 {
                return Err(Invalid);
            }
            let id = hash.parse::<Id20>().map_err(|_| Invalid)?;
            if v1.replace(id).is_some_and(|previous| previous != id) {
                return Err(Conflict);
            }
        } else if let Some(hash) = topic.strip_prefix("urn:btmh:1220") {
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Invalid);
            }
            if v2.replace(hash.to_owned()).is_some_and(|previous| !previous.eq_ignore_ascii_case(hash)) {
                return Err(Conflict);
            }
        } else {
            return Err(Invalid);
        }
    }
    if v2.is_some() && v1.is_none() {
        return Err(V2Only);
    }
    Ok((url, v1.ok_or(Invalid)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "magnet:?xt=urn:btih:0000000000000000000000000000000000000000";

    #[test]
    fn hex_base32_and_hybrid_topics_have_the_same_identity_and_keep_sources() {
        let hash = magnet_identity(LINK).unwrap();
        let v2 = "ab".repeat(32);
        let base32 = "A".repeat(32);
        let sources = "tr=https%3A%2F%2Ftracker.test%2Fa%3Fk%3D%252B&x.pe=127.0.0.1%3A1000";
        let link = format!(
            "MAGNET:?xt=urn:btmh:1220{v2}&%78t=urn%3Abtih%3A{base32}&{sources}&dn=Atlas+2026"
        );
        let (url, parsed) = parse_magnet(&link).unwrap();
        assert_eq!(parsed, hash);
        assert!(url.as_str().contains(sources));
        assert_eq!(
            magnet_identity(&format!("{LINK}&xt=urn:btih:{base32}&so=0-999999999999")),
            Some(hash)
        );
    }

    #[test]
    fn unsupported_or_conflicting_topics_cannot_replace_the_first_hash() {
        let v2 = format!("urn:btmh:1220{}", "ab".repeat(32));
        assert!(magnet_identity(&format!("magnet:?xt={v2}")).is_none());
        for topic in [
            String::new(),
            "urn:btih:deadbeef".into(),
            format!("urn:btih:{}", "1".repeat(40)),
            format!("urn:btmh:1220{}", "A".repeat(56)),
            format!("urn:btmh:1220{}", "x".repeat(64)),
            format!("{v2}&xt=urn:btmh:1220{}", "cd".repeat(32)),
        ] {
            assert!(magnet_identity(&format!("{LINK}&xt={topic}")).is_none());
        }
    }

    #[test]
    fn only_full_v1_identifiers_reach_the_decoder() {
        let topic = |hash: &str| format!("magnet:?xt=urn:btih:{hash}");
        for pad in [1, 3, 4, 6] {
            let data = "A".repeat(32 - pad);
            for suffix in ["=", "%3D"] {
                let link = topic(&format!("{data}{}", suffix.repeat(pad)));
                assert_eq!(parse_magnet(&link).unwrap_err(), MagnetIssue::Invalid);
            }
        }
        for id in ["A".repeat(33), "Z".repeat(40), "0".repeat(32), "f".repeat(39)] {
            assert_eq!(parse_magnet(&topic(&id)).unwrap_err(), MagnetIssue::Invalid);
        }
        let both = format!("{LINK}&xt=urn:btih:{}", "A".repeat(32));
        assert_eq!(magnet_identity(&both), magnet_identity(LINK));
    }

    #[test]
    fn issue_kind_is_independent_of_private_parameters_and_topic_order() {
        let topic = format!("urn:btmh:1220{}", "ab".repeat(32));
        let label = "dn=secret&tr=https://private.invalid";
        let v2 = format!("magnet:?%78t={topic}&{label}");
        for (url, issue) in [
            (v2.clone(), MagnetIssue::V2Only),
            (format!("magnet:?xt={topic}0"), MagnetIssue::Invalid),
            (format!("{LINK}&xt=urn:btih:{}&{label}", "1".repeat(40)), MagnetIssue::Conflict),
            (format!("{v2}&xt=urn:btmh:1220{}", "cd".repeat(32)), MagnetIssue::Conflict),
            (format!("{LINK}&dn={}", "海".repeat(MAX_MAGNET_BYTES / 3)), MagnetIssue::TooLong),
        ] {
            let error = parse_magnet(&url).unwrap_err();
            assert_eq!(error, issue);
            assert!(!error.to_string().contains("private") && !error.line_message(2).contains("secret"));
        }
        let hybrid = format!("{v2}&xt=urn:btih:{}&xt=urn:btmh:1220{}", "A".repeat(32), "AB".repeat(32));
        assert_eq!(magnet_identity(&hybrid), magnet_identity(LINK));
    }

    #[test]
    fn one_line_cannot_hide_a_second_link_or_drop_control_characters() {
        for suffix in [
            "\t", "\r", "\n", "\0", "\"", "\u{2028}", "\u{2029}", " magnet:?", ",MaGnEt:?",
        ] {
            let input = format!("{LINK}&tr=https://tracker.test/private{suffix}xt=other");
            let error = parse_magnet(&input).unwrap_err();
            assert_eq!(format!("{error:#}"), INVALID);
        }
        assert!(magnet_identity(&LINK.replace(":?", ":bogus?")).is_none());
        assert!(magnet_identity(&format!("{LINK}&dn=Atlas\r\n{LINK}")).is_none());
    }

    #[test]
    fn byte_limit_is_inclusive_for_unicode_names() {
        let start = format!("{LINK}&dn=海");
        let link = format!("{start}{}", "a".repeat(MAX_MAGNET_BYTES - start.len()));
        assert!(magnet_identity(&link).is_some());
        assert!(magnet_identity(&format!("{link}a")).is_none());
    }
}
