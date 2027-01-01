use super::*;
use std::path::Component;

const ROOT_CHANGED: &str = "La carpeta de descarga ya no está disponible.";

#[derive(Clone)]
pub(super) struct Root {
    path: PathBuf,
    identity: (u64, u64),
    observed: Arc<std::sync::Mutex<Option<Vec<(PathBuf, Option<Stamp>)>>>>,
}

#[derive(PartialEq)]
pub(super) struct Stamp {
    id: (u64, u64),
    length: u64,
    modified: std::time::SystemTime,
    #[cfg(windows)]
    changed: Option<i64>,
    #[cfg(target_os = "linux")]
    changed: (i64, i64),
}

pub(super) fn stamp(file: &fs::File) -> Result<Stamp> {
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::MetadataExt;
    let (id, links) = identity(file)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && links == 1,
        "El archivo tiene enlaces adicionales."
    );
    Ok(Stamp {
        id,
        length: meta.len(),
        modified: meta.modified()?,
        #[cfg(windows)]
        changed: change_time(file)?,
        #[cfg(target_os = "linux")]
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

// Backup tools can preserve the length and last-write date of a file they
// rewrite while a scan is paused. Also compare the filesystem's change time.
#[cfg(windows)]
fn change_time(file: &fs::File) -> Result<Option<i64>> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, HANDLE,
        },
        Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx},
    };
    let mut basic = FILE_BASIC_INFO::default();
    let result = unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            (&raw mut basic).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    match result {
        Ok(()) => Ok((basic.ChangeTime != 0).then_some(basic.ChangeTime)),
        Err(e)
            if [
                ERROR_INVALID_FUNCTION,
                ERROR_INVALID_PARAMETER,
                ERROR_NOT_SUPPORTED,
            ]
            .iter()
            .any(|code| e.code() == windows::core::HRESULT::from_win32(code.0)) =>
        {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

impl Stamp {
    pub(super) fn len(&self) -> u64 {
        self.length
    }

    pub(super) fn identity(&self) -> (u64, u64) {
        self.id
    }
}

/// Read free space on the torrent's own filesystem, including per-user quotas.
/// A missing mount or redirected directory is never substituted by its parent.
pub(crate) fn available_at_root(path: &Path) -> Option<((u64, u64), u64)> {
    let (id, stats) = volume_at_root(path)?;
    Some((id, stats.available_space()))
}

pub(crate) fn exact_volume_space(path: &Path) -> Option<(u64, u64)> {
    let (_, stats) = volume_at_root(path)?;
    Some((stats.available_space(), stats.total_space()))
}

pub(super) fn pin_root_identity(path: &Path) -> Option<((u64, u64), fs::File)> {
    let root = open_root(path).ok()?;
    let id = identity(&root).ok()?.0;
    Some((id, root))
}

pub(crate) fn directory_identity(path: &Path) -> Result<(u64, u64)> {
    Ok(identity(&open_root(path)?)?.0)
}

pub(super) fn volume_at_root(path: &Path) -> Option<((u64, u64), fs2::FsStats)> {
    let (id, _pin) = pin_root_identity(path)?;
    let stats = fs2::statvfs(path).ok()?;
    #[cfg(target_os = "linux")]
    if identity(&open_root(path).ok()?).ok()?.0 != id {
        return None;
    }
    Some((id, stats))
}

fn absent(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == ErrorKind::NotFound)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    RecoverRead,
    Update,
    RecoverUpdate,
    CreateOrUpdate,
    CreateNew,
}

impl Access {
    fn writes(self) -> bool {
        !matches!(self, Self::Read | Self::RecoverRead)
    }
    fn creates(self) -> bool {
        matches!(self, Self::CreateOrUpdate | Self::CreateNew)
    }
    fn recovery(self) -> bool {
        matches!(
            self,
            Self::RecoverRead | Self::RecoverUpdate | Self::CreateNew
        )
    }
}

impl Root {
    pub(super) fn open(handle: &ManagedTorrent) -> Result<Self> {
        let path = handle.output_folder();
        ensure!(
            path.is_absolute()
                && path.file_name().and_then(|s| s.to_str())
                    == Some(&handle.info_hash().as_string()),
            ROOT_CHANGED
        );
        Self::at(path).map_err(|e| anyhow::anyhow!("{ROOT_CHANGED}\n{e:#}"))
    }

    pub(super) fn at(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
            "Ruta incompleta"
        );
        let root = open_root(path)?;
        Ok(Self {
            path: path.into(),
            identity: identity(&root)?.0,
            observed: Arc::new(std::sync::Mutex::new(Some(Vec::new()))),
        })
    }

    pub(super) fn donor(&self, path: &Path) -> Result<Self> {
        let donor = Self::at(path).context("No se pudo abrir la carpeta de origen.")?;
        // Compare directory identities to account for case, DOS aliases and
        // alternate spellings of a volume. Neither tree may include the other.
        for (path, forbidden) in [(&self.path, donor.identity), (&donor.path, self.identity)] {
            for ancestor in path.ancestors() {
                ensure!(
                    ancestor_identity(ancestor)? != forbidden,
                    "Elige una carpeta de origen separada de la carpeta de esta transferencia."
                );
            }
        }
        Ok(donor)
    }

    pub(super) fn ensure_current(&self) -> Result<()> {
        self.current().map(drop)
    }

    pub(super) fn same_root(&self, other: &Self) -> bool {
        self.identity == other.identity
    }

    pub(super) fn identity(&self) -> (u64, u64) {
        self.identity
    }

    pub(super) fn read_chosen_file(&self, name: &Path) -> Result<fs::File> {
        ensure!(name.file_name().map(Path::new) == Some(name), "Ruta incompleta");
        #[cfg(windows)]
        check_component(name.to_str().context("Ruta incompleta")?)?;
        open_leaf(&self.path, self.current()?, name, Access::RecoverRead)
    }

    pub(super) fn read_manifest(&self, relative: &Path) -> Result<Option<fs::File>> {
        check_relative(relative)?;
        match open_leaf(&self.path, self.current()?, relative, Access::RecoverRead) {
            Ok(file) => {
                stamp(&file)?;
                Ok(Some(file))
            }
            Err(e) if absent(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn write_manifest(
        &self,
        relative: &Path,
        previous: Option<&Stamp>,
    ) -> Result<fs::File> {
        check_relative(relative)?;
        let access = if previous.is_none() {
            Access::CreateNew
        } else {
            Access::RecoverUpdate
        };
        let file = open_leaf(&self.path, self.current()?, relative, access)?;
        let now = stamp(&file)?;
        ensure!(
            previous.is_none_or(|before| *before == now),
            "El archivo del disco ha cambiado."
        );
        Ok(file)
    }

    fn current(&self) -> Result<fs::File> {
        let file = open_root(&self.path).map_err(|e| anyhow::anyhow!("{ROOT_CHANGED}\n{e:#}"))?;
        ensure!(identity(&file)?.0 == self.identity, ROOT_CHANGED);
        Ok(file)
    }

    pub(super) fn validate(&self) -> Result<()> {
        let anchor = self.current()?;
        let observed = self
            .observed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default();
        for (path, before) in observed {
            let now = match open_leaf(&self.path, anchor.try_clone()?, &path, Access::Read) {
                Ok(fd) => Some(stamp(&fd)?),
                Err(e) if absent(&e) => None,
                Err(e) => return Err(e),
            };
            ensure!(before == now, "El archivo del disco ha cambiado.");
        }
        self.current().map(drop)
    }

    pub(super) fn storage(&self, meta: Arc<TorrentMetadata>) -> FilesystemStorage {
        let root = self.clone();
        FilesystemStorage::for_recheck(
            self.path.clone(),
            meta.file_infos.len(),
            Arc::new(move |i, write, previous| {
                let file = meta
                    .file_infos
                    .get(i)
                    .context("El archivo ya no está disponible")?;
                ensure!(
                    !file.attrs.padding && !file.attrs.symlink,
                    "El torrent contiene enlaces simbólicos"
                );
                let path = &file.relative_filename;
                check_relative(path)?;
                let anchor = root.current()?;
                let access = match (write, previous.is_none()) {
                    (false, _) => Access::Read,
                    (true, false) => Access::Update,
                    (true, true) => Access::CreateOrUpdate,
                };
                let opened = open_leaf(&root.path, anchor, path, access);
                let info = match &opened {
                    Ok(file) => Some(stamp(file)?),
                    Err(e) if absent(e) => None,
                    Err(_) => return opened,
                };
                if let Some(old) = previous {
                    ensure!(
                        Some(stamp(old)?) == info,
                        "El archivo del disco ha cambiado."
                    );
                }
                if !write
                    && let Some(observed) = root
                        .observed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                {
                    observed.push((path.clone(), info));
                }
                opened
            }),
        )
    }
}

fn check_relative(path: &Path) -> Result<()> {
    for component in path.components() {
        let Component::Normal(name) = component else {
            bail!("Ruta incompleta");
        };
        check_component(name.to_str().context("Ruta incompleta")?)?;
    }
    Ok(())
}

#[cfg(windows)]
fn identity(file: &fs::File) -> Result<((u64, u64), u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)?;
    }
    Ok((
        (
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        ),
        u64::from(info.nNumberOfLinks),
    ))
}

#[cfg(windows)]
fn open_root(path: &Path) -> Result<fs::File> {
    crate::folders::pin_directories(path, path)?
        .pop()
        .context(ROOT_CHANGED)
}

fn ancestor_identity(path: &Path) -> Result<(u64, u64)> {
    #[cfg(target_os = "linux")]
    let directory = open_root(path)?;
    #[cfg(windows)]
    let directory = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        ensure!(crate::folders::unchanged_directory(path)?, ROOT_CHANGED);
        // This handle only identifies one ancestor. The chosen roots and the
        // directories used for reading or writing still have their normal pins.
        let file = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0, ROOT_CHANGED);
        file
    };
    Ok(identity(&directory)?.0)
}

#[cfg(windows)]
fn open_leaf(root: &Path, _anchor: fs::File, relative: &Path, access: Access) -> Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let parent = relative.parent().context("Ruta incompleta")?;
    let mut dir = root.to_path_buf();
    let mut guards = Vec::new();
    for component in parent.components() {
        dir.push(component.as_os_str());
        if access.creates() {
            match fs::create_dir(&dir) {
                Ok(()) => (),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        }
        let fd = fs::OpenOptions::new()
            .access_mode(0x81)
            .share_mode(3)
            .custom_flags(0x02000000 | 0x00200000)
            .open(&dir)?;
        let m = fd.metadata()?;
        ensure!(
            m.is_dir() && m.file_attributes() & 0x400 == 0,
            "La ruta de descarga contiene un enlace."
        );
        guards.push(fd);
    }
    let fd = fs::OpenOptions::new()
        .read(true)
        .write(access.writes())
        .create(access == Access::CreateOrUpdate)
        .create_new(access == Access::CreateNew)
        .custom_flags(0x00200000)
        // The local repair owns this write only for a verified piece. Deny
        // renaming or another writer for the life of its output descriptor.
        .share_mode(if access.recovery() && access.writes() {
            1
        } else {
            7
        })
        .open(root.join(relative))?;
    ensure!(
        fd.metadata()?.file_attributes() & 0x400 == 0,
        "La ruta de descarga contiene un enlace."
    );
    Ok(fd)
}

#[cfg(target_os = "linux")]
fn identity(file: &fs::File) -> Result<((u64, u64), u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(((m.dev(), m.ino()), m.nlink()))
}

#[cfg(target_os = "linux")]
fn directories(
    mut fd: fs::File,
    relative: &Path,
    create: bool,
    mount: Option<u64>,
) -> Result<fs::File> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    for part in relative.components() {
        let Component::Normal(name) = part else {
            bail!("Ruta incompleta");
        };
        if create {
            match mkdirat(&fd, name, Mode::from_bits_truncate(0o700)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => (),
                Err(e) => return Err(std::io::Error::from(e).into()),
            }
        }
        fd = fs::File::from(
            openat(
                &fd,
                name,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        if let Some(mount) = mount {
            ensure!(
                mount_id(&fd)? == mount,
                "La ruta de descarga contiene un enlace."
            );
        }
    }
    Ok(fd)
}

#[cfg(target_os = "linux")]
fn open_root(path: &Path) -> Result<fs::File> {
    directories(fs::File::open("/")?, path.strip_prefix("/")?, false, None)
}

#[cfg(target_os = "linux")]
fn mount_id(file: &fs::File) -> Result<u64> {
    use rustix::fs::{AtFlags, StatxFlags, statx};
    use std::os::fd::AsRawFd;
    if let Ok(s) = statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
        && s.stx_mask & StatxFlags::MNT_ID.bits() != 0
    {
        return Ok(s.stx_mnt_id);
    }
    // Older kernels expose the same mount identity through the pinned fd.
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    info.lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
        .context("No se pudo comprobar la ubicación del archivo.")
}

#[cfg(target_os = "linux")]
fn open_leaf(_: &Path, anchor: fs::File, relative: &Path, access: Access) -> Result<fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    let mount = access.recovery().then(|| mount_id(&anchor)).transpose()?;
    let dir = directories(
        anchor,
        relative.parent().context("Ruta incompleta")?,
        access.creates(),
        mount,
    )?;
    let mut flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    flags |= if access.writes() {
        OFlags::RDWR
    } else {
        OFlags::RDONLY
    };
    if access.creates() {
        flags |= OFlags::CREATE;
    }
    if access == Access::CreateNew {
        flags |= OFlags::EXCL;
    }
    let file = fs::File::from(
        openat(
            &dir,
            relative.file_name().context("Ruta incompleta")?,
            flags,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(std::io::Error::from)?,
    );
    if let Some(mount) = mount {
        ensure!(
            mount_id(&file)? == mount,
            "La ruta de descarga contiene un enlace."
        );
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use librqbit::storage::TorrentStorage;

    #[cfg(windows)]
    #[test]
    fn backup_overlap_check_allows_a_shared_ancestor_open_for_rename() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let temp = tempfile::tempdir()?;
        let library = temp.path().join("library");
        let nested = library.join("episodes");
        let backup = temp.path().join("backup");
        fs::create_dir_all(&nested)?;
        fs::create_dir(&backup)?;
        let _open = fs::OpenOptions::new()
            .access_mode(DELETE.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(temp.path())?;

        let root = Root::at(&library)?;
        let nested_root = Root::at(&nested)?;
        root.donor(&backup)?;
        for (dest, donor) in [(&root, &library), (&root, &nested), (&nested_root, &library)] {
            let error = dest.donor(donor).err().context("overlapping backup accepted")?;
            assert!(error.to_string().contains("carpeta de origen separada"), "{error:#}");
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn dropping_a_caller_leaves_one_owned_scan_and_releases_other_engine_actions()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("one.wav");
        fs::write(&source, vec![17; 32 * 1024])?;
        let torrent = librqbit::create_torrent(
            &source,
            librqbit::CreateTorrentOptions {
                piece_length: Some(16 * 1024),
                ..Default::default()
            },
            &librqbit::spawn_utils::BlockingSpawner::new(1),
        )
        .await?;
        let hash = torrent.info_hash().as_string();
        let downloads = temp.path().join("downloads");
        let folder = downloads.join(&hash);
        fs::create_dir_all(&folder)?;
        let path = folder.join("one.wav");
        fs::copy(&source, &path)?;
        let engine = Engine::new(downloads, temp.path().join("state"), false).await?;
        let id = engine
            .import_with_priorities(
                torrent.as_bytes()?.to_vec(),
                None,
                vec![],
                true,
                None,
                BTreeMap::new(),
            )
            .await?
            .id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        fs::write(&path, vec![17; 16 * 1024])?;
        // One poll admits the scan. A single-threaded runtime cannot schedule
        // the detached owner until the assertions below yield to the executor.
        let mut caller = Box::pin(engine.recheck(id, &hash));
        assert!(futures_util::poll!(&mut caller).is_pending());
        drop(caller);
        assert!(handle.manually_checking());
        assert!(engine.mutations.try_lock().is_ok());
        assert!(engine.recheck(id, &hash).await.is_err());
        assert!(
            engine
                .remove_confirmed(id, false, Some(hash.clone()))
                .await
                .is_err()
        );
        assert!(engine.observed_media_url(id, 0, &hash).await.is_err());
        tokio::time::timeout(Duration::from_secs(10), handle.wait_until_initialized()).await??;
        assert!(handle.is_paused());
        assert_eq!(engine.piece_map(id, &hash, None)?.unwrap().verified, 1);
        engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_files_open_only_for_real_writes_and_links_are_never_written() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("sub.srt");
        fs::write(&source, b"123456")?;
        let torrent = librqbit::create_torrent(
            &source,
            Default::default(),
            &librqbit::spawn_utils::BlockingSpawner::new(1),
        )
        .await?;
        let engine = Engine::new(
            temp.path().join("downloads"),
            temp.path().join("state"),
            false,
        )
        .await?;
        let id = engine
            .import_with_priorities(
                torrent.as_bytes()?.to_vec(),
                None,
                vec![],
                true,
                None,
                BTreeMap::new(),
            )
            .await?
            .id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let root = Root::open(&handle)?;
        let meta = handle.with_metadata(Arc::clone)?;
        let path = root.path.join("sub.srt");
        fs::remove_file(&path)?;
        let storage = root.storage(meta.clone());
        assert!(storage.pread_exact(0, 0, &mut [0; 6]).is_err());
        root.validate()?;
        assert!(!path.exists());
        let next = storage.take()?;
        assert!(storage.pwrite_all(0, 0, b"retired").is_err());
        assert!(!path.exists());
        next.pwrite_all(0, 0, b"123456")?;
        assert_eq!(fs::read(&path)?, b"123456");
        drop(next);
        fs::remove_file(&path)?;
        fs::hard_link(&source, &path)?;
        let linked = root.storage(meta);
        assert!(linked.pread_exact(0, 0, &mut [0; 6]).is_err());
        assert!(linked.pwrite_all(0, 0, b"change").is_err());
        assert_eq!(fs::read(&source)?, b"123456");
        engine.stop().await;
        Ok(())
    }
}
