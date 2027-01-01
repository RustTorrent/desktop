use std::{fs::File, io, path::Path};
use crate::imports::CoveredFile;

/// Only count storage that overlaps a write for the current selection. Keep
/// the previous logical upper bound if the filesystem cannot report its holes.
pub(in crate::engine) fn reusable_bytes(
    file: &File, wanted: &CoveredFile, sparse: bool, needed: u64, cancelled: &dyn Fn() -> bool,
) -> io::Result<u64> {
    let metadata = file.metadata()?;
    let length = metadata.len();
    let logical = wanted.existing_bytes(length, sparse);
    if logical == 0 || !sparse { return Ok(logical); }

    #[cfg(windows)]
    { allocated_overlap(file, wanted, length, logical, needed, cancelled) }
    #[cfg(not(windows))]
    {
        let _ = (needed, cancelled);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            // st_blocks includes unwritten reservations. Their positions are unknown.
            Ok(block_upper_bound(logical, metadata.blocks()))
        }
        #[cfg(not(target_os = "linux"))]
        { Ok(logical) }
    }
}

#[cfg(any(target_os = "linux", test))]
fn block_upper_bound(logical_overlap: u64, blocks: u64) -> u64 {
    logical_overlap.min(blocks.saturating_mul(512))
}

#[cfg(windows)]
fn allocated_overlap(
    file: &File, wanted: &CoveredFile, length: u64, logical: u64, needed: u64,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<u64> {
    use librqbit::storage::filesystem::visit_allocated_ranges;
    let mut ranges = wanted.ranges.as_slice();
    let window = ranges[0].start..ranges.last().unwrap().end.min(length);
    let mut allocated = 0;
    let result = visit_allocated_ranges(file, window, |extent| {
        ranges = &ranges[ranges.partition_point(|wanted| wanted.end <= extent.start)..];
        for wanted in ranges.iter().take_while(|wanted| wanted.start < extent.end) {
            allocated += wanted.end.min(extent.end) - wanted.start.max(extent.start);
            if allocated >= needed { return false; }
        }
        !cancelled()
    });
    match result {
        Ok(()) => Ok(allocated),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(logical),
        Err(error) => Err(error),
    }
}

/// A new download folder inherits the filesystem of its closest existing ancestor.
pub(in crate::engine) fn sparse_files(path: &Path) -> bool {
    for ancestor in path.ancestors() {
        match volume_supports_sparse(ancestor) {
            Ok(supported) => return supported,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        }
    }
    false
}

#[cfg(windows)]
fn volume_supports_sparse(path: &Path) -> io::Result<bool> {
    use std::fs::OpenOptions;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, GetVolumeInformationByHandleW,
        },
    };

    // FileSystemFlags bit defined in WinNT.h.
    const FILE_SUPPORTS_SPARSE_FILES: u32 = 0x0000_0040;
    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    let mut flags = 0;
    // SAFETY: the file owns the handle throughout the call, and flags is writable.
    let result = unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(directory.as_raw_handle()),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )
    };
    Ok(result.is_ok() && flags & FILE_SUPPORTS_SPARSE_FILES != 0)
}

#[cfg(target_os = "linux")]
fn volume_supports_sparse(path: &Path) -> io::Result<bool> {
    // statfs identifies the mounted filesystem, but has no universal sparse-file flag.
    // FAT, exFAT and unknown backing stores (including FUSE and network mounts)
    // use the full allocation estimate.
    const EXT_SUPER_MAGIC: u32 = 0x0000_EF53;
    const XFS_SUPER_MAGIC: u32 = 0x5846_5342;
    const BTRFS_SUPER_MAGIC: u32 = 0x9123_683E;
    const F2FS_SUPER_MAGIC: u32 = 0xF2F5_2010;
    const TMPFS_MAGIC: u32 = 0x0102_1994;
    const ZFS_SUPER_MAGIC: u32 = 0x2FC1_2FC1;

    let filesystem = rustix::fs::statfs(path)?;
    Ok(matches!(
        filesystem.f_type as u32,
        EXT_SUPER_MAGIC
            | XFS_SUPER_MAGIC
            | BTRFS_SUPER_MAGIC
            | F2FS_SUPER_MAGIC
            | TMPFS_MAGIC
            | ZFS_SUPER_MAGIC
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn volume_supports_sparse(_path: &Path) -> io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_destination_uses_parent_volume_without_creating_directories() {
        let parent = tempfile::tempdir().unwrap();
        let future = parent.path().join("new").join("download");
        assert_eq!(sparse_files(&future), sparse_files(parent.path()));
        assert!(!parent.path().join("new").exists());
    }

    #[test]
    fn allocated_block_upper_bound_handles_holes_partial_selections_and_overflow() {
        assert_eq!(block_upper_bound(8192, 0), 0);
        assert_eq!(block_upper_bound(8192, 4), 2048);
        assert_eq!(block_upper_bound(1, 4), 1);
        assert_eq!(block_upper_bound(u64::MAX, u64::MAX), u64::MAX);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unwritten_preallocation_counts_toward_the_linux_upper_bound() -> io::Result<()> {
        use rustix::fs::{FallocateFlags, fallocate};
        use std::os::unix::fs::MetadataExt;
        let file = tempfile::tempfile()?;
        const START: u64 = 16 << 20;
        const LENGTH: u64 = 1 << 20;
        file.set_len(START + LENGTH)?;
        let selection = CoveredFile {
            path: Path::new("episode.mkv").into(), ranges: Vec::from([0..START, START..START + LENGTH]),
        };
        if file.metadata()?.blocks() != 0 { return Ok(()); } // Temp volume allocated the file densely.
        assert_eq!(reusable_bytes(&file, &selection, true, u64::MAX, &|| false)?, 0);
        match fallocate(&file, FallocateFlags::empty(), START, LENGTH) {
            Err(rustix::io::Errno::NOTSUP | rustix::io::Errno::NOSYS) => return Ok(()),
            result => result?,
        }
        let upper = reusable_bytes(&file, &selection, true, u64::MAX, &|| false)?;
        assert!(upper >= LENGTH);
        assert_eq!(upper, block_upper_bound(START + LENGTH, file.metadata()?.blocks()));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn sparse_holes_do_not_cover_missing_pieces_and_fragmented_extents_are_counted_once() -> io::Result<()> {
        use librqbit::storage::filesystem::visit_allocated_ranges;
        use std::io::{Seek, SeekFrom, Write};
        let temp = tempfile::tempdir()?;
        if !sparse_files(temp.path()) { return Ok(()); }
        let mut file = File::create_new(temp.path().join("episode.mkv"))?;
        assert!(librqbit::storage::filesystem::mark_file_sparse(&file));
        const STRIDE: u64 = 256 * 1024;
        const ISLANDS: u64 = 80;
        file.set_len(ISLANDS * STRIDE)?;
        // Advertised sparse support and support for querying allocation are distinct.
        match visit_allocated_ranges(&file, 0..1, |_| true) {
            Err(error) if error.kind() == io::ErrorKind::Unsupported => return Ok(()),
            other => other?,
        }
        let mut ranges = Vec::new();
        for i in 0..ISLANDS {
            let at = i * STRIDE;
            ranges.push(at..at + 1);
            ranges.push(at + STRIDE / 2..at + STRIDE / 2 + 1);
        }
        let selection = CoveredFile { path: Path::new("episode.mkv").into(), ranges };
        let read = File::open(temp.path().join("episode.mkv"))?;
        assert_eq!(selection.existing_bytes(read.metadata()?.len(), true), ISLANDS * 2);
        assert_eq!(reusable_bytes(&read, &selection, true, u64::MAX, &|| false)?, 0);
        for i in 0..ISLANDS {
            file.seek(SeekFrom::Start(i * STRIDE))?;
            file.write_all(&[91])?;
        }
        file.sync_all()?;
        // The range query must continue beyond its first batch on NTFS.
        assert_eq!(reusable_bytes(&read, &selection, true, u64::MAX, &|| false)?, ISLANDS);
        assert_eq!(reusable_bytes(&read, &selection, true, 1, &|| false)?, 1);
        Ok(())
    }
}
