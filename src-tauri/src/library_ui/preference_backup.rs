//! Small per-profile Windows settings snapshots. Never enumerate the profile:
//! the session, usage consent, downloads, paths and diagnostics stay out of scope.

use super::{UpdatePrefs, ViewPrefs};
use crate::{i18n::Preference, watch::ViewingOptions, windows_file::FileId};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
};

const DIRECTORY: &str = "preference-backups";
const MAX_BYTES: u64 = 16 * 1024;
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const DISABLED: UpdatePrefs = UpdatePrefs { check: false, install: false };
// The primary process owns session.lock. Settings workers in that process
// must also agree on which of the two generations is safe to replace.
static SNAPSHOTS: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Updates,
    Library,
    Language,
    Player,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Updates, Self::Library, Self::Language, Self::Player];

    fn name(self) -> &'static str {
        match self {
            Self::Updates => "native-updates.json",
            Self::Library => "library-view.json",
            Self::Language => "language.json",
            Self::Player => "viewing.json",
        }
    }

    fn slots(self, directory: &Path) -> [PathBuf; 2] {
        [0, 1].map(|n| directory.join(format!("{}.{n}.json", self.name().trim_end_matches(".json"))))
    }

    fn parse(self, bytes: &[u8]) -> Result<Settings> {
        Ok(match self {
            Self::Updates => {
                // UpdatePrefs uses opt-in defaults on fresh installations.
                // Never fill a partially damaged file from those defaults.
                #[derive(Deserialize)]
                struct Stored { check: bool, install: bool }
                let stored: Stored = serde_json::from_slice(bytes)?;
                Settings::Updates(UpdatePrefs { check: stored.check, install: stored.install })
            }
            Self::Library => Settings::Library(serde_json::from_slice(bytes)?),
            Self::Language => Settings::Language(serde_json::from_slice(bytes)?),
            Self::Player => Settings::Player(serde_json::from_slice(bytes)?),
        })
    }
}

// Serializing a typed value instead of copying JSON prevents unknown fields
// from turning a future addition to a preference file into a data leak.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum Settings {
    Updates(UpdatePrefs),
    Library(ViewPrefs),
    Language(Preference),
    Player(ViewingOptions),
}

impl Settings {
    fn kind(self) -> Kind {
        match self {
            Self::Updates(_) => Kind::Updates,
            Self::Library(_) => Kind::Library,
            Self::Language(_) => Kind::Language,
            Self::Player(_) => Kind::Player,
        }
    }

    fn recovery_bytes(self) -> Result<Vec<u8>> {
        // The damaged file might contain a more recent opt-out than either
        // snapshot. Restoring presentation choices must never turn services on.
        Ok(match self {
            Self::Updates(_) => serde_json::to_vec(&DISABLED)?,
            Self::Library(mut view) => {
                view.desktop_notifications = false;
                view.notification_transfer_names = false;
                view.close_to_tray = false;
                view.use_last_folder = false;
                serde_json::to_vec(&view)?
            }
            Self::Language(language) => serde_json::to_vec(&language)?,
            Self::Player(mut options) => {
                ensure!(ViewingOptions::STEPS.contains(&options.short_seek_seconds));
                options.autoplay = false;
                options.reopen = Default::default();
                serde_json::to_vec(&options)?
            }
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u8,
    profile: (u64, u64),
    generation: u64,
    saved: SystemTime,
    settings: Settings,
}

struct Store<'a> {
    profile: &'a Path,
    directory: PathBuf,
    identity: (u64, u64),
    _pins: Vec<File>,
}

impl<'a> Store<'a> {
    fn open(profile: &'a Path, create: bool) -> Result<Self> {
        let _root = crate::folders::pin_directories(profile, profile)?;
        let directory = profile.join(DIRECTORY);
        if create && let Err(e) = fs::create_dir(&directory) && e.kind() != ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        let pins = crate::folders::pin_directories(profile, &directory)?;
        Ok(Self { profile, directory, identity: crate::engine::directory_identity(profile)?, _pins: pins })
    }

    fn record(&self, path: &Path, kind: Kind, now: SystemTime) -> Result<Record> {
        let (_, bytes) = read_plain(path)?;
        let record: Record = serde_json::from_slice(&bytes)?;
        ensure!(record.format == 1 && record.profile == self.identity && record.settings.kind() == kind);
        ensure!(record.generation > 0 && now.duration_since(record.saved)? <= MAX_AGE);
        // Reject partial records that serde could otherwise fill with defaults.
        ensure!(serde_json::to_vec(&record)? == bytes);
        record.settings.recovery_bytes()?;
        Ok(record)
    }

    fn latest(&self, kind: Kind, now: SystemTime) -> Option<(usize, Record)> {
        kind.slots(&self.directory)
            .iter()
            .enumerate()
            .filter_map(|(i, path)| Some((i, self.record(path, kind, now).ok()?)))
            .max_by_key(|(_, record)| record.generation)
    }

    fn capture(&self, kind: Kind, now: SystemTime) -> Result<()> {
        let (_, bytes) = read_plain(&self.profile.join(kind.name()))?;
        let settings = kind.parse(&bytes)?;
        settings.recovery_bytes()?;
        let (slot, generation) = match self.latest(kind, now) {
            Some((index, record)) => {
                if record.settings == settings && now.duration_since(record.saved)? < Duration::from_secs(86400) {
                    return Ok(());
                }
                (1 - index, record.generation.checked_add(1).ok_or_else(|| anyhow::anyhow!("generation"))?)
            }
            None => (0, 1),
        };
        let path = &kind.slots(&self.directory)[slot];
        // Never replace an unexpected directory, link or oversized object.
        match fs::symlink_metadata(path) {
            Ok(_) => { read_plain(path)?; }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let record = Record { format: 1, profile: self.identity, generation, saved: now, settings };
        crate::folders::write_json(path, &record)
    }

    fn recover(&self, kind: Kind, now: SystemTime) -> Result<bool> {
        let path = self.profile.join(kind.name());
        let (original, bytes) = read_plain(&path)?;
        if kind.parse(&bytes).is_ok() {
            return Ok(false);
        }
        let Some((_, record)) = self.latest(kind, now) else { return Ok(false) };
        let mut stage = tempfile::NamedTempFile::new_in(self.profile)?;
        stage.write_all(&record.settings.recovery_bytes()?)?;
        stage.as_file().sync_all()?;
        let stage = stage.into_temp_path();
        // Keep the original beside the settings file, outside the clean
        // snapshots. Never recycle an earlier damaged file.
        let damaged = self.profile.join(format!("{}.{}.damaged", kind.name(), uuid::Uuid::new_v4()));
        ensure!(!damaged.try_exists()?);
        let (current, current_bytes) = read_plain(&path)?;
        ensure!(current == original && current_bytes == bytes);
        replace_existing(&path, &stage, &damaged)?;
        Ok(true)
    }
}

fn read_plain(path: &Path) -> Result<(FileId, Vec<u8>)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 4) // Permit atomic saves, never concurrent in-place edits.
        .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file() && metadata.file_attributes() & 0x400 == 0 && metadata.len() <= MAX_BYTES);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The handle stays open while Windows fills the initialized output buffer.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    ensure!(info.nNumberOfLinks == 1);
    let id = FileId::read(&file)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(metadata.len() == bytes.len() as u64);
    Ok((id, bytes))
}

fn replace_existing(path: &Path, replacement: &Path, damaged: &Path) -> std::io::Result<()> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            existing: *const u16, replacement: *const u16, backup: *const u16,
            flags: u32, exclude: *mut c_void, reserved: *mut c_void,
        ) -> i32;
    }
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (path, replacement, damaged) = (wide(path), wide(replacement), wide(damaged));
    // Unlike a rename with replacement, this operation requires an existing
    // destination and keeps its contents as a backup in the same operation.
    let result = unsafe {
        ReplaceFileW(path.as_ptr(), replacement.as_ptr(), damaged.as_ptr(), 0,
                     std::ptr::null_mut(), std::ptr::null_mut())
    };
    if result == 0 { return Err(std::io::Error::last_os_error()); }
    Ok(())
}

pub(super) fn capture(profile: &Path) {
    let _lock = SNAPSHOTS.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(store) = Store::open(profile, true) else { return };
    for kind in Kind::ALL {
        let _ = store.capture(kind, SystemTime::now());
    }
}

// Called only by the startup lock owner. Never create a missing live file
// or create a backup directory as a side effect of looking for recovery data.
pub(super) fn recover(profile: &Path) -> bool {
    let _lock = SNAPSHOTS.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(store) = Store::open(profile, false) else { return false };
    let mut language_changed = false;
    for kind in Kind::ALL {
        if store.recover(kind, SystemTime::now()).unwrap_or(false) && kind == Kind::Language {
            language_changed = true;
        }
    }
    language_changed
}

pub(super) fn load_updates(profile: &Path) -> UpdatePrefs {
    let Ok(_pins) = crate::folders::pin_directories(profile, profile) else { return DISABLED };
    let path = profile.join(Kind::Updates.name());
    if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        let directory = profile.join(DIRECTORY);
        if fs::symlink_metadata(&directory).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            return UpdatePrefs::default();
        }
        let Ok(_backup_pins) = crate::folders::pin_directories(profile, &directory) else { return DISABLED };
        if Kind::Updates.slots(&directory).iter()
            .all(|p| fs::symlink_metadata(p).is_err_and(|e| e.kind() == ErrorKind::NotFound))
        {
            return UpdatePrefs::default();
        }
        return DISABLED;
    }
    let Ok((_, bytes)) = read_plain(&path) else { return DISABLED };
    match Kind::Updates.parse(&bytes) {
        Ok(Settings::Updates(preferences)) => preferences,
        _ => DISABLED,
    }
}

#[cfg(test)]
mod tests;
