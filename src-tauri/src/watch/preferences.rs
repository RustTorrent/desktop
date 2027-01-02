use super::decoder::StartingPoint;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::ErrorKind,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reopen {
    Continue,
    Beginning,
    #[default]
    #[serde(other)]
    Ask,
}

impl Reopen {
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Continue, Self::Beginning];

    pub(crate) fn label(self) -> &'static str {
        crate::i18n::tr(match self {
            Self::Ask => "Preguntar",
            Self::Continue => "Continuar automáticamente",
            Self::Beginning => "Desde el principio",
        })
    }

    pub(super) fn starting_point(self, choice: Option<StartingPoint>) -> Option<StartingPoint> {
        choice.or(match self {
            Self::Ask => None,
            Self::Continue => Some(StartingPoint::Saved),
            Self::Beginning => Some(StartingPoint::Beginning),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct ViewingOptions {
    pub autoplay: bool,
    pub fill: bool,
    pub keep_controls_visible: bool,
    pub keep_screen_on: bool,
    pub short_seek_seconds: u8,
    pub reopen: Reopen,
}

impl Default for ViewingOptions {
    fn default() -> Self {
        Self {
            autoplay: false,
            fill: false,
            keep_controls_visible: false,
            keep_screen_on: true,
            short_seek_seconds: 10,
            reopen: Reopen::Ask,
        }
    }
}

const FILE: &str = "viewing.json";
// Settings are committed by a worker while the detached player remains interactive.
static WRITE: Mutex<()> = Mutex::new(());
static REVISION: AtomicU64 = AtomicU64::new(0);

impl ViewingOptions {
    pub(crate) const STEPS: [u8; 4] = [5, 10, 15, 30];

    fn read(dir: &Path) -> anyhow::Result<Self> {
        let file = match File::open(dir.join(FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let mut options: Self = match serde_json::from_reader(file) {
            Ok(options) => options,
            Err(error) if error.is_io() => return Err(error.into()),
            Err(_) => Self::default(),
        };
        if !Self::STEPS.contains(&options.short_seek_seconds) {
            options.short_seek_seconds = Self::default().short_seek_seconds;
        }
        Ok(options)
    }

    pub(crate) fn revision() -> u64 {
        REVISION.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(dir: &Path) -> (Self, u64) {
        let _lock = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        (Self::read(dir).unwrap_or_default(), Self::revision())
    }

    pub(crate) fn save_changes(dir: &Path, old: Self, new: Self) -> anyhow::Result<(Self, u64)> {
        let _lock = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let current = Self::read(dir)?;
        let mut merged = current;
        if old.autoplay != new.autoplay {
            merged.autoplay = new.autoplay;
        }
        if old.fill != new.fill {
            merged.fill = new.fill;
        }
        if old.keep_controls_visible != new.keep_controls_visible {
            merged.keep_controls_visible = new.keep_controls_visible;
        }
        if old.keep_screen_on != new.keep_screen_on {
            merged.keep_screen_on = new.keep_screen_on;
        }
        if old.reopen != new.reopen {
            merged.reopen = new.reopen;
        }
        if old.short_seek_seconds != new.short_seek_seconds {
            merged.short_seek_seconds = new.short_seek_seconds;
        }
        if merged != current {
            crate::folders::write_json(&dir.join(FILE), &merged)?;
            REVISION.fetch_add(1, Ordering::Release);
        }
        Ok((merged, Self::revision()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_viewing_options_and_independent_changes_from_two_windows() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join(FILE), br#"{"fill":true,"autoplay":false}"#)?;
        let (original, _) = ViewingOptions::snapshot(dir.path());
        assert!(original.fill);
        assert!(!original.keep_controls_visible);
        assert!(original.keep_screen_on);
        assert_eq!(
            (original.short_seek_seconds, original.reopen),
            (10, Reopen::Ask)
        );
        let player = ViewingOptions {
            autoplay: true,
            keep_controls_visible: true,
            ..original
        };
        ViewingOptions::save_changes(dir.path(), original, player)?;
        let settings = ViewingOptions {
            keep_screen_on: false,
            short_seek_seconds: 30,
            reopen: Reopen::Beginning,
            ..original
        };
        let (merged, _) = ViewingOptions::save_changes(dir.path(), original, settings)?;
        assert!(merged.autoplay && merged.fill && merged.keep_controls_visible);
        assert!(!merged.keep_screen_on);
        assert_eq!(
            (merged.reopen, merged.short_seek_seconds),
            (Reopen::Beginning, 30)
        );
        assert_eq!(ViewingOptions::snapshot(dir.path()).0, merged);
        let restored = ViewingOptions { keep_controls_visible: false, ..player };
        ViewingOptions::save_changes(dir.path(), player, restored)?;
        assert_eq!(ViewingOptions::snapshot(dir.path()).0, ViewingOptions { keep_controls_visible: false, ..merged });
        Ok(())
    }

    #[test]
    fn screen_preference_can_be_changed_on_its_own_and_reopened() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (original, _) = ViewingOptions::snapshot(dir.path());
        assert!(original.keep_screen_on);
        let off = ViewingOptions { keep_screen_on: false, ..original };
        ViewingOptions::save_changes(dir.path(), original, off)?;
        assert_eq!(ViewingOptions::snapshot(dir.path()).0, off);
        ViewingOptions::save_changes(dir.path(), off, original)?;
        assert_eq!(ViewingOptions::snapshot(dir.path()).0, original);
        Ok(())
    }

    #[test]
    fn an_episode_choice_overrides_the_reopening_preference_once() {
        for preference in Reopen::ALL {
            assert!(matches!(
                preference.starting_point(Some(StartingPoint::Saved)),
                Some(StartingPoint::Saved)
            ));
            assert!(matches!(
                preference.starting_point(Some(StartingPoint::Beginning)),
                Some(StartingPoint::Beginning)
            ));
        }
        assert!(Reopen::Ask.starting_point(None).is_none());
        assert!(matches!(
            Reopen::Continue.starting_point(None),
            Some(StartingPoint::Saved)
        ));
        assert!(matches!(
            Reopen::Beginning.starting_point(None),
            Some(StartingPoint::Beginning)
        ));
    }

    #[test]
    fn unsupported_values_use_defaults_without_resetting_known_controls() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join(FILE),
            br#"{"fill":true,"autoplay":true,"short_seek_seconds":45,"reopen":"newer_mode"}"#,
        )?;
        let (options, _) = ViewingOptions::snapshot(dir.path());
        assert!(options.fill && options.autoplay);
        assert_eq!(
            (options.short_seek_seconds, options.reopen),
            (10, Reopen::Ask)
        );
        Ok(())
    }
}
