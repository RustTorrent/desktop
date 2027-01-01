//! Cosmetic Windows rename after the recovery marker is durable. The session
//! never relies on this rename. The parent stays pinned by Location::target.
use std::{
    fs::File,
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{ffi::OsStrExt, fs::MetadataExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    time::Duration,
};

use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle},
};

use super::Dir;
use crate::windows_file::FileId;

pub(super) fn may_be_locked(error: &io::Error) -> bool {
    // An open child can give ACCESS_DENIED instead of a sharing violation.
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

fn open_directory(path: &Path, access: u32) -> io::Result<File> {
    let file = File::options()
        .access_mode(access | 0x80) // FILE_READ_ATTRIBUTES
        .share_mode(7)
        .custom_flags(0x0220_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

pub(super) fn give_readable_name(tree: Dir, destination: &Path, mut wait: impl FnMut(Duration)) {
    // Keep the original object alive (and its ID reserved) even if the path
    // changes while we wait. The original pin denies DELETE, so release it
    // only after opening a witness that permits renaming.
    let Ok(witness) = open_directory(&tree.path, 0) else { return };
    let Ok(expected) = FileId::read(&witness) else { return };
    let stage = tree.path.clone();
    drop(tree);

    let attempt = || -> io::Result<()> {
        let handle = open_directory(&stage, 0x0001_0000)?; // DELETE
        if FileId::read(&handle).ok() != Some(expected) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        rename_handle(&handle, destination)
    };
    let mut delays = [10, 20, 40, 80].into_iter();
    while let Err(error) = attempt() {
        let Some(ms) = delays.next() else { break };
        if !may_be_locked(&error) || !matches!(destination.try_exists(), Ok(false)) {
            break;
        }
        wait(Duration::from_millis(ms));
    }
}

fn rename_handle(handle: &File, destination: &Path) -> io::Result<()> {
    let wide = destination.as_os_str().encode_wide().collect::<Vec<_>>();
    let bytes = size_of_val(wide.as_slice());
    let length = size_of::<FILE_RENAME_INFO>() + bytes;
    let size = u32::try_from(length).map_err(|_| io::ErrorKind::InvalidInput)?;
    // Allocate an aligned, zeroed variable-length FILE_RENAME_INFO. The
    // zero flags forbid replacement even if the name was just occupied.
    let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
    let raw = storage.as_mut_ptr().cast::<u8>();
    // SAFETY: the fixed fields, UTF-16 bytes and trailing zero fit in storage.
    // Both storage and the checked directory handle outlive the call.
    unsafe {
        (*raw.cast::<FILE_RENAME_INFO>()).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr().cast::<u8>(),
            raw.add(offset_of!(FILE_RENAME_INFO, FileName)),
            bytes,
        );
        SetFileInformationByHandle(HANDLE(handle.as_raw_handle()), FileRenameInfo, raw.cast(), size)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn releasing_a_reader_during_recovery_preserves_the_same_directory() -> anyhow::Result<()> {
        for child in [false, true] {
            let root = tempfile::tempdir()?;
            let stage = root.path().join("stage");
            let to = root.path().join("recuperación");
            fs::create_dir(&stage)?;
            fs::write(stage.join("payload"), b"only copy")?;
            let parent = Dir::open(root.path())?;
            let tree = parent.at(Path::new("stage"))?;
            let before = FileId::read(&open_directory(&stage, 0)?)?;
            let mut held = Some(if child {
                File::options().read(true).share_mode(3).open(stage.join("payload"))?
            } else {
                File::options().access_mode(0x81).share_mode(3)
                    .custom_flags(0x0220_0000).open(&stage)?
            });
            let mut tries = 0;
            give_readable_name(tree, &to, |_| {
                assert!(!to.exists());
                tries += 1;
                if tries == 2 {
                    drop(held.take());
                }
            });
            assert!(held.is_none());
            assert_eq!(FileId::read(&open_directory(&to, 0)?)?, before);
            assert_eq!(fs::read(to.join("payload"))?, b"only copy");
            assert!(!stage.exists());
        }
        Ok(())
    }

    #[test]
    fn a_replaced_stage_or_occupied_destination_is_never_renamed_over() -> anyhow::Result<()> {
        for replace_source in [true, false] {
            let root = tempfile::tempdir()?;
            let stage = root.path().join("stage");
            let to = root.path().join("reserved");
            let elsewhere = root.path().join("moved by user");
            fs::create_dir(&stage)?;
            fs::write(stage.join("payload"), b"preserved")?;
            let parent = Dir::open(root.path())?;
            let tree = parent.at(Path::new("stage"))?;
            let mut held = Some(parent.at(Path::new("stage"))?);
            let other = if replace_source { &stage } else { &to };
            give_readable_name(tree, &to, |_| {
                if held.take().is_none() {
                    return;
                }
                if replace_source {
                    fs::rename(&stage, &elsewhere).unwrap();
                }
                fs::create_dir(other).unwrap();
                fs::write(other.join("personal"), b"mine").unwrap();
            });
            assert!(held.is_none());
            let original = if replace_source { &elsewhere } else { &stage };
            assert_eq!(fs::read(original.join("payload"))?, b"preserved");
            assert_eq!(fs::read(other.join("personal"))?, b"mine");
            assert_eq!(to.exists(), !replace_source);
        }
        Ok(())
    }
}
