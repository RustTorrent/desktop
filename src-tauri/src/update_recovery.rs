//! The installed application consumes the supervisor's result after a restart.
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr, fs, io::Read, path::Path, process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::update_handoff::{SUPERVISOR_NAME, is_stage_name, pin_stage, remove_supervisor};
use crate::updates::guard::{FileId, open_package_reader, remove_if_same};

const FINISHED_STAGE: &str = "RUSTTORRENT_FINISHED_UPDATE";
const ATTEMPTED_VERSION: &str = "RUSTTORRENT_ATTEMPTED_VERSION";
const INSTALL_RESULT: &str = "RUSTTORRENT_INSTALL_RESULT";
const RECEIPT: &str = "update-result.json";
const COOLDOWN: &str = "update-retry.json";
const BUSY_SECONDS: u64 = 60 * 60;
const FAILURE_SECONDS: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Installed,
    Busy,
    Failed,
    Restart,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    pub(crate) version: semver::Version,
    pub(crate) outcome: Outcome,
}

// A one-shot notification and a retry guard have different lifetimes. Keep
// just one attempted version locally. A newer release remains eligible.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cooldown {
    version: semver::Version,
    outcome: Outcome,
    attempted_at: u64,
}

impl Cooldown {
    fn eligible_at(&self, now: u64) -> bool {
        let lifetime = match self.outcome {
            Outcome::Installed => return false,
            Outcome::Busy => BUSY_SECONDS,
            Outcome::Failed | Outcome::Restart => FAILURE_SECONDS,
        };
        let running = semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo package version");
        self.version.cmp_precedence(&running).is_gt()
            && now.checked_sub(self.attempted_at).is_some_and(|elapsed| elapsed < lifetime)
    }
}

fn remember_attempt(profile: &Path, receipt: &Receipt, when: SystemTime) {
    let (Ok(when), Ok(now)) = (when.duration_since(UNIX_EPOCH), SystemTime::now().duration_since(UNIX_EPOCH))
        else { return };
    let attempt = Cooldown {
        version: receipt.version.clone(),
        outcome: receipt.confirmed_outcome(),
        attempted_at: when.as_secs(),
    };
    if attempt.eligible_at(now.as_secs()) {
        // Persist before consuming the receipt. If storage is unavailable the
        // caller can still prevent another attempt in the current process.
        let _ = crate::folders::write_json(&profile.join(COOLDOWN), &attempt);
    }
}

fn read_record<T: serde::de::DeserializeOwned>(file: &fs::File) -> Option<T> {
    let mut data = Vec::new();
    file.take(1025).read_to_end(&mut data).ok()?;
    if data.len() > 1024 { return None; }
    serde_json::from_slice(&data).ok()
}

// Close the interval between Windows Installer exiting and the new process
// writing its receipt. A successful update ignores this guard because its
// target is no longer newer than the running image.
pub(crate) fn record_handoff(profile: &Path, version: &str) {
    if let Ok(version) = version.parse() {
        let fallback = Receipt { version, outcome: Outcome::Failed };
        remember_attempt(profile, &fallback, SystemTime::now());
    }
}

pub(crate) fn previous_attempt(profile: &Path) -> Option<semver::Version> {
    let file = open_package_reader(&profile.join(COOLDOWN)).ok()?;
    let attempt: Cooldown = read_record(&file)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    attempt.eligible_at(now).then_some(attempt.version)
}

impl Receipt {
    // MSI can successfully update one copy while a shortcut or an existing
    // library session opens another. Only the receiving process knows its version.
    pub(crate) fn confirmed_outcome(&self) -> Outcome {
        let running = semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo package version");
        self.outcome_for(&running)
    }

    fn outcome_for(&self, running: &semver::Version) -> Outcome {
        if self.outcome == Outcome::Installed && running.cmp_precedence(&self.version).is_lt() {
            Outcome::Failed
        } else {
            self.outcome
        }
    }
}

pub(crate) fn clear_environment(command: &mut Command) {
    for key in [FINISHED_STAGE, ATTEMPTED_VERSION, INSTALL_RESULT] {
        command.env_remove(key);
    }
}

fn clean_finished(stage: &Path) -> Result<()> {
    let pin = pin_stage(stage)?;
    let path = stage.join(SUPERVISOR_NAME);
    // Hold the directory against renames and identify the exact file before retrying.
    // Windows releases its image mapping shortly after the supervisor launches us.
    let image = open_package_reader(&path)?;
    let identity = FileId::read(&image)?;
    drop(image);
    remove_supervisor(stage, identity)?;
    drop(pin);
    // A neighboring file, or an unfinished MSI cleanup, keeps the directory intact.
    fs::remove_dir(stage)?;
    Ok(())
}

fn outcome(code: Option<&OsStr>) -> Option<Outcome> {
    match code.map(OsStr::to_str) {
        None => Some(Outcome::Installed),
        Some(Some("busy")) => Some(Outcome::Busy),
        Some(Some("failed")) => Some(Outcome::Failed),
        Some(Some("restart")) => Some(Outcome::Restart),
        _ => None,
    }
}

pub(crate) fn relaunch_result() -> Option<Receipt> {
    if !is_stage_name(&std::env::var_os(FINISHED_STAGE)?) { return None; }
    let version = std::env::var(ATTEMPTED_VERSION).ok()?.parse().ok()?;
    let outcome = outcome(std::env::var_os(INSTALL_RESULT).as_deref())?;
    Some(Receipt { version, outcome })
}

pub(crate) fn on_relaunch(profile: &Path) -> Option<std::thread::JoinHandle<()>> {
    let name = std::env::var_os(FINISHED_STAGE)?;
    if !is_stage_name(&name) { return None; }
    let stage = std::env::temp_dir().join(name);
    if let Some(receipt) = relaunch_result() {
        // A shell launch may already own the profile. Its library can consume the same receipt.
        let _ = crate::folders::write_json(&profile.join(RECEIPT), &receipt);
    }
    std::thread::Builder::new().name("update-cleanup".into()).spawn(move || {
        let _ = clean_finished(&stage);
    }).ok()
}

pub(crate) fn take_result(profile: &Path) -> Option<Receipt> {
    let path = profile.join(RECEIPT);
    let file = open_package_reader(&path).ok()?;
    let identity = FileId::read(&file).ok()?;
    let result = read_record(&file);
    if let Some(receipt) = &result && let Ok(when) = file.metadata().and_then(|m| m.modified()) {
        // Reading an old receipt must not restart the cooldown.
        remember_attempt(profile, receipt, when);
    }
    drop(file);
    // Another process may have published a newer receipt after our read.
    remove_if_same(&path, identity).ok()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn an_interrupted_relaunch_cannot_queue_the_same_installer_again() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut target = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
        target.minor += 1;
        record_handoff(dir.path(), &target.to_string());
        assert!(take_result(dir.path()).is_none());
        assert_eq!(previous_attempt(dir.path()), Some(target.clone()));
        let busy = Receipt { version: target, outcome: Outcome::Busy };
        crate::folders::write_json(&dir.path().join(RECEIPT), &busy)?;
        assert_eq!(take_result(dir.path()).unwrap().outcome, Outcome::Busy);
        let guard: Cooldown = serde_json::from_slice(&fs::read(dir.path().join(COOLDOWN))?)?;
        assert!(!guard.eligible_at(guard.attempted_at + BUSY_SECONDS));
        Ok(())
    }

    #[test]
    fn installer_success_needs_the_requested_or_a_newer_running_version() -> Result<()> {
        let mut receipt = Receipt { version: "2.3.0+preview".parse()?, outcome: outcome(None).unwrap() };
        for older in ["2.2.99", "2.3.0-rc.1"] {
            assert_eq!(receipt.outcome_for(&older.parse()?), Outcome::Failed);
        }
        for installed in ["2.3.0", "2.3.0+other", "2.3.1"] {
            assert_eq!(receipt.outcome_for(&installed.parse()?), Outcome::Installed);
        }
        for status in [Outcome::Failed, Outcome::Busy, Outcome::Restart] {
            receipt.outcome = status;
            assert_eq!(receipt.outcome_for(&"2.2.0".parse()?), status);
            assert_eq!(receipt.outcome_for(&"2.4.0".parse()?), status);
        }
        Ok(())
    }

    #[test]
    fn a_saved_success_is_checked_against_the_receiving_process() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut version = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
        for expected in [Outcome::Installed, Outcome::Failed] {
            let receipt = Receipt { version: version.clone(), outcome: Outcome::Installed };
            crate::folders::write_json(&dir.path().join(RECEIPT), &receipt)?;
            assert_eq!(take_result(dir.path()).unwrap().confirmed_outcome(), expected);
            assert!(take_result(dir.path()).is_none());
            version.major += 1;
        }
        Ok(())
    }

    #[test]
    fn consuming_a_failed_attempt_suppresses_only_that_version_across_launches() -> Result<()> {
        let mut version = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
        version.major += 1;
        for outcome in [Outcome::Failed, Outcome::Busy, Outcome::Restart, Outcome::Installed] {
            // Installed with an older running image is also a failed attempt.
            let dir = tempfile::tempdir()?;
            let profile = dir.path();
            crate::folders::write_json(&profile.join(RECEIPT), &Receipt { version: version.clone(), outcome })?;
            assert_eq!(take_result(profile).unwrap().outcome, outcome);
            assert!(take_result(profile).is_none());
            let saved = fs::read(profile.join(COOLDOWN))?;
            assert_eq!(previous_attempt(profile).as_ref(), Some(&version));
            assert_eq!(previous_attempt(profile).as_ref(), Some(&version));
            assert_eq!(fs::read(profile.join(COOLDOWN))?, saved);
            let row: serde_json::Value = serde_json::from_slice(&saved)?;
            assert_eq!(row.as_object().unwrap().len(), 3);
            assert_eq!(row["version"], version.to_string());
            assert!(row["attempted_at"].is_u64());
            assert!(row["outcome"].is_string());
        }
        Ok(())
    }

    #[test]
    fn retry_deadlines_are_bounded_and_ignore_old_installed_or_invalid_records() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path();
        let path = profile.join(COOLDOWN);
        let running = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
        let mut version = running.clone();
        version.major += 1;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        for (outcome, lifetime) in [(Outcome::Busy, BUSY_SECONDS), (Outcome::Failed, FAILURE_SECONDS),
                                    (Outcome::Restart, FAILURE_SECONDS)] {
            let attempt = Cooldown { version: version.clone(), outcome, attempted_at: now };
            assert!(attempt.eligible_at(now + lifetime - 1));
            assert!(!attempt.eligible_at(now + lifetime));
            assert!(!attempt.eligible_at(now - 1));
            crate::folders::write_json(&path, &Cooldown { attempted_at: now - lifetime, ..attempt })?;
            assert!(previous_attempt(profile).is_none());
        }
        for (version, outcome) in [(version, Outcome::Installed), (running, Outcome::Failed),
                                    ("0.0.0".parse()?, Outcome::Busy)] {
            crate::folders::write_json(&path, &Cooldown { version, outcome, attempted_at: now })?;
            assert!(previous_attempt(profile).is_none());
        }
        for data in [b"{".to_vec(), vec![b'x'; 1025], br#"{"unexpected":"extra"}"#.to_vec()] {
            fs::write(&path, &data)?;
            assert!(previous_attempt(profile).is_none());
            assert_eq!(fs::read(&path)?, data);
        }
        Ok(())
    }

    #[test]
    fn cleanup_waits_for_the_image_and_preserves_neighbors() -> Result<()> {
        let stage = crate::updates::guard::private_stage_directory()?;
        let image = stage.join(SUPERVISOR_NAME);
        let package = stage.join(crate::update_handoff::PACKAGE_NAME);
        let neighbor = stage.join("neighbor.txt");
        fs::write(&image, b"supervisor fixture")?;
        fs::write(&package, b"pending installer")?;
        fs::write(&neighbor, b"preserve")?;
        let guard = open_package_reader(&image)?;
        std::thread::scope(|scope| {
            let job = scope.spawn(|| clean_finished(&stage));
            std::thread::sleep(Duration::from_millis(100));
            assert!(image.exists());
            drop(guard);
            assert!(job.join().unwrap().is_err()); // Directory contains a file we do not own.
        });
        assert!(!image.try_exists()?);
        assert_eq!(fs::read(&package)?, b"pending installer");
        assert_eq!(fs::read(&neighbor)?, b"preserve");
        fs::remove_file(package)?;
        fs::remove_file(neighbor)?;
        fs::remove_dir(stage)?;
        Ok(())
    }

    #[test]
    fn relaunch_receipt_is_consumed_once_and_invalid_content_is_discarded() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(RECEIPT);
        crate::folders::write_json(&path, &Receipt { version: "1.2.3".parse()?, outcome: Outcome::Busy })?;
        assert_eq!(take_result(dir.path()).unwrap().outcome, Outcome::Busy);
        assert!(take_result(dir.path()).is_none());
        fs::write(&path, vec![b'x'; 2048])?;
        assert!(take_result(dir.path()).is_none());
        assert!(!path.exists());
        assert_eq!(outcome(Some(OsStr::new("unknown"))), None);
        Ok(())
    }
}
