//! Directory enumeration must not follow a link, even if a directory is
//! replaced after its parent was read. The file reads use the same roots
//! and sharing rules as local recovery.
use super::{Error, checkpoint, fs, safe_name};
use std::{collections::HashSet, ffi::OsStr, path::Path, sync::atomic::AtomicBool};

enum Kind {
    Skip,
    Directory,
    File,
}

pub(super) fn visit(
    root: &Path,
    cancel: &AtomicBool,
    add: &mut impl FnMut(&str) -> Result<(), Error>,
) -> Result<usize, Error> {
    let mut skipped = 0;
    let mut pending = vec![String::new()];
    let mut remaining = super::MAX_TORRENT_BYTES;
    while let Some(dir) = pending.pop() {
        checkpoint(cancel)?;
        let mut siblings = HashSet::new();
        list(root, &dir, |name, kind| {
            checkpoint(cancel)?;
            if matches!(kind, Kind::Skip) || name.as_encoded_bytes().starts_with(b".") {
                skipped += 1;
                return Ok(());
            }
            let name = safe_name(name)?;
            // A Linux folder can contain both "Audio" and "audio". Also
            // reject collisions between a regular file and a directory.
            if !siblings.insert(name.to_lowercase()) {
                return Err(Error::UnsafePath);
            }
            let relative = if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") };
            if matches!(kind, Kind::Directory) {
                // Bound the stack of pending paths even for a tree containing
                // only empty folders. Empty directories have no v1 entries.
                remaining = remaining.checked_sub(relative.len() + 1).ok_or(Error::TooLarge)?;
                pending.push(relative);
            } else {
                add(&relative)?;
            }
            Ok(())
        })?;
    }
    Ok(skipped)
}

#[cfg(windows)]
fn list(
    root: &Path,
    relative: &str,
    mut entry: impl FnMut(&OsStr, Kind) -> Result<(), Error>,
) -> Result<(), Error> {
    use std::os::windows::fs::MetadataExt;
    let path = root.join(relative);
    let _pins = crate::folders::pin_directories(root, &path).map_err(|_| Error::Changed)?;
    for child in fs::read_dir(&path).map_err(|_| Error::Read)? {
        let child = child.map_err(|_| Error::Read)?;
        let name = child.file_name();
        // On Windows DirEntry metadata is returned by the enumeration itself.
        let m = child.metadata().map_err(|_| Error::Read)?;
        let kind = if super::hidden(&m) || name.as_encoded_bytes().starts_with(b".") {
            Kind::Skip
        } else if m.file_attributes() & 0x400 != 0 {
            return Err(Error::UnsafePath);
        } else if m.is_dir() {
            Kind::Directory
        } else if m.is_file() {
            Kind::File
        } else {
            return Err(Error::UnsafePath);
        };
        entry(&name, kind)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn list(
    root: &Path,
    relative: &str,
    mut entry: impl FnMut(&OsStr, Kind) -> Result<(), Error>,
) -> Result<(), Error> {
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};
    use std::os::unix::ffi::OsStrExt;
    let mut dir = fs::File::open("/").map_err(|_| Error::Read)?;
    let root = root.strip_prefix("/").map_err(|_| Error::UnsafePath)?;
    for part in root.iter().chain(Path::new(relative).iter()) {
        dir = fs::File::from(openat(
            &dir, part,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        ).map_err(|_| Error::Read)?);
    }
    for child in Dir::read_from(&dir).map_err(|_| Error::Read)? {
        let child = child.map_err(|_| Error::Read)?;
        let bytes = child.file_name().to_bytes();
        if bytes == b"." || bytes == b".." { continue; }
        let name = OsStr::from_bytes(bytes);
        let kind = if bytes.starts_with(b".") {
            Kind::Skip
        } else {
            let m = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Error::Read)?;
            match FileType::from_raw_mode(m.st_mode) {
                FileType::Directory => Kind::Directory,
                FileType::RegularFile if m.st_nlink == 1 => Kind::File,
                _ => return Err(Error::UnsafePath),
            }
        };
        entry(name, kind)?;
    }
    Ok(())
}
