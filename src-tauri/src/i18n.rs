use std::{
    collections::HashMap,
    fmt::Display,
    path::Path,
    sync::{
        LazyLock,
        atomic::{AtomicU8, Ordering},
    },
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub(crate) enum Preference {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "fr")]
    French,
}

impl Preference {
    pub(crate) const ALL: [Self; 4] = [Self::System, Self::Spanish, Self::English, Self::French];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => tr("Idioma del sistema"),
            Self::Spanish => "Español",
            Self::English => "English",
            Self::French => "Français",
        }
    }

    fn read(path: &Path) -> Self {
        std::fs::read(path.join("language.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn persist(self, dir: &Path) -> anyhow::Result<()> {
        crate::folders::write_json(&dir.join("language.json"), &self)
    }

    pub(crate) fn save(self, dir: &Path) -> anyhow::Result<()> {
        self.persist(dir)?;
        activate(self);
        Ok(())
    }
}

static CHOICE: AtomicU8 = AtomicU8::new(if cfg!(test) {
    Preference::Spanish as u8
} else {
    Preference::System as u8
});
static SYSTEM: LazyLock<Preference> = LazyLock::new(|| resolve(system_languages()));

fn resolve(tags: impl IntoIterator<Item = String>) -> Preference {
    tags.into_iter()
        .find_map(|tag| {
            match tag
                .trim()
                .split(['-', '_', '.', '@'])
                .next()?
                .to_ascii_lowercase()
                .as_str()
            {
                "es" => Some(Preference::Spanish),
                "en" | "c" | "posix" => Some(Preference::English),
                "fr" => Some(Preference::French),
                _ => None,
            }
        })
        .unwrap_or(Preference::English)
}

#[cfg(windows)]
fn system_languages() -> Vec<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserPreferredUILanguages(
            flags: u32,
            count: *mut u32,
            buffer: *mut u16,
            len: *mut u32,
        ) -> i32;
    }
    let (mut count, mut len) = (0, 0);
    // MUI_LANGUAGE_NAME returns a double-NUL-terminated list of BCP 47 names.
    unsafe {
        GetUserPreferredUILanguages(8, &mut count, std::ptr::null_mut(), &mut len);
    }
    if !(2..=65_536).contains(&len) {
        return Vec::new();
    }
    let mut buffer = vec![0; len as usize];
    if unsafe { GetUserPreferredUILanguages(8, &mut count, buffer.as_mut_ptr(), &mut len) } == 0 {
        return Vec::new();
    }
    buffer
        .split(|&v| v == 0)
        .take_while(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(not(windows))]
fn system_languages() -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let mut tags = Vec::new();
    if !matches!(locale.as_str(), "C" | "POSIX") {
        if let Ok(preferred) = std::env::var("LANGUAGE") {
            tags.extend(preferred.split(':').map(str::to_owned));
        }
    }
    tags.push(locale);
    tags
}

pub(crate) fn init(dir: &Path) {
    activate(Preference::read(dir));
}
fn activate(preference: Preference) {
    CHOICE.store(preference as u8, Ordering::Relaxed);
}
pub(crate) fn preference() -> Preference {
    Preference::ALL
        .get(CHOICE.load(Ordering::Relaxed) as usize)
        .copied()
        .unwrap_or_default()
}
pub(crate) fn active() -> Preference {
    match preference() {
        Preference::System => *SYSTEM,
        specific => specific,
    }
}
pub(crate) fn decimal_separator() -> char {
    if active() == Preference::English {
        '.'
    } else {
        ','
    }
}
pub(crate) fn decimal(value: impl Display) -> String {
    let value = value.to_string();
    if decimal_separator() == ',' {
        value.replace('.', ",")
    } else {
        value
    }
}
pub(crate) fn percent(value: impl Display) -> String {
    if active() == Preference::English {
        format!("{value}%")
    } else {
        format!("{value}\u{a0}%")
    }
}

type Catalog = HashMap<&'static str, &'static str>;
fn catalog(parts: &[&'static str]) -> Catalog {
    parts
        .iter()
        .flat_map(|part| part.lines())
        .filter_map(|line| line.split_once('\t'))
        .collect()
}
static EN: LazyLock<Catalog> = LazyLock::new(|| {
    catalog(&[
        include_str!("../locales/player.en.tsv"),
        include_str!("../locales/guide.en.tsv"),
        include_str!("../locales/desktop.en.tsv"),
    ])
});
static FR: LazyLock<Catalog> = LazyLock::new(|| {
    catalog(&[
        include_str!("../locales/player.fr.tsv"),
        include_str!("../locales/guide.fr.tsv"),
        include_str!("../locales/desktop.fr.tsv"),
    ])
});
fn translations(lang: Preference) -> Option<&'static Catalog> {
    match lang {
        Preference::English => Some(&EN),
        Preference::French => Some(&FR),
        _ => None,
    }
}
pub(crate) fn tr(source: &'static str) -> &'static str {
    translations(active())
        .and_then(|c| c.get(source).copied())
        .unwrap_or(source)
}

// Only numbered slots have meaning; braces inside a filename or error argument stay literal.
fn slot(text: &str) -> Option<(usize, usize, usize)> {
    for (begin, _) in text.match_indices('{') {
        let Some(close) = text[begin + 1..].find('}') else {
            continue;
        };
        let end = begin + 1 + close;
        if let Ok(index) = text[begin + 1..end].parse::<usize>() {
            return Some((begin, end + 1, index));
        }
    }
    None
}

fn render(mut template: &str, mut value: impl FnMut(usize) -> Option<String>) -> String {
    let mut output = String::new();
    while let Some((start, end, index)) = slot(template) {
        output.push_str(&template[..start]);
        if let Some(value) = value(index) {
            output.push_str(&value);
        } else {
            output.push_str(&template[start..end]);
        }
        template = &template[end..];
    }
    output.push_str(template);
    output
}
pub(crate) fn tf(source: &'static str, args: &[&dyn Display]) -> String {
    render(tr(source), |index| args.get(index).map(ToString::to_string))
}

fn capture<'a>(mut pattern: &str, mut text: &'a str) -> Option<Vec<&'a str>> {
    let mut args = Vec::new();
    while let Some((start, end, index)) = slot(pattern) {
        text = text.strip_prefix(&pattern[..start])?;
        pattern = &pattern[end..];
        let stop = match slot(pattern) {
            Some((0, _, _)) => return None,
            Some((next, _, _)) => text.find(&pattern[..next])?,
            None => text.strip_suffix(pattern)?.len(),
        };
        if index > 16 {
            return None;
        }
        args.resize(args.len().max(index + 1), "");
        (args[index], text) = text.split_at(stop);
    }
    (pattern == text).then_some(args)
}

static PATTERNS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut patterns: Vec<_> = EN.keys().copied().filter(|s| slot(s).is_some()).collect();
    patterns.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    patterns
});
fn translated_message(text: &str, catalog: &Catalog) -> Option<String> {
    if let Some(&translation) = catalog.get(text) {
        return Some(translation.to_owned());
    }
    for &source in PATTERNS.iter() {
        let Some(translation) = catalog.get(source) else {
            continue;
        };
        if let Some(args) = capture(source, text) {
            return Some(render(translation, |index| {
                args.get(index).map(|s| (*s).to_owned())
            }));
        }
    }
    None
}
pub(crate) fn message(text: &str) -> String {
    let Some(catalog) = translations(active()) else {
        return text.to_owned();
    };
    if let Some(found) = translated_message(text, catalog) {
        return found;
    }
    text.split('\n')
        .map(|line| {
            translated_message(line, catalog).unwrap_or_else(|| {
                line.split(": ")
                    .map(|part| {
                        translated_message(part, catalog).unwrap_or_else(|| part.to_owned())
                    })
                    .collect::<Vec<_>>()
                    .join(": ")
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn update_shortage_uses_the_full_message_before_the_generic_count_pattern() {
        let problem = crate::updates::storage::check_space(Some(0), 0, 1).unwrap_err().to_string();
        let amount = crate::library_ui::format_bytes(1);
        assert_eq!(problem, format!(
            "Faltan {amount} en la unidad de la carpeta temporal de Windows para preparar la actualización."
        ));
        for catalog in [&*EN, &*FR] {
            let template = catalog["Faltan {0} en la unidad de la carpeta temporal de Windows para preparar la actualización."];
            assert_eq!(translated_message(&problem, catalog), Some(template.replace("{0}", &amount)));
        }
    }

    #[test]
    fn language_follows_first_supported_region_and_defaults_to_english() {
        assert_eq!(
            resolve(["de-AT".into(), "fr_CA.UTF-8".into(), "es-419".into()]),
            Preference::French
        );
        assert_eq!(resolve(["es-419".into()]), Preference::Spanish);
        assert_eq!(resolve(["C.UTF-8".into()]), Preference::English);
        assert_eq!(resolve(["de-DE".into()]), Preference::English);
    }
    #[test]
    fn preference_file_accepts_system_region_override_and_recovers_from_damage() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Preference::read(dir.path()), Preference::System);
        let file = dir.path().join("language.json");
        Preference::French.persist(dir.path()).unwrap();
        assert_eq!(Preference::read(dir.path()), Preference::French);
        std::fs::write(file, "bad").unwrap();
        assert_eq!(Preference::read(dir.path()), Preference::System);
    }
    #[test]
    fn translated_templates_reorder_slots_and_preserve_argument_braces_and_newlines() {
        let args = capture(
            "No se pudo mover {0} a {1}.",
            "No se pudo mover {1}.mkv a A\nB.",
        )
        .unwrap();
        assert_eq!(
            render("{1} ← {0}", |i| args.get(i).map(|s| s.to_string())),
            "A\nB ← {1}.mkv"
        );
        assert!(capture("Error {0}.", "Error de prueba!").is_none());
    }

    #[test]
    fn every_translation_has_the_same_keys_and_numbered_arguments() {
        let slots = |mut text: &str| {
            let mut numbers = Vec::new();
            while let Some((_, end, index)) = slot(text) {
                numbers.push(index);
                text = &text[end..];
            }
            numbers.sort_unstable();
            numbers
        };
        assert_eq!(EN.len(), FR.len());
        for (&source, &english) in EN.iter() {
            let french = FR[source];
            assert!(
                !french.trim().is_empty() && !english.trim().is_empty(),
                "{source}"
            );
            assert_eq!(slots(source), slots(english), "{source}");
            assert_eq!(slots(source), slots(french), "{source}");
        }
        assert_eq!(
            translated_message("Versión 0.6.1 disponible", &EN).as_deref(),
            Some("Version 0.6.1 available")
        );
        assert_eq!(
            translated_message("Buscar transferencia", &FR).as_deref(),
            Some("Rechercher un transfert")
        );
    }
}
