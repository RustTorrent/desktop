//! All traversal is relative to pinned directories. Leaf handles reject links
//! and non-regular files, including Windows junctions and Linux devices/FIFOs.
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::Path,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File(u64),
    Directory,
    Other,
}
pub(super) enum Access {
    Read,
    New,
    Resume,
    Remove,
}

#[cfg(windows)]
pub(super) struct Dir {
    anchor: std::path::PathBuf,
    pub(super) path: std::path::PathBuf,
    _guards: Vec<fs::File>,
}

#[cfg(windows)]
impl Dir {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::pinned(path, path)
    }

    fn pinned(anchor: &Path, path: &Path) -> io::Result<Self> {
        Ok(Self {
            anchor: anchor.into(),
            path: path.into(),
            _guards: super::super::pin_directories(anchor, path)?,
        })
    }

    pub fn at(&self, relative: &Path) -> io::Result<Self> {
        Self::pinned(&self.anchor, &self.path.join(relative))
    }

    pub fn mkdir(&self, name: &OsStr) -> io::Result<()> {
        fs::create_dir(self.path.join(name))
    }

    pub fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        use std::os::windows::fs::MetadataExt;
        let m = fs::symlink_metadata(self.path.join(name))?;
        Ok(if m.file_attributes() & 0x400 != 0 {
            Kind::Other
        } else if m.is_file() {
            Kind::File(m.len())
        } else if m.is_dir() {
            Kind::Directory
        } else {
            Kind::Other
        })
    }

    pub fn entries(&self) -> io::Result<Vec<OsString>> {
        fs::read_dir(&self.path)?
            .map(|e| Ok(e?.file_name()))
            .collect()
    }

    pub fn file(&self, name: &OsStr, access: Access) -> io::Result<fs::File> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let mut options = fs::OpenOptions::new();
        options.custom_flags(0x00200000).share_mode(1);
        match access {
            Access::Read => {
                options.read(true);
            }
            Access::New => {
                options.write(true).create_new(true);
            }
            Access::Resume => {
                options.read(true).write(true);
            }
            Access::Remove => {
                options.access_mode(0x80010000);
            } // GENERIC_READ | DELETE
        }
        let file = options.open(self.path.join(name))?;
        let m = file.metadata()?;
        if !m.is_file() || m.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Se esperaba un archivo normal."));
        }
        if matches!(access, Access::Resume) {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::{
                Foundation::HANDLE,
                Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
            };
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
            if info.nNumberOfLinks != 1 {
                return Err(io::Error::other("El archivo provisional tiene otro enlace."));
            }
        }
        Ok(file)
    }

    pub fn unlink_file(&self, _name: &OsStr, file: fs::File) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetFileInformationByHandle(
                handle: *mut std::ffi::c_void,
                class: i32,
                info: *const u8,
                size: u32,
            ) -> i32;
        }
        // Mark the exact file we read for deletion when this handle closes.
        if unsafe { SetFileInformationByHandle(file.as_raw_handle(), 4, &1, 1) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn rmdir(&self, name: &OsStr) -> io::Result<()> {
        fs::remove_dir(self.path.join(name))
    }

    pub fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        super::super::rename_directory(&self.path.join(from), &self.path.join(to))
    }

    pub fn sync(&self) -> io::Result<()> {
        Ok(())
    } // Directory renames use MOVEFILE_WRITE_THROUGH.
}

#[cfg(target_os = "linux")]
pub(super) struct Dir {
    fd: rustix::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl Dir {
    fn flags() -> rustix::fs::OFlags {
        use rustix::fs::OFlags;
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, open};
        let relative = path
            .strip_prefix("/")
            .map_err(|_| io::Error::other("Ruta no válida."))?;
        Self {
            fd: open("/", Self::flags(), Mode::empty())?,
        }
        .at(relative)
    }

    pub fn at(&self, relative: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, openat};
        let mut fd = rustix::io::dup(&self.fd)?;
        for component in relative.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(io::Error::other("Ruta no válida."));
            };
            fd = openat(&fd, name, Self::flags(), Mode::empty())?;
        }
        Ok(Self { fd })
    }

    pub fn mkdir(&self, name: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::mkdirat(
            &self.fd,
            name,
            rustix::fs::Mode::from_bits_truncate(0o700),
        )?)
    }

    pub fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        use rustix::fs::{AtFlags, FileType, statat};
        let m = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(match FileType::from_raw_mode(m.st_mode) {
            FileType::RegularFile => Kind::File(m.st_size as u64),
            FileType::Directory => Kind::Directory,
            _ => Kind::Other,
        })
    }

    pub fn entries(&self) -> io::Result<Vec<OsString>> {
        use std::os::unix::ffi::OsStrExt;
        let mut names = Vec::new();
        for entry in rustix::fs::Dir::read_from(&self.fd)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(name).to_owned());
            }
        }
        Ok(names)
    }

    pub fn file(&self, name: &OsStr, access: Access) -> io::Result<fs::File> {
        use rustix::fs::{Mode, OFlags, openat};
        let mode = match access {
            Access::Read | Access::Remove => OFlags::RDONLY,
            Access::New => OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Access::Resume => OFlags::RDWR,
        };
        let file = fs::File::from(openat(
            &self.fd,
            name,
            mode | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::from_bits_truncate(0o600),
        )?);
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other("Se esperaba un archivo normal."));
        }
        if matches!(access, Access::Resume) && metadata.nlink() != 1 {
            return Err(io::Error::other("El archivo provisional tiene otro enlace."));
        }
        Ok(file)
    }

    pub fn unlink_file(&self, name: &OsStr, file: fs::File) -> io::Result<()> {
        use rustix::fs::{AtFlags, statat, unlinkat};
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata()?;
        let now = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if now.st_dev != m.dev() || now.st_ino != m.ino() {
            return Err(io::Error::other("El archivo ha cambiado."));
        }
        Ok(unlinkat(&self.fd, name, AtFlags::empty())?)
    }

    pub fn rmdir(&self, name: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(
            &self.fd,
            name,
            rustix::fs::AtFlags::REMOVEDIR,
        )?)
    }
    pub fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::renameat_with(
            &self.fd,
            from,
            &self.fd,
            to,
            rustix::fs::RenameFlags::NOREPLACE,
        )?)
    }
    pub fn sync(&self) -> io::Result<()> {
        Ok(rustix::fs::fsync(&self.fd)?)
    }
}
