//! For serialized background commands. A Windows reader can briefly deny
//! replacement. Keep the staged bytes until the command succeeds or fails.
use std::{fs, io, os::windows::fs::OpenOptionsExt, path::Path, time::Duration};

use super::{Result, Serialize, replace_json, stage_json};

pub(crate) fn write_background_json(path: &Path, value: &impl Serialize) -> Result<()> {
    write_checked_background_json(path, value, |replace| Some(replace()))?;
    Ok(())
}

// A command can lose its owner while a reader is holding the file. Check
// ownership around each replacement, never across staging or the retry delay.
pub(crate) fn write_checked_background_json(
    path: &Path,
    value: &impl Serialize,
    mut commit: impl FnMut(&dyn Fn() -> io::Result<()>) -> Option<io::Result<()>>,
) -> Result<bool> {
    let staged = stage_json(path, value)?.into_temp_path();
    Ok(publish(&staged, path, std::thread::sleep, || {
        commit(&|| replace_json(&staged, path))
    })?)
}

fn publish(
    staged: &Path,
    path: &Path,
    mut wait: impl FnMut(Duration),
    mut attempt: impl FnMut() -> Option<io::Result<()>>,
) -> io::Result<bool> {
    // Bound the extra wait to 150 ms. Never replay a rejected command later.
    for delay in [10, 20, 40, 80] {
        match attempt() {
            None => return Ok(false),
            Some(Ok(())) => return Ok(true),
            Some(Err(e)) if sharing_conflict(&e, staged, path, delay == 10) => {
                wait(Duration::from_millis(delay));
            }
            Some(Err(e)) => return Err(e),
        }
    }
    Ok(attempt().transpose()?.is_some())
}

fn sharing_conflict(error: &io::Error, staged: &Path, path: &Path, first: bool) -> bool {
    match error.raw_os_error() {
        Some(32 | 33) => return true, // ERROR_SHARING_VIOLATION or ERROR_LOCK_VIOLATION
        Some(5) => {}                // MoveFileExW can report ERROR_ACCESS_DENIED instead.
        _ => return false,
    }

    // Request DELETE access without deleting anything, sharing all access
    // and opening the reparse point itself. Never change access permissions.
    for file in [path, staged] {
        match file.symlink_metadata() {
            Ok(m) if !m.is_file() || m.permissions().readonly() => return false,
            Err(e) if e.kind() == io::ErrorKind::NotFound && file == path => continue,
            Err(_) => return false,
            Ok(_) => {}
        }
        if let Err(e) = fs::File::options()
            .access_mode(0x0001_0000)
            .share_mode(7)
            .custom_flags(0x0020_0000)
            .open(file)
        {
            return matches!(e.raw_os_error(), Some(32 | 33));
        }
    }
    // The reader may have gone away between the failed move and the probe.
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(path: &Path) -> io::Result<fs::File> {
        fs::File::options().read(true).share_mode(3).open(path)
    }

    fn publish_queue(staged: &Path, path: &Path, wait: impl FnMut(Duration)) -> io::Result<bool> {
        publish(staged, path, wait, || Some(replace_json(staged, path)))
    }

    #[test]
    fn losing_the_owner_on_any_retry_discards_the_staged_write() -> Result<()> {
        for cancelled_at in 2..=5 {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("reproductor.json");
            fs::write(&path, "[37000]")?;
            let mut held = Some(reader(&path)?);
            let mut attempts = 0;
            let committed = write_checked_background_json(&path, &[42000], |replace| {
                attempts += 1;
                if attempts == cancelled_at {
                    drop(held.take());
                    None
                } else {
                    Some(replace())
                }
            })?;
            assert!(!committed);
            assert_eq!(attempts, cancelled_at);
            assert_eq!(fs::read(&path)?, b"[37000]");
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn a_brief_reader_allows_the_same_queue_save_to_finish() -> Result<()> {
        for block_staged in [false, true] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("download-queue.json");
            fs::write(&path, "[1,2]")?;
            let staged = stage_json(&path, &[2, 1])?.into_temp_path();
            let mut held = Some(reader(if block_staged { &staged } else { &path })?);
            let mut waits = 0;
            publish_queue(&staged, &path, |_| {
                assert_eq!(fs::read(&path).unwrap(), b"[1,2]");
                assert_eq!(fs::read(&staged).unwrap(), b"[2,1]");
                waits += 1;
                if waits == 2 {
                    drop(held.take());
                }
            })?;
            assert!(held.is_none());
            assert_eq!(fs::read(&path)?, b"[2,1]");
            assert!(!staged.exists());
        }
        Ok(())
    }

    #[test]
    fn a_persistent_reader_preserves_the_previous_order_and_bounds_the_wait() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("download-queue.json");
        fs::write(&path, "[1,2]")?;
        let held = reader(&path)?;
        let staged = stage_json(&path, &[2, 1])?.into_temp_path();
        let mut total = Duration::ZERO;
        let failure = publish_queue(&staged, &path, |delay| total += delay).unwrap_err();
        assert!(matches!(failure.raw_os_error(), Some(5 | 32 | 33)));
        assert_eq!(total, Duration::from_millis(150));
        drop(staged);
        drop(held);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        assert_eq!(fs::read(&path)?, b"[1,2]");
        Ok(())
    }

    #[test]
    fn a_directory_or_disk_failure_does_not_spend_the_retry_budget() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("download-queue.json");
        fs::create_dir(&path)?;
        let staged = stage_json(&path, &[2, 1])?.into_temp_path();
        assert!(publish_queue(&staged, &path, |_| panic!("unexpected retry")).is_err());
        let disk_full = io::Error::from_raw_os_error(112);
        assert!(!sharing_conflict(&disk_full, &staged, &path, true));
        Ok(())
    }
}
