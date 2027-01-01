use super::{Edition, MAX_INDEX, Preference};
use crate::updates::Check;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Read, path::Path, sync::Arc};

const FILES: [(Preference, &str); 3] = [
    (Preference::English, "release-catalogue-en.json"),
    (Preference::French, "release-catalogue-fr.json"),
    (Preference::Spanish, "release-catalogue-es.json"),
];

/// Offline copy for Settings. Installation and release links use the live check.
pub(crate) struct SavedEdition {
    pub(crate) version: String,
    pub(crate) channel: String,
    pub(crate) notes: Vec<String>,
    pub(crate) checked_at: DateTime<Utc>,
}

#[derive(Clone, Default)]
pub(crate) struct History {
    editions: [Option<Arc<SavedEdition>>; FILES.len()],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    schema: u8,
    language: Preference,
    checked_at: i64,
    edition: Edition,
}

impl Record {
    pub(crate) fn save(self, profile: &Path) -> anyhow::Result<()> {
        let (_, file) = FILES.iter().find(|(language, _)| *language == self.language)
            .ok_or_else(|| anyhow::anyhow!("Unknown catalogue language"))?;
        crate::folders::write_json(&profile.join(file), &self)
    }

    fn load(path: &Path) -> Option<Self> {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        if !metadata.is_file() || metadata.len() > MAX_INDEX as u64 { return None; }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        File::open(path).ok()?.take(MAX_INDEX as u64 + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() > MAX_INDEX { return None; }
        serde_json::from_slice(&bytes).ok()
    }
}

impl History {
    pub(crate) fn load(profile: &Path) -> Self {
        let mut history = Self::default();
        let now = Utc::now();
        for (language, file) in FILES {
            if let Some(record) = Record::load(&profile.join(file))
                && record.schema == 1 && record.language == language && record.edition.validate().is_ok()
                && record.checked_at > 0 && record.checked_at <= now.timestamp().saturating_add(300)
                && let Some(checked_at) = DateTime::from_timestamp(record.checked_at, 0)
            {
                history.set(language, &record.edition, checked_at);
            }
        }
        history
    }

    pub(crate) fn get(&self, language: Preference) -> Option<&SavedEdition> {
        let index = FILES.iter().position(|(locale, _)| *locale == language)?;
        self.editions[index].as_deref()
    }

    fn set(&mut self, language: Preference, edition: &Edition, checked_at: DateTime<Utc>) -> Option<()> {
        let index = FILES.iter().position(|(locale, _)| *locale == language)?;
        self.editions[index] = Some(Arc::new(SavedEdition {
            version: edition.version.clone(), channel: edition.channel.clone(),
            notes: edition.notes.clone(), checked_at,
        }));
        Some(())
    }

    pub(crate) fn observe(&mut self, report: &Check, completed: DateTime<Utc>) -> Option<Record> {
        let edition = report.catalogue.as_ref()?.as_ref().ok()?;
        edition.validate().ok()?;
        let checked_at = completed.timestamp();
        if checked_at <= 0 { return None; }
        self.set(report.language, edition, DateTime::from_timestamp(checked_at, 0)?)?;
        Some(Record { schema: 1, language: report.language, checked_at, edition: edition.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::catalogue::Failure;

    fn report(language: Preference, note: &str) -> Check {
        let body = serde_json::json!({
            "platform": "Windows x64", "version": "1.2.3", "channel": "preview", "notes": [note],
            "installer": "https://untrusted.test/private.msi", "signature": "private-test-key",
        });
        Check { language, catalogue: Some(Edition::parse(&serde_json::to_vec(&body).unwrap())), ..Default::default() }
    }

    #[test]
    fn each_language_keeps_its_newest_success_even_when_only_the_notes_changed() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut history = History::default();
        let es = Preference::Spanish;
        let en = Preference::English;
        let first = DateTime::from_timestamp(1_750_000_001, 0).unwrap();
        let next = DateTime::from_timestamp(first.timestamp() + 3_600, 0).unwrap();
        history.observe(&report(es, "Cambio uno"), first).unwrap().save(dir)?;
        history.observe(&report(en, "First change"), first).unwrap().save(dir)?;
        history.observe(&report(es, "Cambio corregido"), next).unwrap().save(dir)?;
        for failure in [Failure::Invalid, Failure::Network, Failure::Unavailable] {
            let failed = Check { language: es, catalogue: Some(Err(failure)), signed: Some(Ok(Some("9.9.9".into()))) };
            assert!(history.observe(&failed, Utc::now()).is_none());
        }
        assert!(history.observe(&report(Preference::System, "unknown"), next).is_none());
        let loaded = History::load(dir);
        assert_eq!(loaded.get(es).unwrap().checked_at, next);
        assert_eq!(loaded.get(es).unwrap().notes, ["Cambio corregido"]);
        assert_eq!(loaded.get(en).unwrap().checked_at, first);
        assert_eq!(loaded.get(en).unwrap().notes, ["First change"]);
        assert!(loaded.get(Preference::French).is_none());
        let raw = std::fs::read_to_string(dir.join("release-catalogue-es.json"))?;
        assert!(!raw.contains("installer") && !raw.contains("private") && !raw.contains("signature"));
        Ok(())
    }

    #[test]
    fn a_truncated_oversized_or_mislabeled_file_does_not_hide_another_language() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut history = History::default();
        history.observe(&report(Preference::French, "En français"), Utc::now()).unwrap().save(dir)?;
        history.observe(&report(Preference::Spanish, "En español"), Utc::now()).unwrap().save(dir)?;
        let path = dir.join("release-catalogue-es.json");
        let valid: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        let reject = |bytes: &[u8]| -> anyhow::Result<()> {
            std::fs::write(&path, bytes)?;
            let restored = History::load(dir);
            assert!(restored.get(Preference::Spanish).is_none());
            assert_eq!(restored.get(Preference::French).unwrap().notes, ["En français"]);
            Ok(())
        };
        reject(br#"{"schema":1,"edition":{"notes":["cut"#)?;
        let mut oversized = serde_json::to_vec(&valid)?;
        oversized.resize(MAX_INDEX + 1, b' ');
        reject(&oversized)?;
        for (pointer, replacement) in [
            ("/language", serde_json::json!("fr")), ("/language", serde_json::json!("unknown")),
            ("/schema", serde_json::json!(2)), ("/checked_at", serde_json::json!(0)),
            ("/checked_at", serde_json::json!(i64::MAX)), ("/edition/version", serde_json::json!("latest")),
            ("/edition/platform", serde_json::json!("Linux")), ("/edition/notes", serde_json::json!(["\n"])),
        ] {
            let mut broken = valid.clone();
            *broken.pointer_mut(pointer).unwrap() = replacement;
            reject(&serde_json::to_vec(&broken)?)?;
        }
        Ok(())
    }
}
