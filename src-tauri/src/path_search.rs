use icu_normalizer::{ComposingNormalizer, DecomposingNormalizer};
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup, Script},
};

/// Search keys share the exact positions of the original file list.
pub(crate) struct PathIndex {
    keys: Vec<Box<str>>,
}

impl PathIndex {
    pub(crate) fn new<'a>(paths: impl Iterator<Item = &'a str>) -> Self {
        let mut keys = Vec::with_capacity(paths.size_hint().0);
        let mut paths = paths.peekable();
        while let Some(path) = paths.next() {
            keys.push(search_key(path).into_boxed_str());
            if path.is_ascii() { continue; }
            let Some(end) = path.bytes().rposition(|b| matches!(b, b'/' | b'\\')) else { continue };
            let folder = &path[..=end];
            if !paths.peek().is_some_and(|next| next.starts_with(folder)) { continue; }

            // Both separators end the context for Greek lowercasing and combining marks.
            // Their normalized '/' remains the boundary even if the folder changed length.
            let Some(prefix) = keys.last().and_then(|key| key.rfind('/').map(|i| key[..=i].to_owned())) else {
                continue;
            };
            while let Some(next) = paths.next_if(|p| p.starts_with(folder)) {
                let tail = &next[folder.len()..];
                let mut key = String::with_capacity(prefix.len() + tail.len());
                key.push_str(&prefix);
                if tail.is_ascii() {
                    key.extend(tail.bytes().map(ascii_key_char));
                } else {
                    key.push_str(&search_key(tail));
                }
                keys.push(key.into_boxed_str());
            }
        }
        Self { keys }
    }

    pub(crate) fn normalized_path(&self, index: usize) -> &str {
        &self.keys[index]
    }

    pub(crate) fn search<'a>(
        &'a self,
        query: &str,
        positions: impl Iterator<Item = usize> + 'a,
    ) -> impl Iterator<Item = usize> + 'a {
        let query = PathQuery::new(query);
        positions.filter(move |&i| query.matches_key(&self.keys[i]))
    }
}

/// The inspector searches a persistent index. The library finder uses the
/// same rules on one path at a time so a search never indexes every torrent.
pub(crate) struct PathQuery {
    words: Vec<Box<str>>,
    suffixes: Vec<Box<str>>,
}

impl PathQuery {
    pub(crate) fn new(query: &str) -> Self {
        let mut words: Vec<Box<str>> = Vec::new();
        let mut suffixes: Vec<Box<str>> = Vec::new();
        for token in search_key(query).split_whitespace() {
            if let Some(extension) = token.strip_prefix("*.")
                && supported_suffix(extension)
            {
                // Keep the dot so that *.gz cannot also match a filename ending in .tgz.
                suffixes.push(Box::from(&token[1..]));
            } else {
                words.push(Box::from(token));
            }
        }
        Self { words, suffixes }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.is_empty() && self.suffixes.is_empty()
    }

    pub(crate) fn matches_key(&self, path: &str) -> bool {
        let matches_type = self.suffixes.is_empty() || self.suffixes.iter().any(|suffix| {
            path.strip_suffix(suffix.as_ref())
                .is_some_and(|stem| !stem.is_empty() && !stem.ends_with('/'))
        });
        matches_type && self.words.iter().all(|word| path.contains(word.as_ref()))
    }
}

/// Build the same query a user can type for the last extension of this file.
pub(crate) fn file_suffix_filter(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && supported_suffix(extension))
        .then(|| format!("*.{}", search_key(extension)))
}

fn supported_suffix(suffix: &str) -> bool {
    suffix.split('.').all(|part| !part.is_empty())
        && !suffix.chars().any(|ch| {
            ch.is_whitespace() || ch.is_control()
                || matches!(ch, '*' | '?' | '[' | ']' | '/' | '\\' | '<' | '>' | ':' | '"' | '|')
        })
}

fn ascii_key_char(byte: u8) -> char {
    if byte == b'\\' { '/' } else { char::from(byte.to_ascii_lowercase()) }
}

pub(crate) fn search_key(text: &str) -> String {
    if text.is_ascii() {
        return text.bytes().map(ascii_key_char).collect();
    }
    let lower = text.to_lowercase();
    let scripts = CodePointMapData::<Script>::new();
    let categories = CodePointMapData::<GeneralCategory>::new();
    let mut latin_base = false;
    let decomposed = DecomposingNormalizer::new_nfd().normalize_iter(lower.chars());
    let folded = decomposed.filter_map(|c| {
        let script = scripts.get(c);
        if GeneralCategoryGroup::Mark.contains(categories.get(c)) {
            if latin_base && matches!(script, Script::Latin | Script::Inherited) {
                return None;
            }
        } else {
            latin_base = script == Script::Latin;
        }
        Some(if c == '\\' { '/' } else { c })
    });
    // Restore composed letters such as が and й so searches keep those distinctions.
    ComposingNormalizer::new_nfc()
        .normalize_iter(folded)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reusing_a_folder_preserves_every_key_in_manifest_order() {
        let paths = [
            "ASCII/file.TXT", "ΟΣ/ΟΣ.mkv", "ΟΣ/Σ.mkv", "ΟΣ/\u{301}Σ.mkv",
            "ΟΣ/sub/CAFE\u{301}.MKV", r"ΟΣ/sub\Clip.MP4", "unique", "ΟΣ/next.mkv",
            r"Unrelated\DIR", "Cafe\u{301}\\AΣ", "Cafe\u{301}\\Σ'Α", "Cafe\u{301}\\\u{301}A",
            "CAFÉ\\ONE.TXT", "CAFÉ\\sub/𝒜", "NoFolderΣ", "が", "ไทย/ดิน.txt", "ไทย/ดน.txt",
            "ASCII/Σ", "ASCII/FOLder\\File.SRT", "ASCII/.é", "ASCII",
        ];
        let expected: Vec<_> = paths.iter().map(|path| search_key(path).into_boxed_str()).collect();
        assert_eq!(PathIndex::new(paths.into_iter()).keys, expected);
    }

    #[test]
    fn folds_latin_accents_and_separators_without_changing_other_scripts() {
        let names = [
            "SÉRIE/Cafe\u{301}/Nin\u{303}o.mkv",
            "中文/が.mkv",
            "中文/か.mkv",
            "中文/й.mkv",
            "中文/и.mkv",
            "ไทย/ดิน.txt",
            "ไทย/ดน.txt",
        ];
        let index = PathIndex::new(names.into_iter());
        let search = |q| index.search(q, 0..names.len()).collect::<Vec<_>>();
        assert_eq!(search(r"nino  SERIE\café"), [0]);
        assert_eq!(search("中文 か"), [2]);
        assert_eq!(search("中文 か\u{3099}"), [1]);
        assert_eq!(search("中文 и"), [4]);
        assert_eq!(search("中文 И\u{306}"), [3]);
        assert_eq!(search("ไทย ดน"), [6]);
    }

    #[test]
    fn suffixes_combine_as_alternatives_and_keep_the_order_of_matching_positions() {
        let names = [
            r"Série\Segundo corte.MKV",
            "Série/Capítulo.MP4",
            "Série/Capítulo.mkv.url",
            "Série/Copia.mp4/Capítulo.srt",
            "Extras/Capítulo.mp4",
            "Série/.mkv",
            "Série/.oculto.mp4",
        ];
        let index = PathIndex::new(names.into_iter());
        let search = |q| index.search(q, (0..names.len()).rev()).collect::<Vec<_>>();
        assert_eq!(search("*.mKv *.MP4   serie"), [6, 1, 0]);
        assert_eq!(search("capitulo *.mkv serie *.mp4"), [1]);
        assert_eq!(search("*.mp4"), [6, 4, 1]);
        assert_eq!(search(".mp4 serie"), [6, 3, 1]);
        assert!(search("*.mkv julio").is_empty());
        assert_eq!(index.search("*.mp4", [2, 4].into_iter()).collect::<Vec<_>>(), [4]);
    }

    #[test]
    fn compound_suffixes_are_literal_and_unsupported_patterns_remain_searchable_text() {
        let names = [
            "a.TAR.GZ", "b.gz", "c.tgz", "c.tar.gz.sig", "test/literal*.mk?.txt",
            "test/*.m[k]v.txt", "foo.*.x..gz.txt", "fuente.C++", "テスト/声.が", "声.か",
        ];
        let index = PathIndex::new(names.into_iter());
        let search = |q| index.search(q, 0..names.len()).collect::<Vec<_>>();
        assert_eq!(search("*.tar.gz"), [0]);
        assert_eq!(search("*.gz"), [0, 1]);
        assert_eq!(search("*.mk?"), [4]);
        assert_eq!(search("*.m[k]v"), [5]);
        assert_eq!(search("*.x..gz"), [6]);
        assert_eq!(search("*.c++"), [7]);
        assert_eq!(search("*.か\u{3099}"), [8]);
        assert_eq!(search("  "), (0..names.len()).collect::<Vec<_>>());
    }

    #[test]
    fn row_filters_use_the_last_valid_extension_on_either_path_separator() {
        for (path, query) in [
            (r"Série\Episode.MkV", "*.mkv"), ("cache.v1/.copia.TAR.GZ", "*.gz"),
            ("fuente.C++", "*.c++"), ("lección.が", "*.が"),
        ] {
            let filter = file_suffix_filter(path).unwrap();
            assert_eq!(filter, query);
            assert_eq!(PathIndex::new([path].into_iter()).search(&filter, 0..1).next(), Some(0));
        }
        for path in ["cache.v1/file", ".env", r"cache\.raw", "clip.", "bad.m?4", "a.two words", "bad.c[x]"] {
            assert_eq!(file_suffix_filter(path), None, "{path}");
        }
    }
}
