use std::{cmp::Ordering, time::Duration};

use futures_util::StreamExt;
use semver::Version;
use serde::{Deserialize, Serialize};
use url::Url;

const MAX_INDEX: usize = 64 * 1024;
const RELEASES_PATH: &str = "https://github.com/RustTorrent/desktop/releases";
use crate::i18n::Preference;
mod history;
pub(crate) use history::{History, SavedEdition};

fn index(language: Preference) -> &'static str {
    match language {
        Preference::Spanish => "https://rusttorrent.com/versiones/windows.json",
        Preference::French => "https://rusttorrent.com/fr/versions/windows.json",
        Preference::English | Preference::System => "https://rusttorrent.com/versions/windows.json",
    }
}

pub(crate) const fn available() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64"))
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Edition {
    platform: String,
    pub(crate) version: String,
    pub(crate) channel: String,
    pub(crate) notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Failure {
    Network,
    Unavailable,
    Invalid,
}

impl Edition {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, Failure> {
        let edition: Self = serde_json::from_slice(bytes).map_err(|_| Failure::Invalid)?;
        edition.validate()?;
        Ok(edition)
    }

    fn validate(&self) -> Result<(), Failure> {
        let text = |s: &str, max| {
            !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
        };
        if self.platform != "Windows x64"
            || !text(&self.version, 64)
            || Version::parse(&self.version).is_err()
            || !text(&self.channel, 80)
            || !(1..=24).contains(&self.notes.len())
            || !self.notes.iter().all(|note| text(note, 1024))
        {
            return Err(Failure::Invalid);
        }
        Ok(())
    }

    pub(crate) fn compare(&self, installed: &str) -> Ordering {
        let released = Version::parse(&self.version).expect("validated catalogue version");
        let installed = Version::parse(installed).expect("Cargo package version");
        released.cmp_precedence(&installed)
    }

    pub(crate) fn release_url(&self) -> Url {
        let destination = match self.channel.as_str() {
            "preview" | "en pruebas" => format!("{RELEASES_PATH}/tag/windows-preview-{}", self.version),
            "stable" | "estable" => format!("{RELEASES_PATH}/tag/v{}", self.version),
            _ => RELEASES_PATH.to_owned(),
        };
        Url::parse(&destination).expect("fixed GitHub Releases URL with a validated version")
    }
}

pub(super) async fn read(language: Preference) -> Result<Edition, Failure> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| Failure::Network)?;
    let response = client
        .get(index(language))
        .send()
        .await
        .map_err(|_| Failure::Network)?;
    if !response.status().is_success() {
        return Err(Failure::Unavailable);
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_INDEX as u64)
    {
        return Err(Failure::Invalid);
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Failure::Network)?;
        if chunk.len() > MAX_INDEX - body.len() {
            return Err(Failure::Invalid);
        }
        body.extend_from_slice(&chunk);
    }
    Edition::parse(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_languages_use_their_published_release_catalogues() {
        assert_eq!(index(Preference::English), "https://rusttorrent.com/versions/windows.json");
        assert_eq!(index(Preference::French), "https://rusttorrent.com/fr/versions/windows.json");
        assert_eq!(index(Preference::Spanish), "https://rusttorrent.com/versiones/windows.json");
    }

    #[test]
    fn published_catalogue_compares_semantic_versions_and_preserves_release_notes() {
        let raw = br#"{"platform":"Windows x64","version":"1.10.0","channel":"stable","notes":["Resume playback."],"url":"https://external.invalid/installer"}"#;
        let edition = Edition::parse(raw).unwrap();
        assert_eq!(edition.compare(&edition.version), Ordering::Equal);
        assert_eq!(edition.compare("1.9.9"), Ordering::Greater);
        assert_eq!(edition.compare("1.10.0-rc.1"), Ordering::Greater);
        assert_eq!(edition.compare("1.10.0+build.42"), Ordering::Equal);
        assert_eq!(edition.compare("2.0.0"), Ordering::Less);
        assert_eq!(edition.notes, ["Resume playback."]);
    }

    #[test]
    fn release_url_uses_the_validated_version_and_the_published_channel_names() {
        for (channel, tag) in [
            ("preview", "windows-preview-"),
            ("en pruebas", "windows-preview-"),
            ("stable", "v"),
            ("estable", "v"),
            ("https://example.invalid/", ""),
        ] {
            let raw = serde_json::json!({
                "platform": "Windows x64", "version": "2.0.0-rc.3+build.7", "channel": channel,
                "notes": ["Changes"], "url": "https://example.invalid/file.msi"
            });
            let edition = Edition::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
            let mut expected = "https://github.com/RustTorrent/desktop/releases".to_owned();
            if !tag.is_empty() {
                expected.push_str(&format!("/tag/{tag}2.0.0-rc.3+build.7"));
            }
            assert_eq!(edition.release_url().as_str(), expected);
        }
    }

    #[test]
    fn rejects_wrong_platform_invalid_versions_missing_or_unprintable_notes() {
        for (platform, version, notes) in [
            ("Linux x64", "1.0.0", vec!["a"]),
            ("Windows x64", "latest", vec!["a"]),
            ("Windows x64", "1.0.0", vec![]),
            ("Windows x64", "1.0.0", vec![" "]),
            ("Windows x64", "1.0.0", vec!["a\nb"]),
        ] {
            let raw = serde_json::json!({"platform": platform, "version": version, "channel": "stable", "notes": notes});
            assert!(matches!(
                Edition::parse(&serde_json::to_vec(&raw).unwrap()),
                Err(Failure::Invalid)
            ));
        }
        assert!(matches!(
            Edition::parse(br#"<html>not an index</html>"#),
            Err(Failure::Invalid)
        ));
    }
}
