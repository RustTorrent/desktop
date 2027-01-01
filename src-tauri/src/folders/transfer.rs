//! Cross-volume relocation runs before the torrent engine opens any files.
//! Unpublished copies live beside the destination. The source is briefly
//! renamed beside itself during verification. The persisted session path is
//! the commit record, so either side of a power loss can be recovered.
mod directory;
#[cfg(windows)]
mod recovery;
use super::{MoveProgress, PendingMove};
use anyhow::{Context, Result, bail, ensure};
use directory::{Access, Dir, Kind};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
};

const BUFFER: usize = 512 * 1024;
#[cfg(target_os = "linux")]
pub(crate) fn open_manifest_input(root: &Path, relative: &Path) -> Result<fs::File> {
    let parent = relative.parent().context("Ruta incompleta")?;
    let name = relative.file_name().context("Ruta incompleta")?;
    Ok(Dir::open(root)?.at(parent)?.file(name, Access::Read)?)
}
const CHANGED: &str = "El contenido cambió durante el traslado. Se conservó la copia de origen.";

pub(super) fn different_volume(a: &Path, b: &Path) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{statx, AtFlags, StatxFlags, CWD};
        use std::os::unix::fs::MetadataExt;
        // Bind mounts may share a device number but reject renames across mounts.
        let mount = |path: &Path| {
            let info = statx(CWD, path, AtFlags::empty(), StatxFlags::MNT_ID).ok()?;
            (info.stx_mask & StatxFlags::MNT_ID.bits() != 0).then_some(info.stx_mnt_id)
        };
        if let (Some(a), Some(b)) = (mount(a), mount(b)) {
            return Ok(a != b);
        }
        Ok(fs::metadata(a)?.dev() != fs::metadata(b)?.dev())
    }
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFinalPathNameByHandleW(
                handle: *mut std::ffi::c_void, path: *mut u16, length: u32, flags: u32,
            ) -> u32;
            fn GetVolumeInformationByHandleW(
                h: *mut std::ffi::c_void,
                name: *mut u16,
                count: u32,
                serial: *mut u32,
                max: *mut u32,
                flags: *mut u32,
                fs: *mut u16,
                len: u32,
            ) -> i32;
        }
        let open = |path: &Path| {
            fs::OpenOptions::new()
                .access_mode(0x80)
                .share_mode(7)
                .custom_flags(0x02000000)
                .open(path)
        };
        let volume_guid = |file: &fs::File| -> Option<OsString> {
            const GUID_OPENED: u32 = 1 | 8; // VOLUME_NAME_GUID | FILE_NAME_OPENED
            let handle = file.as_raw_handle();
            let length = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, GUID_OPENED) };
            if !(1..=32_768).contains(&length) {
                return None;
            }
            let mut buffer = vec![0; length as usize];
            let used = unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), length, GUID_OPENED) };
            if used == 0 || used >= length {
                return None;
            }
            let name = PathBuf::from(OsString::from_wide(&buffer[..used as usize]));
            match name.components().next()? {
                Component::Prefix(prefix) => match prefix.kind() {
                    std::path::Prefix::Verbatim(volume) => Some(volume.to_os_string()),
                    _ => None,
                },
                _ => None,
            }
        };
        let a = open(a)?;
        let b = open(b)?;
        if let (Some(first), Some(second)) = (volume_guid(&a), volume_guid(&b)) {
            return Ok(first != second);
        }
        // Network providers can omit GUID paths. Retain their filesystem serial check.
        let serial = |file: &fs::File| -> io::Result<u32> {
            let mut sn = 0;
            if unsafe {
                GetVolumeInformationByHandleW(
                    file.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    &mut sn,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            } == 0
            {
                Err(io::Error::last_os_error())
            } else {
                Ok(sn)
            }
        };
        Ok(serial(&a)? != serial(&b)?)
    }
}

struct Location<'a> {
    hash: &'a OsStr,
    source: Dir,
    target: Dir,
    stage: OsString,
    backup: OsString,
    marker: OsString,
    token: String,
}

#[derive(Debug)]
pub(super) struct RecoveryCopy {
    pub(super) path: PathBuf,
}

impl std::fmt::Display for RecoveryCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::i18n::tf(
            "Se conservó la copia en {0}. Mueve esa carpeta a un lugar seguro antes de reintentar el traslado.",
            &[&self.path.to_string_lossy()],
        ))
    }
}

impl std::error::Error for RecoveryCopy {}

fn marker_matches(tree: &Dir, marker: &OsStr, token: &str) -> Result<bool> {
    let mut bytes = Vec::new();
    tree.file(marker, Access::Read)?.take(37).read_to_end(&mut bytes)?;
    Ok(bytes == token.as_bytes())
}

fn recovered_name(token: uuid::Uuid) -> OsString {
    format!("RustTorrent-recovered-{token}").into()
}

fn recovery_marker(token: uuid::Uuid) -> OsString {
    format!(".rusttorrent-recovery-{token}").into()
}

fn protected_copy(request: &PendingMove, target: &Dir) -> Result<Option<RecoveryCopy>> {
    // Cancelled receipts and the Open folder action also reach this function
    // without constructing a Location. A mount can have changed since review.
    request.check_destination_root()?;
    let root = request.destination.parent().context("Destino sin carpeta superior")?;
    let token = request.token.to_string();
    let marker = recovery_marker(request.token);
    // Never open a folder belonging to someone else. If that name is occupied,
    // the stage itself must remain protected until the user moves it to safety.
    for name in [recovered_name(request.token), format!(".rusttorrent-copy-{token}").into()] {
        if !exists(target, &name)? || target.kind(&name)? != Kind::Directory { continue; }
        let tree = target.at(name.as_ref())?;
        if exists(&tree, &marker)? && matches!(tree.kind(&marker)?, Kind::File(_))
            && marker_matches(&tree, &marker, &token)? {
            return Ok(Some(RecoveryCopy { path: root.join(name) }));
        }
    }
    Ok(None)
}

fn validate_paths(hash: &str, request: &PendingMove) -> Result<()> {
    ensure!(
        hash.len() == 40
            && hash.bytes().all(|c| c.is_ascii_hexdigit())
            && [&request.source, &request.destination]
                .iter()
                .all(|p| p.is_absolute()
                    && p.file_name() == Some(OsStr::new(hash))
                    && !p.components().any(|c| c == Component::ParentDir))
            && !request.source.starts_with(&request.destination)
            && !request.destination.starts_with(&request.source),
        "La ubicación guardada no pertenece a esta descarga."
    );
    Ok(())
}

impl<'a> Location<'a> {
    fn open(hash: &'a str, request: &PendingMove) -> Result<Self> {
        validate_paths(hash, request)?;
        request.check_destination_root()?;
        Ok(Self {
            hash: OsStr::new(hash),
            source: Dir::open(request.source.parent().unwrap())?,
            target: Dir::open(request.destination.parent().unwrap())?,
            stage: format!(".rusttorrent-copy-{}", request.token).into(),
            backup: backup_name(request),
            marker: request.marker().into(),
            token: request.token.to_string(),
        })
    }

    fn check_marker(&self, tree: &Dir) -> Result<()> {
        ensure!(marker_matches(tree, &self.marker, &self.token)?,
            "La carpeta provisional no pertenece a este traslado.");
        Ok(())
    }

    fn preserve_stage(&self, request: &PendingMove) -> Result<()> {
        // Protect the bytes before giving the folder a more readable name.
        // Both names are valid across a crash, cancellation or name collision.
        let tree = self.target.at(self.stage.as_ref())?;
        self.check_marker(&tree)?;
        let marker = recovery_marker(request.token);
        #[cfg(windows)]
        if let Err(error) = tree.rename(&self.marker, &marker) {
            // A reader may allow verifying the token but deny renaming it.
            // Never leave the only copy eligible for reuse on the next launch.
            if !recovery::may_be_locked(&error) {
                return Err(error.into());
            }
            self.check_marker(&tree)?;
            let mut protection = tree.file(&marker, Access::New)?;
            protection.write_all(self.token.as_bytes())?;
            protection.sync_all()?;
        }
        #[cfg(not(windows))]
        tree.rename(&self.marker, &marker)?;
        tree.sync()?;
        let name = recovered_name(request.token);
        #[cfg(windows)]
        recovery::give_readable_name(tree, &request.destination.with_file_name(name), std::thread::sleep);
        #[cfg(not(windows))]
        if self.target.rename(&self.stage, &name).is_ok() {
            self.target.sync()?;
        }
        let recovery = protected_copy(request, &self.target)?.context("La carpeta de recuperación ya no está disponible.")?;
        Err(recovery.into())
    }

    fn restore(&self) -> Result<()> {
        if exists(&self.source, &self.backup)? {
            ensure!(
                !exists(&self.source, self.hash)?,
                "Ya existe una carpeta con esta descarga en el origen."
            );
            self.source.rename(&self.backup, self.hash)?;
            self.source.sync()?;
        }
        Ok(())
    }

    fn withdraw_published(&self, preserve_published: bool) -> Result<()> {
        if exists(&self.target, self.hash)? {
            let published = self.target.at(self.hash.as_ref())?;
            if self.check_marker(&published).is_ok() {
                if preserve_published {
                    published
                        .unlink_file(&self.marker, published.file(&self.marker, Access::Remove)?)?;
                } else {
                    // Only an owned published directory can move back into staging.
                    drop(published);
                    self.target.rename(self.hash, &self.stage)?;
                    self.target.sync()?;
                }
            }
        }
        Ok(())
    }

    fn discard(&self, manifest: &Manifest, preserve_published: bool, request: &PendingMove) -> Result<()> {
        if let Some(recovery) = protected_copy(request, &self.target)? { return Err(recovery.into()); }
        self.withdraw_published(preserve_published)?;
        if !exists(&self.target, &self.stage)? {
            return Ok(());
        }
        let tree = self.target.at(self.stage.as_ref())?;
        // A crash between mkdir and writing a complete marker can only leave an
        // empty directory or the reserved marker itself. Nothing else is ours.
        let entries = tree.entries()?;
        if entries.iter().any(|n| n != &self.marker) {
            self.check_marker(&tree)?;
            let contents = manifest.inventory(&tree, Some(&self.marker))?;
            let owner = if preserve_published { &self.target } else { &self.source };
            if !contents.files.is_empty() {
                let original = if exists(owner, self.hash)? && owner.kind(self.hash)? == Kind::Directory {
                    Some(owner.at(self.hash.as_ref())?)
                } else { None };
                for path in contents.files.keys() {
                    let kind = original.as_ref().map(|root| {
                        root.at(path.parent().unwrap()).and_then(|dir| dir.kind(path.file_name().unwrap()))
                    }).transpose();
                    match kind {
                        Ok(Some(Kind::File(_))) => continue,
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                        _ => {
                            drop(tree);
                            return self.preserve_stage(request);
                        }
                    }
                }
            }
            for path in contents.files.keys() {
                let dir = tree.at(path.parent().unwrap())?;
                let name = path.file_name().unwrap();
                dir.unlink_file(name, dir.file(name, Access::Remove)?)?;
            }
            contents.remove_dirs(&tree)?;
        }
        if exists(&tree, &self.marker)? {
            tree.unlink_file(&self.marker, tree.file(&self.marker, Access::Remove)?)?;
        }
        drop(tree);
        self.target.rmdir(&self.stage)?;
        self.target.sync()?;
        Ok(())
    }

    fn stage(&self, resume: bool) -> Result<Dir> {
        if !resume || !exists(&self.target, &self.stage)? {
            self.target.mkdir(&self.stage)?;
            self.target.sync()?;
        }
        let tree = self.target.at(self.stage.as_ref())?;
        if self.check_marker(&tree).is_ok() {
            return Ok(tree);
        }
        // mkdir and writing the marker are separate operations. An interrupted
        // initialization can contain only a prefix of our token, never payload.
        let entries = tree.entries()?;
        let mut marker = if entries.is_empty() {
            tree.file(&self.marker, Access::New)?
        } else {
            ensure!(entries == [self.marker.clone()], "La carpeta provisional no pertenece a este traslado.");
            let mut marker = tree.file(&self.marker, Access::Resume)?;
            let mut prefix = Vec::new();
            Read::by_ref(&mut marker).take(37).read_to_end(&mut prefix)?;
            ensure!(self.token.as_bytes().starts_with(&prefix), "La carpeta provisional no pertenece a este traslado.");
            marker.rewind()?;
            marker
        };
        marker.write_all(self.token.as_bytes())?;
        marker.sync_all()?;
        tree.sync()?;
        Ok(tree)
    }
}

fn backup_name(request: &PendingMove) -> OsString {
    format!(".rusttorrent-original-{}", request.token).into()
}
fn exists(dir: &Dir, name: &OsStr) -> io::Result<bool> {
    match dir.kind(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[derive(PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Manifest {
    title: String,
    files: BTreeSet<PathBuf>,
    directories: BTreeSet<PathBuf>,
}

impl Manifest {
    fn load(session: &Path, hash: &str) -> Result<Self> {
        let bytes = fs::read(session.join(format!("{hash}.torrent")))
            .context("No se pudo leer el índice de archivos del torrent")?;
        let torrent = librqbit::torrent_from_bytes(&bytes)?;
        ensure!(
            torrent.info_hash.as_string() == hash,
            "El índice no corresponde a esta descarga."
        );
        let info = torrent.info.data.validate()?;
        let title = info
            .name()
            .map(|s| s.into_owned())
            .unwrap_or_else(|| hash.to_owned());
        Self::from_paths(title, info.iter_file_details().filter(|item| !item.attrs().padding)
            .map(|item| item.filename.to_pathbuf()))
    }

    fn from_paths(title: String, paths: impl IntoIterator<Item = PathBuf>) -> Result<Self> {
        let mut files = BTreeSet::new();
        let mut directories = BTreeSet::new();
        for path in paths {
            ensure!(path.file_name().is_some(), "Nombre de archivo vacío.");
            for c in path.components() {
                let Component::Normal(name) = c else {
                    bail!("Ruta de archivo no válida.")
                };
                crate::engine::check_component(
                    name.to_str().context("Ruta de archivo no válida.")?,
                )?;
            }
            directories.extend(path.ancestors().skip(1).map(Path::to_owned));
            ensure!(files.insert(path), "Hay dos archivos con el mismo nombre.");
        }
        Ok(Self {
            files,
            directories,
            title,
        })
    }

    fn inventory(&self, tree: &Dir, marker: Option<&OsStr>) -> Result<Contents> {
        let mut contents = Contents::default();
        let mut todo = vec![PathBuf::new()];
        while let Some(path) = todo.pop() {
            let dir = tree.at(&path)?;
            for name in dir.entries()? {
                if path.as_os_str().is_empty() && marker == Some(&name) {
                    continue;
                }
                let child = path.join(&name);
                match dir.kind(&name)? {
                    Kind::File(len) if self.files.contains(&child) => {
                        contents.files.insert(child, len);
                    }
                    Kind::Directory if self.directories.contains(&child) => {
                        contents.dirs.insert(child.clone());
                        todo.push(child);
                    }
                    _ => bail!(
                        "La carpeta contiene un elemento ajeno al torrent: {}. Muévelo antes de trasladar la descarga.",
                        child.display()
                    ),
                }
            }
        }
        Ok(contents)
    }
}

pub(super) fn source_inventory(
    source: &Path,
    files: &[PathBuf],
    marker: Option<&OsStr>,
) -> Result<Contents> {
    let manifest = Manifest::from_paths(String::new(), files.iter().cloned())?;
    manifest.inventory(&Dir::open(source)?, marker)
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Contents {
    pub(super) files: BTreeMap<PathBuf, u64>,
    dirs: BTreeSet<PathBuf>,
}
impl Contents {
    pub(super) fn total(&self) -> u64 {
        self.files
            .values()
            .fold(0u64, |sum, n| sum.saturating_add(*n))
    }
    fn remove_dirs(&self, root: &Dir) -> Result<()> {
        for path in self.dirs.iter().rev() {
            root.at(path.parent().unwrap())?
                .rmdir(path.file_name().unwrap())?;
        }
        Ok(())
    }
}

struct Buffers {
    a: Vec<u8>,
    b: Vec<u8>,
}
impl Buffers {
    fn new() -> Self {
        Self {
            a: vec![0; BUFFER],
            b: vec![0; BUFFER],
        }
    }
    fn compare(
        &mut self,
        a: &mut fs::File,
        b: &mut fs::File,
        size: u64,
        mut progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            a.metadata()?.len() == size && b.metadata()?.len() == size,
            CHANGED
        );
        let mut pos = 0;
        while pos < size {
            let count = (size - pos).min(BUFFER as u64) as usize;
            a.read_exact(&mut self.a[..count])?;
            b.read_exact(&mut self.b[..count])?;
            ensure!(self.a[..count] == self.b[..count], CHANGED);
            pos += count as u64;
            progress(pos)?;
        }
        ensure!(
            a.metadata()?.len() == size && b.metadata()?.len() == size,
            CHANGED
        );
        Ok(())
    }

    fn matching_prefix(
        &mut self,
        source: &mut fs::File,
        target: &mut fs::File,
        length: u64,
        mut progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<u64> {
        let mut pos = 0;
        while pos < length {
            let count = (length - pos).min(BUFFER as u64) as usize;
            source.read_exact(&mut self.a[..count])?;
            target.read_exact(&mut self.b[..count])?;
            if self.a[..count] != self.b[..count] {
                let matched = self.a[..count].iter().zip(&self.b[..count])
                    .take_while(|(a, b)| a == b).count();
                pos += matched as u64;
                source.seek(io::SeekFrom::Start(pos))?;
                target.seek(io::SeekFrom::Start(pos))?;
                progress(pos)?;
                break;
            }
            pos += count as u64;
            progress(pos)?;
        }
        Ok(pos)
    }
}

fn copy(
    source: &Dir,
    target: &Dir,
    contents: &Contents,
    staged: &Contents,
    progress: &MoveProgress,
    buffers: &mut Buffers,
) -> Result<()> {
    for path in staged.dirs.iter().rev().filter(|p| !contents.dirs.contains(*p)) {
        progress.check_cancelled()?;
        target.at(path.parent().unwrap())?.rmdir(path.file_name().unwrap())?;
    }
    for path in contents.dirs.difference(&staged.dirs) {
        progress.check_cancelled()?;
        target
            .at(path.parent().unwrap())?
            .mkdir(path.file_name().unwrap())?;
    }
    let mut copied = 0;
    let mut reused = 0;
    for (path, &size) in &contents.files {
        progress.check_cancelled()?;
        progress.file(path);
        let parent = path.parent().unwrap();
        let name = path.file_name().unwrap();
        let mut input = source.at(parent)?.file(name, Access::Read)?;
        ensure!(input.metadata()?.len() == size, CHANGED);
        let target_dir = target.at(parent)?;
        let (mut output, mut pos) = if staged.files.contains_key(path) {
            let mut file = target_dir.file(name, Access::Resume)?;
            let old_len = file.metadata()?.len();
            let matched = buffers.matching_prefix(&mut input, &mut file, old_len.min(size), |pos| {
                progress.check_cancelled()?;
                progress.set_reused(reused + pos);
                progress.set_copied(copied + pos);
                Ok(())
            })?;
            reused += matched;
            if old_len > matched {
                // Discard the mismatching suffix before seeking over zero blocks.
                file.set_len(matched)?;
            }
            (file, matched)
        } else {
            (target_dir.file(name, Access::New)?, 0)
        };
        let buffer = &mut buffers.a;
        let mut sparse = false;
        while pos < size {
            if progress.is_cancelled() {
                // A seek over a zero-filled block alone does not extend the file.
                output.set_len(pos)?;
                output.sync_all()?;
                progress.check_cancelled()?;
            }
            let count = (size - pos).min(buffer.len() as u64) as usize;
            input.read_exact(&mut buffer[..count])?;
            if buffer[..count].iter().all(|v| *v == 0) {
                if !sparse {
                    enable_sparse(&output);
                    sparse = true;
                }
                output.seek(io::SeekFrom::Current(count as i64))?;
            } else {
                output.write_all(&buffer[..count])?;
            }
            pos += count as u64;
            progress.set_copied(copied + pos);
        }
        ensure!(input.metadata()?.len() == size, CHANGED);
        if output.metadata()?.len() != size {
            output.set_len(size)?;
        }
        output.sync_all()?;
        copied += size;
    }
    for path in contents.dirs.iter().rev() {
        target.at(path)?.sync()?;
    }
    target.sync()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn enable_sparse(_: &fs::File) {}

#[cfg(windows)]
fn enable_sparse(file: &fs::File) {
    use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            f: *mut c_void,
            code: u32,
            input: *mut c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    // Filesystems without sparse-file support can still perform an ordinary copy.
    unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            0x900c4,
            null_mut(),
            0,
            null_mut(),
            0,
            &mut 0,
            null_mut(),
        );
    }
}

fn verify(
    source: &Dir,
    target: &Dir,
    contents: &Contents,
    progress: &MoveProgress,
    buffers: &mut Buffers,
) -> Result<()> {
    let mut verified = 0;
    progress.verifying();
    for (path, &len) in &contents.files {
        progress.file(path);
        let parent = path.parent().unwrap();
        let name = path.file_name().unwrap();
        let mut a = source.at(parent)?.file(name, Access::Read)?;
        let mut b = target.at(parent)?.file(name, Access::Read)?;
        buffers.compare(&mut a, &mut b, len, |pos| {
            progress.check_cancelled()?;
            progress.set_verified(verified + pos);
            Ok(())
        })?;
        verified += len;
    }
    Ok(())
}

pub(super) fn copy_and_commit(
    session: &Path,
    hash: &str,
    request: &PendingMove,
    progress: &MoveProgress,
    commit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let loc = Location::open(hash, request)?;
    if request.locations.is_some() {
        let original = if request.source.try_exists()? { request.source.clone() } else { request.source.with_file_name(&loc.backup) };
        request.check_original_folder(&original)?;
    }
    let manifest = Manifest::load(session, hash)?;
    let receipt = receipt_path(session, request.token);
    let resume = receipt.try_exists()?;
    if resume {
        let (saved_hash, saved, saved_manifest): (String, PendingMove, Manifest) =
            serde_json::from_reader(fs::File::open(&receipt)?)?;
        ensure!(saved_hash == hash && saved.token == request.token && saved.cross_volume
            && saved.source == request.source && saved.destination == request.destination
            && saved_manifest == manifest, "El registro no corresponde a este traslado.");
        if let Some(recovery) = protected_copy(request, &loc.target)? { return Err(recovery.into()); }
        loc.restore()?;
        loc.withdraw_published(false)?;
    } else {
        ensure!(!exists(&loc.source, &loc.backup)? && !exists(&loc.target, &loc.stage)?,
            "La carpeta provisional no pertenece a este traslado.");
    }
    ensure!(
        !exists(&loc.target, loc.hash)?,
        "Ya existe una carpeta con esta descarga en el destino."
    );
    let source = loc.source.at(loc.hash.as_ref())?;
    let contents = manifest.inventory(&source, None)?;
    progress.begin(manifest.title.clone(), contents.total());
    progress.check_cancelled()?;
    // Keep an independent cleanup plan before writing a single byte on the
    // other drive. It remains usable after cancellation or torrent removal.
    if !resume {
        let receipts = receipt.parent().unwrap();
        fs::create_dir_all(receipts)?;
        super::write_json(&receipt, &(hash, request, &manifest))?;
        Dir::open(receipts)?.sync()?;
        Dir::open(session)?.sync()?;
    }
    let mut buffers = Buffers::new();
    let result = (|| -> Result<()> {
        let target = loc.stage(resume)?;
        let staged = manifest.inventory(&target, Some(&loc.marker))?;
        if staged.files.keys().any(|p| !contents.files.contains_key(p)) {
            drop(target);
            return loc.preserve_stage(request);
        }
        copy(&source, &target, &contents, &staged, progress, &mut buffers)?;
        // Release all handles to the root before renaming it on Windows.
        drop(source);
        progress.check_cancelled()?;
        loc.source.rename(loc.hash, &loc.backup)?;
        loc.source.sync()?;
        let original = loc.source.at(loc.backup.as_ref())?;
        ensure!(
            manifest.inventory(&original, None)? == contents
                && manifest.inventory(&target, Some(&loc.marker))? == contents,
            CHANGED
        );
        verify(&original, &target, &contents, progress, &mut buffers)?;
        drop(original);
        drop(target);
        progress.check_cancelled()?;
        loc.target.rename(&loc.stage, loc.hash)?;
        loc.target.sync()?;
        progress.check_cancelled()
    })();
    if let Err(cause) = result {
        loc.restore()
            .context("No se pudo restaurar la carpeta de origen")?;
        // Leave owned bytes and their receipt available for the next launch.
        // Explicit cancellation from the library uses the receipt to discard them.
        loc.withdraw_published(false)?;
        return Err(cause);
    }
    if let Err(cause) = commit() {
        loc.restore().context("No se pudo restaurar la carpeta de origen")?;
        loc.discard(&manifest, false, request)
            .context("No se pudo retirar la copia provisional.")?;
        let _ = fs::remove_file(receipt);
        return Err(cause);
    }
    // A committed session may resume from the destination. Only now is the
    // renamed original eligible for cleanup, including after power loss.
    Dir::open(session)?.sync()?;
    finish_cleanup(&loc, &manifest, progress, request)?;
    let _ = fs::remove_file(receipt);
    Ok(())
}

fn clean_original(loc: &Location<'_>, manifest: &Manifest, progress: &MoveProgress, request: &PendingMove) -> Result<()> {
    let target = loc.target.at(loc.hash.as_ref())?;
    if exists(&loc.source, &loc.backup)? {
        loc.check_marker(&target)?;
        request.check_original_folder(&request.source.with_file_name(&loc.backup))?;
        let original = loc.source.at(loc.backup.as_ref())?;
        let remaining = manifest.inventory(&original, None)?;
        let mut buffers = Buffers::new();
        progress.cleaning(manifest.title.clone(), remaining.total());
        let mut cleaned = 0;
        for (path, &len) in &remaining.files {
            progress.check_cancelled()?;
            progress.file(path);
            let parent = path.parent().unwrap();
            let name = path.file_name().unwrap();
            let dir = original.at(parent)?;
            let mut a = dir.file(name, Access::Remove)?;
            let mut b = target.at(parent)?.file(name, Access::Read)?;
            buffers.compare(&mut a, &mut b, len, |pos| {
                progress.check_cancelled()?;
                progress.set_verified(cleaned + pos);
                Ok(())
            })?;
            dir.unlink_file(name, a)?;
            cleaned += len;
        }
        remaining.remove_dirs(&original)?;
        drop(original);
        loc.source.rmdir(&loc.backup)?;
        loc.source.sync()?;
    }
    if exists(&target, &loc.marker)? {
        loc.check_marker(&target)?;
        target.unlink_file(&loc.marker, target.file(&loc.marker, Access::Remove)?)?;
    }
    Ok(())
}

fn finish_cleanup(
    loc: &Location<'_>,
    manifest: &Manifest,
    progress: &MoveProgress,
    request: &PendingMove,
) -> Result<()> {
    clean_original(loc, manifest, progress, request).with_context(|| {
        format!(
            "Comprueba la copia de origen en {}.",
            request.source.with_file_name(&loc.backup).display()
        )
    })
}

pub(super) fn finish_committed(
    session: &Path,
    hash: &str,
    request: &PendingMove,
    progress: &MoveProgress,
) -> Result<()> {
    let receipt = receipt_path(session, request.token);
    if !receipt.try_exists()? {
        // The data and cleanup have committed. Only the preferences journal
        // update was interrupted; the original drive need not be connected.
        return Ok(());
    }
    let loc = Location::open(hash, request)?;
    Dir::open(session)?.sync()?;
    finish_cleanup(&loc, &Manifest::load(session, hash)?, progress, request)?;
    let _ = fs::remove_file(receipt);
    Ok(())
}

pub(super) fn require_restorable(session: &Path, hash: &str, request: &PendingMove) -> Result<()> {
    // Nothing was renamed before the receipt became durable.
    if !receipt_path(session, request.token).try_exists()? {
        return Ok(());
    }
    validate_paths(hash, request)?;
    let json: serde_json::Value =
        serde_json::from_reader(fs::File::open(session.join("session.json"))?)?;
    let row = json["torrents"]
        .as_object()
        .context("Formato de biblioteca desconocido.")?
        .values()
        .find(|row| row["info_hash"].as_str() == Some(hash));
    let Some(current) = row.and_then(|r| r["output_folder"].as_str()).map(Path::new) else {
        return Ok(());
    };
    if current == request.destination {
        // A missing mount must not be re-created under a committed bitfield.
        Dir::open(&request.destination)
            .context("Conecta la unidad de destino para abrir esta descarga.")?;
    } else if current == request.source
        || dunce::canonicalize(current).is_ok_and(|p| p == request.source)
    {
        let src = Dir::open(request.source.parent().unwrap())
            .context("La carpeta de origen no está disponible.")?;
        if exists(&src, &backup_name(request))? {
            ensure!(
                !exists(&src, OsStr::new(hash))?,
                "Ya existe una carpeta con esta descarga en el origen."
            );
            src.rename(&backup_name(request), OsStr::new(hash))
                .context("No se pudo restaurar la carpeta de origen")?;
            src.sync()?;
        }
        ensure!(
            src.kind(OsStr::new(hash))
                .is_ok_and(|k| k == Kind::Directory),
            "La carpeta de origen no está disponible."
        );
    }
    Ok(())
}

fn receipt_path(session: &Path, token: uuid::Uuid) -> PathBuf {
    session.join("move-copies").join(format!("{token}.json"))
}

pub(super) fn checked_recovery_folder(session: &Path, hash: &str, expected: &Path) -> Result<PathBuf> {
    let name = expected.file_name().and_then(OsStr::to_str).context("Ruta de recuperación no válida.")?;
    let token = name.strip_prefix("RustTorrent-recovered-").or_else(|| name.strip_prefix(".rusttorrent-copy-"))
        .and_then(|s| uuid::Uuid::parse_str(s).ok()).context("Ruta de recuperación no válida.")?;
    let (saved_hash, request, _): (String, PendingMove, Manifest) =
        serde_json::from_reader(fs::File::open(receipt_path(session, token))?)?;
    ensure!(saved_hash == hash && request.cross_volume && request.token == token, "Registro de traslado no válido.");
    validate_paths(hash, &request)?;
    let target = Dir::open(request.destination.parent().unwrap())?;
    let recovered = protected_copy(&request, &target)?.context("La carpeta de recuperación ya no está disponible.")?;
    ensure!(recovered.path == expected, "Ruta de recuperación no válida.");
    Ok(recovered.path)
}

pub(super) fn allow_cancellation(session: &Path, hash: &str, request: &PendingMove) -> Result<()> {
    if !receipt_path(session, request.token).try_exists()? {
        return Ok(());
    }
    // Checking only the source is enough to cancel a copy to an unplugged
    // destination. A source in quarantine must first finish crash recovery.
    validate_paths(hash, request)?;
    let from = Dir::open(request.source.parent().unwrap())?;
    ensure!(
        !exists(&from, &backup_name(request))?,
        "Hay un traslado por recuperar. Reinicia RustTorrent con ambas unidades conectadas."
    );
    Ok(())
}

pub(super) fn collect_one_cancelled(session: &Path, token: uuid::Uuid) -> Option<(String, PathBuf)> {
    let receipt = receipt_path(session, token);
    let (hash, request, manifest): (String, PendingMove, Manifest) =
        serde_json::from_reader(fs::File::open(&receipt).ok()?).ok()?;
    let result = (|| -> Result<()> {
        ensure!(
            token == request.token && request.cross_volume,
            "Registro de traslado no válido."
        );
        validate_paths(&hash, &request)?;
        let target = Dir::open(request.destination.parent().unwrap())?;
        if let Some(recovery) = protected_copy(&request, &target)? { return Err(recovery.into()); }
        drop(target);
        let loc = Location::open(&hash, &request)?;
        let json: serde_json::Value =
            serde_json::from_reader(fs::File::open(session.join("session.json"))?)?;
        let active = json["torrents"]
            .as_object()
            .context("Formato de biblioteca desconocido.")?
            .values()
            .any(|r| {
                r["output_folder"].as_str().is_some_and(|p| {
                    Path::new(p) == request.destination
                        || dunce::canonicalize(p).is_ok_and(|p| p == request.destination)
                })
            });
        // A newly added transfer can already be using the same final path.
        // Its published files always belong to it, independently of the hash.
        loc.discard(&manifest, active, &request)?;
        fs::remove_file(receipt)?;
        Ok(())
    })();
    let error = result.err()?;
    Some((hash, error.downcast_ref::<RecoveryCopy>()?.path.clone()))
}

pub(super) fn collect_cancelled(session: &Path, active: &BTreeMap<String, PendingMove>) -> BTreeMap<String, PathBuf> {
    let mut recovered = BTreeMap::new();
    let Ok(receipts) = fs::read_dir(session.join("move-copies")) else {
        return recovered;
    };
    let pending: BTreeSet<_> = active.values().map(|request| request.token).collect();
    for entry in receipts.flatten() {
        let path = entry.path();
        if path.extension() == Some(OsStr::new("json"))
            && let Some(token) = path
                .file_stem()
                .and_then(OsStr::to_str)
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
            && !pending.contains(&token)
            && let Some((hash, path)) = collect_one_cancelled(session, token)
        {
            recovered.insert(hash, path);
        }
    }
    recovered
}

#[cfg(test)]
mod tests;
