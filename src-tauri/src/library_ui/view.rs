use super::{appearance::ThemeChoice, transfer_order::TransferOrder};
use super::dialogs::transfer_limits::goal::CHOICES;
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "library-view.json";

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum InitialContent {
    #[default]
    All,
    Video,
    #[serde(rename = "video_subtitles")]
    VideoSubtitles,
    Audio,
}

impl InitialContent {
    pub(super) const ALL: [Self; 4] = [Self::All, Self::Video, Self::VideoSubtitles, Self::Audio];

    pub(super) fn media_kind(self) -> Option<crate::engine::MediaKind> {
        match self {
            Self::All => None,
            Self::Video | Self::VideoSubtitles => Some(crate::engine::MediaKind::Video),
            Self::Audio => Some(crate::engine::MediaKind::Audio),
        }
    }

    pub(super) fn label(self) -> &'static str {
        crate::i18n::tr(match self {
            Self::All => "Todos los archivos",
            Self::Video => "Solo vídeos",
            Self::VideoSubtitles => "Vídeos y subtítulos",
            Self::Audio => "Solo audio",
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ViewPrefs {
    pub(super) compact: bool,
    pub(super) peer_columns: bool,
    #[serde(deserialize_with = "read_order")]
    pub(super) order: TransferOrder,
    pub(super) theme: ThemeChoice,
    pub(super) add_paused: bool,
    #[serde(deserialize_with = "read_auto_pause", skip_serializing_if = "auto_pause_off")]
    pub(super) auto_pause: u16,
    pub(super) initial_content: InitialContent,
    pub(super) use_last_folder: bool,
    pub(super) close_to_tray: bool,
    pub(super) desktop_notifications: bool,
    pub(super) notification_transfer_names: bool,
}

// A field from a newer client must not reset the entire profile, including
// notification and tray preferences. Treat the column and direction as a pair.
fn read_order<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TransferOrder, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

// Recovery checks canonical bytes. Keep snapshots written before this
// preference existed identical when the default is off.
fn auto_pause_off(goal: &u16) -> bool {
    *goal == 0
}

fn read_auto_pause<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value::<u16>(value).ok()
        .filter(|goal| CHOICES.contains(goal)).unwrap_or_default())
}

impl Default for ViewPrefs {
    fn default() -> Self {
        Self {
            compact: false,
            peer_columns: true,
            order: TransferOrder::default(),
            theme: ThemeChoice::System,
            add_paused: false,
            auto_pause: 0,
            initial_content: InitialContent::All,
            use_last_folder: false,
            close_to_tray: false,
            desktop_notifications: true,
            notification_transfer_names: false,
        }
    }
}

impl ViewPrefs {
    pub(super) fn with_edits(self, saved: Self, draft: Self) -> Self {
        fn choose<T: Copy + Eq>(before: T, after: T, current: T) -> T {
            if before == after { current } else { after }
        }

        Self {
            // Only the transfer table edits the order. A detached editor can
            // hold an older copy for as long as the user keeps it open.
            order: self.order,
            compact: choose(saved.compact, draft.compact, self.compact),
            close_to_tray: choose(saved.close_to_tray, draft.close_to_tray, self.close_to_tray),
            desktop_notifications: choose(
                saved.desktop_notifications,
                draft.desktop_notifications,
                self.desktop_notifications,
            ),
            notification_transfer_names: choose(saved.notification_transfer_names,
                draft.notification_transfer_names, self.notification_transfer_names),
            peer_columns: choose(saved.peer_columns, draft.peer_columns, self.peer_columns),
            theme: choose(saved.theme, draft.theme, self.theme),
            add_paused: choose(saved.add_paused, draft.add_paused, self.add_paused),
            auto_pause: choose(saved.auto_pause, draft.auto_pause, self.auto_pause),
            initial_content: choose(
                saved.initial_content,
                draft.initial_content,
                self.initial_content,
            ),
            use_last_folder: choose(
                saved.use_last_folder,
                draft.use_last_folder,
                self.use_last_folder,
            ),
        }
    }

    pub(super) fn load(state_dir: &Path) -> Self {
        match std::fs::read(state_dir.join(FILE)) {
            Ok(bytes) => {
                if let Ok(view) = serde_json::from_slice(&bytes) {
                    return view;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(_) => {}
        }
        // A damaged record may contain a newer notification opt-out.
        Self { desktop_notifications: false, ..Self::default() }
    }

    pub(super) fn save(self, state_dir: &Path) -> anyhow::Result<()> {
        crate::folders::write_json(&state_dir.join(FILE), &self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_supported_auto_pause_choices_survive_restore_and_off_keeps_old_snapshots()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for goal in CHOICES {
            let profile = ViewPrefs { auto_pause: goal, add_paused: true, ..Default::default() };
            profile.save(dir.path())?;
            let raw = std::fs::read(dir.path().join(FILE))?;
            let saved: serde_json::Value = serde_json::from_slice(&raw)?;
            assert_eq!(saved.get("auto_pause").is_none(), goal == 0);
            let restored = ViewPrefs::load(dir.path());
            assert!(restored == profile);
        }
        for value in ["65536", "-1", "125", "1.5", "null", "true", r#""100""#, "{}"] {
            let text = format!(r#"{{"auto_pause":{value},"add_paused":true,"desktop_notifications":false}}"#);
            let restored: ViewPrefs = serde_json::from_str(&text)?;
            assert_eq!(restored.auto_pause, 0);
            assert!(restored.add_paused && !restored.desktop_notifications);
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn library_snapshot_recovers_the_goal_without_enabling_notifications() -> anyhow::Result<()> {
        use crate::library_ui::preference_backup;
        for goal in [0, u16::MAX, 150] {
            let dir = tempfile::tempdir()?;
            let before = ViewPrefs { auto_pause: goal, add_paused: true, ..Default::default() };
            before.save(dir.path())?;
            preference_backup::capture(dir.path());
            std::fs::write(dir.path().join(FILE), b"broken")?;
            preference_backup::recover(dir.path());
            let restored = ViewPrefs::load(dir.path());
            assert!(restored.add_paused && !restored.desktop_notifications);
            assert_eq!(restored.auto_pause, goal);
        }
        Ok(())
    }

    #[test]
    fn import_presets_round_trip_without_changing_existing_profiles() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for (key, preset) in [
            ("all", InitialContent::All),
            ("video", InitialContent::Video),
            ("audio", InitialContent::Audio),
            ("video_subtitles", InitialContent::VideoSubtitles),
        ] {
            let profile = ViewPrefs {
                initial_content: preset,
                close_to_tray: true,
                ..Default::default()
            };
            profile.save(dir.path())?;
            let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join(FILE))?)?;
            assert_eq!(saved["initial_content"], key);
            assert!(ViewPrefs::load(dir.path()) == profile);
        }
        Ok(())
    }

    #[test]
    fn unknown_or_incomplete_order_preserves_the_rest_of_the_profile() {
        for order in [
            serde_json::json!({"column":"future","descending":true}),
            serde_json::json!({"column":"upload"}),
            serde_json::json!({"column":"size","descending":1}),
            serde_json::Value::Null,
        ] {
            let view: ViewPrefs = serde_json::from_value(serde_json::json!({
                "compact":true, "close_to_tray":true, "desktop_notifications":false, "order":order
            })).unwrap();
            assert!(view.compact && view.close_to_tray && !view.desktop_notifications);
            assert_eq!(view.order, TransferOrder::default());
        }
    }

    #[test]
    fn view_is_local_to_the_profile_and_loads_missing_preferences() -> anyhow::Result<()> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let custom = ViewPrefs {
            order: TransferOrder::default().click(crate::library_ui::Sort::Upload),
            compact: true,
            peer_columns: false,
            theme: ThemeChoice::Dark,
            add_paused: true,
            initial_content: InitialContent::Audio,
            notification_transfer_names: true,
            use_last_folder: true,
            ..Default::default()
        };
        custom.save(first.path())?;
        assert!(ViewPrefs::load(first.path()) == custom);
        assert!(ViewPrefs::load(second.path()) == ViewPrefs::default());
        std::fs::write(first.path().join(FILE), br#"{"compact":true}"#)?;
        assert!(ViewPrefs::load(first.path()).compact);
        assert_eq!(ViewPrefs::load(first.path()).order, TransferOrder::default());
        assert!(ViewPrefs::load(first.path()).peer_columns);
        assert!(!ViewPrefs::load(first.path()).add_paused);
        assert!(ViewPrefs::load(first.path()).initial_content == InitialContent::All);
        assert!(!ViewPrefs::load(first.path()).use_last_folder);
        assert!(!ViewPrefs::load(first.path()).notification_transfer_names);
        assert_eq!(ViewPrefs::load(first.path()).theme, ThemeChoice::System);
        Ok(())
    }
}
