mod fs;
mod opened_file;
mod positioned_write;
mod sparse;

pub use fs::{FilesystemStorage, FilesystemStorageFactory};
pub use opened_file::OurFileExt;

/// Interpret quota errors only for filesystem operations. On Windows, the
/// similarly named ERROR_NOT_ENOUGH_QUOTA also covers non-storage resources.
pub fn disk_quota_exceeded(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error() {
        return code == 1295; // ERROR_DISK_QUOTA_EXCEEDED
    }
    error.kind() == std::io::ErrorKind::QuotaExceeded
}

pub fn insufficient_disk_space(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::StorageFull
        || cfg!(windows) && matches!(error.raw_os_error(), Some(39 | 112))
        || disk_quota_exceeded(error)
}

/// Called for filesystem operations only. Peer sockets can report some of
/// the same network errors as an unavailable network-mounted download.
pub fn unavailable_drive(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(15 | 21 | 53 | 55 | 64 | 67 | 1112 | 1167))
    }
    #[cfg(unix)]
    {
        use nix::libc::{ENODEV, ENOTCONN, ENXIO, ESTALE};
        #[cfg(target_os = "linux")]
        if error.raw_os_error() == Some(nix::libc::ENOMEDIUM) { return true; }
        matches!(error.raw_os_error(), Some(ENODEV | ENOTCONN | ENXIO | ESTALE))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = error;
        false
    }
}
#[cfg(windows)]
pub use sparse::{mark_file_sparse, visit_allocated_ranges};
