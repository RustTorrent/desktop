use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::engine::check_component;

#[cfg(windows)]
use crate::windows_file::FileId;
#[cfg(target_os = "linux")]
type FileId = (u64, u64, Option<std::time::Duration>);

// A download can continue writing while the review is open. Compare the
// file object and its length, ignoring modification times and file contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReviewedFile {
    id: FileId,
    bytes: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalPreview {
    pub info_hash: String,
    pub folder: PathBuf,
    pub file_count: Option<usize>,
    pub file_bytes: Option<u64>,
    pub unavailable: Option<String>,
    #[serde(skip)]
    files: Option<Arc<[Option<ReviewedFile>]>>,
}

pub(crate) const PREVIEW_CHANGED: &str =
    "La vista previa de los archivos ha cambiado. Vuelve a comprobarla antes de eliminar.";

impl RemovalPreview {
    // UI fixtures can display totals but cannot authorize an actual removal.
    #[cfg(test)]
    pub(crate) fn for_display(info_hash: String, folder: PathBuf, count: usize, bytes: u64) -> Self {
        Self {
            info_hash,
            folder,
            file_count: Some(count),
            file_bytes: Some(bytes),
            unavailable: None,
            files: None,
        }
    }

    pub(crate) fn from_inventory(
        info_hash: String,
        folder: PathBuf,
        inventory: Result<Vec<Option<ReviewedFile>>>,
    ) -> Self {
        match inventory {
            Ok(files) => {
                let present = files.iter().flatten().map(|file| file.bytes);
                Self {
                    info_hash,
                    folder,
                    file_count: Some(present.clone().count()),
                    file_bytes: Some(present.fold(0, u64::saturating_add)),
                    unavailable: None,
                    files: Some(files.into()),
                }
            }
            Err(error) => Self {
                info_hash,
                folder,
                file_count: None,
                file_bytes: None,
                unavailable: Some(format!("{error:#}")),
                files: None,
            },
        }
    }
}

#[derive(Default)]
pub(crate) struct GroupRemovalResult {
    pub removed: Vec<(usize, String)>,
    pub errors: Vec<String>,
}

// Only traverse real directories. On Windows the open handles exclude rename
// and deletion while we use the path. On Linux all operations use directory FDs.
struct Directory {
    #[cfg(windows)]
    path: PathBuf,
    #[cfg(windows)]
    _parents: Vec<fs::File>,
    #[cfg(target_os = "linux")]
    fd: std::os::fd::OwnedFd,
}

#[cfg(windows)]
impl Directory {
    fn open(anchor: &Path, path: &Path) -> io::Result<Self> {
        let parents = crate::folders::pin_directories(anchor, path)?;
        Ok(Self {
            // Keep the extended-length Windows path while these handles
            // prevent the directory and its ancestors from being renamed.
            path: path.canonicalize()?,
            _parents: parents,
        })
    }

    fn inspect(file: &fs::File) -> io::Result<ReviewedFile> {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(io::Error::other("Se esperaba un archivo normal."));
        }
        Ok(ReviewedFile {
            id: FileId::read(file).map_err(io::Error::other)?,
            bytes: meta.len(),
        })
    }

    fn open_entry(&self, name: &OsStr, delete: bool) -> io::Result<fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        let mut options = fs::OpenOptions::new();
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        if delete {
            options
                .access_mode(FILE_READ_ATTRIBUTES.0 | DELETE.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);
        } else {
            options.access_mode(FILE_READ_ATTRIBUTES.0);
        }
        options.open(self.path.join(name))
    }

    fn entry(&self, name: &OsStr) -> io::Result<ReviewedFile> {
        Self::inspect(&self.open_entry(name, false)?)
    }

    fn discard(&self, staged: &OsStr, expected: Option<&Option<ReviewedFile>>) -> Result<()> {
        let Some(file) = if_present(self.open_entry(staged, true))? else {
            return Ok(());
        };
        let actual = Self::inspect(&file)?;
        ensure!(expected.is_none_or(|entry| *entry == Some(actual)), PREVIEW_CHANGED);
        crate::windows_file::mark_for_deletion(&file)
    }

    fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
        }
        // MoveFileW refuses to replace an existing destination, including when
        // rolling back. The pinned parent already uses the extended-length path.
        let wide = |name| {
            self.path
                .join(name)
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let from = wide(from);
        let to = wide(to);
        // Both absolute, NUL-terminated buffers remain live for this call.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        fs::remove_dir(self.path.join(name))
    }
}

#[cfg(target_os = "linux")]
impl Directory {
    fn open(anchor: &Path, path: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, open, openat};
        if !path.starts_with(anchor) {
            return Err(io::Error::other("Carpeta no válida."));
        }
        let options = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut fd = open("/", options, Mode::empty())?;
        for part in path.components() {
            match part {
                Component::RootDir => {}
                Component::Normal(name) => fd = openat(&fd, name, options, Mode::empty())?,
                _ => return Err(io::Error::other("Carpeta no válida.")),
            }
        }
        Ok(Self { fd })
    }

    fn entry(&self, name: &OsStr) -> io::Result<ReviewedFile> {
        use rustix::fs::{Mode, OFlags, openat};
        use std::os::unix::fs::MetadataExt;
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = fs::File::from(openat(&self.fd, name, flags, Mode::empty())?);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("Se esperaba un archivo normal."));
        }
        // A newly created file can reuse an inode. Include birth time on
        // filesystems that expose it. Unlike ctime it survives a rename.
        let birth = meta.created().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
        Ok(ReviewedFile {
            id: (meta.dev(), meta.ino(), birth),
            bytes: meta.len(),
        })
    }

    fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        use rustix::fs::{RenameFlags, renameat_with};
        Ok(renameat_with(
            &self.fd,
            from,
            &self.fd,
            to,
            RenameFlags::NOREPLACE,
        )?)
    }

    fn discard(&self, staged: &OsStr, expected: Option<&Option<ReviewedFile>>) -> Result<()> {
        use rustix::fs::{AtFlags, unlinkat};
        if let Some(actual) = if_present(self.entry(staged))? {
            ensure!(expected.is_none_or(|entry| *entry == Some(actual)), PREVIEW_CHANGED);
            unlinkat(&self.fd, staged, AtFlags::empty())?;
        }
        Ok(())
    }

    fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        use rustix::fs::{AtFlags, unlinkat};
        Ok(unlinkat(&self.fd, name, AtFlags::REMOVEDIR)?)
    }
}

fn if_present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Removal {
    hash: String,
    root: PathBuf,
    token: Uuid,
    files: Vec<PathBuf>,
    // Journals from earlier versions contain paths only. A recorded None
    // inside a new journal means that the file was absent, never a wildcard.
    #[serde(default, deserialize_with = "read_review", skip_serializing_if = "Option::is_none")]
    reviewed: Option<Vec<Option<ReviewedFile>>>,
}

// The legacy format omitted this field entirely. An explicit null is not
// an old journal and must never disable checks on a staged file.
fn read_review<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Vec<Option<ReviewedFile>>>, D::Error> {
    Vec::deserialize(deserializer).map(Some)
}

impl Removal {
    pub fn new(hash: String, root: PathBuf, files: Vec<PathBuf>) -> Result<Self> {
        let plan = Self {
            hash,
            root,
            token: Uuid::new_v4(),
            reviewed: None,
            files,
        };
        plan.validate()?;
        Ok(plan)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.hash.len() == 40
                && self.hash.bytes().all(|c| c.is_ascii_hexdigit())
                && self.root.is_absolute()
                && self.root.file_name() == Some(OsStr::new(&self.hash))
                && !self.root.components().any(|c| c == Component::ParentDir),
            "La carpeta de descarga ya no corresponde a este torrent."
        );
        ensure!(
            self.reviewed.as_ref().is_none_or(|files| files.len() == self.files.len()),
            "Registro de retirada no válido."
        );
        let mut unique = HashSet::new();
        for file in &self.files {
            ensure!(!file.as_os_str().is_empty(), "Nombre de archivo vacío.");
            for component in file.components() {
                let Component::Normal(name) = component else {
                    bail!("Ruta de archivo no válida.")
                };
                check_component(name.to_str().context("Nombre de archivo no válido.")?)?;
            }
            ensure!(
                unique.insert(file.to_string_lossy().to_lowercase()),
                "Hay dos archivos con el mismo nombre."
            );
        }
        Ok(())
    }

    fn visit(
        &self,
        cancelled: impl Fn() -> bool,
        mut action: impl FnMut(usize, &Directory, &OsStr) -> Result<()>,
    ) -> Result<()> {
        // Distinguish an unplugged destination from a missing file inside an available one.
        let anchor = self.root.parent().context("Ubicación incompleta.")?;
        Directory::open(anchor, anchor).context("La carpeta de descargas no está disponible.")?;
        let mut current: Option<(&Path, Option<Directory>)> = None;
        for (index, relative) in self.files.iter().enumerate() {
            if cancelled() {
                return Err(io::Error::from(io::ErrorKind::Interrupted).into());
            }
            let parent = relative.parent().unwrap();
            if current.as_ref().is_none_or(|(path, _)| *path != parent) {
                let absolute = self.root.join(parent);
                current = Some((
                    parent,
                    if_present(Directory::open(anchor, &absolute))
                        .with_context(|| format!("Comprueba la carpeta {}.", absolute.display()))?,
                ));
            }
            if let Some((_, Some(dir))) = &current {
                action(index, dir, relative.file_name().unwrap())
                    .with_context(|| format!("Comprueba «{}».", relative.display()))?;
            }
        }
        Ok(())
    }

    fn visit_staged(
        &self,
        mut action: impl FnMut(usize, &Directory, &OsStr, &OsStr) -> Result<()>,
    ) -> Result<()> {
        self.visit(|| false, |index, dir, name| {
            let staged = format!(".rusttorrent-{}-{index}", self.token.simple());
            action(index, dir, name, OsStr::new(&staged))
        })
    }

    pub(crate) fn inventory(&self, cancelled: impl Fn() -> bool) -> Result<Vec<Option<ReviewedFile>>> {
        // Missing parents are skipped by visit and keep their entries absent.
        let mut entries = vec![None; self.files.len()];
        self.visit(cancelled, |index, dir, name| {
            entries[index] = if_present(dir.entry(name))?;
            Ok(())
        })?;
        Ok(entries)
    }

    fn journal(&self, state: &Path) -> PathBuf {
        state.join("removals").join(format!("{}.json", self.hash))
    }

    pub fn prepare(&mut self, state: &Path, confirmed: Option<&RemovalPreview>) -> Result<()> {
        let mut entries = vec![None; self.files.len()];
        self.visit_staged(|index, dir, name, staged| {
            entries[index] = if_present(dir.entry(name))?;
            ensure!(
                if_present(dir.entry(staged))?.is_none(),
                "Ya hay un archivo en la ubicación provisional."
            );
            Ok(())
        })?;
        if let Some(preview) = confirmed {
            ensure!(
                preview.info_hash == self.hash
                    && preview.folder == self.root
                    && preview.files.as_deref() == Some(entries.as_slice()),
                PREVIEW_CHANGED
            );
        }
        self.reviewed = Some(entries);
        let dest = self.journal(state);
        let parent = dest.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        self.write_journal(tmp.as_file_mut())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(dest)
            .context("Hay una retirada anterior pendiente para este torrent.")?;
        Ok(())
    }

    fn write_journal(&self, target: impl Write) -> Result<()> {
        let mut writer = io::BufWriter::new(target);
        serde_json::to_writer(&mut writer, self)?;
        writer.flush()?;
        Ok(())
    }

    pub fn stage(&self) -> Result<()> {
        let expected = self.reviewed.as_deref().context(PREVIEW_CHANGED)?;
        let mut count = 0;
        self.visit_staged(|index, dir, name, staged| {
            let entry = if_present(dir.entry(name))?;
            ensure!(expected[index] == entry, PREVIEW_CHANGED);
            if let Some(entry) = entry {
                dir.rename(name, staged)?;
                // The name may have been replaced between inspection and rename.
                if dir.entry(staged).ok() != Some(entry) {
                    dir.rename(staged, name)?;
                    bail!(PREVIEW_CHANGED);
                }
                count += 1;
            }
            Ok(())
        })?;
        // A missing parent directory skips all its entries during the walk.
        ensure!(count == expected.iter().flatten().count(), PREVIEW_CHANGED);
        Ok(())
    }

    pub fn finish(&self, state: &Path, committed: bool) -> Result<()> {
        self.visit_staged(|index, dir, name, staged| {
            let expected = self.reviewed.as_ref().map(|files| &files[index]);
            if committed {
                dir.discard(staged, expected)?;
            } else if let Some(actual) = if_present(dir.entry(staged))? {
                // A writer may have extended the staged file through an open
                // handle. Restore that same object without overwriting a name.
                ensure!(
                    expected.is_none_or(|entry| entry.is_some_and(|file| file.id == actual.id)),
                    PREVIEW_CHANGED
                );
                dir.rename(staged, name)?;
            }
            Ok(())
        })?;
        if committed {
            // Only empty directories belonging to the manifest are eligible.
            let dirs: HashSet<_> = self
                .files
                .iter()
                .flat_map(|file| file.ancestors().skip(1))
                .collect();
            let mut dirs: Vec<_> = dirs.into_iter().collect();
            dirs.sort_unstable_by_key(|dir| std::cmp::Reverse(dir.components().count()));
            for relative in dirs {
                let dir = self.root.join(relative);
                if let Some(name) = dir.file_name()
                    && let Ok(parent) =
                        Directory::open(self.root.parent().unwrap(), dir.parent().unwrap())
                {
                    let _ = parent.remove_dir(name);
                }
            }
        }
        fs::remove_file(self.journal(state))?;
        Ok(())
    }
}

pub(crate) fn recover(state: &Path) -> Result<()> {
    let Some(journals) = if_present(fs::read_dir(state.join("removals")))? else {
        return Ok(());
    };
    let mut session = None;
    for item in journals {
        let path = item?.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        let plan: Removal = serde_json::from_reader(fs::File::open(&path)?)?;
        plan.validate()?;
        ensure!(
            plan.journal(state) == path,
            "Registro de retirada no válido."
        );
        if session.is_none() {
            session = Some(serde_json::from_reader::<_, serde_json::Value>(
                fs::File::open(state.join("session.json"))?,
            )?);
        }
        let rows = session.as_ref().unwrap()["torrents"]
            .as_object()
            .context("Formato de sesión desconocido.")?;
        let committed = !rows
            .values()
            .any(|r| r["info_hash"].as_str() == Some(&plan.hash));
        if let Err(error) = plan.finish(state, committed)
            && !committed
        {
            return Err(error).with_context(|| format!("No se pudieron restaurar los archivos de {}. Comprueba que la unidad está conectada y que los archivos están cerrados.",plan.root.display()));
        }
        // A locked file from an already removed transfer can wait for the next launch.
    }
    Ok(())
}

pub(crate) fn finish_pending(state: &Path, hash: &str, committed: bool) -> Result<bool> {
    ensure!(
        hash.len() == 40 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "Identificador de torrent no válido."
    );
    let path = state.join("removals").join(format!("{hash}.json"));
    let Some(file) = if_present(fs::File::open(&path))? else {
        return Ok(false);
    };
    let plan: Removal = serde_json::from_reader(file)?;
    plan.validate()?;
    ensure!(plan.hash == hash, "Registro de retirada no válido.");
    plan.finish(state, committed)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn cancelled_inventory_stops_even_when_parent_folders_are_missing() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir(&root)?;
        fs::write(root.join("kept.mkv"), b"movie")?;
        let plan = Removal::new(HASH.into(), root.clone(),
            ["absent/a", "absent/b", "kept.mkv"].map(PathBuf::from).into())?;
        let visits = std::cell::Cell::new(0);
        let error = plan.inventory(|| {
            visits.set(visits.get() + 1);
            visits.get() == 2
        }).unwrap_err();
        assert_eq!(error.downcast_ref::<io::Error>().unwrap().kind(), io::ErrorKind::Interrupted);
        assert_eq!(visits.get(), 2);
        assert_eq!(plan.inventory(|| false)?.into_iter().map(|file| file.map(|f| f.bytes)).collect::<Vec<_>>(), [None, None, Some(5)]);
        assert_eq!(fs::read(root.join("kept.mkv"))?, b"movie");
        Ok(())
    }

    #[test]
    fn confirmed_removal_detects_swapped_files_with_the_same_count_and_total() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir(&root)?;
        fs::write(root.join("one"), b"1")?;
        let mut plan = Removal::new(HASH.into(), root.clone(), vec!["one".into(), "two".into()])?;
        let preview = RemovalPreview::from_inventory(HASH.into(), root.clone(), plan.inventory(|| false));
        plan.prepare(tmp.path(), Some(&preview))?;
        fs::rename(root.join("one"), root.join("two"))?;
        assert!(plan.stage().is_err());
        plan.finish(tmp.path(), false)?;
        assert!(plan.prepare(tmp.path(), Some(&preview)).is_err());
        assert!(!plan.journal(tmp.path()).exists());
        assert_eq!(fs::read(root.join("two"))?, b"1");

        fs::remove_file(root.join("two"))?;
        let empty = RemovalPreview::from_inventory(HASH.into(), root, plan.inventory(|| false));
        assert_eq!(empty.file_count, Some(0));
        plan.prepare(tmp.path(), Some(&empty))?;
        plan.stage()?;
        plan.finish(tmp.path(), true)?;
        Ok(())
    }

    #[test]
    fn a_same_length_replacement_stops_staging_and_restores_the_first_file() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir(&root)?;
        let first = root.join("primero");
        let second = root.join("segundo");
        let backup = root.join("respaldo");
        fs::write(&first, b"111")?;
        fs::write(&second, b"222")?;
        let mut plan = Removal::new(
            HASH.into(), root.clone(), vec!["primero".into(), "segundo".into()],
        )?;
        let preview = RemovalPreview::from_inventory(
            HASH.into(), root, plan.inventory(|| false),
        );
        plan.prepare(tmp.path(), Some(&preview))?;
        fs::rename(&second, &backup)?;
        fs::write(&second, b"new")?;
        let error = plan.stage().unwrap_err();
        assert_eq!(error.root_cause().to_string(), PREVIEW_CHANGED);
        assert!(!first.exists(), "the first file should already be staged");
        plan.finish(tmp.path(), false)?;
        assert_eq!(fs::read(first)?, b"111");
        assert_eq!(fs::read(second)?, b"new");
        assert_eq!(fs::read(backup)?, b"222");
        assert!(!plan.journal(tmp.path()).exists());
        Ok(())
    }

    #[test]
    fn a_writer_can_finish_during_rollback_without_preventing_startup() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir(&root)?;
        let path = root.join("clip");
        let mut writer = fs::File::create(&path)?;
        writer.write_all(b"abc")?;
        let mut plan = Removal::new(HASH.into(), root.clone(), vec!["clip".into()])?;
        let preview = RemovalPreview::from_inventory(HASH.into(), root, plan.inventory(|| false));
        plan.prepare(tmp.path(), Some(&preview))?;
        plan.stage()?;
        writer.write_all(b"def")?;
        drop(writer);
        // Disposal requires the reviewed length. An interrupted removal
        // instead puts the original back with every byte the writer supplied.
        assert!(finish_pending(tmp.path(), HASH, true).is_err());
        fs::write(
            tmp.path().join("session.json"),
            serde_json::to_vec(&serde_json::json!({"torrents":{"7":{"info_hash":HASH}}}))?,
        )?;
        recover(tmp.path())?;
        assert_eq!(fs::read(path)?, b"abcdef");
        assert!(!plan.journal(tmp.path()).exists());
        Ok(())
    }

    #[test]
    fn pending_cleanup_never_consumes_a_replacement_or_an_unreviewed_file() -> Result<()> {
        for index in [0, 1] {
            let tmp = tempfile::tempdir()?;
            let root = tmp.path().join(HASH);
            fs::create_dir(&root)?;
            fs::write(root.join("one"), b"123")?;
            let mut plan = Removal::new(
                HASH.into(), root.clone(), vec!["one".into(), "absent".into()],
            )?;
            let preview = RemovalPreview::from_inventory(
                HASH.into(), root.clone(), plan.inventory(|| false),
            );
            assert!(serde_json::to_value(&preview)?.get("files").is_none());
            plan.prepare(tmp.path(), Some(&preview))?;
            plan.stage()?;
            let staged = root.join(format!(".rusttorrent-{}-{index}", plan.token.simple()));
            let original = root.join("original");
            if index == 0 {
                fs::rename(&staged, &original)?;
            }
            fs::write(&staged, b"new")?;
            // A restart loads the durable record without the original preview.
            fs::write(tmp.path().join("session.json"), br#"{"torrents":{}}"#)?;
            recover(tmp.path())?;
            for committed in [true, false] {
                let error = finish_pending(tmp.path(), HASH, committed).unwrap_err();
                assert_eq!(error.root_cause().to_string(), PREVIEW_CHANGED);
                assert_eq!(fs::read(&staged)?, b"new");
                assert!(plan.journal(tmp.path()).exists());
            }
            fs::rename(&staged, root.join("saved"))?;
            if index == 0 {
                fs::rename(&original, &staged)?;
            }
            assert!(finish_pending(tmp.path(), HASH, true)?);
            assert!(!staged.exists());
            assert_eq!(fs::read(root.join("saved"))?, b"new");
        }
        Ok(())
    }

    #[test]
    fn old_journals_still_restore_and_truncated_inventories_fail_closed() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir(&root)?;
        let mut plan = Removal::new(HASH.into(), root.clone(), vec!["clip".into()])?;
        let legacy = serde_json::to_vec(&plan)?;
        fs::write(root.join("clip"), b"video")?;
        plan.prepare(tmp.path(), None)?;
        plan.stage()?;
        let journal = plan.journal(tmp.path());
        let mut raw: serde_json::Value = serde_json::from_reader(fs::File::open(&journal)?)?;
        for malformed in [serde_json::json!([]), serde_json::Value::Null] {
            raw["reviewed"] = malformed;
            fs::write(&journal, serde_json::to_vec(&raw)?)?;
            assert!(finish_pending(tmp.path(), HASH, true).is_err());
        }
        fs::write(&journal, legacy)?;
        assert!(finish_pending(tmp.path(), HASH, false)?);
        assert_eq!(fs::read(root.join("clip"))?, b"video");
        Ok(())
    }

    #[test]
    fn large_journal_batches_writes_and_propagates_flush_errors() -> Result<()> {
        #[derive(Default)]
        struct Sink {
            bytes: Vec<u8>,
            writes: usize,
        }
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.writes += 1;
                self.bytes.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::StorageFull.into())
            }
        }
        let tmp = tempfile::tempdir()?;
        let files = (0..4096).map(|n| PathBuf::from(format!("Música/音声 {n}.wav"))).collect();
        let plan = Removal::new(HASH.into(), tmp.path().join(HASH), files)?;
        let mut sink = Sink::default();
        let err = plan.write_journal(&mut sink).unwrap_err();
        assert_eq!(err.downcast_ref::<io::Error>().unwrap().kind(), io::ErrorKind::StorageFull);
        assert_eq!(sink.bytes, serde_json::to_vec(&plan)?);
        assert!(sink.writes < plan.files.len() / 10, "{} writes", sink.writes);
        Ok(())
    }

    #[test]
    fn interrupted_removal_restores_or_finishes_only_its_manifest() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir_all(root.join("Disco 1"))?;
        fs::write(root.join("Disco 1/tema.wav"), b"audio")?;
        fs::write(root.join("leeme.txt"), b"notas personales")?;
        let state = tmp.path().join("sesion");
        fs::create_dir(&state)?;
        fs::write(
            state.join("session.json"),
            serde_json::to_vec(&serde_json::json!({"torrents":{"7":{"info_hash":HASH}}}))?,
        )?;
        let mut plan = Removal::new(
            HASH.into(),
            root.clone(),
            vec!["Disco 1/tema.wav".into(), "omitido.wav".into()],
        )?;
        assert_eq!(plan.inventory(|| false)?.into_iter().map(|file| file.map(|f| f.bytes)).collect::<Vec<_>>(), vec![Some(5), None]);
        plan.prepare(&state, None)?;
        plan.stage()?;
        assert!(!root.join("Disco 1/tema.wav").exists());
        recover(&state)?;
        assert_eq!(fs::read(root.join("Disco 1/tema.wav"))?, b"audio");
        plan.prepare(&state, None)?;
        plan.stage()?;
        fs::write(state.join("session.json"), br#"{"torrents":{}}"#)?;
        recover(&state)?;
        recover(&state)?;
        assert!(!root.join("Disco 1").exists());
        assert_eq!(fs::read(root.join("leeme.txt"))?, b"notas personales");
        assert!(Removal::new(HASH.into(), root, vec!["../ajeno".into()]).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_intermediate_symlink_cannot_select_external_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        let outside = tmp.path().join("externo");
        fs::create_dir(&root)?;
        fs::create_dir(&outside)?;
        fs::write(outside.join("pista.wav"), b"ajeno")?;
        std::os::unix::fs::symlink(&outside, root.join("Disco"))?;
        let mut plan = Removal::new(HASH.into(), root, vec!["Disco/pista.wav".into()])?;
        assert!(plan.prepare(tmp.path(), None).is_err());
        assert_eq!(fs::read(outside.join("pista.wav"))?, b"ajeno");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_inside_the_torrent_cannot_delete_external_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        let outside = tmp.path().join("externo");
        fs::create_dir(&root)?;
        fs::create_dir(&outside)?;
        fs::write(outside.join("pista.wav"), b"ajeno")?;
        let link = root.join("Disco");
        let system =
            std::env::var_os("SystemRoot").context("Directorio de Windows desconocido.")?;
        let shell = Path::new(&system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let setup = std::process::Command::new(shell)
            .args(["-NoProfile","-NonInteractive","-Command","$ErrorActionPreference='Stop'; $null=New-Item -ItemType Junction -Path $env:RT_TEST_JUNCTION -Target $env:RT_TEST_DIRECTORY"])
            .env("RT_TEST_JUNCTION", &link)
            .env("RT_TEST_DIRECTORY", &outside)
            .output()?;
        ensure!(
            setup.status.success(),
            "{}",
            String::from_utf8_lossy(&setup.stderr)
        );
        assert!(crate::engine::VerifiedFile::open(&root, Path::new("Disco/pista.wav"), 5, Some(5)).is_err());
        assert!(crate::engine::VerifiedFile::open(&link, Path::new("pista.wav"), 5, Some(5)).is_err());
        let mut plan = Removal::new(HASH.into(), root, vec!["Disco/pista.wav".into()])?;
        assert!(plan.prepare(tmp.path(), None).is_err());
        assert_eq!(fs::read(outside.join("pista.wav"))?, b"ajeno");
        fs::remove_dir(link)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn locked_file_allows_restoring_files_already_staged() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(HASH);
        fs::create_dir(&root)?;
        fs::write(root.join("primero"), b"uno")?;
        fs::write(root.join("segundo"), b"dos")?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(root.join("segundo"))?;
        let mut plan = Removal::new(
            HASH.into(),
            root.clone(),
            vec!["primero".into(), "segundo".into()],
        )?;
        plan.prepare(tmp.path(), None)?;
        assert!(plan.stage().is_err());
        plan.finish(tmp.path(), false)?;
        assert_eq!(fs::read(root.join("primero"))?, b"uno");
        drop(lock);
        assert_eq!(fs::read(root.join("segundo"))?, b"dos");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn explicit_removal_checks_hash_rolls_back_on_failed_commit_and_keeps_unrelated_files()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("sesion");
        let output = temp.path().join("salida");
        let mut bytes =
            b"d4:infod6:lengthi5e4:name10:sample.wav12:piece lengthi16384e6:pieces20:".to_vec();
        bytes.extend([
            0xaa, 0xf4, 0xc6, 0x1d, 0xdc, 0xc5, 0xe8, 0xa2, 0xda, 0xbe, 0xde, 0x0f, 0x3b, 0x48,
            0x2c, 0xd9, 0xae, 0xa9, 0x43, 0x4d,
        ]);
        bytes.extend(b"ee");
        let hash = librqbit::torrent_from_bytes(&bytes)?.info_hash.as_string();
        let folder = output.join(&hash);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("sample.wav"), b"hello")?;
        fs::write(folder.join("notas.txt"), b"conservar")?;
        let engine = Engine::new(output.clone(), state.clone(), false).await?;
        let id = engine.add_bytes(bytes.clone()).await?;
        let preview = engine.removal_preview(id).await?;
        assert_eq!(preview.file_count, Some(1));
        assert_eq!(preview.file_bytes, Some(5));
        assert!(engine.remove_confirmed(id, true, None).await.is_err());
        assert!(
            engine
                .remove_confirmed(id, true, Some(HASH.into()))
                .await
                .is_err()
        );
        engine
            .remove_confirmed(id, false, Some(hash.clone()))
            .await?;
        assert_eq!(fs::read(folder.join("sample.wav"))?, b"hello");
        let id = engine.add_bytes(bytes).await?;
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            while engine.list()[0].state != "complete" {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await?;
        fs::create_dir(state.join("session.json.tmp"))?;
        assert!(
            engine
                .remove_confirmed(id, true, Some(hash.clone()))
                .await
                .is_err()
        );
        assert_eq!(engine.list().len(), 1);
        assert_eq!(fs::read(folder.join("sample.wav"))?, b"hello");
        fs::remove_dir(state.join("session.json.tmp"))?;
        engine.remove_confirmed(id, true, Some(hash)).await?;
        assert!(!folder.join("sample.wav").exists());
        assert_eq!(fs::read(folder.join("notas.txt"))?, b"conservar");
        engine.stop().await;
        drop(engine);
        let reopened = Engine::new(output, state, false).await?;
        assert!(reopened.list().is_empty());
        reopened.stop().await;
        Ok(())
    }
}
