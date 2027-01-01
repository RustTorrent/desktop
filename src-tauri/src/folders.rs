use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::engine::reject_existing_link;
use crate::startup::MoveProgress;

#[cfg(windows)]
mod background_json;
#[cfg(windows)]
pub(crate) use background_json::{write_background_json, write_checked_background_json};
#[cfg(not(windows))]
pub(crate) use write_json as write_background_json;
mod relink;
mod transfer;
#[cfg(target_os = "linux")]
pub(crate) use transfer::open_manifest_input;

#[cfg(windows)]
pub(crate) fn unchanged_directory(path: &Path) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    let resolved = dunce::canonicalize(path)?;
    if path == resolved {
        return Ok(true);
    }
    // A DOS spelling changes component names, never the drive, depth or
    // directory structure. Reject redirection even above the torrent root.
    // Opening the named entries requires no permission to list their parents.
    if path.ancestors().last() != resolved.ancestors().last()
        || path.components().count() != resolved.components().count()
    {
        return Ok(false);
    }
    for (spelling, actual) in path.ancestors().zip(resolved.ancestors()) {
        if fs::symlink_metadata(spelling)?.file_attributes() & 0x400 != 0
            || (spelling.file_name() != actual.file_name()
                && dunce::canonicalize(spelling)? != actual)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(windows)]
pub(crate) fn pin_directories(anchor: &Path, path: &Path) -> std::io::Result<Vec<fs::File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    if !anchor.is_absolute()
        || !path.starts_with(anchor)
        || path.components().any(|c| c == std::path::Component::ParentDir)
        || !unchanged_directory(anchor)?
    {
        return Err(std::io::Error::other(
            "La ubicación de la carpeta de descarga ha cambiado.",
        ));
    }
    let ancestors: Vec<_> = path
        .ancestors()
        .take_while(|dir| dir.starts_with(anchor))
        .collect();
    let mut guards = Vec::with_capacity(ancestors.len());
    for dir in ancestors.into_iter().rev() {
        let file = fs::OpenOptions::new()
            .access_mode(0x81) // FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES participates in share checks
            .share_mode(1 | 2) // allow reads/writes; prevent renaming or deletion
            .custom_flags(0x02000000 | 0x00200000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            .open(dir)?;
        let metadata = file.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
            return Err(std::io::Error::other(format!(
                "La carpeta ha cambiado o contiene un enlace: {}",
                dir.display()
            )));
        }
        guards.push(file);
    }
    Ok(guards)
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Preferences {
    default_folder: Option<PathBuf>,
    #[serde(default)]
    moves: BTreeMap<String, PendingMove>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    relinks: BTreeMap<String, relink::PendingRelink>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    guarded_originals: BTreeMap<String, relink::OriginalFolder>,
    // Rebuilt from the move receipts and verified destination markers on startup.
    #[serde(skip)]
    recovery_folders: BTreeMap<String, PathBuf>,
}

#[derive(Clone, Deserialize, Serialize)]
struct PendingMove {
    source: PathBuf,
    destination: PathBuf,
    token: Uuid,
    // Older requests were recorded before the review captured directory IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locations: Option<MoveLocations>,
    #[serde(default)]
    cross_volume: bool,
    #[serde(skip)]
    error: Option<String>,
}

enum FolderChange {
    Schedule(PendingMove),
    Cancel(Uuid),
    Forget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RelinkMode {
    UseFolder,
    RestoreOriginal,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderStatus {
    pub path: PathBuf,
    #[serde(skip)]
    pub(crate) pending_token: Option<Uuid>,
    pub pending_path: Option<PathBuf>,
    pub pending_relink: Option<RelinkMode>,
    pub move_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_folder: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub(crate) struct MovePreview {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub locations: MoveLocations,
    pub files: Arc<[(PathBuf, u64)]>,
    pub bytes: u64,
    pub cross_volume: bool,
    pub available: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct MoveLocations {
    source: (u64, u64),
    destination_root: (u64, u64),
}

impl MoveLocations {
    fn read(source: &Path, root: &Path) -> Result<Self> {
        Ok(Self {
            source: crate::engine::directory_identity(source)?,
            destination_root: crate::engine::directory_identity(root)?,
        })
    }
}

impl MovePreview {
    pub(crate) fn check_source_identity(&self, expected: Option<(u64, u64)>) -> Result<()> {
        ensure!(expected.is_none_or(|id| id == self.locations.source),
            "La carpeta elegida ha cambiado. Vuelve a seleccionarla.");
        Ok(())
    }

    pub(crate) fn inspect(
        hash: &str, folder: &Path, root: &Path, files: &[PathBuf],
    ) -> Result<Self> {
        reject_existing_link(folder)?;
        let source = existing_root(folder)?;
        let root = existing_root(root)?;
        let destination = root.join(hash);
        ensure!(source != destination, "La descarga ya está en esa carpeta.");
        ensure!(!root.starts_with(&source), "El destino está dentro de la propia descarga.");
        validate_move_target(hash, &source, &destination)?;
        let locations = MoveLocations::read(&source, &root)?;
        let inventory = transfer::source_inventory(&source, files, None)?;
        let bytes = inventory.total();
        let files = inventory.files.into_iter().collect::<Vec<_>>().into();
        let source_parent = source.parent().context("Origen sin carpeta superior")?;
        let cross_volume = transfer::different_volume(source_parent, &root)?;
        let available = fs2::available_space(&root).ok();
        ensure!(MoveLocations::read(&source, &root)? == locations, "La carpeta elegida ha cambiado. Vuelve a seleccionarla.");
        Ok(Self { source, destination, locations, files, bytes, cross_volume, available })
    }

    pub(crate) fn shortfall(&self) -> Option<u64> {
        let available = self.available?;
        (self.cross_volume && self.bytes > available).then(|| self.bytes - available)
    }

    fn validate_review(&self, reviewed: &Self, allow_tight_space: bool) -> Result<()> {
        ensure!(self.locations == reviewed.locations, "La carpeta elegida ha cambiado. Vuelve a seleccionarla.");
        ensure!(
            self.source == reviewed.source
                && self.destination == reviewed.destination
                && self.cross_volume == reviewed.cross_volume
                && self.bytes == reviewed.bytes
                && self.files == reviewed.files,
            "El contenido de la descarga cambió. Vuelve a revisar el traslado."
        );
        ensure!(
            self.shortfall().is_none() || (allow_tight_space && reviewed.shortfall().is_some()),
            "El espacio disponible ha cambiado. Vuelve a revisar el traslado."
        );
        Ok(())
    }
}

pub struct Folders {
    factory_default: PathBuf,
    preferences_file: PathBuf,
    preferences: Mutex<Preferences>,
    applied_relinks: BTreeMap<String, crate::engine::VerifiedRelink>,
}

fn stage_json(path: &Path, value: &impl Serialize) -> Result<tempfile::NamedTempFile> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("Ruta incompleta")?)?;
    serde_json::to_writer(tmp.as_file_mut(), value)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

#[cfg(windows)]
fn replace_json(scratch: &Path, path: &Path) -> std::io::Result<()> {
    windows_rename(scratch, path, 0x1 | 0x8) // REPLACE_EXISTING | WRITE_THROUGH
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let tmp = stage_json(path, value)?;
    #[cfg(windows)]
    replace_json(&tmp.into_temp_path(), path)?;
    #[cfg(not(windows))]
    tmp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn existing_root(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute(),
        "Elige una carpeta con una ruta absoluta."
    );
    let resolved = dunce::canonicalize(path).with_context(|| {
        format!(
            "La carpeta no está disponible. Comprueba la unidad de {}.",
            path.display()
        )
    })?;
    ensure!(resolved.is_dir(), "El destino debe ser una carpeta.");
    ensure!(
        resolved.to_str().is_some(),
        "La ruta elegida no se puede guardar."
    );
    Ok(resolved)
}

impl Folders {
    #[cfg(test)]
    pub fn load(factory_default: PathBuf, session_dir: &Path) -> Result<Self> {
        Self::load_with_progress(factory_default, session_dir, &MoveProgress::default())
    }

    pub fn load_with_progress(
        factory_default: PathBuf,
        session_dir: &Path,
        progress: &MoveProgress,
    ) -> Result<Self> {
        fs::create_dir_all(session_dir)?;
        let preferences_file = session_dir.join("folders.json");
        let mut preferences: Preferences = match fs::File::open(&preferences_file) {
            Ok(file) => serde_json::from_reader(file)
                .context("No se pudieron leer las preferencias de carpetas")?,
            Err(error) if error.kind() == ErrorKind::NotFound => Preferences::default(),
            Err(error) => return Err(error.into()),
        };
        // The session lock is already held, and librqbit has not opened any data files.
        // Apply moves here so an active reader or writer never observes half a relocation.
        let mut completed = Vec::new();
        preferences.recovery_folders = transfer::collect_cancelled(session_dir, &preferences.moves);
        for (hash, request) in &mut preferences.moves {
            progress.check_cancelled()?;
            let result = apply_move(session_dir, hash, request, progress);
            progress.finish();
            match result {
                Ok(()) => completed.push(hash.clone()),
                Err(error) => {
                    let message = if let Some(saved) = error.downcast_ref::<transfer::RecoveryCopy>() {
                        preferences.recovery_folders.insert(hash.clone(), saved.path.clone());
                        "Faltaba un archivo en el origen. Mueve la carpeta de recuperación a un lugar seguro antes de reintentar el traslado.".to_owned()
                    } else {
                        format!("{error:#}")
                    };
                    if !error.is::<crate::startup::MoveCancelled>() {
                        crate::diagnostics::move_failed();
                    }
                    if request.cross_volume {
                        // Never let session restoration create empty files where the saved
                        // bitfield still describes the original, temporarily renamed tree.
                        transfer::require_restorable(session_dir, hash, request)?;
                    } else if request.owns_marker(&request.destination) && !request.source.exists()
                    {
                        // If committing the session and rolling back both failed, restoring the
                        // old path would create empty files over the old session's bitfield.
                        bail!(
                            "No se pudo completar el traslado a {}. Comprueba que la unidad de la biblioteca permite escribir y vuelve a abrir RustTorrent. {error:#}",
                            request.destination.display()
                        );
                    }
                    progress.check_cancelled()?;
                    request.error = Some(message);
                }
            }
        }
        let (relinks_changed, applied_relinks) = relink::apply_pending(session_dir, &mut preferences, progress)?;
        if relinks_changed || !completed.is_empty() {
            for hash in completed {
                preferences.moves.remove(&hash);
                preferences.guarded_originals.remove(&hash);
            }
            // Transfers have already committed. A journal left by a read-only
            // preferences file can be replayed safely on the next launch.
            let _ = write_json(&preferences_file, &preferences);
        }
        Ok(Self {
            factory_default,
            preferences_file,
            preferences: Mutex::new(preferences),
            applied_relinks,
        })
    }

    fn update(&self, edit: impl FnOnce(&mut Preferences) -> Result<()>) -> Result<()> {
        let mut state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        edit(&mut next)?;
        write_json(&self.preferences_file, &next)
            .context("No se pudo guardar la preferencia de carpeta")?;
        *state = next;
        Ok(())
    }

    pub fn default_folder(&self) -> PathBuf {
        let state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        state
            .default_folder
            .clone()
            .unwrap_or_else(|| self.factory_default.clone())
    }

    pub fn root_for_add(&self, selected: Option<PathBuf>) -> Result<PathBuf> {
        let root = selected.unwrap_or_else(|| self.default_folder());
        if root == self.factory_default {
            fs::create_dir_all(&root)
                .with_context(|| format!("No se pudo crear {}.", root.display()))?;
        }
        existing_root(&root)
    }

    pub fn set_default(&self, root: PathBuf) -> Result<()> {
        let root = if root == self.factory_default {
            None
        } else {
            let root = self.root_for_add(Some(root))?;
            tempfile::NamedTempFile::new_in(&root)
                .context("No se puede escribir en la carpeta elegida")?;
            Some(root)
        };
        self.update(|preferences| {
            preferences.default_folder = root;
            Ok(())
        })
    }

    pub fn status(&self, hash: &str, path: &Path) -> FolderStatus {
        let preferences = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        let pending = preferences.moves.get(hash);
        let relink = preferences.relinks.get(hash);
        FolderStatus {
            path: path.into(),
            pending_token: pending.map(|request| request.token).or_else(|| relink.map(|request| request.token)),
            pending_path: pending.map(|request| request.destination.clone())
                .or_else(|| relink.map(|request| request.next_path().to_owned())),
            pending_relink: relink.map(|request| request.mode()),
            move_error: pending.and_then(|request| request.error.clone())
                .or_else(|| relink.and_then(|request| request.error.clone())),
            recovery_folder: preferences.recovery_folders.get(hash).cloned(),
        }
    }

    pub(crate) fn recovery_folder(&self, hash: &str, expected: &Path) -> Result<PathBuf> {
        {
            let state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(state.recovery_folders.get(hash).map(PathBuf::as_path) == Some(expected),
                "La carpeta de recuperación ha cambiado.");
        }
        transfer::checked_recovery_folder(self.preferences_file.parent().unwrap(), hash, expected)
    }

    #[cfg(test)]
    pub fn cancel(&self, hash: &str) -> Result<()> {
        if let Some(token) = self.status(hash, Path::new("")).pending_token {
            self.cancel_reviewed(hash, token)?;
        }
        Ok(())
    }

    pub(crate) fn cancel_reviewed(&self, hash: &str, token: Uuid) -> Result<()> {
        self.change_request(hash, FolderChange::Cancel(token))
    }

    pub(crate) fn forget(&self, hash: &str) -> Result<()> {
        self.change_request(hash, FolderChange::Forget)
    }

    fn change_request(&self, hash: &str, change: FolderChange) -> Result<()> {
        let session = self.preferences_file.parent().unwrap();
        let mut state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
        let old = state.moves.get(hash).cloned();
        let has_relink = state.relinks.contains_key(hash);
        if let FolderChange::Cancel(token) = &change {
            let current = old.as_ref().map(|request| request.token).or_else(|| state.relinks.get(hash).map(|request| request.token));
            ensure!(current == Some(*token), "Este cambio de carpeta ya no está pendiente.");
        }
        let forget_original = matches!(change, FolderChange::Forget) && state.guarded_originals.contains_key(hash);
        let scheduling = matches!(change, FolderChange::Schedule(_));
        ensure!(!scheduling || !has_relink, "Ya hay un cambio de ubicación pendiente.");
        if old.is_none() && !scheduling && !has_relink && !forget_original {
            return Ok(());
        }
        if let Some(old) = &old
            && old.cross_volume
        {
            transfer::allow_cancellation(session, hash, old)?;
        }
        let mut next = state.clone();
        if forget_original {
            next.guarded_originals.remove(hash);
        }
        match change {
            FolderChange::Schedule(request) => {
                next.moves.insert(hash.to_owned(), request);
            }
            FolderChange::Cancel(_) if next.relinks.get(hash).is_some_and(|request| request.applied) => {
                // The live engine already loaded this session path but could not open it.
                // Roll back before its next restore, while no process owns the library.
                next.relinks.get_mut(hash).unwrap().request_rollback();
            }
            FolderChange::Cancel(_) | FolderChange::Forget => {
                next.moves.remove(hash);
                next.relinks.remove(hash);
            }
        }
        write_json(&self.preferences_file, &next)
            .context("No se pudo guardar la preferencia de carpeta")?;
        *state = next;
        drop(state);
        if let Some(old) = &old
            && old.cross_volume
        {
            // A disconnected destination can be cleaned upon its next return.
            if let Some((hash, path)) = transfer::collect_one_cancelled(session, old.token) {
                let mut state = self.preferences.lock().unwrap_or_else(|e| e.into_inner());
                state.recovery_folders.insert(hash, path);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn schedule(
        &self,
        hash: &str,
        folder: &Path,
        root: &Path,
        files: &[PathBuf],
    ) -> Result<()> {
        self.schedule_reviewed(hash, folder, root, files, None)
    }

    pub(crate) fn schedule_reviewed(
        &self,
        hash: &str,
        folder: &Path,
        root: &Path,
        files: &[PathBuf],
        reviewed: Option<(&MovePreview, bool)>,
    ) -> Result<()> {
        if reviewed.is_some() {
            ensure!(self.status(hash, folder).pending_path.is_none(), "Ya hay un traslado pendiente para esta descarga.");
        }
        let mut current = MovePreview::inspect(hash, folder, root, files)?;
        let root = current.destination.parent().context("Destino incompleto")?;
        // Start at the destination so even a full source drive can schedule a copy.
        let probe = tempfile::Builder::new()
            .prefix(".rusttorrent-")
            .tempdir_in(root)?;
        let source_root = current
            .source
            .parent()
            .context("Origen sin carpeta superior")?;
        let from = probe.path();
        let candidate = source_root.join(from.file_name().unwrap());
        match rename_directory(from, &candidate) {
            Ok(()) => {
                let _ = probe.keep();
                fs::remove_dir(candidate)?;
                current.cross_volume = false;
            }
            Err(error) if error.kind() == ErrorKind::CrossesDevices || current.cross_volume => {
                current.cross_volume = true;
            }
            Err(error) => {
                return Err(error)
                    .context("Comprueba los permisos de las carpetas de origen y destino.");
            }
        }
        if let Some((seen, allow_tight_space)) = reviewed {
            current.validate_review(seen, allow_tight_space)?;
        }
        let request = PendingMove {
            source: current.source,
            destination: current.destination,
            locations: Some(current.locations),
            token: Uuid::new_v4(),
            cross_volume: current.cross_volume,
            error: None,
        };
        self.change_request(hash, FolderChange::Schedule(request))
    }
}

#[cfg(target_os = "linux")]
fn rename_directory(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(windows)]
fn rename_directory(from: &Path, to: &Path) -> std::io::Result<()> {
    // Same-volume rename, without replacement or implicit copying.
    windows_rename(from, to, 0x8) // MOVEFILE_WRITE_THROUGH
}

#[cfg(windows)]
fn windows_rename(from: &Path, to: &Path, flags: u32) -> std::io::Result<()> {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        let leaf = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let absolute = fs::canonicalize(parent)?.join(leaf);
        Ok(absolute.as_os_str().encode_wide().chain([0]).collect())
    };
    let from = wide(from)?;
    let to = wide(to)?;
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn validate_move_target(hash: &str, source: &Path, destination: &Path) -> Result<()> {
    ensure!(
        source.file_name().and_then(|v| v.to_str()) == Some(hash)
            && destination.file_name().and_then(|v| v.to_str()) == Some(hash),
        "La ubicación guardada no pertenece a esta descarga."
    );
    let root = destination.parent().context("Destino incompleto")?;
    ensure!(existing_root(root)? == root, "La carpeta de destino ha cambiado.");
    ensure!(!root.starts_with(source), "Elige un destino fuera de la descarga.");
    reject_existing_link(destination)?;
    ensure!(
        !destination.try_exists()?,
        "Ya existe una carpeta con esta descarga en el destino."
    );
    Ok(())
}

impl PendingMove {
    fn check_destination_root(&self) -> Result<()> {
        if let Some(locations) = self.locations {
            let root = self.destination.parent().context("Destino sin carpeta superior")?;
            ensure!(crate::engine::directory_identity(root)? == locations.destination_root,
                "La ubicación de la descarga cambió después de programar el traslado.");
        }
        Ok(())
    }

    fn check_original_folder(&self, path: &Path) -> Result<()> {
        if let Some(locations) = self.locations {
            ensure!(crate::engine::directory_identity(path)? == locations.source,
                "La ubicación de la descarga cambió después de programar el traslado.");
        }
        Ok(())
    }

    fn marker(&self) -> String {
        format!(".rusttorrent-move-{}", self.token)
    }

    fn check_contents(&self, files: &[PathBuf]) -> Result<()> {
        ensure!(
            existing_root(&self.source)? == self.source,
            "La carpeta de origen ha cambiado."
        );
        let marker = self.owns_marker(&self.source).then(|| std::ffi::OsString::from(self.marker()));
        transfer::source_inventory(&self.source, files, marker.as_deref())?;
        Ok(())
    }

    fn owns_marker(&self, directory: &Path) -> bool {
        let path = directory.join(self.marker());
        reject_existing_link(&path).is_ok()
            && fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() == 36)
            && fs::read_to_string(path).is_ok_and(|value| value == self.token.to_string())
    }

    fn clear_marker(&self, directory: &Path) -> Result<()> {
        if self.owns_marker(directory) {
            fs::remove_file(directory.join(self.marker()))?;
        }
        Ok(())
    }
}

// Only touch the output_folder field, preserving session IDs, bitfields, pauses,
// tracker metadata, and fields from later versions of the persistence format.
fn apply_move(
    session_dir: &Path,
    hash: &str,
    request: &PendingMove,
    progress: &MoveProgress,
) -> Result<()> {
    ensure!(
        hash.len() == 40 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "Identificador de descarga no válido."
    );
    let session_path = session_dir.join("session.json");
    let mut session: serde_json::Value = serde_json::from_reader(fs::File::open(&session_path)?)?;
    let entries = session["torrents"]
        .as_object_mut()
        .context("Formato de biblioteca desconocido.")?;
    let Some(row) = entries
        .values_mut()
        .find(|row| row["info_hash"].as_str() == Some(hash))
    else {
        return Ok(()); // A removed torrent cannot acquire a stale move on later reimport.
    };
    let current = Path::new(
        row["output_folder"]
            .as_str()
            .context("Descarga sin ubicación.")?,
    );
    if request.cross_volume {
        let committed = current == request.destination;
        ensure!(
            committed
                || current == request.source
                || dunce::canonicalize(current).is_ok_and(|p| p == request.source),
            "La ubicación de la descarga cambió después de programar el traslado."
        );
        if committed {
            return transfer::finish_committed(session_dir, hash, request, progress);
        }
        row["output_folder"] = serde_json::to_value(&request.destination)?;
        return transfer::copy_and_commit(session_dir, hash, request, progress, || {
            write_json(&session_path, &session)
        });
    }
    if current == request.destination {
        if request.owns_marker(&request.destination) {
            request.check_destination_root()?;
            request.check_original_folder(&request.destination)?;
            let _ = request.clear_marker(&request.destination);
        }
        return Ok(());
    }
    ensure!(
        current == request.source
            || dunce::canonicalize(current).is_ok_and(|p| p == request.source),
        "La ubicación de la descarga cambió después de programar el traslado."
    );
    request.check_destination_root()?;
    if !request.owns_marker(&request.destination) || request.source.try_exists()? {
        validate_move_target(hash, &request.source, &request.destination)?;
        request.check_original_folder(&request.source)?;
        let bytes = fs::read(session_dir.join(format!("{hash}.torrent")))
            .context("No se pudo leer el índice de archivos del torrent")?;
        let torrent = librqbit::torrent_from_bytes(&bytes)?;
        ensure!(
            torrent.info_hash.as_string() == hash,
            "El índice no corresponde a esta descarga."
        );
        let info = torrent.info.data.validate()?;
        let files = info
            .iter_file_details()
            .filter(|file| !file.attrs().padding)
            .map(|file| file.filename.to_pathbuf())
            .collect::<Vec<_>>();
        request.check_contents(&files)?;
        if !request.owns_marker(&request.source) {
            let mut marker = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(request.source.join(request.marker()))?;
            marker.write_all(request.token.to_string().as_bytes())?;
            marker.sync_all()?;
        }
        if let Err(error) = rename_directory(&request.source, &request.destination) {
            request.clear_marker(&request.source)?;
            return Err(error).context(
                "No se pudo mover la carpeta. Comprueba la unidad y cierra los archivos abiertos",
            );
        }
    }
    // A crash can leave the original directory under its destination name.
    request.check_original_folder(&request.destination)?;
    row["output_folder"] = serde_json::to_value(&request.destination)?;
    if let Err(error) = write_json(&session_path, &session) {
        rename_directory(&request.destination, &request.source)
            .context("No se pudo restaurar la carpeta de origen")?;
        request.clear_marker(&request.source)?;
        return Err(error).context("No se pudo guardar la nueva ubicación");
    }
    // The session already points to the new location even if an external
    // indexer briefly holds the tiny marker file open.
    let _ = request.clear_marker(&request.destination);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_dos_alias_can_pin_the_same_directory_and_its_children() -> Result<()> {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
        };
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetShortPathNameW(path: *const u16, output: *mut u16, capacity: u32) -> u32;
        }
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Carpeta con nombre largo");
        fs::create_dir_all(root.join("Disco"))?;
        let canonical = dunce::canonicalize(&root)?;
        let input: Vec<_> = canonical.as_os_str().encode_wide().chain([0]).collect();
        let mut output = vec![0u16; 32_768];
        let len = unsafe {
            GetShortPathNameW(input.as_ptr(), output.as_mut_ptr(), output.len() as u32)
        };
        if len == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!((len as usize) < output.len());
        // On filesystems with DOS name generation disabled Win32 returns the
        // original spelling. The same test exercises real aliases on NTFS CI.
        let alias = PathBuf::from(OsString::from_wide(&output[..len as usize]));
        assert_eq!(dunce::canonicalize(&alias)?, canonical);
        let guards = pin_directories(&alias, &alias.join("Disco"))?;
        assert!(fs::rename(root.join("Disco"), root.join("otra")).is_err());
        assert!(pin_directories(&alias, &alias.join("..")).is_err());
        drop(guards);
        fs::rename(root.join("Disco"), root.join("otra"))?;
        Ok(())
    }

    #[test]
    fn interrupted_rename_commits_once_without_touching_other_session_fields() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let hash = "cb1c32dd677ce128247150a6a22e77c387bf542d";
        let source = root.join("original").join(hash);
        let destination = root.join("nuevo").join(hash);
        fs::create_dir_all(&destination)?;
        let request = PendingMove {
            source: source.clone(),
            destination: destination.clone(),
            locations: None,
            token: Uuid::new_v4(),
            cross_volume: false,
            error: None,
        };
        fs::write(
            destination.join(request.marker()),
            request.token.to_string(),
        )?;
        fs::write(destination.join("capítulo.mp4"), b"keep")?;
        let another = serde_json::json!({"info_hash": "0000000000000000000000000000000000000000", "opaque": [11, 12]});
        let initial = serde_json::json!({"torrents": {
            "4": {"info_hash": hash, "output_folder": source, "only_files": [3], "is_paused": true,
                "trackers": ["http://localhost/announce"], "tracker_override": true},
            "8": another.clone()
        }});
        let session_path = root.join("session.json");
        write_json(&session_path, &initial)?;
        apply_move(root, hash, &request, &MoveProgress::default())?;
        apply_move(root, hash, &request, &MoveProgress::default())?;
        let new: serde_json::Value = serde_json::from_reader(fs::File::open(session_path)?)?;
        let mut expected = initial;
        expected["torrents"]["4"]["output_folder"] = serde_json::to_value(&destination)?;
        assert_eq!(new, expected);
        assert!(!destination.join(request.marker()).exists());
        assert_eq!(fs::read(destination.join("capítulo.mp4"))?, b"keep");
        Ok(())
    }
}
