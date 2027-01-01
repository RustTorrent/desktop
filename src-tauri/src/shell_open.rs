use std::collections::HashSet;
use std::fs;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::Serialize;
use tempfile::NamedTempFile;
use uuid::Uuid;

mod checkpoint;

// The existing OS file lock guards the session. A second launch delivers a
// local request by atomic rename; shell integration needs no network listener.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(untagged)] // Preserve the string array used by earlier desktop sessions.
pub(crate) enum OpenItem {
    File(PathBuf),
    Magnet(String),
}

fn magnet(path: &Path) -> Option<OpenItem> {
    let text = path.to_str()?;
    let (scheme, query) = text.split_once(':')?;
    if scheme.eq_ignore_ascii_case("magnet")
        && query.starts_with('?')
        && query.len() > 1
        && text.len() <= crate::engine::MAX_MAGNET_BYTES
        && !text.chars().any(|c| c.is_control() || c == '"')
    {
        Some(OpenItem::Magnet(text.to_owned()))
    } else {
        None
    }
}

fn open_item(path: PathBuf, cwd: Option<&Path>) -> Option<OpenItem> {
    if let Some(item) = magnet(&path) {
        return Some(item);
    }
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("torrent"))
    {
        return None;
    }
    let path = match cwd {
        Some(dir) => dir.join(path),
        None => path,
    };
    path.is_absolute().then_some(OpenItem::File(path))
}

pub fn arguments(args: impl IntoIterator<Item = PathBuf>, cwd: &Path) -> Vec<OpenItem> {
    let mut args = args.into_iter().peekable();
    if args.peek().is_some_and(|p| p == Path::new("--magnet")) {
        args.next();
        let link = args.next().and_then(|p| magnet(&p));
        return if args.next().is_none() {
            link.into_iter().collect()
        } else {
            Vec::new()
        };
    }
    unique_items(args.filter_map(|arg| open_item(arg, Some(cwd))))
}

fn unique_items(items: impl IntoIterator<Item = OpenItem>) -> Vec<OpenItem> {
    // Two links to the same torrent can offer different trackers. Only an
    // exact repeat of an item is redundant within one delivery.
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.clone()))
        .collect()
}

pub(crate) fn try_session_lock(lock: &fs::File) -> Result<bool> {
    match fs2::FileExt::try_lock_exclusive(lock) {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn publish(dir: &Path, paths: &[OpenItem]) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(temp.as_file_mut(), paths)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    let request = dir.join(format!("{}.json", Uuid::new_v4()));
    temp.persist(&request)?;
    Ok(request)
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Handoff {
    Queued,
    TakeOver,
}

const HANDOFF_TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) fn deliver(dir: &Path, paths: &[OpenItem], lock: &fs::File) -> Result<Handoff> {
    let request = publish(dir, paths)?;
    wait_for_owner(&request, lock, HANDOFF_TIMEOUT, paths.is_empty())
}

fn wait_for_owner(request: &Path, lock: &fs::File, timeout: Duration, show_only: bool) -> Result<Handoff> {
    let deadline = Instant::now() + timeout;
    loop {
        if !request.try_exists()? {
            return Ok(Handoff::Queued);
        }
        if try_session_lock(lock)? {
            // The previous owner finished shutting down. It may have accepted
            // this very request between our first check and releasing the lock.
            return Ok(if request.try_exists()? { Handoff::TakeOver } else { Handoff::Queued });
        }
        if Instant::now() >= deadline {
            // Document reviews can wait for a later launch. A click on the app
            // icon only asks the current owner to show its window.
            if show_only {
                let _ = fs::remove_file(request);
            }
            return Ok(Handoff::Queued);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Parsing runs off the UI thread. An unconsumed batch leaves its original
/// request files available to the next session, including across an upgrade.
pub(crate) struct Pending(Vec<Request>);

pub(crate) struct Accepted {
    pub(crate) items: Vec<OpenItem>,
    pub(crate) foreground: bool,
}

struct Request {
    path: PathBuf,
    arrived: u128,
    items: Vec<OpenItem>,
    checkpoint: Option<Vec<usize>>,
}

#[derive(Default)]
pub(crate) struct Reviews {
    requests: Vec<Request>,
}

impl Reviews {
    pub(crate) fn is_empty(&self) -> bool { self.requests.is_empty() }

    // A receipt keeps its original arrival time in its name even after a
    // partial batch has been rewritten. A restart therefore preserves order.
    pub(crate) fn claim(&mut self, batch: Pending) -> Option<Accepted> {
        let mut items = Vec::new();
        let mut activate = false;
        for mut request in batch.0 {
            if request.items.is_empty() {
                activate |= fs::remove_file(request.path).is_ok();
                continue;
            }
            if request.path.extension().is_some_and(|ext| ext == "review") {
                if !request.path.is_file() { continue; }
            } else {
                let id = request.path.file_stem().and_then(|name| name.to_str())
                    .and_then(|name| Uuid::parse_str(name).ok()).unwrap_or_else(Uuid::new_v4);
                let receipt = request.path.with_file_name(format!("{:032x}-{id}-{}.review", request.arrived, Uuid::new_v4()));
                if fs::rename(&request.path, &receipt).is_err() { continue; }
                request.path = receipt;
                activate = true;
            }
            items.extend(request.items.iter().cloned());
            self.requests.push(request);
        }
        (activate || !items.is_empty()).then(|| Accepted { items: unique_items(items), foreground: activate })
    }

    pub(crate) fn paths(&self) -> HashSet<PathBuf> {
        self.requests.iter().map(|r| r.path.clone()).collect()
    }

    /// Commit only the decisions that reached the UI. If a receipt is
    /// temporarily locked, save the remaining positions and retry compaction.
    pub(crate) fn retain(&mut self, live: &HashSet<&OpenItem>) -> bool {
        let mut saved = true;
        self.requests.retain_mut(|r| {
            if r.checkpoint.is_none() && r.items.iter().all(|item| live.contains(item)) { return true; }
            let kept: Vec<_> = r.items.iter().enumerate().filter_map(|(i, item)| {
                (live.contains(item) && r.checkpoint.as_ref().is_none_or(|prior| prior.binary_search(&i).is_ok())).then_some(i)
            }).collect();
            let remaining: Vec<_> = kept.iter().map(|&i| r.items[i].clone()).collect();
            let written = if remaining.is_empty() && r.checkpoint.is_none() {
                match fs::remove_file(&r.path) {
                    Ok(()) => return false,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
                    Err(_) => false,
                }
            } else {
                crate::folders::write_json(&r.path, &remaining).is_ok()
            };
            if !written {
                saved = false;
                if r.checkpoint.as_ref() != Some(&kept) && checkpoint::save(&r.path, r.items.len(), &kept).is_ok() {
                    r.checkpoint = Some(kept);
                }
                return true;
            }
            r.items = remaining;
            if r.checkpoint.take().is_some() && checkpoint::clear(&r.path).is_err() {
                // The primary receipt now has the new positions. Keep an empty
                // primary until the companion can be removed, including on restart.
                r.checkpoint = Some((0..r.items.len()).collect());
                saved = false;
                return true;
            }
            if r.items.is_empty() {
                let _ = fs::remove_file(&r.path);
                return false;
            }
            true
        });
        saved
    }
}

impl Pending {
    pub(crate) fn has_documents(&self) -> bool { self.0.iter().any(|r| !r.items.is_empty()) }
    pub(crate) fn has_new_request(&self) -> bool { self.0.iter().any(|r| r.path.extension().is_some_and(|s| s == "json")) }
}

pub(crate) fn pending(dir: &Path, claimed: &HashSet<PathBuf>) -> Result<Option<Pending>> {
    let messages = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|s| s == "json" || s == "review") && !claimed.contains(path));
    let mut batch = Vec::new();
    for path in messages {
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let files = if metadata.len() < 4 * 1024 * 1024 {
            let mut reader = fs::OpenOptions::new();
            reader.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};
                // An antivirus or backup can permit reads while denying removal.
                // Wait for it before waking a hidden window for this request.
                reader.access_mode(FILE_GENERIC_READ.0 | DELETE.0);
            }
            let Ok(file) = reader.open(&path) else {
                continue;
            };
            match serde_json::from_reader::<_, Vec<PathBuf>>(BufReader::new(file)) {
                Ok(files) => Some(files),
                Err(error) if error.is_io() => continue,
                Err(_) => None,
            }
        } else {
            None
        };
        if let Some(files) = files {
            let show_only = files.is_empty() && path.extension().is_some_and(|s| s == "json");
            let mut items = unique_items(files.into_iter().filter_map(|p| open_item(p, None)));
            if path.extension().is_some_and(|s| s == "review") && checkpoint::recover(&path, &mut items).is_err() {
                continue;
            }
            // The sender can be killed or another program may temporarily
            // prevent removal. An abandoned activation must not reveal the
            // next login's background window. Document requests have no expiry.
            if !items.is_empty() || (show_only && metadata.modified().ok().and_then(|mtime| mtime.elapsed().ok())
                .is_some_and(|age| age < HANDOFF_TIMEOUT))
            {
                let arrived = path.extension().filter(|&ext| ext == "review")
                    .and_then(|_| path.file_stem()?.to_str()?.split_once('-'))
                    .and_then(|(stamp, _)| u128::from_str_radix(stamp, 16).ok())
                    .or_else(|| metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_nanos()))
                    .unwrap_or_default();
                batch.push(Request { path, arrived, items, checkpoint: None });
                continue;
            }
        }
        let _ = fs::remove_file(path);
    }
    batch.sort_by(|a, b| a.arrived.cmp(&b.arrived).then_with(|| a.path.cmp(&b.path)));
    Ok((!batch.is_empty()).then_some(Pending(batch)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(dir: &Path) -> Result<Option<Pending>> {
        super::pending(dir, &HashSet::new())
    }

    fn reviewed(batch: Pending) -> Option<Vec<OpenItem>> {
        let mut reviews = Reviews::default();
        let items = reviews.claim(batch).map(|delivery| delivery.items);
        assert!(reviews.retain(&HashSet::new()));
        items
    }

    fn accept(dir: &Path) -> Result<Option<Vec<OpenItem>>> {
        Ok(pending(dir)?.and_then(reviewed))
    }

    #[test]
    fn partially_reviewed_shell_selections_survive_restart_in_arrival_order() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let first = OpenItem::File(dir.join("Côte.torrent"));
        let second = OpenItem::File(dir.join("Coral.torrent"));
        let link = OpenItem::Magnet("magnet:?xt=urn:btih:0123456789012345678901234567890123456789&dn=C%C3%B4te".into());
        let mut reviews = Reviews::default();
        let receipt = publish(dir, &[first.clone(), second.clone()])?;
        let old = std::time::SystemTime::now() - Duration::from_secs(10);
        fs::OpenOptions::new().write(true).open(&receipt)?.set_modified(old)?;
        let delivery = reviews.claim(pending(dir)?.unwrap()).unwrap();
        assert!(delivery.foreground);
        assert_eq!(delivery.items, [first.clone(), second.clone()]);
        assert!(!receipt.try_exists()?);
        publish(dir, std::slice::from_ref(&link))?;
        let batch = super::pending(dir, &reviews.paths())?.unwrap();
        assert_eq!(reviews.claim(batch).unwrap().items, [link.clone()]);
        assert!(reviews.retain(&[&second, &link].into()));
        assert!(super::pending(dir, &reviews.paths())?.is_none());
        drop(reviews);
        let mut recovered = Reviews::default();
        let batch = pending(dir)?.unwrap();
        assert!(!batch.has_new_request());
        let delivery = recovered.claim(batch).unwrap();
        assert!(!delivery.foreground, "restored reviews must respect background login");
        assert_eq!(delivery.items, [second, link]);
        assert!(recovered.retain(&HashSet::new()));
        assert!(pending(dir)?.is_none());
        assert_eq!(fs::read_dir(dir)?.count(), 0);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_shell_receipt_retries_just_the_uncommitted_decision() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let first = OpenItem::File(dir.join("One.torrent"));
        let second = OpenItem::File(dir.join("Two.torrent"));
        publish(dir, &[first, second.clone()])?;
        let mut reviews = Reviews::default();
        reviews.claim(pending(dir)?.unwrap());
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(&reviews.requests[0].path)?;
        assert!(!reviews.retain(&[&second].into()));
        drop(held);
        assert!(reviews.retain(&[&second].into()));
        assert_eq!(accept(dir)?, Some(vec![second]));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn partial_and_fully_cancelled_locked_receipts_stay_resolved_after_restart() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let items: Vec<_> = ["First", "Second", "Third", "Fourth"].iter()
            .map(|name| OpenItem::File(dir.join(format!("{name}.torrent")))).collect();
        let mut reviews = Reviews::default();
        publish(dir, &items[..3])?;
        reviews.claim(pending(dir)?.unwrap());
        publish(dir, &items[3..])?;
        reviews.claim(super::pending(dir, &reviews.paths())?.unwrap());
        let mut readers = Vec::new();
        for receipt in &reviews.requests {
            readers.push(fs::OpenOptions::new().read(true).share_mode(1).open(&receipt.path)?);
        }
        let partial = reviews.requests[0].path.clone();
        let cancelled = reviews.requests[1].path.clone();
        assert!(!reviews.retain(&[&items[1], &items[2]].into()));
        // A new open of First must not revive the older, dismissed document.
        assert!(!reviews.retain(&[&items[0], &items[2]].into()));
        assert_eq!(serde_json::from_slice::<Vec<PathBuf>>(&fs::read(&partial)?)?.len(), 3);
        assert_eq!(serde_json::from_slice::<Vec<PathBuf>>(&fs::read(&cancelled)?)?.len(), 1);
        for receipt in [&partial, &cancelled] {
            let bytes = fs::read(receipt.with_extension("checkpoint"))?;
            assert!(!String::from_utf8(bytes)?.contains(".torrent"));
        }
        drop(reviews);
        assert!(pending(dir)?.is_none());
        drop(readers);
        let mut restored = Reviews::default();
        assert_eq!(restored.claim(pending(dir)?.unwrap()).unwrap().items, [items[2].clone()]);
        assert!(!cancelled.try_exists()?);
        assert!(!cancelled.with_extension("checkpoint").try_exists()?);
        assert!(restored.retain(&HashSet::new()));
        assert!(pending(dir)?.is_none());
        assert_eq!(fs::read_dir(dir)?.count(), 0);
        Ok(())
    }

    #[test]
    fn repeated_shell_opens_preserve_distinct_tracker_offers_and_other_requests() -> Result<()> {
        let inbox = tempfile::tempdir()?;
        let dir = inbox.path();
        let file = OpenItem::File(dir.join("Collection.torrent"));
        let hash = "0123456789012345678901234567890123456789";
        let a = OpenItem::Magnet(format!("magnet:?xt=urn:btih:{hash}&tr=https%3A%2F%2Fa.test"));
        let b = OpenItem::Magnet(format!("magnet:?xt=urn:btih:{hash}&tr=https%3A%2F%2Fb.test"));
        let batch = serde_json::to_vec(&[file.clone(), a.clone(), file.clone(), b.clone()])?;
        fs::write(dir.join("one.json"), &batch)?;
        fs::write(dir.join("two.json"), batch)?;
        fs::create_dir(dir.join("unrelated.json"))?;
        fs::write(dir.join("incomplete.json"), b"[")?;

        assert_eq!(accept(dir)?, Some(vec![file, a, b]));
        assert_eq!(accept(dir)?, None);
        fs::write(dir.join("restore.json"), b"[]")?;
        assert_eq!(accept(dir)?, Some(Vec::new()));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn locked_request_is_delivered_once_after_other_open_requests() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let inbox = tempfile::tempdir()?;
        let dir = inbox.path();
        let locked = OpenItem::File(dir.join("First.torrent"));
        let ready = OpenItem::File(dir.join("Second.torrent"));
        let request = dir.join("held.json");
        fs::write(&request, serde_json::to_vec(std::slice::from_ref(&locked))?)?;
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(&request)?;
        fs::write(dir.join("ready.json"), serde_json::to_vec(std::slice::from_ref(&ready))?)?;

        assert_eq!(accept(dir)?, Some(vec![ready]));
        assert!(request.exists());
        assert!(pending(dir)?.is_none());
        drop(held);
        assert_eq!(accept(dir)?, Some(vec![locked]));
        assert_eq!(accept(dir)?, None);
        Ok(())
    }

    #[test]
    fn relative_arguments_and_second_launch_use_the_same_window() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let paths = arguments(
            ["a.TORRENT", "--option", "a.TORRENT", "b.torrent"].map(PathBuf::from),
            tmp.path(),
        );
        assert_eq!(
            paths,
            [
                OpenItem::File(tmp.path().join("a.TORRENT")),
                OpenItem::File(tmp.path().join("b.torrent"))
            ]
        );
        let dir = tmp.path().to_owned();
        let files = paths.clone();
        let lock_path = tmp.path().join("session.lock");
        let owner = fs::File::create(&lock_path)?;
        assert!(try_session_lock(&owner)?);
        let sender = fs::OpenOptions::new().read(true).write(true).open(lock_path)?;
        let other = std::thread::spawn(move || deliver(&dir, &files, &sender));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
        loop {
            if let Some(result) = accept(tmp.path())? {
                assert_eq!(result, paths);
                break;
            }
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(other.join().unwrap()?, Handoff::Queued);
        Ok(())
    }

    #[test]
    fn a_handoff_survives_a_timeout_and_a_library_closing_before_acceptance() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path().join("open-requests");
        let lock_path = profile.path().join("session.lock");
        let owner = fs::File::create(&lock_path)?;
        let sender = fs::OpenOptions::new().read(true).write(true).open(lock_path)?;
        assert!(try_session_lock(&owner)?);
        let item = OpenItem::File(profile.path().join("Archive.torrent"));
        let request = publish(&dir, std::slice::from_ref(&item))?;

        assert_eq!(wait_for_owner(&request, &sender, Duration::ZERO, false)?, Handoff::Queued);
        drop(pending(&dir)?.expect("the loading worker read the request"));
        assert!(request.try_exists()?);
        drop(owner);
        assert_eq!(wait_for_owner(&request, &sender, Duration::ZERO, false)?, Handoff::TakeOver);
        let other = fs::OpenOptions::new().read(true).write(true).open(profile.path().join("session.lock"))?;
        assert!(!try_session_lock(&other)?, "only one waiting launch becomes the owner");
        assert_eq!(accept(&dir)?, Some(vec![item]));
        assert_eq!(accept(&dir)?, None);
        assert_eq!(wait_for_owner(&request, &other, Duration::ZERO, false)?, Handoff::Queued);
        Ok(())
    }

    #[test]
    fn expired_window_activations_do_not_reveal_a_later_background_session() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let lock_path = dir.join("session.lock");
        let owner = fs::File::create(&lock_path)?;
        let sender = fs::OpenOptions::new().read(true).write(true).open(&lock_path)?;
        assert!(try_session_lock(&owner)?);
        let show = publish(dir, &[])?;
        let earlier_read = pending(dir)?.expect("current click can reveal the library");
        assert_eq!(wait_for_owner(&show, &sender, Duration::ZERO, true)?, Handoff::Queued);
        assert_eq!(reviewed(earlier_read), None);
        assert!(!show.try_exists()?);

        // Simulate a sender that never got to withdraw its activation. A
        // document of the same age must still open on the next startup.
        let stale_show = publish(dir, &[])?;
        let item = OpenItem::File(dir.join("Archive.torrent"));
        let document = publish(dir, std::slice::from_ref(&item))?;
        let old = std::time::SystemTime::now() - HANDOFF_TIMEOUT - Duration::from_secs(5);
        for path in [&stale_show, &document] {
            fs::OpenOptions::new().write(true).open(path)?.set_modified(old)?;
        }
        assert_eq!(accept(dir)?, Some(vec![item]));
        assert!(!stale_show.try_exists()?);

        drop(owner);
        let new_click = publish(dir, &[])?;
        assert_eq!(wait_for_owner(&new_click, &sender, Duration::ZERO, true)?, Handoff::TakeOver);
        assert_eq!(accept(dir)?, Some(Vec::new()));
        Ok(())
    }

    #[test]
    fn a_request_withdrawn_by_an_older_sender_cannot_open_a_review() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let file = OpenItem::File(dir.join("First.torrent"));
        let request = publish(dir, &[file])?;
        let batch = pending(dir)?.expect("the request was read");
        fs::remove_file(request)?;
        assert_eq!(reviewed(batch), None);
        Ok(())
    }

    #[test]
    fn protocol_activation_takes_one_link_and_keeps_tracker_encoding() -> Result<()> {
        let home = tempfile::tempdir()?;
        let uri = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789&dn=A%20B&tr=https%3A%2F%2Fexample.test%2Ft%3Fx%3D1%26y%3D2";
        let args = ["--magnet", uri].map(PathBuf::from);
        assert_eq!(arguments(args, home.path()), [OpenItem::Magnet(uri.into())]);
        assert!(
            arguments(
                ["--magnet", "unrelated.torrent"].map(PathBuf::from),
                home.path()
            )
            .is_empty()
        );
        assert!(
            arguments(
                ["--magnet", uri, "another.torrent"].map(PathBuf::from),
                home.path()
            )
            .is_empty()
        );
        let old_file = home.path().join("Film.torrent");
        fs::write(
            home.path().join("req.json"),
            serde_json::to_vec(&[old_file.to_str().unwrap(), uri, "relative.torrent"])?,
        )?;
        assert_eq!(
            accept(home.path())?,
            Some(vec![OpenItem::File(old_file), OpenItem::Magnet(uri.into())])
        );
        Ok(())
    }
}
