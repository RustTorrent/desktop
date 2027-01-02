use std::{
    any::TypeId,
    collections::{BTreeMap, HashSet},
    fs,
    io::ErrorKind,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::{AtomicU64, Ordering}},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions,
    ManagedTorrent, ManagedTorrentShared, Session, SessionOptions, SessionPersistenceConfig,
    TorrentMetadata, TorrentStatsState,
    storage::{
        BoxStorageFactory, StorageFactory, StorageFactoryExt,
        filesystem::{FilesystemStorage, FilesystemStorageFactory},
    },
};
use serde::Serialize;
use tokio::sync::{Mutex, OnceCell};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::folders::{FolderStatus, Folders, MovePreview, existing_root};
use crate::removal::{GroupRemovalResult, PREVIEW_CHANGED, Removal, RemovalPreview};
use crate::stream::MediaServer;
use crate::trackers::{TrackerList, parse_selection};
pub use librqbit::file_info::FilePriority;
mod duplicate;
pub(crate) mod file_finder;
pub(crate) use duplicate::DuplicateImport;
mod metainfo_recovery;
pub(crate) use metainfo_recovery::MissingMetainfo;
mod traffic;
pub(crate) use traffic::{TrafficSample, TrafficSnapshot};
mod transfer_limits;
pub(crate) use transfer_limits::TransferLimitEdit;
pub(crate) mod health;
pub(crate) mod magnet_progress;
pub(crate) mod pieces;
pub(crate) mod create;
pub(crate) mod seed;
pub(crate) mod share;
pub(crate) mod scenes;
mod disk_failure;
pub(crate) use disk_failure::DiskFullIncident;
mod playback_storage;
pub(crate) use playback_storage::PlaybackStorageContext;
mod recover_files;
mod removal_inventory;
pub(crate) const REMOVAL_SCAN_LIMIT: usize = 3;
mod relink;
pub(crate) use relink::{VerifiedRelink, validate_relink_candidate_with};
#[cfg(test)]
pub(crate) use relink::validate_relink_candidate;
mod recheck_storage;
pub(crate) mod import_space;
pub(crate) mod resume_space;
pub(crate) use recheck_storage::{available_at_root, directory_identity, exact_volume_space};
pub(crate) use librqbit::{LocalCheckControl, LocalCheckState, RecheckFileChange, RecheckResult};
mod subtitles;
pub(crate) use subtitles::{MAX_SUBTITLE_BYTES, SubtitleAvailability, SubtitleDownloadState, SubtitleProgress, SubtitleSnapshot, subtitle_path};
mod queue;
pub(crate) use queue::{PlaybackQueueContext, QueueMove, QueuePromotion, SelectionBudget};

#[cfg(windows)]
mod reveal;
#[cfg(windows)]
pub(crate) use reveal::VerifiedFile;
#[cfg(test)]
mod retry_tests;
#[cfg(test)]
mod metainfo_storage_tests;
#[cfg(test)]
mod metainfo_restore_tests;
#[cfg(test)]
mod paused_import_tests;
#[cfg(test)]
mod manual_recheck_tests;
#[cfg(test)]
mod folder_recovery_tests;
#[cfg(test)]
mod scan_control_tests;
#[cfg(test)]
mod removal_tests;
#[cfg(test)]
mod playback_tests;
#[cfg(test)]
mod priority_tests;
#[cfg(test)]
mod upload_limit_tests;
#[cfg(test)]
mod payload_tests;
#[cfg(test)]
mod share_target_tests;
#[cfg(test)]
mod queue_tests;
#[cfg(test)]
mod transfer_action_tests;

pub const MAX_TORRENT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_MAGNET_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct TransferTarget {
    pub(crate) id: usize,
    pub(crate) hash: String,
    pub(crate) source: Weak<ManagedTorrent>,
}

impl PartialEq for TransferTarget {
    fn eq(&self, other: &Self) -> bool {
        self.same_instance(other)
    }
}

impl TransferTarget {
    pub(crate) fn from_handle(handle: &Arc<ManagedTorrent>) -> Self {
        Self { id: handle.id(), hash: handle.info_hash().as_string(), source: Arc::downgrade(handle) }
    }

    pub(crate) fn resolve(&self, engine: &Engine) -> Result<Arc<ManagedTorrent>> {
        let current = engine.checked_handle(self.id, &self.hash)?;
        ensure!(self.source.ptr_eq(&Arc::downgrade(&current)),
            "La descarga seleccionada ha cambiado. Vuelve a abrir sus opciones.");
        Ok(current)
    }

    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        self.id == other.id && self.hash == other.hash && self.source.ptr_eq(&other.source)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MediaKind {
    Audio,
    Video,
}

fn file_mime(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "hevc" | "h265" | "265" => "video/h265",
        "avc" | "264" => "video/h264",
        "ape" => "audio/x-ape",
        "wv" => "audio/x-wavpack",
        _ => mime_guess::from_path(path).first_raw().unwrap_or("application/octet-stream"),
    }
}

impl MediaKind {
    fn from_mime(mime: &str) -> Option<Self> {
        if mime.starts_with("audio/") {
            Some(Self::Audio)
        } else if mime.starts_with("video/") || matches!(mime, "application/ogg" | "application/mxf") {
            Some(Self::Video)
        } else {
            None
        }
    }
}

pub(crate) fn media_kind(path: &Path) -> Option<MediaKind> {
    MediaKind::from_mime(file_mime(path))
}

pub(crate) struct ImportResult {
    pub id: usize,
    pub created: bool,
}

pub(crate) enum ImportAttempt {
    Added(ImportResult),
    ReviewSpace(import_space::Destination),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TransferAction {
    Pause,
    Resume,
    Retry,
}

impl TransferAction {
    pub(crate) fn for_state(state: &str) -> Self {
        match state {
            "error" => Self::Retry,
            "paused" => Self::Resume,
            _ => Self::Pause,
        }
    }
}

// During manual verification, both the displayed command and its final
// validation follow the saved intent, even while the disk reader is busy.
fn transfer_states(
    stats: &librqbit::TorrentStats, hash: &str, queued: bool, policy: Option<&queue::Policy>,
) -> (&'static str, Option<&'static str>) {
    let manual_transfer_state = stats.manual_transfer.as_ref().map(|intent| {
        if let Some(policy) = policy {
            policy.transfer_state(hash, intent.was_complete)
        } else if intent.paused {
            "paused"
        } else if intent.was_complete {
            "complete"
        } else {
            "downloading"
        }
    });
    let state = match stats.state {
        TorrentStatsState::Initializing { paused: true } | TorrentStatsState::Paused
            if queued => "queued",
        TorrentStatsState::Initializing { paused: true }
        | TorrentStatsState::Paused => "paused",
        TorrentStatsState::Initializing { paused: false } => "checking",
        TorrentStatsState::Live if stats.finished => "complete",
        TorrentStatsState::Live => "downloading",
        TorrentStatsState::Error => "error",
    };
    (state, manual_transfer_state)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentRow {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub state: &'static str,
    pub(crate) needs_space_review: bool,
    #[serde(skip)]
    pub(crate) manual_transfer_state: Option<&'static str>,
    pub queue_position: Option<usize>,
    #[serde(skip)]
    pub(crate) progress_available: bool,
    pub progress_bytes: u64,
    #[serde(skip)]
    pub(crate) fetched_bytes: u64,
    #[serde(skip)]
    pub(crate) verified_peer_bytes: u64,
    /// Received and sent peer payload for this import, across sessions.
    #[serde(skip)]
    pub(crate) payload: Option<(u64, u64)>,
    #[serde(skip)]
    pub(crate) share_pause: queue::SharePause,
    pub total_bytes: u64,
    pub download_bps: u64,
    pub upload_bps: u64,
    pub peers: u32,
    pub seeders: u32,
    pub leechers: u32,
    pub unknown_peers: u32,
    pub error: Option<String>,
    #[serde(skip)]
    pub(crate) can_locate_folder: bool,
    pub discovery_hint: Option<&'static str>,
}

impl TorrentRow {
    pub(crate) fn issue_kind(&self) -> Option<crate::diagnostics::IssueKind> {
        use crate::diagnostics::IssueKind;
        self.error.as_deref().map(|raw| {
            if self.can_locate_folder {
                IssueKind::DriveUnavailable
            } else {
                crate::diagnostics::classify(raw)
            }
        })
    }

    pub(crate) fn transfer_state(&self) -> &'static str {
        self.manual_transfer_state.unwrap_or(self.state)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRow {
    pub index: usize,
    pub path: String,
    pub bytes: u64,
    pub progress_bytes: Option<u64>,
    pub mime: String,
    pub playable: bool,
    pub wanted: bool,
    pub priority: FilePriority,
}

impl FileRow {
    pub(crate) fn available_for_playback(&self) -> bool {
        self.playable && self.bytes > 0 && (self.wanted || self.progress_bytes == Some(self.bytes))
    }

    fn new(
        index: usize,
        file: &librqbit::file_info::FileInfo,
        progress_bytes: Option<u64>,
        wanted: bool,
        priority: FilePriority,
    ) -> Self {
        let mime = file_mime(&file.relative_filename);
        let playable = MediaKind::from_mime(mime).is_some();
        Self {
            index,
            path: file.relative_filename.to_string_lossy().replace('\\', "/"),
            bytes: file.len,
            progress_bytes,
            mime: mime.to_owned(),
            playable,
            wanted,
            priority,
        }
    }
}

// Keep each swarm in its own directory. Check resolved components immediately before
// librqbit opens the files, including when restoring a saved session.
#[derive(Clone, Default)]
struct CheckedStorage {
    relinks: Arc<std::sync::Mutex<BTreeMap<String, Arc<VerifiedRelink>>>>,
    folders: Option<Arc<Folders>>,
}

pub(crate) const SAVED_FOLDER_UNAVAILABLE: &str = "La carpeta guardada de esta transferencia no está disponible.";

fn unavailable_folder(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
        || librqbit::storage::filesystem::unavailable_drive(error)
}

pub(crate) fn check_component(name: &str) -> Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|tail| {
            [
                "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³",
            ]
            .contains(&tail)
        })
    });
    ensure!(
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !device
            && !name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c)),
        "El torrent contiene un nombre de archivo no válido para Windows o Linux"
    );
    Ok(())
}

pub(crate) fn reject_existing_link(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    let redirected = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT, including junctions
    };
    #[cfg(not(windows))]
    let redirected = meta.file_type().is_symlink();
    ensure!(
        !redirected,
        "La ruta de descarga contiene un enlace: {}",
        path.display()
    );
    Ok(())
}

/// Keep the checked Windows directory chain alive through the Shell handoff.
pub(crate) struct VerifiedFolder {
    path: PathBuf,
    #[cfg(windows)]
    _directories: Vec<fs::File>,
}

impl AsRef<Path> for VerifiedFolder {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

fn check_storage_directory(root: &Path, original: Option<(u64, u64)>) -> Result<()> {
    const UNAVAILABLE: &str = "La carpeta de descarga ya no está disponible.";
    if let Some(original) = original {
        let current = recheck_storage::directory_identity(root).context(UNAVAILABLE)?;
        ensure!(current == original, UNAVAILABLE);
    }
    Ok(())
}

fn resolve_folder(root: &Path, relative: &Path) -> Result<VerifiedFolder> {
    // Check the stored spelling before canonicalization can hide a redirected
    // ancestor. Pin the root and every nested directory, including the leaf.
    #[cfg(windows)]
    let nested = if relative.as_os_str().is_empty() { root.to_owned() } else { root.join(relative) };
    #[cfg(windows)]
    let directories = crate::folders::pin_directories(root, &nested)
        .context("La carpeta de descarga ya no está disponible.")?;
    reject_existing_link(root)?;
    let base = existing_root(root)?;
    let mut folder = base.clone();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            bail!("La carpeta solicitada no es válida.");
        };
        folder.push(name);
        reject_existing_link(&folder)?;
    }
    // Compare two canonical paths in the same namespace. Simplifying just
    // the shorter one can drop the Windows verbatim prefix only on the root.
    let resolved = fs::canonicalize(&folder)?;
    ensure!(resolved.is_dir() && resolved.starts_with(fs::canonicalize(&base)?),
        "La carpeta del archivo ha cambiado.");
    Ok(VerifiedFolder {
        path: dunce::simplified(&resolved).to_owned(),
        #[cfg(windows)]
        _directories: directories,
    })
}

impl StorageFactory for CheckedStorage {
    type Storage = FilesystemStorage;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> Result<Self::Storage> {
        let folder = shared.output_folder();
        let hash = shared.info_hash.as_string();
        ensure!(
            folder.file_name().and_then(|v| v.to_str())
                == Some(hash.as_str()),
            "La carpeta de esta descarga no corresponde al torrent"
        );
        let guarded_original = self.folders.as_ref()
            .and_then(|folders| folders.guarded_original(shared.id, &hash, folder));
        if let Some(original) = guarded_original {
            shared.remember_storage_folder(original);
        }
        let required = if shared.output_folder_initialized() || guarded_original.is_some() {
            folder
        } else {
            folder.parent().context("Ruta de descarga incompleta")?
        };
        existing_root(required).map_err(|error| {
            if error.downcast_ref::<std::io::Error>().is_some_and(unavailable_folder) {
                error.context(SAVED_FOLDER_UNAVAILABLE)
            } else {
                error
            }
        })?;
        reject_existing_link(folder)?;
        if guarded_original.is_some() || shared.reconnecting_storage() {
            return relink::storage_on_return(shared, metadata);
        }
        let candidate = self.relinks.lock().unwrap_or_else(|error| error.into_inner()).get(&hash).cloned();
        if let Some(candidate) = candidate {
            ensure!(folder == candidate.path, "La carpeta de descarga ya no está disponible.");
            let storage = candidate.storage()?;
            shared.remember_storage_folder(candidate.identity);
            self.relinks.lock().unwrap_or_else(|error| error.into_inner()).remove(&hash);
            return Ok(storage);
        }
        let mut names = HashSet::new();
        for file in metadata.info.iter_file_details() {
            let attrs = file.attrs();
            if attrs.padding {
                continue;
            }
            ensure!(!attrs.symlink, "El torrent contiene enlaces simbólicos");
            let mut path = folder.to_owned();
            for name in file.filename.iter_components() {
                check_component(&name)?;
                path.push(name.as_ref());
                reject_existing_link(&path)?;
            }
            ensure!(
                names.insert(path.to_string_lossy().to_lowercase()),
                "El torrent contiene nombres de archivo duplicados"
            );
        }
        if shared.storage_folder_id().is_none() {
            if !shared.output_folder_initialized() {
                // Normal initialization would create this dedicated leaf when opening
                // its first file. Observe its identity before the first peer write.
                match fs::create_dir(folder) {
                    Ok(()) => (),
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error.into()),
                }
            }
            if let Some((id, _pin)) = recheck_storage::pin_root_identity(folder) {
                shared.remember_storage_folder(id);
            }
        }
        FilesystemStorageFactory::default().create(shared, metadata)
    }

    fn is_type_id(&self, id: TypeId) -> bool {
        // JSON persistence supports standard filesystem storage, which we delegate to.
        FilesystemStorageFactory::default().is_type_id(id)
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

pub struct Engine {
    pub(crate) space_waits: crate::space_wait::SpaceWaits,
    bandwidth: crate::bandwidth::BandwidthControl,
    // The revision counts durable writes, including those from a detached Settings window.
    bandwidth_edits: Mutex<u64>,
    state_dir: PathBuf,
    folders: Arc<Folders>,
    session: Arc<Session>,
    traffic: traffic::TrafficHistory,
    media: OnceCell<MediaServer>,
    mutations: Arc<Mutex<()>>,
    selection_revision: AtomicU64,
    scene_revision: Arc<AtomicU64>,
    queue: Arc<queue::DownloadQueue>,
}

struct RecoverySource {
    handle: Arc<ManagedTorrent>,
    destination: recheck_storage::Root,
    donor: recover_files::Donor,
}

pub(crate) enum MagnetLookup {
    Existing(DuplicateImport),
    Metadata {
        bytes: Vec<u8>,
        peers: Vec<SocketAddr>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MagnetLookupFailure {
    SourcesExhausted,
    TimedOut,
}

impl std::fmt::Display for MagnetLookupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SourcesExhausted => "Ningún par ha enviado la lista de archivos.",
            Self::TimedOut => "Ningún par ha enviado los metadatos a tiempo. Prueba de nuevo o abre un archivo .torrent",
        })
    }
}

impl std::error::Error for MagnetLookupFailure {}

pub(crate) fn supported_tracker(url: &Url) -> bool {
    url.has_host()
        && match url.scheme() {
            "http" | "https" => url.port() != Some(0),
            "udp" => url.port().is_some_and(|port| port != 0),
            _ => false,
        }
}

fn network_options(allow_incoming: bool) -> SessionOptions {
    SessionOptions {
        listen: allow_incoming.then(ListenerOptions::default),
        dht: allow_incoming.then(|| DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        disable_local_service_discovery: true,
        ..Default::default()
    }
}

/// Merge an editor's changed checkboxes into the current selection. Read-only
/// space estimates and durable edits must agree when a second editor saves first.
fn edited_file_selection(
    handle: &ManagedTorrent, include: &[usize], skip: &[usize],
) -> Result<Option<HashSet<usize>>> {
    if include.is_empty() && skip.is_empty() {
        return Ok(None);
    }
    let skipped: HashSet<_> = skip.iter().copied().collect();
    ensure!(include.iter().all(|index| !skipped.contains(index)), "Un archivo no puede incluirse y omitirse a la vez.");
    handle.with_metadata(|meta| -> Result<Option<HashSet<usize>>> {
        let selectable = |&i: &usize| meta.file_infos.get(i).is_some_and(|f| !f.attrs.padding);
        ensure!(include.iter().chain(&skipped).all(selectable), "La selección contiene un archivo que ya no está disponible.");
        // Older sessions can use None for all files or include padding indices.
        let mut indices: HashSet<_> = match handle.only_files() {
            Some(saved) => saved.into_iter().filter(selectable).collect(),
            None => (0..meta.file_infos.len()).filter(selectable).collect(),
        };
        let mut changed = false;
        for i in &skipped {
            changed |= indices.remove(i);
        }
        for &i in include {
            changed |= indices.insert(i);
        }
        ensure!(!indices.is_empty(), "Selecciona al menos un archivo para descargar.");
        Ok(changed.then_some(indices))
    })?
}

impl Engine {
    #[cfg(test)]
    pub async fn new(downloads: PathBuf, state: PathBuf, allow_incoming: bool) -> Result<Self> {
        Self::new_with_progress(downloads, state, allow_incoming, &Default::default()).await
    }

    pub(crate) async fn new_with_progress(
        downloads: PathBuf,
        state: PathBuf,
        allow_incoming: bool,
        progress: &crate::startup::MoveProgress,
    ) -> Result<Self> {
        Self::with_options(downloads, state, network_options(allow_incoming), progress).await
    }

    async fn with_options(
        downloads: PathBuf,
        state: PathBuf,
        mut options: SessionOptions,
        progress: &crate::startup::MoveProgress,
    ) -> Result<Self> {
        crate::removal::recover(&state)?;
        let mut folders = Folders::load_with_progress(downloads.clone(), &state, progress)?;
        progress.check_cancelled()?;
        let bandwidth = crate::bandwidth::BandwidthControl::new(crate::bandwidth::Bandwidth::load(&state)?)?;
        options.ratelimits = bandwidth.rates();
        if folders.default_folder() == downloads && !state.join("session.json").try_exists()? {
            // Only bootstrap a new library. A missing path on a later start
            // may be the disconnected destination of an existing transfer.
            let _ = tokio::fs::create_dir_all(&downloads).await;
        }
        let applied_relinks = folders.take_applied_relinks();
        let folders = Arc::new(folders);
        let applied_hashes: Vec<_> = applied_relinks.keys().cloned().collect();
        options.default_storage_factory = Some(CheckedStorage {
            folders: Some(folders.clone()),
            relinks: Arc::new(std::sync::Mutex::new(applied_relinks.into_iter()
                .map(|(hash, candidate)| (hash, Arc::new(candidate))).collect())),
        }.boxed());
        options.persistence = Some(SessionPersistenceConfig::Json {
            folder: Some(state.clone()),
        });
        options.persisted_metainfo_limit = Some(MAX_TORRENT_BYTES as u64);
        options.client_name_and_version =
            Some(format!("RustTorrent {}", env!("CARGO_PKG_VERSION")));
        let queue = Arc::new(queue::DownloadQueue::load(&state)?);
        options.restore_paused = queue.policy().is_some();
        let session = Session::new_with_opts(downloads, options)
            .await
            .context("No se pudo abrir la sesión de RustTorrent.")?;
        let traffic = traffic::TrafficHistory::start(&session, queue.cancel.clone());
        let restored = session.with_torrents(|torrents| {
            let mut restored = Vec::new();
            for (_, handle) in torrents {
                let hash = handle.info_hash().as_string();
                if applied_hashes.binary_search(&hash).is_ok() && !handle.storage_restore_failed() {
                    restored.push(hash);
                }
            }
            restored
        });
        // If the preference file is temporarily locked, retain the receipt
        // and repeat its verification on the next startup.
        let _ = folders.finish_applied_relinks(&restored);
        let mutations = Arc::new(Mutex::new(()));
        queue.reconcile(&session).await?;
        queue.start(&session, mutations.clone());
        bandwidth.start(&session, queue.cancel.clone());
        Ok(Self {
            space_waits: Default::default(),
            bandwidth,
            state_dir: state,
            folders,
            session,
            traffic,
            media: OnceCell::new(),
            mutations,
            bandwidth_edits: Mutex::new(0),
            selection_revision: AtomicU64::new(0),
            scene_revision: Arc::default(),
            queue,
        })
    }

    pub(crate) fn handle(&self, id: usize) -> Result<Arc<ManagedTorrent>> {
        self.session
            .get(id.into())
            .context("Este torrent ya no está en la biblioteca")
    }

    // Keep deletion and reimport out of the final rename. Do not hold a
    // session read lock while flushing the file or waiting on a reader.
    #[cfg(windows)]
    pub(crate) fn commit_if_current<T>(
        &self,
        transfer: &Arc<ManagedTorrent>,
        commit: impl Fn() -> T,
    ) -> Option<T> {
        self.session.with_torrents(|rows| {
            for (_, handle) in rows {
                if Arc::ptr_eq(handle, transfer) {
                    return Some(commit());
                }
            }
            None
        })
    }

    pub(crate) fn selection_revision(&self) -> u64 {
        self.selection_revision.load(Ordering::Acquire)
    }

    pub(crate) fn checked_handle(&self, id: usize, expected_hash: &str) -> Result<Arc<ManagedTorrent>> {
        let handle = self.handle(id)?;
        ensure!(
            handle.info_hash().as_string() == expected_hash,
            "La descarga seleccionada ha cambiado. Vuelve a abrir sus opciones."
        );
        Ok(handle)
    }

    pub fn default_folder(&self) -> PathBuf {
        self.folders.default_folder()
    }

    pub(crate) fn contains_hash(&self, hash: &str) -> bool {
        hash.parse::<librqbit::dht::Id20>().is_ok_and(|hash| self.session.get(hash.into()).is_some())
    }

    pub fn bandwidth(&self) -> crate::bandwidth::Bandwidth {
        self.bandwidth.settings()
    }

    pub(crate) fn bandwidth_status(&self) -> crate::bandwidth::BandwidthStatus {
        self.bandwidth.status()
    }

    #[cfg(test)]
    pub(crate) fn alternative_bandwidth_active(&self) -> bool {
        self.bandwidth_status().alternative
    }

    #[cfg(test)]
    pub async fn set_bandwidth(
        &self,
        limits: crate::bandwidth::Bandwidth,
    ) -> Result<crate::bandwidth::Bandwidth> {
        let mut revision = self.bandwidth_edits.lock().await;
        self.save_bandwidth(limits, &mut revision, false)
    }

    pub(crate) async fn edit_bandwidth(
        &self,
        previous: crate::bandwidth::Bandwidth,
        draft: crate::bandwidth::Bandwidth,
    ) -> Result<crate::bandwidth::Bandwidth> {
        let mut revision = self.bandwidth_edits.lock().await;
        self.save_bandwidth(self.bandwidth().edited(previous, draft), &mut revision, false)
    }

    #[cfg(test)]
    pub(crate) async fn set_bandwidth_mode(&self, manual: Option<bool>) -> Result<()> {
        self.choose_profile(crate::bandwidth::ProfileChoice::Saved(manual)).await.1
    }

    #[cfg(windows)]
    pub(crate) fn bandwidth_save_revision(&self) -> Option<u64> {
        self.bandwidth_edits.try_lock().ok().map(|revision| *revision)
    }

    pub(crate) async fn choose_profile(&self, choice: crate::bandwidth::ProfileChoice) -> (u64, Result<()>) {
        use crate::bandwidth::ProfileChoice;

        let mut revision = self.bandwidth_edits.lock().await;
        let manual = match choice {
            ProfileChoice::For { alternative, duration } => {
                self.bandwidth.use_for(alternative, duration, &self.session);
                return (*revision, Ok(()));
            }
            ProfileChoice::Finish(expected) => {
                self.bandwidth.finish(expected, &self.session);
                return (*revision, Ok(()));
            }
            ProfileChoice::Saved(manual) => manual,
        };
        let mut limits = self.bandwidth();
        limits.schedule.enabled = manual.is_none();
        if let Some(alternative) = manual {
            limits.alternative = alternative;
        }
        // Pair even a failed choice with its revision before another writer can run.
        let result = self.save_bandwidth(limits, &mut revision, true).map(|_| ());
        (*revision, result)
    }

    fn save_bandwidth(
        &self,
        limits: crate::bandwidth::Bandwidth,
        revision: &mut u64,
        end_temporary: bool,
    ) -> Result<crate::bandwidth::Bandwidth> {
        limits.validate()?;
        if self.bandwidth() != limits {
            crate::folders::write_json(&self.state_dir.join("bandwidth.json"), &limits)
                .context("No se pudieron guardar los límites")?;
            *revision = revision.wrapping_add(1);
        }
        // Selecting the already saved policy explicitly also ends a timer.
        // Do this after a successful write so a failed save keeps the live limits.
        self.bandwidth.replace(limits, &self.session, end_temporary);
        Ok(limits)
    }

    pub fn set_default_folder(&self, path: PathBuf) -> Result<()> {
        self.folders.set_default(path)
    }

    pub fn folder_status(&self, id: usize) -> Result<FolderStatus> {
        let handle = self.handle(id)?;
        Ok(self
            .folders
            .status(&handle.info_hash().as_string(), handle.output_folder()))
    }

    pub(crate) fn manifest_folder(&self, id: usize, expected_hash: &str, relative: &str) -> Result<VerifiedFolder> {
        let handle = self.checked_handle(id, expected_hash)?;
        self.ensure_no_pending_relink(&handle)?;
        let mut path = PathBuf::new();
        if !relative.is_empty() {
            for name in relative.split('/') {
                check_component(name)?;
                path.push(name);
            }
            let present = handle.with_metadata(|meta| {
                meta.file_infos.iter().any(|file| {
                    !file.attrs.padding && file.relative_filename.parent()
                        .is_some_and(|parent| parent.starts_with(&path))
                })
            })?;
            ensure!(present, "La carpeta no pertenece a esta descarga.");
        }
        let folder = resolve_folder(handle.output_folder(), &path)?;
        check_storage_directory(handle.output_folder(), handle.shared().storage_folder_id())?;
        Ok(folder)
    }

    #[cfg(windows)]
    pub(crate) fn file_to_reveal(&self, id: usize, expected_hash: &str, index: usize) -> Result<VerifiedFile> {
        let handle = self.checked_handle(id, expected_hash)?;
        let (relative, size) = handle.with_metadata(|meta| {
            meta.file_infos.get(index).filter(|f| !f.attrs.padding).map(|f| (f.relative_filename.clone(), f.len))
        })?.context("El archivo ya no está disponible")?;
        let received = handle.stats().file_progress.get(index).copied();
        let file = VerifiedFile::open(handle.output_folder(), &relative, size, received)?;
        check_storage_directory(handle.output_folder(), handle.shared().storage_folder_id())?;
        Ok(file)
    }

    fn move_source(handle: &ManagedTorrent) -> Result<(PathBuf, Vec<PathBuf>)> {
        let files = handle.with_metadata(|m| {
            m.file_infos
                .iter()
                .filter(|file| !file.attrs.padding)
                .map(|file| file.relative_filename.clone())
                .collect::<Vec<_>>()
        })?;
        Ok((handle.output_folder().to_owned(), files))
    }

    pub(crate) async fn preview_move(&self, target: &TransferTarget, root: PathBuf) -> Result<MovePreview> {
        let (source, files) = Self::move_source(target.resolve(self)?.as_ref())?;
        let hash = target.hash.clone();
        let preview = tokio::task::spawn_blocking(move || MovePreview::inspect(&hash, &source, &root, &files)).await??;
        preview.check_source_identity(target.resolve(self)?.shared().storage_folder_id())?;
        Ok(preview)
    }

    pub(crate) async fn confirm_move(&self, target: &TransferTarget, preview: MovePreview, allow_tight_space: bool) -> Result<()> {
        let admission = self.mutations.clone().lock_owned().await;
        let handle = target.resolve(self)?;
        preview.check_source_identity(handle.shared().storage_folder_id())?;
        let (source, files) = Self::move_source(&handle)?;
        let folders = self.folders.clone();
        let hash = target.hash.clone();
        // The disk worker may outlive the caller. Keep the instance registered
        // through the journal write, including when the UI task is cancelled.
        let _lock = tokio::task::spawn_blocking(move || -> Result<_> {
            let root = preview.destination.parent().context("Destino incompleto")?;
            folders.schedule_reviewed(&hash, &source, root, &files, Some((&preview, allow_tight_space)))?;
            Ok(admission)
        }).await??;
        self.space_waits.cancel(target.id, &target.hash);
        Ok(())
    }

    #[cfg(test)]
    pub async fn schedule_move(&self, id: usize, expected_hash: &str, root: PathBuf) -> Result<()> {
        let _lock = self.mutations.lock().await;
        let (source, files) = Self::move_source(self.checked_handle(id, expected_hash)?.as_ref())?;
        let folders = self.folders.clone();
        let hash = expected_hash.to_owned();
        tokio::task::spawn_blocking(move || folders.schedule(&hash, &source, &root, &files)).await??;
        self.space_waits.cancel(id, expected_hash);
        Ok(())
    }

    pub(crate) async fn cancel_move(&self, target: &TransferTarget, token: uuid::Uuid) -> Result<()> {
        let admission = self.mutations.clone().lock_owned().await;
        target.resolve(self)?;
        let folders = self.folders.clone();
        let hash = target.hash.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = admission;
            folders.cancel_reviewed(&hash, token)
        }).await?
    }

    pub(crate) fn move_recovery_folder(&self, id: usize, expected_hash: &str, expected: &Path) -> Result<VerifiedFolder> {
        self.checked_handle(id, expected_hash)?;
        let directory = resolve_folder(expected, Path::new(""))?;
        // Validate the receipt while the recovered directory is pinned.
        self.folders.recovery_folder(expected_hash, expected)?;
        Ok(directory)
    }

    pub(crate) fn idle_for_update(&self) -> bool {
        // Sample the engine under the same admission lock as imports, folder
        // changes and automatic resumes. Retry a busy engine on the next frame.
        let Ok(_admission) = self.mutations.try_lock() else { return false };
        if self.space_waits.has_active_wait() || self.queue_retrying() {
            return false;
        }
        let queue = self.queue.view();
        self.session.with_torrents(|rows| rows.map(|(_, handle)| handle).all(|handle| {
            // A restored paused download is displayed as paused during its
            // initial disk check. Wait until the storage is actually idle.
            matches!(handle.scheduling_state().0, TorrentStatsState::Paused)
                && !queue.slots.get(&handle.info_hash().as_string()).is_some_and(|slot| slot.waiting)
        }))
    }

    pub fn list(&self) -> Vec<TorrentRow> {
        let queue = self.queue.view();
        let policy = self.queue.policy();
        let unrestricted = self.observe_selection_claims(policy.as_deref());
        self.session.with_torrents(|iter| {
            let mut running = Vec::new();
            let mut rows: Vec<_> = iter
                .map(|(id, torrent)| {
                    let stats = torrent.stats_without_file_progress();
                    let hash = torrent.info_hash().as_string();
                    let complete = stats.manual_transfer.as_ref().map_or(stats.finished, |intent| intent.was_complete);
                    if unrestricted && !complete && matches!(stats.state,
                        TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false })
                    {
                        running.push(Arc::downgrade(torrent));
                    }
                    let slot = queue.slots.get(&hash).filter(|_| !complete && !matches!(stats.state, TorrentStatsState::Error));
                    let (state, manual_transfer_state) = transfer_states(
                        &stats, &hash, slot.is_some_and(|s| s.waiting), policy.as_deref(),
                    );
                    let (download_bps, upload_bps, peers, seeders, leechers) = stats
                        .live
                        .as_ref()
                        .map(|s| {
                            let counts = &s.snapshot.peer_stats;
                            (
                                s.download_speed.as_bytes(),
                                s.upload_speed.as_bytes(),
                                counts.live,
                                counts.live_seeders,
                                counts.live_leechers,
                            )
                        })
                        .unwrap_or_default();
                    let discovery_hint = if !stats.finished
                        && stats.live.as_ref().is_some_and(|s| s.snapshot.peer_stats.seen == 0)
                    {
                        let private = torrent.with_metadata(|m| m.info.info().private).unwrap_or(false);
                        health::discovery_hint(private, &torrent.shared().trackers(), self.session.get_dht().is_some())
                    } else {
                        None
                    };
                    TorrentRow {
                        id,
                        queue_position: slot.map(|s| s.position),
                        name: torrent
                            .name()
                            .unwrap_or_else(|| torrent.info_hash().as_string()),
                        state,
                        needs_space_review: (state == "paused" || (state == "queued" && queue.space_holds.contains_key(&hash)))
                            && torrent.needs_space_review(),
                        info_hash: hash,
                        manual_transfer_state,
                        progress_available: stats.progress_available,
                        progress_bytes: stats.progress_bytes,
                        fetched_bytes: stats.live.as_ref().map_or(0, |s| s.snapshot.fetched_bytes),
                        payload: Some(torrent.payload_totals()),
                        share_pause: self.queue.share_pause(torrent),
                        verified_peer_bytes: stats.live.as_ref().map_or(0, |s| s.snapshot.downloaded_and_checked_bytes),
                        total_bytes: stats.total_bytes,
                        download_bps,
                        upload_bps,
                        peers,
                        seeders,
                        leechers,
                        unknown_peers: peers - seeders - leechers,
                        can_locate_folder: stats.drive_write_failed
                            || stats.error.as_deref().is_some_and(crate::diagnostics::saved_folder_unavailable),
                        error: stats.error,
                        discovery_hint,
                    }
                })
                .collect();
            self.queue.observe_unrestricted(running);
            rows.sort_by_key(|row| row.id);
            rows
        })
    }

    #[cfg(test)]
    pub fn tracker_list(&self, id: usize) -> Result<TrackerList> {
        let handle = self.handle(id)?;
        Self::trackers_for(&handle)
    }

    pub(crate) async fn retry_tracker(&self, target: &TransferTarget, url: &str, report: std::time::Instant) -> Result<bool> {
        let _lock = self.mutations.lock().await;
        let handle = target.resolve(self)?;
        let Ok(url) = Url::parse(url) else { return Ok(false) };
        Ok(handle.retry_tracker(&url, report))
    }

    pub(crate) fn trackers_for(handle: &ManagedTorrent) -> Result<TrackerList> {
        Ok(TrackerList {
            urls: handle
                .shared()
                .trackers()
                .into_iter()
                .map(String::from)
                .collect(),
            private: handle.with_metadata(|m| m.info.info().private)?,
        })
    }

    #[cfg(test)]
    pub async fn set_tracker_list(
        &self,
        id: usize,
        previous: Vec<String>,
        lines: Vec<String>,
    ) -> Result<TrackerList> {
        let target = TransferTarget::from_handle(&self.handle(id)?);
        self.set_tracker_list_confirmed(&target, previous, lines).await
    }

    pub(crate) async fn set_tracker_list_confirmed(
        &self, target: &TransferTarget, previous: Vec<String>, lines: Vec<String>,
    ) -> Result<TrackerList> {
        let _lock = self.mutations.lock().await;
        let handle = target.resolve(self)?;
        let current = Self::trackers_for(&handle)?;
        let urls = parse_selection(lines, &current.urls);
        if urls.as_ref().is_ok_and(|urls| {
            urls.iter().map(Url::as_str).eq(current.urls.iter().map(String::as_str))
        }) {
            return Ok(current);
        }
        ensure!(
            previous == current.urls,
            "La lista de trackers ha cambiado. Vuelve a abrirla para editarla."
        );
        self.session
            .replace_trackers(&handle, urls?)
            .await
            .context("No se pudieron guardar los trackers en la biblioteca.")?;
        Self::trackers_for(&handle)
    }

    pub fn files(&self, id: usize) -> Result<Vec<FileRow>> {
        let handle = self.handle(id)?;
        Self::file_detail(&handle).map(|(files, _)| files)
    }

    pub(crate) fn file_detail(handle: &ManagedTorrent) -> Result<(Vec<FileRow>, Option<usize>)> {
        let stats = handle.stats();
        let (wanted, priorities) = handle.file_choices();
        let wanted = wanted.map(|list| list.into_iter().collect::<HashSet<_>>());
        handle.with_metadata(|m| {
            let rows = m.file_infos
                .iter()
                .enumerate()
                .filter(|(_, file)| !file.attrs.padding)
                .map(|(index, file)| {
                    FileRow::new(
                        index,
                        file,
                        stats.file_progress.get(index).copied(),
                        wanted.as_ref().is_none_or(|set| set.contains(&index)),
                        priorities.get(&index).copied().unwrap_or_default(),
                    )
                })
                .collect();
            (rows, stats.failed_file_index)
        })
    }

    #[cfg(test)]
    pub async fn set_file_selection(&self, id: usize, indices: Vec<usize>) -> Result<Vec<FileRow>> {
        let hash = self.handle(id)?.info_hash().as_string();
        let wanted: HashSet<_> = indices.iter().copied().collect();
        let skip = self.files(id)?.into_iter().map(|file| file.index)
            .filter(|index| !wanted.contains(index)).collect();
        self.change_file_selection(id, &hash, indices, skip).await
    }

    #[cfg(test)]
    pub(crate) async fn set_files_wanted(
        &self, id: usize, hash: &str, indices: Vec<usize>, wanted: bool,
    ) -> Result<Vec<FileRow>> {
        self.set_target_files_wanted(&self.transfer_target(id, hash), indices, wanted).await
    }

    pub(crate) async fn set_target_files_wanted(
        &self, target: &TransferTarget, indices: Vec<usize>, wanted: bool,
    ) -> Result<Vec<FileRow>> {
        ensure!(!indices.is_empty(), "Selecciona al menos un archivo.");
        let (include, skip) = if wanted { (indices, Vec::new()) } else { (Vec::new(), indices) };
        self.edit_target_file_choices(target, include, skip, BTreeMap::new()).await
    }

    /// Apply only the checkboxes the user changed. Untouched files keep any edits
    /// made elsewhere while the editor was open.
    #[cfg(test)]
    pub(crate) async fn change_file_selection(
        &self, id: usize, hash: &str, include: Vec<usize>, skip: Vec<usize>,
    ) -> Result<Vec<FileRow>> {
        self.edit_file_choices(id, hash, include, skip, BTreeMap::new()).await
    }

    /// Only the differences from the editor's opening snapshot participate.
    /// Selection and priority changes on other files can safely arrive first.
    #[cfg(test)]
    pub(crate) async fn edit_file_choices(
        &self, id: usize, hash: &str, include: Vec<usize>, skip: Vec<usize>,
        priority_edits: BTreeMap<usize, FilePriority>,
    ) -> Result<Vec<FileRow>> {
        let target = self.transfer_target(id, hash);
        self.edit_target_file_choices(&target, include, skip, priority_edits).await
    }

    pub(crate) async fn edit_target_file_choices(
        &self, target: &TransferTarget, include: Vec<usize>, skip: Vec<usize>,
        priority_edits: BTreeMap<usize, FilePriority>,
    ) -> Result<Vec<FileRow>> {
        let _lock = self.mutations.lock().await;
        self.edit_file_choices_locked(target, include, skip, priority_edits).await
    }

    // Callers keep the mutation lock from the last preflight through persistence.
    async fn edit_file_choices_locked(
        &self, target: &TransferTarget, include: Vec<usize>, skip: Vec<usize>,
        priority_edits: BTreeMap<usize, FilePriority>,
    ) -> Result<Vec<FileRow>> {
        let handle = target.resolve(self)?;
        let id = target.id;
        let hash = target.hash.as_str();
        let editing_selection = !include.is_empty() || !skip.is_empty();
        if !editing_selection && priority_edits.is_empty() {
            return self.files(id);
        }
        if editing_selection {
            self.queue.settle_share_stops(&self.session, std::iter::once((id, hash))).await?;
        }
        ensure!(
            !editing_selection || !matches!(handle.scheduling_state().0, TorrentStatsState::Initializing { .. }),
            "Espera a que termine la verificación para cambiar la selección."
        );
        let selection = edited_file_selection(&handle, &include, &skip)?;
        let priorities = if priority_edits.is_empty() {
            None
        } else {
            ensure!(handle.with_metadata(|meta| priority_edits.keys()
                .all(|&i| meta.file_infos.get(i).is_some_and(|f| !f.attrs.padding)))?,
                "La selección contiene un archivo que ya no está disponible.");
            let mut merged = handle.file_priorities();
            let mut changed = false;
            for (index, priority) in priority_edits {
                changed |= match priority {
                    FilePriority::Normal => merged.remove(&index).is_some(),
                    _ => merged.insert(index, priority) != Some(priority),
                };
            }
            changed.then_some(merged)
        };
        if selection.is_none() && priorities.is_none() {
            return self.files(id);
        }
        // A seeder may become a download when its selection grows. Release
        // its live peers first so it cannot start fetching outside a slot.
        let held_seed = if let Some(indices) = &selection {
            self.queue_limit() != 0 && !handle.is_paused() && handle.scheduling_state().1
                && handle.with_metadata(|meta| handle.with_file_verified_bytes(|progress|
                    indices.iter().any(|&i| progress.get(i).copied().unwrap_or(0) < meta.file_infos[i].len)
                ).unwrap_or(true))?
        } else {
            false
        };
        if held_seed {
            self.session.pause(&handle).await?;
        }
        if let Err(error) = self.session.replace_file_choices(&handle, selection.as_ref(), priorities).await {
            if held_seed {
                self.queue.reconcile_or_retry(&self.session).await;
            }
            return Err(error).context("No se pudieron guardar los cambios de los archivos.");
        }
        let files = self.files(id);
        if selection.is_none() {
            return files;
        }
        if let Some(media) = self.media.get() {
            match &files {
                Ok(files) => media.retain_files(&handle, files),
                Err(_) => media.revoke(&handle),
            }
        }
        self.selection_revision.fetch_add(1, Ordering::Release);
        self.space_waits.selection_changed(id, hash, handle.disk_full_write_incident());
        // The file choices are durable. Queue recovery has its own notification
        // and retry loop if the new selection changes which torrent gets a slot.
        self.queue.reconcile_or_retry(&self.session).await;
        files
    }

    #[cfg(test)]
    pub(crate) async fn set_file_priorities(
        &self, id: usize, hash: &str, indices: Vec<usize>, priority: FilePriority,
    ) -> Result<Vec<FileRow>> {
        self.set_target_file_priorities(&self.transfer_target(id, hash), indices, priority).await
    }

    pub(crate) async fn set_target_file_priorities(
        &self, target: &TransferTarget, indices: Vec<usize>, priority: FilePriority,
    ) -> Result<Vec<FileRow>> {
        ensure!(!indices.is_empty(), "Selecciona al menos un archivo.");
        let edits = indices.into_iter().map(|i| (i, priority)).collect();
        self.edit_target_file_choices(target, Vec::new(), Vec::new(), edits).await
    }

    #[cfg(test)]
    pub async fn add_bytes(&self, bytes: Vec<u8>) -> Result<usize> {
        self.add_bytes_to(bytes, None).await
    }

    #[cfg(test)]
    pub async fn add_bytes_to(
        &self,
        bytes: Vec<u8>,
        destination: Option<PathBuf>,
    ) -> Result<usize> {
        self.add_prepared(bytes, destination, Vec::new(), false, None)
            .await
    }

    #[cfg(test)]
    async fn add_prepared(
        &self,
        bytes: Vec<u8>,
        destination: Option<PathBuf>,
        peers: Vec<SocketAddr>,
        paused: bool,
        only_files: Option<Vec<usize>>,
    ) -> Result<usize> {
        self.import_prepared(bytes, destination, peers, paused, only_files)
            .await
            .map(|added| added.id)
    }

    #[cfg(test)]
    pub(crate) async fn import_prepared(
        &self,
        bytes: Vec<u8>,
        destination: Option<PathBuf>,
        peers: Vec<SocketAddr>,
        paused: bool,
        only_files: Option<Vec<usize>>,
    ) -> Result<ImportResult> {
        self.import_with_priorities(bytes, destination, peers, paused, only_files, BTreeMap::new()).await
    }

    #[cfg(test)]
    pub(crate) async fn import_with_priorities(
        &self,
        bytes: Vec<u8>,
        destination: Option<PathBuf>,
        peers: Vec<SocketAddr>,
        paused: bool,
        only_files: Option<Vec<usize>>,
        priorities: BTreeMap<usize, FilePriority>,
    ) -> Result<ImportResult> {
        match self.import_reviewed(bytes, destination, peers, paused, only_files, priorities, None).await? {
            ImportAttempt::Added(result) => Ok(result),
            ImportAttempt::ReviewSpace(_) => unreachable!("unreviewed test import"),
        }
    }

    #[cfg(test)]
    pub(crate) async fn import_reviewed(
        &self, bytes: Vec<u8>, destination: Option<PathBuf>, peers: Vec<SocketAddr>,
        paused: bool, only_files: Option<Vec<usize>>, priorities: BTreeMap<usize, FilePriority>,
        approval: Option<import_space::ImportApproval>,
    ) -> Result<ImportAttempt> {
        self.import_with_share_target(bytes, destination, peers, paused, only_files, priorities, approval, 0).await
    }

    pub(crate) async fn import_with_share_target(
        &self, bytes: Vec<u8>, destination: Option<PathBuf>, peers: Vec<SocketAddr>,
        paused: bool, only_files: Option<Vec<usize>>, priorities: BTreeMap<usize, FilePriority>,
        approval: Option<import_space::ImportApproval>, share_target: u16,
    ) -> Result<ImportAttempt> {
        ensure!(
            bytes.len() <= MAX_TORRENT_BYTES,
            "El archivo .torrent supera los 16 MiB"
        );
        let torrent =
            librqbit::torrent_from_bytes(&bytes).context("El archivo .torrent no es válido")?;
        let hash = torrent.info_hash;
        if only_files.is_some() || !priorities.is_empty() {
            ensure!(!only_files.as_ref().is_some_and(Vec::is_empty), "Selecciona al menos un archivo.");
            let info = torrent.info.data.validate()?;
            let available = info
                .iter_file_details()
                .enumerate()
                .filter(|(_, file)| !file.attrs().padding)
                .map(|(index, _)| index)
                .collect::<HashSet<_>>();
            ensure!(
                only_files.iter().flatten().chain(priorities.keys()).all(|index| available.contains(index)),
                "La selección contiene un archivo no disponible."
            );
        }
        let _lock = self.mutations.lock().await;
        ensure!(!self.session.has_temporary_seed(hash), seed::SEED_BUSY);
        if let Some(handle) = self.session.get(hash.into()) {
            return Ok(ImportAttempt::Added(ImportResult { id: handle.id(), created: false }));
        }
        if let Some(id) = self.missing_metainfo_id(hash) {
            return Ok(ImportAttempt::Added(self.repair_metainfo_locked(id, hash, bytes).await?));
        }
        // Validate before touching the destination or queue. The first session
        // write must include the rule, even if all files are already on disk.
        let initial_share_target = librqbit::limits::InitialShareTarget::new(share_target)
            .context("No se pudieron guardar los límites")?;
        // Finish cleanup if the previous session closed just after detaching this hash.
        crate::removal::finish_pending(&self.state_dir, &hash.as_string(), true)
            .context("Quedan archivos pendientes de una retirada anterior. Cierra los archivos o conecta la unidad e inténtalo de nuevo.")?;
        let folder = match self.folders.root_for_add(destination) {
            Ok(root) => root.join(hash.as_string()),
            Err(_) if approval.is_some() => {
                return Ok(ImportAttempt::ReviewSpace(import_space::Destination::Unavailable));
            }
            Err(error) => return Err(error),
        };
        let limit = usize::from(self.queue_limit());
        let wait_for_slot = approval.is_some() && !paused && limit > 0 && self.queue.view().slots.len() >= limit;
        let paused_for_space = wait_for_slot || (paused && approval.as_ref().is_some_and(|review| review.paused_for_space));
        if let Some(review) = approval
            && let Some(changed) = review.recheck(self.session.clone(), folder.clone(), paused).await?
        {
            return Ok(ImportAttempt::ReviewSpace(changed));
        }
        let guard = if wait_for_slot {
            let Some(guard) = import_space::pin_queued_import(folder.clone()).await? else {
                return Ok(ImportAttempt::ReviewSpace(import_space::Destination::Unavailable));
            };
            Some(guard)
        } else { None };
        scenes::discard(&self.state_dir, &hash.as_string())?;
        self.folders.forget(&hash.as_string())?;
        let opts = AddTorrentOptions {
            output_folder: Some(folder.to_str().context("Ruta no válida")?.to_owned()),
            overwrite: true,
            paused: paused || self.queue.policy().is_some(),
            paused_for_space,
            initial_share_target,
            only_files,
            file_priorities: priorities,
            initial_peers: Some(peers),
            ..Default::default()
        };
        // A removal can finish its session write before queue cleanup. Do
        // not bind the next copy of the same torrent to the old decision.
        let previous = self.queue.policy();
        self.queue.register_import(&hash.as_string(), !paused, guard.as_ref().map(|(id, _)| *id))?;
        let result = match self.session.add_torrent(AddTorrent::from_bytes(bytes), Some(opts)).await {
            Ok(result) => result,
            Err(error) => {
                if let Some(previous) = previous && self.session.get(hash.into()).is_none() {
                    self.queue.save(previous)?;
                }
                return Err(metainfo_recovery::library_write_error(error));
            }
        };
        self.queue.reconcile(&self.session).await?;
        match result {
            AddTorrentResponse::Added(id, _) => Ok(ImportAttempt::Added(ImportResult { id, created: true })),
            AddTorrentResponse::AlreadyManaged(id, _) => Ok(ImportAttempt::Added(ImportResult { id, created: false })),
            AddTorrentResponse::ListOnly(_) => bail!("No se pudo añadir el torrent"),
        }
    }

    #[cfg(test)]
    pub async fn add_magnet(
        &self,
        input: String,
        cancel: CancellationToken,
    ) -> Result<Option<usize>> {
        self.add_magnet_to(input, cancel, None).await
    }

    #[cfg(test)]
    pub async fn add_magnet_to(
        &self,
        input: String,
        cancel: CancellationToken,
        destination: Option<PathBuf>,
    ) -> Result<Option<usize>> {
        match self.discover_magnet(input, cancel).await? {
            None => Ok(None),
            Some(MagnetLookup::Existing(review)) => Ok(Some(review.id)),
            Some(MagnetLookup::Metadata { bytes, peers }) => self
                .add_prepared(bytes, destination, peers, false, None)
                .await
                .map(Some),
        }
    }

    #[cfg(test)]
    pub async fn discover_magnet(
        &self,
        input: String,
        cancel: CancellationToken,
    ) -> Result<Option<MagnetLookup>> {
        self.discover_magnet_observed(input, cancel, magnet_progress::MagnetProgress::default())
            .await
    }

    pub(crate) async fn discover_magnet_observed(
        &self,
        input: String,
        cancel: CancellationToken,
        progress: magnet_progress::MagnetProgress,
    ) -> Result<Option<MagnetLookup>> {
        self.discover_magnet_with_timeout(input, cancel, progress, Duration::from_secs(90)).await
    }

    async fn discover_magnet_with_timeout(
        &self,
        input: String,
        cancel: CancellationToken,
        progress: magnet_progress::MagnetProgress,
        deadline: Duration,
    ) -> Result<Option<MagnetLookup>> {
        let _finished = progress.completion_guard();
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let (input, hash) = crate::imports::parse_magnet(&input)?;
        let mut normalized = Url::parse("magnet:?")?;
        let mut trackers = Vec::new();
        let mut peers = Vec::new();
        {
            // Import the complete torrent. Keep explicit peers for offline/LAN magnets.
            let mut query = normalized.query_pairs_mut();
            for (key, value) in input.query_pairs() {
                match key.as_ref() {
                    "xt" | "tr" | "dn" => {
                        query.append_pair(&key, &value);
                        if key == "tr" {
                            trackers.push(value.into_owned());
                        }
                    }
                    "x.pe" => {
                        if let Ok(peer) = value.parse::<SocketAddr>()
                            && !peer.ip().is_unspecified()
                            && peer.port() != 0
                        {
                            peers.push(peer);
                        }
                    }
                    _ => {}
                }
            }
        }
        ensure!(!self.session.has_temporary_seed(hash), seed::SEED_BUSY);
        if let Some(torrent) = self.session.get(hash.into()) {
            let review = DuplicateImport::new(self, &torrent, trackers.iter());
            return Ok(Some(MagnetLookup::Existing(review)));
        }
        ensure!(self.missing_metainfo_id(hash).is_none(),
            "Abre el archivo .torrent original para recuperar esta transferencia.");
        ensure!(
            self.session.get_dht().is_some()
                || !peers.is_empty()
                || trackers
                    .iter()
                    .filter_map(|s| Url::parse(s).ok())
                    .any(|url| supported_tracker(&url)),
            "Este magnet necesita un tracker o la dirección de un par. Para usar DHT, activa las conexiones entrantes en Ajustes y reinicia RustTorrent."
        );

        // Discover metadata outside the mutation lock, so another torrent remains controllable.
        let lookup = self.session.add_torrent(
            AddTorrent::from_url(normalized.as_str()),
            Some(AddTorrentOptions {
                list_only: true,
                magnet_tracker_observer: Some(progress.observer(&trackers)),
                sub_folder: Some(hash.as_string()),
                initial_peers: Some(peers.clone()),
                ..Default::default()
            }),
        );
        // Only discovery can be cancelled. Once an import starts writing to the
        // session, let it commit and return the torrent that is actually in the library.
        let resolved = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(None),
            result = tokio::time::timeout(deadline, lookup) => match result {
                Ok(Ok(found)) => found,
                Err(_) => return Err(MagnetLookupFailure::TimedOut.into()),
                Ok(Err(error)) if error.is::<librqbit::MagnetSourcesExhausted>() =>
                    return Err(MagnetLookupFailure::SourcesExhausted.into()),
                Ok(Err(_)) => bail!("No se pudieron leer los metadatos del magnet"),
            },
        };
        let AddTorrentResponse::ListOnly(resolved) = resolved else {
            bail!("No se pudieron leer los metadatos del magnet");
        };
        peers.extend(resolved.seen_peers);
        ensure!(
            resolved.torrent_bytes.len() <= MAX_TORRENT_BYTES,
            "Los metadatos superan el límite de 16 MiB."
        );
        Ok(Some(MagnetLookup::Metadata {
            bytes: resolved.torrent_bytes.to_vec(),
            peers,
        }))
    }

    #[cfg(test)]
    pub async fn pause(&self, id: usize) -> Result<()> {
        self.pause_confirmed(id, &self.handle(id)?.info_hash().as_string()).await
    }

    /// Single commands can sit behind a slow volume probe. The UI may
    /// override a specific monitor from its recovery panel, never its successor.
    pub(crate) async fn apply_transfer_action(
        &self, target: &TransferTarget, action: TransferAction, wait: Option<crate::space_wait::WaitKey>,
    ) -> Result<()> {
        let lock = self.mutations.lock().await;
        let handle = target.resolve(self)?;
        let hash = target.hash.as_str();
        let stats = handle.stats_without_file_progress();
        let complete = stats.manual_transfer.as_ref().map_or(stats.finished, |intent| intent.was_complete);
        let (state, intent) = transfer_states(
            &stats, hash, !complete && self.is_queued(hash), self.queue.policy().as_deref(),
        );
        ensure!(
            self.space_wait_key(target.id, hash) == wait
                && TransferAction::for_state(intent.unwrap_or(state)) == action
                && !(state == "queued" && self.queued_space_status(hash).is_some()),
            "Esta transferencia ha cambiado."
        );
        self.apply_locked(handle, action, lock).await
    }

    async fn apply_locked(
        &self, handle: Arc<ManagedTorrent>, action: TransferAction, lock: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<()> {
        let hash = handle.info_hash().as_string();
        let id = handle.id();
        match action {
            TransferAction::Pause => {
                self.space_waits.cancel(id, &hash);
                if self.queue.policy().is_some() {
                    self.queue.set_intent(&hash, false)?;
                    return self.queue.reconcile(&self.session).await;
                }
                if !handle.is_paused() {
                    self.session.pause(&handle).await?;
                }
            }
            TransferAction::Resume => {
                self.resume_handle(&handle).await?;
                self.space_waits.cancel(id, &hash);
            }
            TransferAction::Retry => {
                self.ensure_no_pending_relink(&handle)?;
                self.space_waits.cancel(id, &hash);
                return self.retry_handle(handle, &hash, lock).await;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn pause_confirmed(&self, id: usize, expected_hash: &str) -> Result<()> {
        let lock = self.mutations.lock().await;
        let handle = self.checked_handle(id, expected_hash)?;
        self.apply_locked(handle, TransferAction::Pause, lock).await
    }

    #[cfg(test)]
    pub async fn resume(&self, id: usize) -> Result<()> {
        self.resume_confirmed(id, &self.handle(id)?.info_hash().as_string()).await
    }

    #[cfg(test)]
    pub(crate) async fn resume_confirmed(&self, id: usize, expected_hash: &str) -> Result<()> {
        let lock = self.mutations.lock().await;
        let handle = self.checked_handle(id, expected_hash)?;
        self.apply_locked(handle, TransferAction::Resume, lock).await
    }

    async fn resume_handle(&self, handle: &Arc<ManagedTorrent>) -> Result<()> {
        self.ensure_no_pending_relink(handle)?;
        crate::removal::finish_pending(&self.state_dir, &handle.info_hash().as_string(), false)
            .context("No se pudieron restaurar los archivos de una retirada interrumpida.")?;
        if handle.needs_space_review() && handle.is_paused() {
            self.check_resume_space(handle).await?;
        }
        self.resume_in_queue(handle).await
    }

    #[cfg(test)]
    pub async fn retry(&self, id: usize, expected_hash: &str) -> Result<()> {
        let lock = self.mutations.lock().await;
        let handle = self.checked_handle(id, expected_hash)?;
        self.apply_locked(handle, TransferAction::Retry, lock).await
    }

    async fn retry_handle(
        &self, handle: Arc<ManagedTorrent>, expected_hash: &str, lock: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<()> {
        if handle.manual_recheck_failed() {
            let worker = self.start_recheck(handle, None, LocalCheckControl::default())?;
            drop(lock);
            return worker.await?.map(drop);
        }
        ensure!(
            handle.with_state(|s| matches!(s, librqbit::ManagedTorrentState::Error(_))),
            "La transferencia ya no está en estado de error."
        );
        self.retry_failed_handle(&handle, expected_hash, None).await.map(drop)
    }

    async fn retry_failed_handle(
        &self, handle: &Arc<ManagedTorrent>, expected_hash: &str, cancel: Option<&CancellationToken>,
    ) -> Result<bool> {
        crate::removal::finish_pending(&self.state_dir, expected_hash, false)
            .context("No se pudieron restaurar los archivos de una retirada interrumpida.")?;
        // A cancel can arrive while the destination's removal journal is being read.
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Ok(false);
        }
        if let Some(media) = self.media.get() {
            media.reset_after_error(handle);
        }
        if handle.needs_space_review() {
            // An initialization error has no verified bitfield to assess.
            // Recover that map offline before the user resumes this transfer.
            self.queue.set_intent(expected_hash, false)?;
            self.session.recheck_failed_paused(handle).await?;
            self.queue.reconcile(&self.session).await?;
            return Ok(true);
        }
        if let Some(policy) = self.queue.policy() {
            if !handle.storage_restore_failed() && !handle.with_state(|s| s.drive_write_failed())
                && policy.transfer_state(expected_hash, false) == "paused" {
                self.queue.set_intent(expected_hash, true)?;
            }
            self.session.recheck_failed_paused(handle).await?;
            self.queue.reconcile(&self.session).await?;
        } else if handle.is_paused() && (handle.storage_restore_failed() || handle.with_state(|s| s.drive_write_failed())) {
            self.session.recheck_failed_paused(handle).await?;
        } else {
            self.session.unpause(handle).await?;
        }
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) async fn recheck(&self, id: usize, hash: &str) -> Result<RecheckResult> {
        self.recheck_controlled(id, hash, LocalCheckControl::default()).await
    }

    pub(crate) async fn recheck_controlled(&self, id: usize, hash: &str, control: LocalCheckControl) -> Result<RecheckResult> {
        self.check_local(id, hash, None, control).await
    }

    #[cfg(test)]
    pub(crate) async fn recover_from_folder(&self, id: usize, hash: &str, source: PathBuf) -> Result<RecheckResult> {
        self.recover_from_folder_controlled(id, hash, source, LocalCheckControl::default()).await
    }

    pub(crate) async fn recover_from_folder_controlled(&self, id: usize, hash: &str, source: PathBuf, control: LocalCheckControl) -> Result<RecheckResult> {
        let handle = self.checked_handle(id, hash)?;
        // Opening a user-selected volume can block. Validate it before pausing
        // the torrent or taking the mutation lock, then check identity again.
        let source = tokio::task::spawn_blocking(move || {
            let destination = recheck_storage::Root::open(&handle)?;
            let donor = recover_files::Donor::folder(destination.donor(&source)?);
            Ok::<_, anyhow::Error>(RecoverySource { handle, destination, donor })
        }).await??;
        self.check_local(id, hash, Some(source), control).await
    }

    pub(crate) async fn recover_from_file_controlled(
        &self,
        expected: Arc<ManagedTorrent>,
        index: usize,
        path: PathBuf,
        control: LocalCheckControl,
    ) -> Result<RecheckResult> {
        let id = expected.id();
        let hash = expected.info_hash().as_string();
        ensure!(Arc::ptr_eq(&expected, &self.checked_handle(id, &hash)?), "La transferencia seleccionada ha cambiado.");
        let source = tokio::task::spawn_blocking(move || {
            let target = expected.with_metadata(|meta| -> Result<PathBuf> {
                let file = meta.file_infos.get(index)
                    .filter(|file| !file.attrs.padding && !file.attrs.symlink)
                    .context("La selección contiene un archivo que ya no está disponible.")?;
                ensure!(file.len > 0, "Este archivo está vacío.");
                Ok(file.relative_filename.clone())
            })??;
            let destination = recheck_storage::Root::open(&expected)?;
            let donor = recover_files::Donor::file(&path, index, &destination, &target)?;
            Ok::<_, anyhow::Error>(RecoverySource { handle: expected, destination, donor })
        }).await??;
        self.check_local(id, &hash, Some(source), control).await
    }

    async fn check_local(&self, id: usize, hash: &str, source: Option<RecoverySource>, control: LocalCheckControl) -> Result<RecheckResult> {
        let admission = self.mutations.lock().await;
        let handle = self.checked_handle(id, hash)?;
        self.queue.settle_share_stops(&self.session, std::iter::once((id, hash))).await?;
        ensure!(handle.with_state(|state| matches!(state,
            librqbit::ManagedTorrentState::Live(_) | librqbit::ManagedTorrentState::Paused(_))),
            "Esta transferencia no admite una nueva verificación en su estado actual.");
        let worker = self.start_recheck(handle, source, control)?;
        drop(admission);
        worker.await?
    }

    fn start_recheck(&self, handle: Arc<ManagedTorrent>, source: Option<RecoverySource>, control: LocalCheckControl) -> Result<tokio::task::JoinHandle<Result<RecheckResult>>> {
        ensure!(!self.session.cancellation_token().is_cancelled(), "La sesión se está cerrando.");
        let root = recheck_storage::Root::open(&handle)?;
        let meta = handle.with_metadata(Arc::clone)?;
        let recovery = source.map(|source| {
            ensure!(Arc::ptr_eq(&handle, &source.handle), "La transferencia seleccionada ha cambiado.");
            ensure!(root.same_root(&source.destination), "La carpeta de descarga ya no está disponible.");
            let wanted = handle.only_files();
            let selection = match source.donor.index() {
                Some(index) => {
                    ensure!(wanted.as_ref().is_none_or(|files| files.contains(&index)),
                        "Incluye este archivo en la descarga para recuperarlo.");
                    Some(vec![index])
                }
                None => wanted,
            };
            Ok::<_, anyhow::Error>((source.donor, selection))
        }).transpose()?;
        let storage = root.storage(meta.clone());
        let job = handle.begin_controlled_recheck(Box::new(storage), control)?;
        if let Some(media) = self.media.get() { media.revoke_for_recheck(&handle); }
        let session = self.session.clone();
        let queue = self.queue.clone();
        let mutations = self.mutations.clone();
        // The owner always runs finish(), even if the initiating window goes
        // away. Only admission and installing the result serialize mutations.
        Ok(tokio::spawn(async move {
            let mut copy = Ok(0);
            let copy_error = if recovery.as_ref().is_some_and(|(source, _)| source.index().is_some()) {
                "No se pudo recuperar desde el archivo de origen."
            } else {
                "No se pudo recuperar desde la carpeta de origen."
            };
            let outcome = async {
                job.invalidate_cache().await?;
                if let Some((donor, selected)) = recovery {
                    copy = job.prepare_recovery(recover_files::copy(
                        &meta, &root, &donor, selected.as_deref(), &job,
                    )).await;
                }
                // A disconnected donor or a failed write can leave good pieces
                // on disk. Rebuild the map even when the copy pass failed.
                job.verify(|| root.validate()).await
            }.await;
            let _guard = mutations.lock().await;
            let (mut report, run) = job.finish(outcome).context("No se pudieron verificar los datos locales.")?;
            if !session.cancellation_token().is_cancelled() {
                if queue.policy().is_some() {
                    queue.reconcile(&session).await?;
                } else if run {
                    session.unpause(&handle).await?;
                }
            }
            report.copied_bytes = copy.context(copy_error)?;
            Ok::<_, anyhow::Error>(report)
        }))
    }

    #[cfg(test)]
    pub async fn remove(&self, id: usize) -> Result<()> {
        self.remove_confirmed(id, false, None).await
    }

    fn removal_plan(handle: &ManagedTorrent) -> Result<crate::removal::Removal> {
        let files = handle.with_metadata(|meta| {
            meta.file_infos
                .iter()
                .filter(|file| !file.attrs.padding)
                .map(|file| file.relative_filename.clone())
                .collect()
        })?;
        crate::removal::Removal::new(
            handle.info_hash().as_string(),
            handle.output_folder().into(),
            files,
        )
    }

    async fn inspect_removal(handle: Arc<ManagedTorrent>) -> Result<RemovalPreview> {
        let info_hash = handle.info_hash().as_string();
        let folder = handle.output_folder().to_owned();
        let inventory = removal_inventory::DISK_SCANS.read(move |cancel| {
            if cancel.is_cancelled() {
                return Err(std::io::Error::from(ErrorKind::Interrupted).into());
            }
            let plan = Self::removal_plan(&handle)?;
            drop(handle);
            plan.inventory(|| cancel.is_cancelled())
        }).await?;
        Ok(RemovalPreview::from_inventory(info_hash, folder, inventory))
    }

    #[cfg(test)]
    pub async fn removal_preview(&self, id: usize) -> Result<RemovalPreview> {
        Self::inspect_removal(self.handle(id)?).await
    }

    pub(crate) fn transfer_target(&self, id: usize, hash: &str) -> TransferTarget {
        // Session slots are reused, including when the same .torrent is added again.
        // A pending command must not keep the old transfer's files open.
        let source = self.checked_handle(id, hash).ok().map(|handle| Arc::downgrade(&handle)).unwrap_or_default();
        TransferTarget { id, hash: hash.to_owned(), source }
    }

    pub(crate) async fn removal_preview_confirmed(&self, target: &TransferTarget) -> Result<RemovalPreview> {
        Self::inspect_removal(target.resolve(self)?).await
    }

    pub(crate) async fn remove_group_confirmed(
        &self,
        targets: &[TransferTarget],
        previews: Option<&[RemovalPreview]>,
    ) -> GroupRemovalResult {
        let _lock = self.mutations.lock().await;
        let mut result = GroupRemovalResult::default();
        let mut seen = HashSet::new();
        let by_hash = previews.map(|list| {
            let mut by_hash = std::collections::HashMap::new();
            for preview in list {
                by_hash
                    .entry(preview.info_hash.as_str())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(preview));
            }
            by_hash
        });
        for target in targets {
            let (id, hash) = (target.id, &target.hash);
            if !seen.insert((id, hash.as_str())) {
                continue;
            }
            let removed = async {
                let handle = target.resolve(self)?;
                let preview = by_hash
                    .as_ref()
                    .map(|previews| {
                        previews
                            .get(hash.as_str())
                            .copied()
                            .flatten()
                            .context(PREVIEW_CHANGED)
                    })
                    .transpose()?;
                self.detach_transfer(&handle, preview.is_some(), preview).await
            }
            .await;
            match removed {
                Ok(cleanup) => {
                    result.removed.push((id, hash.clone()));
                    if let Err(error) = self.finish_removed_files(hash, cleanup).await {
                        result.errors.push(format!("#{id}: {error:#}"));
                    }
                }
                Err(error) => result.errors.push(format!("#{id}: {error:#}")),
            }
        }
        if !result.removed.is_empty()
            && let Err(error) = self.queue.after_removal(&self.session, &result.removed).await
        {
            result.errors.push(format!("{error:#}"));
        }
        result
    }

    #[cfg(test)]
    pub async fn remove_confirmed(
        &self,
        id: usize,
        delete_files: bool,
        expected_hash: Option<String>,
    ) -> Result<()> {
        let _lock = self.mutations.lock().await;
        ensure!(
            !delete_files || expected_hash.is_some(),
            "Confirma qué descarga y archivos quieres eliminar."
        );
        let Some(handle) = self.session.get(id.into()) else {
            if delete_files
                && let Some(hash) = expected_hash
                && self
                    .session
                    .get(hash.parse::<librqbit::dht::Id20>()?.into())
                    .is_none()
                && crate::removal::finish_pending(&self.state_dir, &hash, true)?
            {
                return Ok(());
            }
            bail!("Este torrent ya no está en la biblioteca.");
        };
        let hash = handle.info_hash().as_string();
        ensure!(
            expected_hash.as_ref().is_none_or(|value| *value == hash),
            "La descarga seleccionada ha cambiado. Vuelve a abrir sus opciones."
        );
        let cleanup = self.detach_transfer(&handle, delete_files, None).await?;
        let files = self.finish_removed_files(&hash, cleanup).await;
        let queue = self.queue.after_removal(&self.session, &[(id, hash)]).await;
        match (files, queue) {
            (Err(files), Err(queue)) => bail!("{files:#}\n{queue:#}"),
            (files, queue) => files.and(queue),
        }
    }

    // The caller holds the library mutation lock. Once this returns Ok the
    // persistent row is gone, even if final disposal of staged files fails.
    async fn detach_transfer(
        &self,
        handle: &Arc<ManagedTorrent>,
        delete_files: bool,
        preview: Option<&RemovalPreview>,
    ) -> Result<Option<Arc<Removal>>> {
        let hash = handle.info_hash().as_string();
        if let Some(preview) = preview {
            ensure!(
                preview.info_hash == hash
                    && preview.folder == handle.output_folder()
                    && preview.unavailable.is_none(),
                PREVIEW_CHANGED
            );
        }
        crate::removal::finish_pending(&self.state_dir, &hash, false)?;
        ensure!(!handle.manually_checking(), "Espera a que termine la verificación de los archivos y vuelve a intentarlo.");
        let mut plan = None;
        let mut was_active = false;
        if delete_files {
            let state = handle.scheduling_state().0;
            ensure!(
                !matches!(state, TorrentStatsState::Initializing { .. }),
                "Espera a que termine la verificación de los archivos y vuelve a intentarlo."
            );
            let mut stage = Self::removal_plan(handle)?;
            was_active = matches!(state, TorrentStatsState::Live);
            if was_active {
                self.session.pause_for_removal(handle)?;
            }
            let state = self.state_dir.clone();
            let preview = preview.cloned();
            let result = tokio::task::spawn_blocking(move || -> Result<Removal> {
                stage.prepare(&state, preview.as_ref())?;
                if let Err(error) = stage.stage() {
                    stage.finish(&state,false).context("No se pudo restaurar la descarga. Cierra sus archivos y vuelve a intentarlo.")?;
                    if error.chain().any(|cause| cause.to_string() == PREVIEW_CHANGED) {
                        return Err(error);
                    }
                    bail!("No se pudieron apartar los archivos. Cierra los que estén abiertos y vuelve a intentarlo. {error:#}");
                }
                Ok(stage)
            }).await?;
            match result {
                Ok(removal) => plan = Some(Arc::new(removal)),
                Err(error) => {
                    if was_active
                        && crate::removal::finish_pending(&self.state_dir, &hash, false).is_ok()
                    {
                        self.session.unpause(handle).await.context("La retirada se canceló. Reanuda la descarga cuando los archivos estén disponibles.")?;
                    }
                    return Err(error);
                }
            }
        }
        let detach = self.session.delete(handle.id().into(), false).await;
        if let Err(error) = detach {
            if let Some(removal) = plan {
                removal.finish(&self.state_dir, false)?;
            }
            if was_active {
                self.session.unpause(handle).await?;
            }
            return Err(error).context("No se pudo quitar el torrent de la biblioteca.");
        }
        if let Some(media) = self.media.get() {
            media.revoke(handle);
        }
        self.transfer_detached(handle.id(), &hash);
        Ok(plan)
    }

    fn transfer_detached(&self, id: usize, hash: &str) {
        self.selection_revision.fetch_add(1, Ordering::Release);
        // A request left by an unwritable preferences file is discarded before
        // reimporting, or by Folders::load when it sees the absent session row.
        let _ = self.folders.forget(hash);
        self.space_waits.cancel(id, hash);
    }

    async fn finish_removed_files(&self, hash: &str, plan: Option<Arc<Removal>>) -> Result<()> {
        let scene_cleanup = scenes::discard(&self.state_dir, hash);
        self.scene_revision.fetch_add(1, Ordering::Release);
        if let Some(removal) = plan {
            let state = self.state_dir.clone();
            tokio::task::spawn_blocking(move || removal.finish(&state,true)).await?
                .context("La transferencia se quitó. Cierra los archivos que estén abiertos y vuelve a intentarlo para terminar el borrado.")?;
        }
        scene_cleanup
    }

    pub async fn media_url(&self, id: usize, index: usize) -> Result<String> {
        let _lock = self.mutations.lock().await;
        let handle = self.handle(id)?;
        let (media, file) = self.media_file(&handle, index, false).await?;
        media.url(&handle, file)
    }

    pub(crate) async fn hold_library_mutation(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mutations.lock().await
    }

    pub(crate) async fn observed_media_url(
        &self, id: usize, index: usize, expected_hash: &str,
    ) -> Result<(String, crate::stream::ReadActivity)> {
        let _lock = self.mutations.lock().await;
        let handle = self.checked_handle(id, expected_hash)?;
        let (media, file) = self.media_file(&handle, index, true).await?;
        media.observed_url(&handle, file)
    }

    async fn media_file(
        &self, handle: &ManagedTorrent, index: usize, allow_paused: bool,
    ) -> Result<(&MediaServer, FileRow)> {
        ensure!(!handle.manually_checking(), "Espera a que termine la verificación de los archivos y vuelve a intentarlo.");
        let (wanted, progress) = handle.stream_file_progress(index);
        let file = handle
            .with_metadata(|m| {
                m.file_infos
                    .get(index)
                    .filter(|file| !file.attrs.padding)
                    .map(|file| FileRow::new(index, file, progress, wanted, handle.file_priority(index)))
            })?
            .context("El archivo ya no está disponible")?;
        ensure!(file.playable && file.bytes > 0, "Selecciona un archivo de audio o vídeo");
        ensure!(
            file.wanted || file.progress_bytes == Some(file.bytes),
            "Incluye este archivo en la descarga para reproducirlo."
        );
        if !allow_paused && handle.is_paused() && file.progress_bytes.unwrap_or(0) < file.bytes {
            bail!("Reanuda la descarga para reproducir este archivo");
        }
        let media = self
            .media
            .get_or_try_init(|| MediaServer::start(&self.session))
            .await
            .context("No se pudo abrir el puerto local para reproducir el archivo")?;
        Ok((media, file))
    }

    pub async fn stop(&self) {
        self.space_waits.shutdown();
        self.queue.cancel.cancel();
        let _lock = self.mutations.lock().await;
        // The periodic writer has stopped. Give a previously blocked save
        // one last chance before session shutdown pauses *all* transfers.
        if self.queue.retry_share_stops(&self.session).await.is_err() {
            crate::diagnostics::queue_update_failed();
        }
        self.session.stop().await;
        // The writer can fail during shutdown. Sample after the peer tasks
        // stop so a substituted drive cannot be mistaken for the original
        // when the library is opened again.
        let guarded = self.folders.guarded_transfer_ids();
        let (origins, recovered) = self.session.with_torrents(|torrents| {
            let (mut origins, mut recovered) = (Vec::new(), Vec::new());
            for (id, handle) in torrents {
                let (failed, verified) = handle.with_state(|state| (
                    state.drive_write_failed(),
                    matches!(state, librqbit::ManagedTorrentState::Paused(_) | librqbit::ManagedTorrentState::Live(_)),
                ));
                if !failed && !(verified && guarded.contains(&id)) { continue; }
                if let Some(identity) = handle.shared().storage_folder_id() {
                    let target = if failed { &mut origins } else { &mut recovered };
                    target.push((id, handle.info_hash().as_string(), handle.output_folder().to_owned(), identity));
                }
            }
            (origins, recovered)
        });
        if !origins.is_empty() || !recovered.is_empty() {
            let folders = self.folders.clone();
            let saved = tokio::task::spawn_blocking(move || folders.save_drive_recovery(origins, recovered)).await;
            if !matches!(saved, Ok(Ok(()))) {
                crate::diagnostics::operation_failed();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        time::timeout,
    };

    pub(super) fn offline_options() -> SessionOptions {
        SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ipv4_only: true,
            ..Default::default()
        }
    }

    // Generate an ordinary PCM WAV with enough data to span several BitTorrent pieces.
    fn sample_wav() -> Vec<u8> {
        let samples = 256 * 1024u32;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + samples).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes()); // PCM
        bytes.extend(1u16.to_le_bytes()); // mono
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(8u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(samples.to_le_bytes());
        bytes.extend((0..samples).map(|i| (i % 251) as u8));
        bytes
    }

    pub(super) async fn request(
        url: &str,
        method: &str,
        range: Option<&str>,
    ) -> Result<(String, Vec<u8>)> {
        let url = Url::parse(url)?;
        let authority = format!("127.0.0.1:{}", url.port().unwrap());
        let mut client = TcpStream::connect(&authority).await?;
        let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
        let request = format!(
            "{method} {} HTTP/1.1\r\nHost: {authority}\r\n{range}Connection: close\r\n\r\n",
            url.path()
        );
        client.write_all(request.as_bytes()).await?;
        let mut response = Vec::new();
        client.read_to_end(&mut response).await?;
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .context("Incomplete HTTP response")?;
        Ok((
            String::from_utf8(response[..split].to_vec())?.to_lowercase(),
            response[split + 4..].to_vec(),
        ))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn loopback_magnet_stream_and_persistent_library() -> Result<()> {
        timeout(Duration::from_secs(60), async {
            let temp = tempfile::tempdir()?;
            let seed = temp.path().join("seed");
            let downloads = temp.path().join("downloads");
            let state = temp.path().join("session");
            fs::create_dir(&seed)?;
            let source = seed.join("muestra.wav");
            let original = sample_wav();
            fs::write(&source, &original)?;
            let seeder = Session::new_with_opts(
                seed,
                SessionOptions {
                    listen: Some(ListenerOptions {
                        listen_addr: ([127, 0, 0, 1], 0).into(),
                        ..Default::default()
                    }),
                    ..offline_options()
                },
            )
            .await?;
            let (metainfo, seed_handle) = seeder
                .create_and_serve_torrent(
                    &source,
                    librqbit::CreateTorrentOptions {
                        piece_length: Some(16 * 1024),
                        ..Default::default()
                    },
                )
                .await?;
            seed_handle.wait_until_completed().await?;
            let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
            assert!(engine.session.listen_addr().is_none());
            assert!(engine.session.get_dht().is_none());
            assert!(engine.media.get().is_none());
            // With no discovery or peer addresses this torrent cannot finish. Its first
            // verified piece must already be readable, independently of machine speed.
            let folder = downloads.join(metainfo.info_hash().as_string());
            fs::create_dir(&folder)?;
            fs::write(folder.join("muestra.wav"), &original[..16 * 1024])?;
            let partial = engine.add_bytes(metainfo.as_bytes()?.to_vec()).await?;
            engine.handle(partial)?.wait_until_initialized().await?;
            assert_eq!(engine.list()[0].progress_bytes, 16 * 1024);
            assert_eq!(engine.files(partial)?[0].progress_bytes, Some(16 * 1024));
            let overview = engine.handle(partial)?.stats_without_file_progress();
            assert_eq!(overview.file_progress.capacity(), 0);
            assert_eq!(overview.progress_bytes, 16 * 1024);
            // Playback can start immediately. A subtitle spanning two pieces
            // still needs read-ahead when only its first piece is verified.
            let handle = engine.handle(partial)?;
            assert!(handle.prioritize_stream_start(0).is_none());
            assert!(handle.prioritize_stream_prefix(0, 16 * 1024 + 1).is_some());
            let hash = metainfo.info_hash().as_string();
            for scope in [None, Some(0)] {
                let map = engine.piece_map(partial, &hash, scope)?.unwrap();
                assert_eq!((map.verified, map.verified_bytes, map.readable_prefix), (1, 16 * 1024, 16 * 1024));
            }
            assert!(engine.piece_map(partial, &hash, Some(1))?.is_none());
            assert!(engine.piece_map(partial, &"0".repeat(40), None).is_err());
            assert!(engine.media_url(partial, 1).await.is_err());
            assert!(engine.media.get().is_none());
            let early = engine.media_url(partial, 0).await?;
            let (local_url, local_reader) = engine.observed_media_url(partial, 0, &hash).await?;
            assert!(local_reader.first_piece_verified());
            assert!(!handle.file_byte_verified(1, 0) && !handle.file_byte_verified(0, original.len() as u64));
            assert_eq!(local_reader.verified_window(16_000, 20_000).await.as_deref(), Some(&original[16_000..16_384]));
            assert_eq!(local_reader.verified_window(16_384, 20_000).await.as_deref(), Some(&[][..]));
            assert!(local_reader.verified_window(u64::MAX, 20).await.is_none());
            assert!(local_reader.wait_for_verified_offsets(&[16_384, 43]).await);
            assert!(!local_reader.wait_for_verified_offsets(&[original.len() as u64]).await);
            assert!(local_reader.first_request().is_none());
            assert_eq!(handle.file_range_verified(0, 0, 16_384), Some(true));
            assert_eq!(handle.file_range_verified(0, 16_383, 2), Some(false));
            assert_eq!(handle.file_range_verified(0, 16_383, u64::MAX), None);
            assert_eq!(handle.file_range_verified(0, 16_384, 0), None);
            assert_eq!(handle.file_range_verified(1, 0, 1), None);
            // Only an explicitly identified, optional index may be bypassed.
            // The ordinary URL and a positioned input still wait for real data.
            let missing = Some("bytes=16384-16400");
            let (opening_url, opening) = engine.observed_media_url(partial, 0, &hash).await?;
            opening.set_optional_index(16_384, true);
            assert!(request(&opening_url, "HEAD", missing).await?.0.starts_with("http/1.1 206"));
            assert!(!opening.retry_index_on_seek().await);
            let (status, bytes) = timeout(Duration::from_secs(2), request(&opening_url, "GET", missing)).await??;
            assert!(status.starts_with("http/1.1 503") && bytes.is_empty());
            assert!(opening.skipped_local_index() && opening.first_request().is_none());
            assert!(!opening.retry_index_on_seek().await);
            assert_eq!(request(&opening_url, "GET", Some("bytes=0-43")).await?.1, original[..44]);
            opening.allow_index_fallback(false);
            local_reader.set_optional_index(16_384, false);
            for url in [&early, &local_url, &opening_url] {
                assert!(timeout(Duration::from_millis(150), request(url, "GET", missing)).await.is_err());
            }
            assert!(!local_reader.retry_index_on_seek().await);
            opening.allow_index_fallback(true);
            let response = timeout(Duration::from_secs(2), request(&opening_url, "GET", missing)).await??;
            assert!(response.0.starts_with("http/1.1 503") && response.1.is_empty());
            assert!(!opening.retry_index_on_seek().await);
            drop(opening);
            engine.pause(partial).await?;
            assert!(local_reader.first_piece_verified());
            let (status, bytes) = request(&local_url, "GET", Some("bytes=16384-16400")).await?;
            assert!(status.starts_with("http/1.1 503"));
            assert!(bytes.is_empty() && !status.contains("content-range:"));
            assert!(!local_reader.retry_index_on_seek().await);
            assert!(request(&local_url, "HEAD", Some("bytes=16384-16400")).await?.0.starts_with("http/1.1 206"));
            assert_eq!(request(&local_url, "GET", Some("bytes=15000-15050")).await?.1, original[15_000..15_051]);
            engine.resume(partial).await?;
            assert!(local_reader.retry_index_on_seek().await);
            assert_eq!(handle.file_range_verified(0, 16_384, 1), Some(false));
            drop(local_reader);
            assert_eq!(Url::parse(&early)?.host_str(), Some("127.0.0.1"));
            assert_eq!(
                request(&early, "GET", Some("bytes=0-43")).await?.1,
                original[..44]
            );
            assert_eq!(engine.list()[0].state, "downloading");
            assert!(engine.list()[0].discovery_hint.is_some());
            // A player can already be waiting on the next missing piece when its
            // transfer is removed. Revocation must close this response too.
            let endpoint = Url::parse(&early)?;
            let mut reader = TcpStream::connect(("127.0.0.1",endpoint.port().unwrap())).await?;
            reader.write_all(format!("GET {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n", endpoint.path()).as_bytes()).await?;
            let mut received = Vec::new();
            while !received.windows(8).any(|w| w == b"\r\n\r\nRIFF") {
                let mut chunk = [0; 1024];
                let n = reader.read(&mut chunk).await?;
                ensure!(n > 0, "Falta la primera pieza del audio");
                received.extend_from_slice(&chunk[..n]);
            }
            engine.remove(partial).await?;
            let read = timeout(Duration::from_secs(3), reader.read_to_end(&mut received)).await?;
            if let Err(error) = read {
                assert!(matches!(error.kind(),std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::UnexpectedEof));
            }
            assert!(received.len() < original.len());

            // A tail-index probe must return verified metadata even if the opening
            // piece and the entire middle are missing and there are no peers.
            let tail_len = original.len() % (16 * 1024);
            let mut tail_only = vec![0; original.len()];
            let tail = original.len() - tail_len;
            tail_only[tail..].copy_from_slice(&original[tail..]);
            fs::write(folder.join("muestra.wav"), tail_only)?;
            let partial = engine.add_bytes(metainfo.as_bytes()?.to_vec()).await?;
            let handle = engine.handle(partial)?;
            handle.wait_until_initialized().await?;
            assert_eq!(engine.files(partial)?[0].progress_bytes, Some(tail_len as u64));
            let hint = handle.prioritize_stream_start(0);
            assert!(hint.is_some());
            let media = engine.media_url(partial, 0).await?;
            let start = std::time::Instant::now();
            let (_, result) = timeout(Duration::from_secs(3), request(&media, "GET", Some("bytes=-32"))).await??;
            assert_eq!(result, original[original.len()-32..]);
            eprintln!("Verified 32-byte suffix without initial piece or peers: {:?}", start.elapsed());
            drop(hint);
            let (_, observation) = engine.observed_media_url(partial, 0, &hash).await?;
            assert!(!observation.first_piece_verified());
            let waiting = observation.wait_for_verified_offsets(&[0]);
            tokio::pin!(waiting);
            assert!(timeout(Duration::from_millis(30), &mut waiting).await.is_err());
            engine.remove(partial).await?;
            assert!(!timeout(Duration::from_secs(2), waiting).await?);

            // Resolve the real magnet over loopback and fetch the missing pieces.
            let magnet = format!(
                "{}&x.pe={}",
                metainfo.as_magnet(),
                seeder.listen_addr().unwrap()
            );
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            assert!(
                engine
                    .add_magnet(magnet.clone(), cancelled)
                    .await?
                    .is_none()
            );
            assert!(engine.list().is_empty());
            assert!(
                engine
                    .add_magnet(metainfo.as_magnet().to_string(), CancellationToken::new())
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("DHT")
            );
            let Some(MagnetLookup::Metadata { bytes, peers }) = engine
                .discover_magnet(magnet, CancellationToken::new())
                .await?
            else {
                bail!("faltan los metadatos de prueba");
            };
            assert!(engine.list().is_empty());
            assert!(!peers.is_empty());
            let id = engine
                .add_prepared(bytes, None, peers, true, Some(vec![0]))
                .await?;
            engine.handle(id)?.wait_until_initialized().await?;
            let share = engine.share_transfer(id, &hash)?;
            let export = share.torrent_bytes(false)?;
            let original_metainfo = metainfo.as_bytes()?;
            assert_eq!(librqbit::torrent_from_bytes(&export)?.info.raw_bytes,
                       librqbit::torrent_from_bytes(&original_metainfo)?.info.raw_bytes);
            assert!(!share.magnet(false)?.contains("x.pe"));
            assert_eq!(engine.list()[0].state, "paused");
            let (_, observation) = engine.observed_media_url(id, 0, &hash).await?;
            let waiting = observation.wait_for_verified_offsets(&[0, 16_384]);
            tokio::pin!(waiting);
            assert!(timeout(Duration::from_millis(30), &mut waiting).await.is_err());
            engine.resume(id).await?;
            assert!(timeout(Duration::from_secs(15), waiting).await?);
            assert!(observation.first_request().is_none());
            let url = engine.media_url(id, 0).await?;
            let (head, body) = request(&url, "HEAD", None).await?;
            assert!(head.starts_with("http/1.1 200"));
            assert!(head.contains(&format!("content-length: {}", original.len())));
            assert!(body.is_empty());
            let (head, bytes) = request(&url, "GET", Some("bytes=32000-32999")).await?;
            assert!(head.starts_with("http/1.1 206"));
            assert!(head.contains(&format!(
                "content-range: bytes 32000-32999/{}",
                original.len()
            )));
            assert_eq!(bytes, &original[32000..33000]);
            assert!(
                request(&url, "GET", Some("bytes=999999-"))
                    .await?
                    .0
                    .starts_with("http/1.1 416")
            );
            engine.handle(id)?.wait_until_completed().await?;
            // Repeat discovery with only the torrent's tracker, as an outbound-only
            // peer would on a network that permits HTTP but blocks inbound BitTorrent.
            engine.remove(id).await?;
            let peer = seeder.listen_addr().unwrap();
            let mut answer = b"d8:intervali60e5:peers6:".to_vec();
            answer.extend_from_slice(&[127, 0, 0, 1]);
            answer.extend_from_slice(&peer.port().to_be_bytes());
            answer.push(b'e');
            let tracker = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
            let tracker_url = format!("http://{}/announce", tracker.local_addr()?);
            let router = axum::Router::new().route(
                "/announce",
                axum::routing::get(move || {
                    let answer = answer.clone();
                    async move { answer }
                }),
            );
            let tracker_task = tokio::spawn(async move { axum::serve(tracker, router).await });
            let mut magnet = Url::parse(&metainfo.as_magnet().to_string())?;
            magnet.query_pairs_mut().append_pair("tr", &tracker_url);
            // Remove the test's downloaded file so this leg verifies actual payload
            // transfer from the announced peer, independently of the earlier x.pe leg.
            fs::remove_file(folder.join("muestra.wav"))?;
            let id = engine
                .add_magnet(magnet.into(), CancellationToken::new())
                .await?
                .unwrap();
            engine.handle(id)?.wait_until_completed().await?;
            assert_eq!(fs::read(folder.join("muestra.wav"))?, original);
            // Repeat from a trackerless torrent. The added tracker must deliver actual
            // peers to the already-running transfer without replacing its media grant.
            engine.remove(id).await?;
            fs::remove_file(folder.join("muestra.wav"))?;
            let id = engine.add_bytes(metainfo.as_bytes()?.to_vec()).await?;
            engine.handle(id)?.wait_until_initialized().await?;
            assert_eq!(engine.list()[0].progress_bytes, 0);
            let grant = engine.media_url(id, 0).await?;
            engine
                .set_tracker_list(id, vec![], vec![tracker_url.clone()])
                .await?;
            engine.handle(id)?.wait_until_completed().await?;
            assert_eq!(request(&grant, "GET", None).await?.1, original);
            tracker_task.abort();
            assert_eq!(engine.add_bytes(metainfo.as_bytes()?.to_vec()).await?, id);
            assert_eq!(engine.list().len(), 1);
            assert_eq!(engine.files(id)?[0].path, "muestra.wav");
            engine.pause(id).await?;
            engine.stop().await;
            drop(engine);
            seeder.stop().await;
            let restored = Engine::new(downloads.clone(), state, false).await?;
            restored.handle(id)?.wait_until_initialized().await?;
            assert_eq!(restored.list()[0].state, "paused");
            let file = &restored.files(id)?[0];
            assert_eq!(file.progress_bytes, Some(file.bytes));
            restored.resume(id).await?;
            let url = restored.media_url(id, 0).await?;
            assert_eq!(request(&url, "GET", None).await?.1, original);
            restored.remove(id).await?;
            assert!(restored.list().is_empty());
            assert!(
                request(&url, "GET", None)
                    .await?
                    .0
                    .starts_with("http/1.1 404")
            );
            let saved = downloads
                .join(metainfo.info_hash().as_string())
                .join("muestra.wav");
            assert_eq!(fs::read(saved)?, original);
            restored.stop().await;
            Ok(())
        })
        .await?
    }

    #[cfg(windows)]
    #[test]
    fn opening_a_manifest_folder_pins_its_chain_and_rejects_a_replacement() -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let temp = tempfile::tempdir()?;
        let parent = dunce::canonicalize(temp.path())?;
        let root = parent.join("Atlas");
        let mut relative = PathBuf::from("Disco");
        while root.join(&relative).as_os_str().encode_wide().count() < 300 {
            relative.push("Subcarpeta con espacios y tildes [á]");
        }
        let leaf = root.join(&relative);
        fs::create_dir_all(&leaf)?;
        let initial = recheck_storage::directory_identity(&root)?;
        let destination = resolve_folder(&root, &relative)?;
        assert_eq!(destination.as_ref(), dunce::canonicalize(&leaf)?);
        let parked = parent.join("temporary");
        for dir in [&root, &root.join("Disco"), &leaf] {
            assert!(fs::rename(dir, &parked).is_err());
        }
        drop(destination);
        fs::rename(&root, &parked)?;
        fs::create_dir(&root)?;
        assert!(check_storage_directory(&root, Some(initial)).is_err());
        check_storage_directory(&parked, Some(initial))?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chosen_folder_and_relocation_survive_restart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let default = path.join("Predeterminada");
        let custom = path.join("Colección");
        let per_torrent = path.join("Entrada");
        let moved = path.join("Archivo");
        let state = path.join("Sesión");
        for root in [&custom, &per_torrent, &moved] {
            fs::create_dir(root)?;
        }
        let source = path.join("Álbum");
        let nested = Path::new("Disco").join("pista.wav");
        fs::create_dir_all(source.join("Disco"))?;
        let payload = sample_wav();
        fs::write(source.join(&nested), &payload)?;
        let seed = Session::new_with_opts(path.to_owned(), offline_options()).await?;
        let (meta, _) = seed
            .create_and_serve_torrent(&source, librqbit::CreateTorrentOptions::default())
            .await?;
        let bytes = meta.as_bytes()?;
        let hash = meta.info_hash().as_string();
        let initial_folder = per_torrent.join(&hash);
        fs::create_dir_all(initial_folder.join("Disco"))?;
        fs::write(initial_folder.join(&nested), &payload)?;
        let initial_folder = dunce::canonicalize(initial_folder)?;

        let engine = Engine::new(default.clone(), state.clone(), false).await?;
        engine.set_default_folder(custom.clone())?;
        let imported = engine.import_prepared(bytes.to_vec(), Some(per_torrent.clone()), Vec::new(), false, None).await?;
        assert!(imported.created);
        let id = imported.id;
        engine.handle(id)?.wait_until_completed().await?;
        let duplicate = engine.import_prepared(bytes.to_vec(), Some(custom.clone()), Vec::new(), true, None).await?;
        assert!(!duplicate.created);
        assert_eq!(duplicate.id, id);
        assert!(!engine.handle(id)?.is_paused());
        assert_eq!(engine.folder_status(id)?.path, initial_folder);
        #[cfg(windows)] {
            assert_eq!(engine.file_to_reveal(id, &hash, 0)?.path, initial_folder.join(&nested));
            assert!(engine.file_to_reveal(id, "another-hash", 0).is_err());
            assert!(engine.file_to_reveal(id, &hash, 12).is_err());
        }
        assert_eq!(engine.manifest_folder(id, &hash, "")?.as_ref(), initial_folder);
        assert_eq!(engine.manifest_folder(id, &hash, "Disco")?.as_ref(), initial_folder.join("Disco"));
        for relative in ["", "Disco"] {
            assert!(engine.manifest_folder(id, "another-hash", relative).is_err());
        }
        for invalid in ["Otra", "Disc", "Disco/pista.wav", "Disco/..", "../Disco", "/Disco", "Disco//"] {
            assert!(engine.manifest_folder(id, &hash, invalid).is_err(), "{invalid}");
        }
        assert_eq!(engine.add_bytes(bytes.to_vec()).await?, id);
        assert!(!custom.join(&hash).exists());
        let target = engine.transfer_target(id, &hash);
        let stale = engine.transfer_target(id, "another-hash");
        assert!(engine.preview_move(&stale, moved.clone()).await.is_err());
        let review = engine.preview_move(&target, moved.clone()).await?;
        assert_eq!(review.source, initial_folder);
        assert_eq!((review.files.len(), review.bytes), (1, payload.len() as u64));
        assert!(engine.confirm_move(&stale, review.clone(), false).await.is_err());
        fs::create_dir(moved.join(&hash))?;
        assert!(engine.confirm_move(&target, review.clone(), true).await.is_err());
        fs::remove_dir(moved.join(&hash))?;
        engine.pause(id).await?;
        let overview = engine.handle(id)?.stats_without_file_progress();
        assert_eq!(overview.file_progress.capacity(), 0);
        assert_eq!((overview.progress_bytes, overview.total_bytes), (payload.len() as u64, payload.len() as u64));
        assert_eq!(engine.handle(id)?.stats().file_progress, [payload.len() as u64]);
        engine.confirm_move(&target, review, false).await?;
        engine.cancel_move(&target, engine.folder_status(id)?.pending_token.unwrap()).await?;
        assert!(engine.folder_status(id)?.pending_path.is_none());
        engine.schedule_move(id, &hash, moved.clone()).await?;
        fs::write(initial_folder.join("notas.txt"), b"conservar")?;
        engine.stop().await;
        drop(engine);

        let restored = Engine::new(default.clone(), state.clone(), false).await?;
        restored.handle(id)?.wait_until_initialized().await?;
        assert_eq!(restored.default_folder(), dunce::canonicalize(&custom)?);
        let failed = restored.folder_status(id)?;
        assert!(failed.move_error.unwrap().contains("notas.txt"));
        assert_eq!(failed.path, initial_folder);
        assert_eq!(fs::read(initial_folder.join("notas.txt"))?, b"conservar");
        fs::remove_file(initial_folder.join("notas.txt"))?;
        restored.stop().await;
        drop(restored);

        fs::remove_dir(&custom)?; // Simulate an unavailable default storage device.
        let restored = Engine::new(default, state, false).await?;
        restored.handle(id)?.wait_until_initialized().await?;
        let committed = restored.folder_status(id)?;
        assert!(committed.pending_path.is_none() && committed.move_error.is_none());
        assert_eq!(committed.path, dunce::canonicalize(moved.join(&hash))?);
        assert_eq!(restored.list()[0].state, "paused");
        assert_eq!(restored.list()[0].progress_bytes, payload.len() as u64);
        assert_eq!(fs::read(committed.path.join(nested))?, payload);
        assert!(!initial_folder.exists());
        restored.remove(id).await?;
        assert!(restored.add_bytes(bytes.to_vec()).await.is_err());
        assert!(!custom.exists());
        restored.stop().await;
        seed.stop().await;
        Ok(())
    }

    #[test]
    fn portable_filenames_reject_reserved_devices_and_separators() {
        for invalid in [
            "",
            "..",
            "aux.jpg",
            "c:movie.mp4",
            "dir/movie",
            "dir\\movie",
            "CONOUT$",
            "video. ",
        ] {
            assert!(check_component(invalid).is_err());
        }
        assert!(check_component("Capítulo 2.mp4").is_ok());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn file_selection_survives_restart_and_revokes_incomplete_media() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("Álbum");
        fs::create_dir(&source)?;
        let piece = vec![3; 16 * 1024];
        fs::write(source.join("Pista 1.wav"), &piece)?;
        fs::write(source.join("Pista 2.wav"), vec![7; piece.len()])?;
        let seeder = Session::new_with_opts(temp.path().to_owned(), offline_options()).await?;
        let (meta, _) = seeder
            .create_and_serve_torrent(
                &source,
                librqbit::CreateTorrentOptions {
                    piece_length: Some(piece.len() as u32),
                    ..Default::default()
                },
            )
            .await?;
        let root = temp.path().join("descargas");
        let state = temp.path().join("sesion");
        let dir = root.join(meta.info_hash().as_string());
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("Pista 1.wav"), &piece)?;
        let engine = Engine::new(root.clone(), state.clone(), false).await?;
        let id = engine.add_bytes(meta.as_bytes()?.to_vec()).await?;
        engine.handle(id)?.wait_until_initialized().await?;
        let files = engine.files(id)?;
        let complete = files
            .iter()
            .find(|f| f.path.ends_with("1.wav"))
            .unwrap()
            .index;
        let other = files.iter().find(|f| f.index != complete).unwrap().index;
        let hash = engine.handle(id)?.info_hash().as_string();
        let (old_url, partial_reader) = engine.observed_media_url(id, other, &hash).await?;
        let (_, complete_reader) = engine.observed_media_url(id, complete, &hash).await?;
        assert!(!partial_reader.complete_at_open());
        assert!(complete_reader.complete_at_open());
        assert!(engine.set_file_selection(id, vec![]).await.is_err());
        assert!(engine.set_file_selection(id, vec![7]).await.is_err());
        let selected = engine.set_file_selection(id, vec![complete]).await?;
        assert!(partial_reader.revoked() && partial_reader.blocks_completion());
        assert!(partial_reader.verified_window(0, 1024).await.is_none());
        assert!(!complete_reader.revoked());
        assert_eq!(selected.iter().filter(|f| f.wanted).count(), 1);
        assert!(engine.media_url(id, other).await.is_err());
        assert!(
            request(&old_url, "HEAD", None)
                .await?
                .0
                .starts_with("http/1.1 404")
        );
        assert_eq!(engine.list()[0].total_bytes, piece.len() as u64);
        engine.pause(id).await?;
        engine.stop().await;
        drop(engine);
        let restored = Engine::new(root, state, false).await?;
        restored.handle(id)?.wait_until_initialized().await?;
        assert_eq!(
            restored
                .files(id)?
                .iter()
                .filter(|f| f.wanted)
                .map(|f| f.index)
                .collect::<Vec<_>>(),
            vec![complete]
        );
        let restored_files = restored
            .set_file_selection(id, vec![other, complete])
            .await?;
        assert!(restored_files.iter().all(|f| f.wanted));
        assert_eq!(restored.list()[0].total_bytes, (2 * piece.len()) as u64);
        restored.stop().await;
        seeder.stop().await;
        Ok(())
    }
}
