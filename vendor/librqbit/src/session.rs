use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io::Read,
    net::SocketAddr,
    num::NonZeroU32,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use crate::{
    ApiError, CreateTorrentOptions, FileInfos, ManagedTorrent, ManagedTorrentShared,
    api::TorrentIdOrHash,
    api_error::WithStatus,
    bitv_factory::{BitVFactory, NonPersistentBitVFactory},
    create_torrent,
    create_torrent_file::CreateTorrentResult,
    dht_utils::{ReadMetainfoResult, read_metainfo_from_peer_receiver},
    file_info::{FilePriority, FilePriorityOverrides},
    ip_ranges::IpRanges,
    limits::{InitialShareTarget, Limits, LimitsConfig},
    listen::{Accept, ListenerOptions},
    merge_streams::merge_streams,
    peer_connection::PeerConnectionOptions,
    read_buf::ReadBuf,
    session_persistence::{SessionPersistenceStore, TransferUpdate, json::JsonSessionPersistenceStore, valid_share_target},
    session_stats::SessionStats,
    spawn_utils::BlockingSpawner,
    storage::{
        BoxStorageFactory, StorageFactoryExt, TorrentStorage, filesystem::FilesystemStorageFactory,
    },
    stream_connect::{
        ConnectionKind, ConnectionOptions, SocksProxyConfig, StreamConnector, StreamConnectorArgs,
    },
    torrent_state::{
        ManagedTorrentHandle, ManagedTorrentLocked, ManagedTorrentOptions, ManagedTorrentState, PayloadTotals,
        TorrentMetadata, TorrentStateLive, ObservedTracker, TrackerObservation, TrackerObservations, initializing::TorrentStateInitializing,
    },
    type_aliases::{BoxAsyncReadVectored, BoxAsyncWrite, PeerStream},
};
use anyhow::{Context, bail};
use arc_swap::ArcSwapOption;
use bencode::bencode_serialize_to_writer;
use buffers::{ByteBuf, ByteBufOwned};
use bytes::Bytes;
use clone_to_owned::CloneToOwned;
use dht::{Dht, DhtBuilder, DhtConfig, DhtPersistenceConfig, Id20, PersistentDht, dht_listen_addr};
use futures::{
    FutureExt, Stream, StreamExt, TryFutureExt,
    future::BoxFuture,
    stream::{BoxStream, FuturesUnordered},
};
use http::StatusCode;
use itertools::Itertools;
use librqbit_core::{
    crate_version,
    directories::get_configuration_directory,
    magnet::Magnet,
    peer_id::generate_azereus_style,
    spawn_utils::spawn_with_cancel,
    torrent_metainfo::{TorrentMetaV1Owned, ValidatedTorrentMetaV1Info},
};
use librqbit_lsd::{LocalServiceDiscovery, LocalServiceDiscoveryOptions};
use librqbit_utp::BindDevice;
use parking_lot::RwLock;
use peer_binary_protocol::Handshake;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::{Instrument, debug, debug_span, error, info, trace, warn};
use tracker_comms::{TrackerComms, UdpTrackerClient};

mod temporary_seed;
pub use temporary_seed::TemporarySeed;

pub const SUPPORTED_SCHEMES: [&str; 3] = ["http:", "https:", "magnet:"];

pub type TorrentId = usize;

#[derive(Debug, thiserror::Error)]
#[error("could not save the transfer to the session")]
pub struct PersistenceWriteError;

#[derive(Debug, thiserror::Error)]
#[error("input address stream exhausted, no way to discover torrent metainfo")]
pub struct MagnetSourcesExhausted;

struct ParsedTorrentFile {
    meta: TorrentMetaV1Owned,
    torrent_bytes: Bytes,
}

fn torrent_from_bytes(bytes: Bytes) -> anyhow::Result<ParsedTorrentFile> {
    trace!(
        "all fields in torrent: {:#?}",
        bencode::dyn_from_bytes::<ByteBuf>(&bytes)
    );
    let parsed = librqbit_core::torrent_metainfo::torrent_from_bytes(&bytes)?;
    Ok(ParsedTorrentFile {
        meta: parsed.clone_to_owned(Some(&bytes)),
        torrent_bytes: bytes,
    })
}

#[derive(Default)]
pub struct SessionDatabase {
    torrents: HashMap<TorrentId, ManagedTorrentHandle>,
    unavailable_metadata: HashMap<TorrentId, UnavailableTorrent>,
    // These sources have no library ID. Only incoming peers and shutdown
    // need to find them. Queue, persistence and removal operate on torrents.
    temporary_seeds: HashMap<Id20, Weak<ManagedTorrent>>,
}

struct UnavailableTorrent {
    hash: Id20,
    name: Option<String>,
    paused: bool,
}

impl SessionDatabase {
    fn add_torrent(&mut self, torrent: ManagedTorrentHandle, id: TorrentId) {
        self.torrents.insert(id, torrent);
    }
}

pub struct Session {
    // Core state and services
    pub(crate) db: RwLock<SessionDatabase>,
    membership_edit: tokio::sync::Mutex<()>,
    next_id: AtomicUsize,
    pub(crate) bitv_factory: Arc<dyn BitVFactory>,
    spawner: BlockingSpawner,

    // Network
    peer_id: Id20,
    announce_port: Option<u16>,
    listen_addr: Option<SocketAddr>,
    dht: Option<Dht>,
    pub(crate) connector: Arc<StreamConnector>,
    reqwest_client: reqwest::Client,
    udp_tracker_client: UdpTrackerClient,
    disable_trackers: bool,

    // Lifecycle management
    cancellation_token: CancellationToken,
    _cancellation_token_drop_guard: DropGuard,

    // Runtime settings
    output_folder: PathBuf,
    peer_opts: PeerConnectionOptions,
    default_storage_factory: Option<BoxStorageFactory>,
    persistence: Option<Arc<dyn SessionPersistenceStore>>,
    trackers: HashSet<url::Url>,

    lsd: Option<LocalServiceDiscovery>,

    // Limits and throttling
    pub(crate) concurrent_initialize_semaphore: Arc<tokio::sync::Semaphore>,
    pub ratelimits: Limits,

    pub blocklist: IpRanges,
    pub allowlist: Option<IpRanges>,

    // Monitoring / tracing / logging
    pub(crate) stats: Arc<SessionStats>,
    root_span: Option<tracing::Span>,

    // Feature flags
    #[cfg(feature = "disable-upload")]
    _disable_upload: bool,
    pub ipv4_only: bool,
    pub peer_limit: Option<usize>,
    client_name_and_version: String,
}

/// A 40 character hex string is a v1 info hash. Checking the length alone
/// also matches URLs that happen to be 40 characters long, such as
/// https://nyaa.si/download/1234567.torrent.
fn is_bare_info_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn torrent_from_url(
    reqwest_client: &reqwest::Client,
    url: &str,
) -> anyhow::Result<ParsedTorrentFile> {
    let response = reqwest_client
        .get(url)
        .send()
        .await
        .context("error downloading torrent metadata")?;
    if !response.status().is_success() {
        bail!("GET {} returned {}", url, response.status())
    }
    let b = response
        .bytes()
        .await
        .with_context(|| format!("error reading response body from {url}"))?;
    torrent_from_bytes(b).context("error decoding torrent")
}

fn compute_only_files_regex<ByteBuf: AsRef<[u8]>>(
    torrent: &ValidatedTorrentMetaV1Info<ByteBuf>,
    filename_re: &str,
) -> anyhow::Result<Vec<usize>> {
    let filename_re = regex::Regex::new(filename_re).context("filename regex is incorrect")?;
    let mut only_files = Vec::new();
    for (idx, fd) in torrent.iter_file_details().enumerate() {
        let full_path = fd.filename.to_pathbuf();
        if filename_re.is_match(full_path.to_str().unwrap()) {
            only_files.push(idx);
        }
    }
    if only_files.is_empty() {
        bail!("none of the filenames match the given regex")
    }
    Ok(only_files)
}

fn compute_only_files(
    info: &ValidatedTorrentMetaV1Info<ByteBufOwned>,
    only_files: Option<Vec<usize>>,
    only_files_regex: Option<String>,
    list_only: bool,
) -> anyhow::Result<Option<Vec<usize>>> {
    match (only_files, only_files_regex) {
        (Some(_), Some(_)) => {
            bail!("only_files and only_files_regex are mutually exclusive");
        }
        (Some(only_files), None) => {
            let total_files = info.iter_file_lengths().count();
            for id in only_files.iter().copied() {
                if id >= total_files {
                    bail!("file id {} is out of range", id);
                }
            }
            Ok(Some(only_files))
        }
        (None, Some(filename_re)) => {
            let only_files = compute_only_files_regex(info, &filename_re)?;
            for (idx, fd) in info.iter_file_details().enumerate() {
                if !only_files.contains(&idx) {
                    continue;
                }
                if !list_only {
                    info!(filename=?fd.filename, "will download");
                }
            }
            Ok(Some(only_files))
        }
        (None, None) => Ok(None),
    }
}

fn merge_two_optional_streams<T>(
    s1: Option<impl Stream<Item = T> + Unpin + Send + 'static>,
    s2: Option<impl Stream<Item = T> + Unpin + Send + 'static>,
) -> Option<BoxStream<'static, T>> {
    match (s1, s2) {
        (Some(s1), None) => Some(Box::pin(s1)),
        (None, Some(s2)) => Some(Box::pin(s2)),
        (Some(s1), Some(s2)) => Some(Box::pin(merge_streams(s1, s2))),
        (None, None) => None,
    }
}

/// Receives the outcomes of existing tracker requests during a magnet metadata lookup.
pub type MagnetTrackerObserver = Arc<dyn Fn(&url::Url, TrackerObservation) + Send + Sync>;

/// Options for adding new torrents to the session.
#[derive(Default, Serialize, Deserialize)]
pub struct AddTorrentOptions {
    /// Start in paused state.
    #[serde(default)]
    pub paused: bool,
    /// A paused import whose first resume needs the caller to review disk space.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused_for_space: bool,
    /// A regex to only download files matching it.
    pub only_files_regex: Option<String>,
    /// An explicit list of file IDs to download.
    /// To see the file indices, run with "list_only".
    pub only_files: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "FilePriorityOverrides::is_empty")]
    pub file_priorities: FilePriorityOverrides,
    /// Allow writing on top of existing files, including when resuming a torrent.
    /// You probably want to set it, however for safety it's not default.
    ///
    /// Even when all the torrent pieces have been written, `overwrite` needs to
    /// be enabled in order to resume/seed the torrent.
    #[serde(default)]
    pub overwrite: bool,
    /// Only list the files in the torrent without starting it.
    #[serde(default)]
    pub list_only: bool,
    #[serde(skip)]
    pub magnet_tracker_observer: Option<MagnetTrackerObserver>,
    /// The output folder for the torrent. If not set, the session's default one will be used.
    pub output_folder: Option<String>,
    /// Sub-folder within session's default output folder. Will error if "output_folder" if also set.
    /// By default, multi-torrent files are downloaded to a sub-folder.
    pub sub_folder: Option<String>,
    /// Peer connection options, timeouts etc. If not set, session's defaults will be used.
    pub peer_opts: Option<PeerConnectionOptions>,

    /// Force a refresh interval for polling trackers.
    pub force_tracker_interval: Option<Duration>,

    #[serde(default)]
    pub disable_trackers: bool,

    #[serde(default)]
    pub ratelimits: LimitsConfig,

    /// Applied only when adding a previously unknown library entry.
    #[serde(skip)]
    pub initial_share_target: InitialShareTarget,

    /// Initial peers to start of with.
    pub initial_peers: Option<Vec<SocketAddr>>,

    /// Max concurrent connected peers.
    pub peer_limit: Option<usize>,

    /// This is used to restore the session from serialized state.
    pub preferred_id: Option<usize>,

    #[serde(skip)]
    pub storage_factory: Option<BoxStorageFactory>,

    // Custom trackers
    pub trackers: Option<Vec<String>>,

    /// Ordered, complete selection saved by the user, including an empty selection.
    #[serde(default)]
    pub tracker_override: Option<Vec<String>>,
}

pub struct ListOnlyResponse {
    pub info_hash: Id20,
    pub info: ValidatedTorrentMetaV1Info<ByteBufOwned>,
    pub only_files: Option<Vec<usize>>,
    pub output_folder: PathBuf,
    pub seen_peers: Vec<SocketAddr>,
    pub torrent_bytes: Bytes,
}

#[allow(clippy::large_enum_variant)]
pub enum AddTorrentResponse {
    AlreadyManaged(TorrentId, ManagedTorrentHandle),
    ListOnly(ListOnlyResponse),
    Added(TorrentId, ManagedTorrentHandle),
}

impl AddTorrentResponse {
    pub fn into_handle(self) -> Option<ManagedTorrentHandle> {
        match self {
            Self::AlreadyManaged(_, handle) => Some(handle),
            Self::ListOnly(_) => None,
            Self::Added(_, handle) => Some(handle),
        }
    }
}

pub fn read_local_file_including_stdin(filename: &str) -> anyhow::Result<Vec<u8>> {
    let mut buf = Vec::new();
    if filename == "-" {
        std::io::stdin()
            .read_to_end(&mut buf)
            .context("error reading stdin")?;
    } else {
        std::fs::File::open(filename)
            .context("error opening")?
            .read_to_end(&mut buf)
            .context("error reading")?;
    }
    Ok(buf)
}

pub enum AddTorrent<'a> {
    Url(Cow<'a, str>),
    TorrentFileBytes(Bytes),
}

impl<'a> AddTorrent<'a> {
    // Don't call this from HTTP API.
    #[inline(never)]
    pub fn from_cli_argument(path: &'a str) -> anyhow::Result<Self> {
        if SUPPORTED_SCHEMES.iter().any(|s| path.starts_with(s)) {
            return Ok(Self::Url(Cow::Borrowed(path)));
        }
        if path.len() == 40 && !Path::new(path).exists() && Magnet::parse(path).is_ok() {
            return Ok(Self::Url(Cow::Borrowed(path)));
        }
        Self::from_local_filename(path)
    }

    pub fn from_url(url: impl Into<Cow<'a, str>>) -> Self {
        Self::Url(url.into())
    }

    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        Self::TorrentFileBytes(bytes.into())
    }

    // Don't call this from HTTP API.
    #[inline(never)]
    pub fn from_local_filename(filename: &str) -> anyhow::Result<Self> {
        let file = read_local_file_including_stdin(filename)
            .with_context(|| format!("error reading local file {filename:?}"))?;
        Ok(Self::TorrentFileBytes(file.into()))
    }

    pub fn into_bytes(self) -> Bytes {
        match self {
            Self::Url(s) => s.into_owned().into_bytes().into(),
            Self::TorrentFileBytes(b) => b,
        }
    }
}

pub enum SessionPersistenceConfig {
    /// The filename for persistence. By default uses an OS-specific folder.
    Json { folder: Option<PathBuf> },
    #[cfg(feature = "postgres")]
    Postgres { connection_string: String },
}

impl SessionPersistenceConfig {
    pub fn default_json_persistence_folder() -> anyhow::Result<PathBuf> {
        let dir = get_configuration_directory("session")?;
        Ok(dir.data_dir().to_owned())
    }
}

/// Configuration for the DHT subsystem.
/// Set to `None` in `SessionOptions::dht` to disable DHT entirely.
pub struct DhtSessionConfig {
    /// Bootstrap nodes (host:port or ip:port). Uses built-in defaults if None.
    pub bootstrap_addrs: Option<Vec<String>>,
    /// The DHT listen port. Priority: this explicit port -> persisted port
    /// (when persistence is enabled) -> random. The bind IP is derived from
    /// `SessionOptions::ipv4_only` (`0.0.0.0` if true, `[::]` otherwise).
    /// Use `SessionOptions::bind_device_name` to scope the bind to a specific
    /// network interface.
    pub port: Option<u16>,
    /// Persistence behavior. If None, persistence is disabled.
    pub persistence: Option<DhtPersistenceConfig>,
}

impl Default for DhtSessionConfig {
    fn default() -> Self {
        Self {
            bootstrap_addrs: None,
            port: None,
            persistence: Some(DhtPersistenceConfig::default()),
        }
    }
}

pub struct SessionOptions {
    /// DHT configuration. Set to None to disable DHT entirely.
    /// Defaults to DHT enabled with persistence.
    pub dht: Option<DhtSessionConfig>,

    /// What network device to bind to for DHT, BT-UDP, BT-TCP, trackers and LSD.
    /// On OSX will use IP(V6)_BOUND_IF, on Linux will use SO_BINDTODEVICE.
    pub bind_device_name: Option<String>,

    /// Disable tracker communication
    pub disable_trackers: bool,

    /// Enable fastresume, to restore state quickly after restart.
    pub fastresume: bool,

    /// Turn on to dump session contents into a file periodically, so that on next start
    /// all remembered torrents will continue where they left off.
    pub persistence: Option<SessionPersistenceConfig>,

    /// Maximum size of an individual .torrent file read from JSON session storage.
    pub persisted_metainfo_limit: Option<u64>,

    /// Restore the library without starting transfers until the caller has
    /// applied its persisted download queue and manual pauses.
    pub restore_paused: bool,

    /// The peer ID to use. If not specified, a random one will be generated.
    pub peer_id: Option<Id20>,

    /// Options for listening on TCP and/or uTP for incoming connections.
    pub listen: Option<ListenerOptions>,
    /// Options for connecting to peers (for outgiong connections).
    pub connect: Option<ConnectionOptions>,

    pub default_storage_factory: Option<BoxStorageFactory>,

    pub cancellation_token: Option<CancellationToken>,

    /// how many concurrent torrent initializations can happen
    pub concurrent_init_limit: Option<usize>,

    /// How many blocking threads does the tokio runtime have.
    /// Will limit blocking work to that number to avoid starving the runtime.
    pub runtime_worker_threads: Option<usize>,

    /// the root span to use. If not set will be None.
    pub root_span: Option<tracing::Span>,

    pub ratelimits: LimitsConfig,

    pub blocklist_url: Option<String>,
    pub allowlist_url: Option<String>,

    // The list of tracker URLs to always use for each torrent.
    pub trackers: HashSet<url::Url>,

    /// Default peer limit per torrent.
    pub peer_limit: Option<usize>,

    #[cfg(feature = "disable-upload")]
    pub disable_upload: bool,

    /// Disable LSD multicast
    pub disable_local_service_discovery: bool,

    /// Force IPv4 only.
    pub ipv4_only: bool,

    /// Override the client name and version used in User-Agent headers and
    /// peer extended handshakes. Defaults to "rqbit X.Y.Z".
    pub client_name_and_version: Option<String>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            dht: Some(DhtSessionConfig::default()),
            bind_device_name: None,
            disable_trackers: false,
            fastresume: false,
            persistence: None,
            persisted_metainfo_limit: None,
            peer_id: None,
            restore_paused: false,
            listen: None,
            connect: None,
            default_storage_factory: None,
            cancellation_token: None,
            concurrent_init_limit: None,
            runtime_worker_threads: None,
            root_span: None,
            ratelimits: LimitsConfig::default(),
            blocklist_url: None,
            allowlist_url: None,
            trackers: HashSet::new(),
            peer_limit: None,
            #[cfg(feature = "disable-upload")]
            disable_upload: false,
            disable_local_service_discovery: false,
            ipv4_only: false,
            client_name_and_version: None,
        }
    }
}

fn torrent_file_from_info_bytes(info_bytes: &[u8], trackers: &[url::Url]) -> anyhow::Result<Bytes> {
    #[derive(Serialize)]
    struct Tmp<'a> {
        announce: &'a str,
        #[serde(rename = "announce-list")]
        announce_list: &'a [&'a [url::Url]],
        info: bencode::raw_value::RawValue<&'a [u8]>,
    }

    let mut w = Vec::new();
    let v = Tmp {
        info: bencode::raw_value::RawValue(info_bytes),
        announce: trackers.first().map(|s| s.as_str()).unwrap_or(""),
        announce_list: &[trackers],
    };
    bencode_serialize_to_writer(&v, &mut w)?;
    Ok(w.into())
}

pub(crate) struct CheckedIncomingConnection {
    pub kind: ConnectionKind,
    pub addr: SocketAddr,
    pub reader: BoxAsyncReadVectored,
    pub writer: BoxAsyncWrite,
    pub read_buf: ReadBuf,
    pub handshake: Handshake,
}

struct InternalAddResult {
    info_hash: Id20,
    metadata: Option<TorrentMetadata>,
    trackers: Vec<url::Url>,
    name: Option<String>,
}

impl ParsedTorrentFile {
    fn into_add_result(self, custom_trackers: Option<Vec<String>>) -> anyhow::Result<InternalAddResult> {
        let trackers = self.meta.iter_announce()
            .filter_map(|tracker| std::str::from_utf8(tracker.as_ref()).ok().map(str::to_owned))
            .chain(custom_trackers.into_iter().flatten())
            .filter_map(|url| url::Url::parse(&url).ok())
            .unique()
            .collect();
        Ok(InternalAddResult {
            info_hash: self.meta.info_hash,
            metadata: Some(TorrentMetadata::new(
                self.meta.info.data.validate()?,
                self.torrent_bytes,
                self.meta.info.raw_bytes.0,
            )?),
            trackers,
            name: None,
        })
    }
}

fn saved_metadata(bytes: Bytes, expected: Id20) -> anyhow::Result<InternalAddResult> {
    let file = torrent_from_bytes(bytes).context("could not read saved torrent metadata")?;
    anyhow::ensure!(file.meta.info_hash == expected, "torrent metadata does not match the saved info hash");
    file.into_add_result(None)
}

#[derive(Clone, Copy)]
struct SavedTransfer {
    payload: (u64, u64),
    share_target: u16,
    folder_initialized: bool,
    repairing_metadata: bool,
}

enum Registration {
    Transfer,
    Restore(SavedTransfer),
    TemporarySeed(CancellationToken),
}

impl Session {
    /// Create a new session with default options.
    /// The passed in folder will be used as a default unless overridden per torrent.
    /// It will run a DHT server/client, a TCP listener and .
    #[inline(never)]
    pub fn new(default_output_folder: PathBuf) -> BoxFuture<'static, anyhow::Result<Arc<Self>>> {
        Self::new_with_opts(default_output_folder, SessionOptions::default())
    }

    pub fn cancellation_token(&self) -> &CancellationToken {
        &self.cancellation_token
    }

    pub fn client_name_and_version(&self) -> &str {
        &self.client_name_and_version
    }

    /// Create a new session with options.
    #[inline(never)]
    pub fn new_with_opts(
        default_output_folder: PathBuf,
        mut opts: SessionOptions,
    ) -> BoxFuture<'static, anyhow::Result<Arc<Self>>> {
        async move {
            let peer_id = opts
                .peer_id
                .unwrap_or_else(|| generate_azereus_style(*b"rQ", crate_version!()));
            let token = opts.cancellation_token.take().unwrap_or_default();

            #[cfg(feature = "disable-upload")]
            if opts.disable_upload {
                warn!("uploading disabled");
            }

            let bind_device = match opts.bind_device_name.as_ref() {
                Some(name) => Some(
                    BindDevice::new_from_name(name)
                        .with_context(|| format!("error creating bind device {name}"))?,
                ),
                None => None,
            };

            let listen_result = if let Some(listen_opts) = opts.listen.take() {
                Some(
                    listen_opts
                        .start(
                            opts.root_span.as_ref().and_then(|s| s.id()),
                            token.child_token(),
                            bind_device.as_ref(),
                        )
                        .await
                        .context("error starting listeners")?,
                )
            } else {
                None
            };

            let dht = if let Some(dht_config) = opts.dht.take() {
                let dht = if let Some(persistence_config) = dht_config.persistence {
                    PersistentDht::create(
                        persistence_config,
                        dht_config.port,
                        opts.ipv4_only,
                        dht_config.bootstrap_addrs,
                        Some(token.clone()),
                        bind_device.as_ref(),
                    )
                    .await
                    .context("error initializing persistent DHT")?
                } else {
                    let listen_addr = dht_listen_addr(dht_config.port, None, opts.ipv4_only);
                    DhtBuilder::with_config(DhtConfig {
                        bootstrap_addrs: dht_config.bootstrap_addrs,
                        cancellation_token: Some(token.child_token()),
                        bind_device: bind_device.as_ref(),
                        listen_addr: Some(listen_addr),
                        ..Default::default()
                    })
                    .await
                    .context("error initializing DHT")?
                };

                Some(dht)
            } else {
                None
            };
            let peer_opts = opts
                .connect
                .as_ref()
                .and_then(|p| p.peer_opts)
                .unwrap_or_default();

            async fn persistence_factory(
                opts: &SessionOptions,
                spawner: BlockingSpawner,
            ) -> anyhow::Result<(
                Option<Arc<dyn SessionPersistenceStore>>,
                Arc<dyn BitVFactory>,
            )> {
                macro_rules! make_result {
                    ($store:expr) => {
                        if opts.fastresume {
                            Ok((Some($store.clone()), $store))
                        } else {
                            Ok((Some($store), Arc::new(NonPersistentBitVFactory {})))
                        }
                    };
                }

                match &opts.persistence {
                    Some(SessionPersistenceConfig::Json { folder }) => {
                        let folder = match folder.as_ref() {
                            Some(f) => f.clone(),
                            None => SessionPersistenceConfig::default_json_persistence_folder()?,
                        };

                        let s = Arc::new(
                            JsonSessionPersistenceStore::new(folder, spawner, opts.persisted_metainfo_limit)
                                .await
                                .context("error initializing JsonSessionPersistenceStore")?,
                        );

                        make_result!(s)
                    }
                    #[cfg(feature = "postgres")]
                    Some(SessionPersistenceConfig::Postgres { connection_string }) => {
                        use crate::session_persistence::postgres::PostgresSessionStorage;
                        let p = Arc::new(PostgresSessionStorage::new(connection_string).await?);
                        make_result!(p)
                    }
                    None => Ok((None, Arc::new(NonPersistentBitVFactory {}))),
                }
            }

            const DEFAULT_BLOCKING_THREADS_IF_NOT_SET: usize = 8;
            let spawner = BlockingSpawner::new(
                opts.runtime_worker_threads
                    .unwrap_or(DEFAULT_BLOCKING_THREADS_IF_NOT_SET),
            );

            let (persistence, bitv_factory) = persistence_factory(&opts, spawner.clone())
                .await
                .context("error initializing session persistence store")?;

            let proxy_url = opts.connect.as_ref().and_then(|s| s.proxy_url.as_ref());
            let proxy_config = match proxy_url {
                Some(pu) => Some(
                    SocksProxyConfig::parse(pu)
                        .with_context(|| format!("error parsing proxy url {pu}"))?,
                ),
                None => None,
            };

            let client_name_and_version = opts
                .client_name_and_version
                .unwrap_or_else(|| crate::client_name_and_version().to_owned());

            let reqwest_client = {
                let builder = if let Some(proxy_url) = proxy_url {
                    let proxy = reqwest::Proxy::all(proxy_url)
                        .context("error creating socks5 proxy for HTTP")?;
                    reqwest::Client::builder().proxy(proxy)
                } else {
                    #[allow(unused_mut)]
                    let mut b = reqwest::Client::builder();
                    #[cfg(not(windows))]
                    if let Some(bd) = opts.bind_device_name.as_ref() {
                        b = b.interface(bd);
                    }
                    b
                };

                builder
                    .user_agent(&client_name_and_version)
                    // Announce URLs can carry private account keys and tracker session IDs.
                    .referer(false)
                    .build()
                    .context("error building HTTP(S) client")?
            };

            let stream_connector = Arc::new(
                StreamConnector::new(StreamConnectorArgs {
                    enable_tcp: opts.connect.as_ref().map(|c| c.enable_tcp).unwrap_or(true),
                    socks_proxy_config: proxy_config,
                    utp_socket: listen_result.as_ref().and_then(|l| l.utp_socket.clone()),
                    bind_device: bind_device.clone(),
                    ipv4_only: opts.ipv4_only,
                })
                .await
                .context("error creating stream connector")?,
            );

            let blocklist = if let Some(blocklist_url) = opts.blocklist_url {
                info!(url = blocklist_url, "loading p2p blocklist");
                let bl = IpRanges::load_from_url(&reqwest_client, &blocklist_url)
                    .await
                    .with_context(|| format!("error reading blocklist from {blocklist_url}"))?;
                info!(len = bl.len(), "loaded blocklist");
                bl
            } else {
                IpRanges::default()
            };

            let allowlist = if let Some(allowlist_url) = opts.allowlist_url {
                info!(url = allowlist_url, "loading p2p allowlist");
                let al = IpRanges::load_from_url(&reqwest_client, &allowlist_url)
                    .await
                    .with_context(|| format!("error reading allowlist from {allowlist_url}"))?;
                info!(len = al.len(), "loaded allowlist");
                Some(al)
            } else {
                None
            };

            let udp_tracker_client = UdpTrackerClient::new(token.clone(), bind_device.as_ref())
                .await
                .context("error creating UDP tracker client")?;

            let lsd = {
                if opts.disable_local_service_discovery {
                    None
                } else {
                    LocalServiceDiscovery::new(LocalServiceDiscoveryOptions {
                        cancel_token: token.clone(),
                        bind_device: bind_device.as_ref(),
                        ..Default::default()
                    })
                    .await
                    .inspect_err(|e| warn!("error starting local service discovery: {e:#}"))
                    .ok()
                }
            };

            let session = Arc::new(Self {
                persistence,
                bitv_factory,
                peer_id,
                dht,
                peer_opts,
                spawner: spawner.clone(),
                output_folder: default_output_folder,
                next_id: AtomicUsize::new(0),
                db: RwLock::new(Default::default()),
                membership_edit: Default::default(),
                _cancellation_token_drop_guard: token.clone().drop_guard(),
                cancellation_token: token,
                announce_port: listen_result.as_ref().and_then(|l| l.announce_port),
                listen_addr: listen_result.as_ref().map(|l| l.addr),
                default_storage_factory: opts.default_storage_factory,
                reqwest_client,
                connector: stream_connector,
                root_span: opts.root_span,
                stats: Arc::new(SessionStats::new()),
                concurrent_initialize_semaphore: Arc::new(tokio::sync::Semaphore::new(
                    opts.concurrent_init_limit.unwrap_or(3),
                )),
                udp_tracker_client,
                ratelimits: Limits::new(opts.ratelimits),
                ipv4_only: opts.ipv4_only,
                trackers: opts.trackers,
                disable_trackers: opts.disable_trackers,
                peer_limit: opts.peer_limit,
                client_name_and_version,

                #[cfg(feature = "disable-upload")]
                _disable_upload: opts.disable_upload,
                blocklist,
                allowlist,
                lsd,
            });

            if let Some(mut listen) = listen_result {
                if let Some(tcp) = listen.tcp_socket.take() {
                    let max_pending_incoming_handshake_checks =
                        listen.max_pending_incoming_handshake_checks;
                    session.spawn(
                        debug_span!(parent: session.rs(), "tcp_listen", addr = ?listen.addr),
                        "tcp_listen",
                        {
                            let this = session.clone();
                            async move {
                                this.task_listener(tcp, max_pending_incoming_handshake_checks)
                                    .await
                            }
                        },
                    );
                }
                if let Some(utp) = listen.utp_socket.take() {
                    let max_pending_incoming_handshake_checks =
                        listen.max_pending_incoming_handshake_checks;
                    session.spawn(
                        debug_span!(parent: session.rs(), "utp_listen", addr = ?listen.addr),
                        "utp_listen",
                        {
                            let this = session.clone();
                            async move {
                                this.task_listener(utp, max_pending_incoming_handshake_checks)
                                    .await
                            }
                        },
                    );
                }
                if listen.enable_upnp_port_forwarding
                    && let Some(announce_port) = listen.announce_port
                {
                    info!(port = announce_port, "starting UPnP port forwarder");
                    let bind_device = bind_device.clone();
                    session.spawn(
                        debug_span!(parent: session.rs(), "upnp_forward", port = announce_port),
                        "upnp_forward",
                        Self::task_upnp_port_forwarder(announce_port, bind_device),
                    );
                }
            }

            let restore_paused = opts.restore_paused;
            if let Some(persistence) = session.persistence.as_ref() {
                info!("will use {persistence:?} for session persistence");

                let mut ps = persistence.stream_all().await?;
                let mut added_all = false;
                let mut futs = FuturesUnordered::new();

                while !added_all || !futs.is_empty() {
                    // NOTE: this closure exists purely to workaround rustfmt screwing up when inlining it.
                    let add_torrent_span = |info_hash: &Id20| -> tracing::Span {
                        debug_span!(parent: session.rs(), "add_torrent", info_hash=?info_hash)
                    };
                    tokio::select! {
                        Some(res) = futs.next(), if !futs.is_empty() => {
                            if let Err(e) = res {
                                error!("error adding torrent to session: {e:#}");
                            }
                        }
                        st = ps.next(), if !added_all => {
                            match st {
                                Some(Ok((id, mut st))) => {
                                    let hash = *st.info_hash();
                                    let span = add_torrent_span(&hash);
                                    let session = &session;
                                    futs.push(async move {
                                        let source = match saved_metadata(st.take_torrent_bytes(), hash) {
                                            Ok(source) => source,
                                            Err(error) => {
                                                let name = st.display_name().filter(|name| !name.is_empty()).map(str::to_owned);
                                                session.db.write().unavailable_metadata.insert(id, UnavailableTorrent {
                                                    hash, name, paused: st.paused(),
                                                });
                                                return Err(error);
                                            }
                                        };
                                        let saved = SavedTransfer {
                                            payload: (st.payload_received, st.payload_sent),
                                            share_target: st.share_target,
                                            folder_initialized: st.output_folder_initialized,
                                            repairing_metadata: false,
                                        };
                                        let mut opts = st.into_options()?;
                                        opts.preferred_id = Some(id);
                                        opts.paused |= restore_paused;
                                        session.add_torrent_internal(source, opts, Registration::Restore(saved)).await
                                    }.instrument(span));
                                },
                                Some(Err(error)) => error!("could not read a saved transfer: {error:#}"),
                                None => added_all = true
                            };
                        }
                    };
                }
            }

            session.start_speed_estimator_updater();

            Ok(session)
        }
        .boxed()
    }

    async fn check_incoming_connection(
        self: Arc<Self>,
        addr: SocketAddr,
        kind: ConnectionKind,
        mut reader: BoxAsyncReadVectored,
        writer: BoxAsyncWrite,
    ) -> anyhow::Result<(Arc<TorrentStateLive>, CheckedIncomingConnection)> {
        let rwtimeout = self
            .peer_opts
            .read_write_timeout
            .unwrap_or_else(|| Duration::from_secs(10));

        let incoming_ip = addr.ip();
        if self.blocklist.has(incoming_ip) {
            self.stats
                .counters
                .blocked_incoming
                .fetch_add(1, Ordering::Relaxed);
            bail!("Incoming ip {incoming_ip} is in blocklist");
        }
        if self.allowlist.as_ref().is_some_and(|l| !l.has(incoming_ip)) {
            self.stats
                .counters
                .blocked_incoming
                .fetch_add(1, Ordering::Relaxed);
            bail!("Incoming ip {incoming_ip} is not in allowlist");
        }

        let mut read_buf = ReadBuf::new();
        let h = read_buf
            .read_handshake(&mut reader, rwtimeout)
            .await
            .context("error reading handshake")?;
        trace!("received handshake from {addr}: {:?}", h);

        if h.peer_id == self.peer_id {
            bail!("seems like we are connecting to ourselves, ignoring");
        }

        let torrent = {
            let db = self.db.read();
            db.torrents
                .values()
                .find(|t| t.info_hash() == h.info_hash)
                .cloned()
                .or_else(|| db.temporary_seeds.get(&h.info_hash).and_then(Weak::upgrade))
        }
        .with_context(|| format!("didn't find a matching torrent {:?}", h.info_hash))?;

        let live = if let Some(token) = &torrent.shared().options.seed_token {
            // Do not hold an inbound peer open across the user's decision.
            anyhow::ensure!(!token.is_cancelled(), "source is stopping");
            torrent.live()
        } else {
            torrent.live_wait_initializing(Duration::from_secs(5)).await
        }
        .context("torrent is not live, ignoring connection")?;

        Ok((
            live,
            CheckedIncomingConnection {
                addr,
                reader,
                writer,
                kind,
                handshake: h,
                read_buf,
            },
        ))
    }

    async fn task_listener<A: Accept>(
        self: Arc<Self>,
        l: A,
        max_pending_incoming_handshake_checks: usize,
    ) -> anyhow::Result<()> {
        let mut futs = FuturesUnordered::new();
        let session = Arc::downgrade(&self);
        drop(self);

        loop {
            tokio::select! {
                r = l.accept(), if futs.len() < max_pending_incoming_handshake_checks => {
                    match r {
                        Ok((addr, (read, write))) => {
                            trace!("accepted connection from {addr}");
                            let session = session.upgrade().context("session is dead")?;
                            let span = debug_span!(parent: session.rs(), "incoming", addr=%addr);
                            futs.push(
                                session.check_incoming_connection(addr, A::KIND, Box::new(read), Box::new(write))
                                    .map_err(|e| {
                                        debug!("error checking incoming connection: {e:#}");
                                        e
                                    })
                                    .instrument(span)
                            );
                        }
                        Err(e) => {
                            warn!("error accepting: {e:#}");
                            // Whatever is the reason, ensure we are not stuck trying to
                            // accept indefinitely.
                            tokio::time::sleep(Duration::from_secs(10)).await;
                            continue
                        }
                    }
                },
                Some(Ok((live, checked))) = futs.next(), if !futs.is_empty() => {
                    let (addr, kind) = (checked.addr, checked.kind);
                    if let Err(e) = live.add_incoming_peer(checked) {
                        warn!(?addr, ?kind, "error handing over incoming connection: {e:#}");
                    }
                },
                else => continue,
            }
        }
    }

    async fn task_upnp_port_forwarder(
        port: u16,
        bind_device: Option<BindDevice>,
    ) -> anyhow::Result<()> {
        let pf = librqbit_upnp::UpnpPortForwarder::new(vec![port], None, bind_device)?;
        pf.run_forever().await
    }

    pub fn get_dht(&self) -> Option<&Dht> {
        self.dht.as_ref()
    }

    fn merge_peer_opts(&self, other: Option<PeerConnectionOptions>) -> PeerConnectionOptions {
        let other = match other {
            Some(o) => o,
            None => self.peer_opts,
        };
        PeerConnectionOptions {
            connect_timeout: other.connect_timeout.or(self.peer_opts.connect_timeout),
            read_write_timeout: other
                .read_write_timeout
                .or(self.peer_opts.read_write_timeout),
            keep_alive_interval: other
                .keep_alive_interval
                .or(self.peer_opts.keep_alive_interval),
            max_request_window: other
                .max_request_window
                .or(self.peer_opts.max_request_window),
        }
    }

    /// Spawn a task in the context of the session.
    #[track_caller]
    pub fn spawn(
        &self,
        span: tracing::Span,
        name: impl Into<Cow<'static, str>>,
        fut: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
    ) {
        spawn_with_cancel(span, name, self.cancellation_token.clone(), fut);
    }

    pub(crate) fn rs(&self) -> Option<tracing::Id> {
        self.root_span.as_ref().and_then(|s| s.id())
    }

    /// Stop the session and all managed tasks.
    pub async fn stop(&self) {
        let torrents = self
            .db
            .read()
            .torrents
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for torrent in torrents {
            torrent.cancel_manual_check();
            if let Err(e) = torrent.pause() {
                debug!("error pausing torrent: {e:#}");
            }
        }
        self.cancellation_token.cancel();
        self.stop_temporary_seeds();
        // this sucks, but hopefully will be enough
        tokio::time::sleep(Duration::from_secs(1)).await;
        // Snapshot after peer shutdown. The temporary shutdown pause must
        // never overwrite the saved run intent of a transfer.
        if let Err(error) = self.checkpoint_payload_totals().await {
            warn!(?error, "could not save transfer totals on shutdown");
        }
    }

    /// Run a callback given the currently managed torrents.
    pub fn with_torrents<R>(
        &self,
        callback: impl Fn(&mut dyn Iterator<Item = (TorrentId, &ManagedTorrentHandle)>) -> R,
    ) -> R {
        callback(&mut self.db.read().torrents.iter().map(|(id, t)| (*id, t)))
    }

    /// Add a torrent to the session.
    #[inline(never)]
    pub fn add_torrent<'a>(
        self: &'a Arc<Self>,
        add: AddTorrent<'a>,
        opts: Option<AddTorrentOptions>,
    ) -> BoxFuture<'a, anyhow::Result<AddTorrentResponse>> {
        self.add_with_options(add, opts.unwrap_or_default())
    }

    fn add_with_options<'a>(
        self: &'a Arc<Self>,
        add: AddTorrent<'a>,
        mut opts: AddTorrentOptions,
    ) -> BoxFuture<'a, anyhow::Result<AddTorrentResponse>> {
        async move {
            let add_res = match add {
                AddTorrent::Url(magnet)
                    if magnet.starts_with("magnet:") || is_bare_info_hash(&magnet) =>
                {
                    let magnet = Magnet::parse(&magnet)
                        .context("provided path is not a valid magnet URL")?;
                    let info_hash = magnet
                        .as_id20()
                        .context("magnet link didn't contain a BTv1 infohash")?;
                    if let Some(so) = magnet.get_select_only() {
                        // Only overwrite opts.only_files if user didn't specify
                        if opts.only_files.is_none() {
                            opts.only_files = Some(so);
                        }
                    }

                    InternalAddResult {
                        info_hash,
                        trackers: magnet
                            .trackers
                            .into_iter()
                            .filter_map(|t| url::Url::parse(&t).ok())
                            .collect(),
                        metadata: None,
                        name: magnet.name,
                    }
                }
                other => {
                    let torrent = match other {
                        AddTorrent::Url(url)
                            if url.starts_with("http://") || url.starts_with("https://") =>
                        {
                            torrent_from_url(&self.reqwest_client, &url).await?
                        }
                        AddTorrent::Url(url) => {
                            bail!(
                                "unsupported URL {:?}. Supporting magnet:, http:, and https",
                                url
                            )
                        }
                        AddTorrent::TorrentFileBytes(bytes) => {
                            torrent_from_bytes(bytes).context("error decoding torrent")?
                        }
                    };

                    torrent.into_add_result(opts.trackers.take())?
                }
            };

            self.add_torrent_internal(add_res, opts, Registration::Transfer).await
        }
        .instrument(debug_span!(parent: self.rs(), "add_torrent"))
        .boxed()
    }

    fn get_default_subfolder_for_torrent(
        &self,
        info: &ValidatedTorrentMetaV1Info<ByteBufOwned>,
        magnet_name: Option<&str>,
    ) -> anyhow::Result<Option<PathBuf>> {
        let files = info
            .iter_file_details()
            .map(|fd| Ok((fd.filename.to_pathbuf(), fd.len)))
            .collect::<anyhow::Result<Vec<(PathBuf, u64)>>>()?;
        if files.len() < 2 {
            return Ok(None);
        }

        fn check_valid(pb: &Path) -> anyhow::Result<()> {
            if pb.components().any(|x| !matches!(x, Component::Normal(_))) {
                bail!("path traversal in torrent name detected")
            }
            Ok(())
        }

        if let Some(name) = info.name()
            && !name.is_empty()
        {
            let pb = PathBuf::from(name.as_ref());
            check_valid(&pb)?;
            return Ok(Some(pb));
        };
        if let Some(name) = magnet_name {
            let pb = PathBuf::from(name);
            check_valid(&pb)?;
            return Ok(Some(pb));
        }
        // Let the subfolder name be the longest filename
        let longest = files
            .iter()
            .max_by_key(|(_, l)| l)
            .unwrap()
            .0
            .file_stem()
            .context("can't determine longest filename")?;
        Ok::<_, anyhow::Error>(Some(PathBuf::from(longest)))
    }

    async fn add_torrent_internal(
        self: &Arc<Self>,
        add_res: InternalAddResult,
        mut opts: AddTorrentOptions,
        registration: Registration,
    ) -> anyhow::Result<AddTorrentResponse> {
        let (saved, seed_token, share_target) = match registration {
            Registration::Transfer => (None, None, opts.initial_share_target.0),
            Registration::Restore(record) => (Some(record), None, record.share_target),
            Registration::TemporarySeed(token) => (None, Some(token), 0),
        };
        let temporary = seed_token.is_some();
        let InternalAddResult {
            info_hash,
            metadata,
            trackers,
            name,
        } = add_res;

        let trackers = match opts.tracker_override.take() {
            Some(urls) => urls
                .iter()
                .map(|u| url::Url::parse(u))
                .collect::<Result<Vec<_>, _>>()?,
            None => trackers.into_iter().unique().collect(),
        };
        let (tracker_updates, _) = tokio::sync::watch::channel(trackers.clone());
        let tracker_observations = TrackerObservations::default();

        let mut seen_peers = Vec::new();

        let (metadata, peer_rx) = {
            match metadata {
                Some(metadata) => (metadata, None),
                None => {
                    // Only unresolved magnets need peers before opening storage.
                    let peer_rx = self.make_peer_rx(
                        info_hash, trackers.clone(), !opts.paused && !opts.list_only,
                        opts.force_tracker_interval, opts.initial_peers.clone().unwrap_or_default(),
                        false, None, opts.magnet_tracker_observer.take().filter(|_| opts.list_only),
                    ).context(
                        "no known way to resolve peers (no DHT, no trackers, no initial_peers)",
                    )?;
                    let resolved_magnet = self
                        .resolve_magnet(info_hash, peer_rx, &trackers, opts.peer_opts)
                        .await?;

                    // Add back seen_peers into the peer stream, as we consumed some peers
                    // while resolving the magnet.
                    seen_peers = resolved_magnet.seen_peers.clone();
                    let peer_rx = Some(
                        merge_streams(
                            resolved_magnet.peer_rx,
                            futures::stream::iter(resolved_magnet.seen_peers),
                        )
                        .boxed(),
                    );
                    (resolved_magnet.metadata, peer_rx)
                }
            }
        };

        trace!("Torrent metadata: {:#?}", &metadata.info.info());

        let only_files = compute_only_files(
            &metadata.info,
            opts.only_files,
            opts.only_files_regex,
            opts.list_only,
        )?;

        let output_folder = match (opts.output_folder, opts.sub_folder) {
            (None, None) => self.output_folder.join(
                self.get_default_subfolder_for_torrent(&metadata.info, name.as_deref())?
                    .unwrap_or_default(),
            ),
            (Some(o), None) => PathBuf::from(o),
            (Some(_), Some(_)) => {
                bail!("you can't provide both output_folder and sub_folder")
            }
            (None, Some(s)) => self.output_folder.join(s),
        };

        if opts.list_only {
            return Ok(AddTorrentResponse::ListOnly(ListOnlyResponse {
                info_hash,
                info: metadata.info,
                only_files,
                output_folder,
                seen_peers,
                torrent_bytes: metadata.torrent_bytes,
            }));
        }

        let storage_factory = opts
            .storage_factory
            .take()
            .or_else(|| self.default_storage_factory.as_ref().map(|f| f.clone_box()))
            .unwrap_or_else(|| FilesystemStorageFactory::default().boxed());

        // Reserve IDs and commit membership in the same order as the durable store.
        // Magnet discovery and previews do not hold this lock.
        let _edit = self.membership_edit.lock().await;
        let id = if temporary {
            // For tracing only. Never allocate or occupy a saved session ID.
            TorrentId::MAX
        } else if let Some(id) = opts.preferred_id {
            id
        } else if let Some(p) = self.persistence.as_ref() {
            p.next_id().await?
        } else {
            self.next_id
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        };

        let (managed_torrent, metadata) = {
            let _permit = self.spawner.semaphore().acquire_owned().await?;
            let g = self.db.read();
            anyhow::ensure!(
                !g.temporary_seeds.contains_key(&info_hash),
                "this torrent has an active temporary seed"
            );
            if let Some((existing_id, handle)) = g.torrents.iter().find_map(|(eid, t)| {
                if t.info_hash() == info_hash || (!temporary && *eid == id) {
                    Some((*eid, t.clone()))
                } else {
                    None
                }
            }) {
                anyhow::ensure!(!temporary, "this torrent is already in the library");
                anyhow::ensure!(handle.info_hash() == info_hash, "saved transfer ID is already in use");
                anyhow::ensure!(saved.is_none() || id == existing_id, "another saved transfer already uses this info hash");
                return Ok(AddTorrentResponse::AlreadyManaged(existing_id, handle));
            }
            if saved.is_some_and(|record| record.repairing_metadata) {
                anyhow::ensure!(g.unavailable_metadata.get(&id).is_some_and(|t| t.hash == info_hash), "saved transfer changed");
            } else if saved.is_none() {
                anyhow::ensure!(!g.unavailable_metadata.iter().any(|(i, t)| (!temporary && *i == id) || t.hash == info_hash),
                    "this saved transfer needs its original torrent metadata");
            }
            drop(g);

            let span = debug_span!(parent: self.rs(), "torrent", id);
            let peer_opts = self.merge_peer_opts(opts.peer_opts);
            let metadata = Arc::new(metadata);
            let mut priorities = opts.file_priorities;
            priorities.retain(|_, priority| *priority != FilePriority::Normal);
            anyhow::ensure!(
                priorities.keys().all(|index| metadata.file_infos.get(*index).is_some_and(|f| !f.attrs.padding)),
                "invalid file priority index"
            );
            let minfo = Arc::new(ManagedTorrentShared {
                id,
                span,
                info_hash,
                payload: PayloadTotals::new(saved.map(|s| s.payload).unwrap_or_default()),
                share_target: share_target.into(),
                ratelimits: Limits::new(opts.ratelimits),
                trackers: tracker_updates,
                tracker_observations,
                spawner: self.spawner.clone(),
                peer_id: self.peer_id,
                storage_factory,
                output_folder_initialized: saved.is_some_and(|record| record.folder_initialized).into(),
                storage_folder_id: Default::default(),
                reconnecting_storage: false.into(),
                options: ManagedTorrentOptions {
                    seed_token,
                    force_tracker_interval: opts.force_tracker_interval,
                    peer_connect_timeout: peer_opts.connect_timeout,
                    peer_read_write_timeout: peer_opts.read_write_timeout,
                    peer_max_request_window: peer_opts.max_request_window,
                    allow_overwrite: opts.overwrite,
                    output_folder,
                    initial_peers: opts.initial_peers.clone().unwrap_or_default(),
                    peer_limit: opts.peer_limit.or(self.peer_limit),
                    #[cfg(feature = "disable-upload")]
                    _disable_upload: self._disable_upload,
                },
                connector: self.connector.clone(),
                session: Arc::downgrade(self),
                magnet_name: name,
                client_name_and_version: self.client_name_and_version.clone(),
            });

            let state = match self.spawner.block_in_place(|| minfo.open_storage(&metadata)) {
                Ok(storage) => ManagedTorrentState::Initializing(Arc::new(TorrentStateInitializing::new(
                    minfo.clone(), metadata.clone(), only_files.clone(), storage, false,
                ))),
                Err(error) if saved.is_some() => {
                    ManagedTorrentState::Error(error.context(crate::torrent_state::RestoreStorageFailure))
                }
                Err(error) => return Err(error),
            };
            let handle = Arc::new(ManagedTorrent {
                locked: RwLock::new(ManagedTorrentLocked {
                    paused: opts.paused,
                    paused_for_space: opts.paused && opts.paused_for_space,
                    state,
                    only_files,
                    file_priorities: priorities,
                }),
                state_change_notify: Notify::new(),
                selection_edit: Default::default(),
                shared: minfo,
                metadata: ArcSwapOption::new(Some(metadata.clone())),
            });

            (handle, metadata)
        };

        if temporary {
            let mut db = self.db.write();
            anyhow::ensure!(!self.cancellation_token.is_cancelled(), "session is stopping");
            db.temporary_seeds.insert(info_hash, Arc::downgrade(&managed_torrent));
            // The owner takes responsibility for initialization, activation
            // and cancellation. Never call a persistent store for this source.
            return Ok(AddTorrentResponse::Added(id, managed_torrent));
        }
        if let Some(p) = self.persistence.as_ref() {
            if saved.is_some_and(|record| record.repairing_metadata) {
                p.clear(info_hash.into()).await.context("could not reset piece verification for the repaired transfer")?;
            }
            match saved {
                None | Some(SavedTransfer { repairing_metadata: true, .. }) => {
                    p.store(id, &managed_torrent).await.context(PersistenceWriteError)?;
                }
                Some(SavedTransfer { folder_initialized: false, .. }) if managed_torrent.shared().output_folder_initialized() => {
                    p.update_metadata(id, &managed_torrent).await?;
                }
                _ => {}
            }
        }
        {
            let mut db = self.db.write();
            db.add_torrent(managed_torrent.clone(), id);
            db.unavailable_metadata.remove(&id);
        }
        if managed_torrent.storage_restore_failed() {
            return Ok(AddTorrentResponse::Added(id, managed_torrent));
        }

        let _e = managed_torrent.shared.span.clone().entered();

        let peer_rx = if peer_rx.is_none() && !opts.paused {
            self.make_peer_rx_managed_torrent(&managed_torrent, true)
        } else {
            peer_rx
        };
        managed_torrent
            .start(peer_rx, opts.paused)
            .context("error starting torrent")?;

        if let Some(name) = metadata.info.name() {
            info!(?name, "added torrent");
        }

        Ok(AddTorrentResponse::Added(id, managed_torrent))
    }

    pub fn get(&self, id: TorrentIdOrHash) -> Option<ManagedTorrentHandle> {
        match id {
            TorrentIdOrHash::Id(id) => self.db.read().torrents.get(&id).cloned(),
            TorrentIdOrHash::Hash(id) => self.db.read().torrents.iter().find_map(|(_, v)| {
                if v.info_hash() == id {
                    Some(v.clone())
                } else {
                    None
                }
            }),
        }
    }

    /// Saved transfers waiting for a usable local copy of their metadata.
    pub fn unavailable_torrents(&self) -> Vec<(TorrentId, Id20)> {
        let mut pending = self.db.read().unavailable_metadata.iter()
            .map(|(id, t)| (*id, t.hash))
            .collect::<Vec<_>>();
        pending.sort_unstable_by_key(|(id, _)| *id);
        pending
    }

    pub fn unavailable_torrent_name(&self, id: TorrentId, hash: Id20) -> Option<String> {
        self.db.read().unavailable_metadata.get(&id)
            .filter(|t| t.hash == hash)
            .and_then(|t| t.name.clone())
    }

    pub fn unavailable_active_torrents(&self) -> Vec<(TorrentId, Id20)> {
        self.db.read().unavailable_metadata.iter()
            .filter_map(|(id, t)| (!t.paused).then_some((*id, t.hash)))
            .collect()
    }

    /// Forget a saved row that has no usable metainfo. Its payload is never opened.
    pub async fn forget_unavailable_torrent(&self, id: TorrentId, expected_hash: Id20) -> anyhow::Result<()> {
        let _edit = self.membership_edit.lock().await;
        {
            let db = self.db.read();
            anyhow::ensure!(
                !db.torrents.contains_key(&id)
                    && db.unavailable_metadata.get(&id).is_some_and(|row| row.hash == expected_hash),
                "saved transfer is no longer waiting for metadata"
            );
        }
        let store = self.persistence.as_ref().context("session is not persistent")?;
        anyhow::ensure!(*store.get_record(id).await?.info_hash() == expected_hash, "saved transfer changed");
        store.delete(id).await.context("could not save torrent removal")?;
        self.db.write().unavailable_metadata.remove(&id);
        Ok(())
    }

    /// Reattach metadata to its original transfer and recheck the saved files.
    pub async fn repair_torrent_metadata(
        self: &Arc<Self>,
        id: TorrentId,
        expected_hash: Id20,
        bytes: Bytes,
        force_paused: bool,
    ) -> anyhow::Result<ManagedTorrentHandle> {
        let source = saved_metadata(bytes, expected_hash)?;
        anyhow::ensure!(self.db.read().unavailable_metadata.get(&id).is_some_and(|t| t.hash == expected_hash),
            "saved transfer is no longer waiting for metadata");
        let record = self.persistence.as_ref().context("session is not persistent")?.get_record(id).await?;
        anyhow::ensure!(*record.info_hash() == expected_hash, "saved transfer changed");
        let saved = SavedTransfer {
            payload: (record.payload_received, record.payload_sent),
            share_target: record.share_target,
            folder_initialized: record.output_folder_initialized,
            repairing_metadata: true,
        };
        let mut opts = record.into_repair_options(&source.trackers)?;
        opts.preferred_id = Some(id);
        opts.paused |= force_paused;
        self.add_torrent_internal(source, opts, Registration::Restore(saved)).await?
            .into_handle().context("could not restore the saved transfer")
    }

    pub async fn delete(&self, id: TorrentIdOrHash, delete_files: bool) -> anyhow::Result<()> {
        let _edit = self.membership_edit.lock().await;
        let id = self.get(id).context("no such torrent in db")?.id();
        // Keep the handle usable if removing the persistent row fails. Clients
        // can then restore staged files or retry without losing the transfer.
        if let Some(p) = self.persistence.as_ref() {
            p.delete(id).await.context("could not save torrent removal")?;
        }
        let removed = self
            .db
            .write()
            .torrents
            .remove(&id)
            .with_context(|| format!("torrent with id {id} did not exist"))?;

        removed.cancel_manual_check();
        if let Err(e) = removed.pause() {
            debug!("error pausing torrent before deletion: {e:#}")
        }

        let storage = removed.with_state_mut(|s| match s.take() {
            ManagedTorrentState::Initializing(p) => p.files.take().ok(),
            ManagedTorrentState::Paused(p) => Some(p.files),
            ManagedTorrentState::Live(l) => l
                .pause()
                .map_err(|e| {
                    warn!(?id, "error pausing torrent: {e:#}");
                    e
                })
                .ok()
                .map(|p| p.files),
            _ => None,
        });

        if delete_files {
            let metadata = removed.metadata.load_full()
                .context("missing torrent metadata")?;
            let storage = match storage {
                Some(storage) => storage,
                None => removed.shared.storage_factory
                    .create(removed.shared(), &metadata)
                    .context("torrent deleted, but could not delete files")?,
            };
            remove_files_and_dirs(&metadata.file_infos, &storage);
            if removed.shared().options.output_folder != self.output_folder
                && let Err(e) = storage.remove_directory_if_empty(Path::new(""))
            {
                warn!(?id, "error removing {:?}: {e:#}", removed.shared().options.output_folder);
            }
        }

        info!(id, "deleted torrent");
        Ok(())
    }

    pub fn make_peer_rx_managed_torrent(
        self: &Arc<Self>,
        t: &Arc<ManagedTorrent>,
        announce: bool,
    ) -> Option<PeerStream> {
        let is_private = t.with_metadata(|m| m.info.info().private).unwrap_or(false);
        self.make_peer_rx(
            t.info_hash(),
            t.shared().trackers(),
            announce,
            t.shared().options.force_tracker_interval,
            t.shared().options.initial_peers.clone(),
            is_private,
            Some(TrackerUpdates {
                source: Arc::downgrade(t),
                urls: t.shared().trackers.subscribe(),
                observations: t.shared().tracker_observations.clone(),
            }),
            None,
        )
    }

    // Get a peer stream from both DHT and trackers.
    fn make_peer_rx(
        self: &Arc<Self>,
        info_hash: Id20,
        trackers: Vec<url::Url>,
        announce: bool,
        force_tracker_interval: Option<Duration>,
        initial_peers: Vec<SocketAddr>,
        is_private: bool,
        updates: Option<TrackerUpdates>,
        lookup_observer: Option<MagnetTrackerObserver>,
    ) -> Option<PeerStream> {
        let dht_rx = if is_private {
            None
        } else {
            self.dht.as_ref().map(|dht| {
                dht.get_peers(info_hash, if announce { self.announce_port } else { None })
            })
        };

        let lsd_rx = if is_private {
            None
        } else {
            self.lsd.as_ref().map(|lsd| {
                lsd.announce(info_hash, if announce { self.announce_port } else { None })
            })
        };

        let tracker_rx = if self.disable_trackers {
            None
        } else {
            self.tracker_peer_stream(
                info_hash,
                trackers,
                updates,
                force_tracker_interval,
                is_private,
                lookup_observer,
            )
        };

        let initial_peers_rx = if initial_peers.is_empty() {
            None
        } else {
            Some(futures::stream::iter(initial_peers))
        };
        merge_two_optional_streams(
            merge_two_optional_streams(
                merge_two_optional_streams(dht_rx, tracker_rx),
                initial_peers_rx,
            ),
            lsd_rx,
        )
    }

    fn tracker_peer_stream(
        self: &Arc<Self>,
        info_hash: Id20,
        original: Vec<url::Url>,
        mut updates: Option<TrackerUpdates>,
        interval: Option<Duration>,
        private: bool,
        lookup_observer: Option<MagnetTrackerObserver>,
    ) -> Option<PeerStream> {
        if updates.is_none() && original.is_empty() && (private || self.trackers.is_empty()) {
            return None;
        }
        let session = self.clone();
        Some(async_stream::stream! {
            let mut active = tokio_stream::StreamMap::new();
            let mut selection = original;
            loop {
                if let Some(changes) = &mut updates {
                    selection = changes.urls.borrow_and_update().clone();
                }
                if private {
                    // This engine uses the first publisher tracker for a private swarm.
                    selection.truncate(1);
                } else {
                    selection.extend(session.trackers.iter().cloned());
                }
                let requested = selection.drain(..).collect::<HashSet<_>>();
                let obsolete: Vec<_> = active.keys().filter(|url| !requested.contains(*url)).cloned().collect();
                for url in obsolete {
                    active.remove(&url);
                    if let Some(changes) = &updates {
                        changes.observations.write().remove(&url);
                    }
                }
                for url in requested {
                    if active.contains_key(&url) {
                        continue;
                    }
                    let stats = PeerRxTorrentInfo {
                        info_hash,
                        session: session.clone(),
                        source: updates.as_ref().map(|u| u.source.clone()),
                        observations: updates.as_ref().map(|u| u.observations.clone()),
                        lookup_observer: lookup_observer.clone(),
                    };
                    if let Some(rx) = TrackerComms::start(
                        info_hash, session.peer_id, HashSet::from([url.clone()]), Box::new(stats),
                        interval, session.announce_port().unwrap_or(4240),
                        session.reqwest_client.clone(), session.udp_tracker_client.clone(),
                    ) {
                        if let Some(changes) = &updates {
                            // A resumed or re-added monitor has a new retry schedule.
                            changes.observations.write().remove(&url);
                        }
                        active.insert(url, rx);
                    }
                }
                if let Some(changes) = &mut updates {
                    loop {
                        tokio::select! {
                            biased;
                            result = changes.urls.changed() => {
                                if result.is_err() { return; }
                                break;
                            }
                            Some((_, peer)) = active.next(), if !active.is_empty() => yield peer,
                        }
                    }
                } else {
                    while let Some((_, peer)) = active.next().await {
                        yield peer;
                    }
                    return;
                }
            }
        }.boxed())
    }

    pub async fn replace_trackers(
        &self,
        handle: &ManagedTorrentHandle,
        urls: Vec<url::Url>,
    ) -> anyhow::Result<()> {
        if let Some(store) = &self.persistence {
            store
                .replace_trackers(handle.id(), urls.iter().map(ToString::to_string).collect())
                .await?;
        }
        let is_private = handle.with_metadata(|metadata| metadata.info.info().private).unwrap_or(false);
        let monitored = if is_private { &urls[..urls.len().min(1)] } else { &urls };
        handle.shared().tracker_observations.write().retain(|url, _| monitored.contains(url));
        handle.shared().trackers.send_replace(urls);
        Ok(())
    }

    /// Persist all changed peer counters in one transaction. Never hold
    /// the session database lock during I/O. The membership lock prevents an
    /// old snapshot from reaching a reimport with the same ID and info hash.
    pub async fn checkpoint_payload_totals(&self) -> anyhow::Result<()> {
        if self.persistence.is_none() {
            return Ok(());
        }
        let _edit = self.membership_edit.lock().await;
        let updates = self.with_torrents(|entries| {
            entries.filter_map(|(_, handle)| {
                let payload = handle.shared().payload.pending()?;
                Some(TransferUpdate {
                    handle: handle.clone(),
                    payload,
                    limits: None,
                    save_pause: false,
                })
            }).collect()
        });
        self.commit_transfer_updates(updates).await
    }

    // The caller holds membership_edit through publication. On error or
    // cancellation leave all dirty snapshots eligible for the next pass.
    async fn commit_transfer_updates(&self, updates: Vec<TransferUpdate>) -> anyhow::Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        if let Some(store) = &self.persistence {
            store.replace_transfer_updates(&updates).await?;
        }
        for update in updates {
            update.handle.shared().payload.committed(update.payload);
            if let Some((rates, target)) = update.limits {
                update.handle.apply_transfer_limits(rates, target);
            }
        }
        Ok(())
    }

    pub async fn replace_rate_limits(
        &self,
        handle: &ManagedTorrentHandle,
        limits: LimitsConfig,
    ) -> anyhow::Result<()> {
        self.replace_transfer_limits_batch(
            std::slice::from_ref(handle),
            Some(limits.download_bps.map_or(0, NonZeroU32::get)),
            Some(limits.upload_bps.map_or(0, NonZeroU32::get)),
            None,
        ).await
    }

    /// Apply a common per-torrent rate in bytes/s. None keeps that direction's
    /// live value and zero removes its local limit.
    pub async fn replace_rate_limits_batch(
        &self,
        handles: &[ManagedTorrentHandle],
        download_bps: Option<u32>,
        upload_bps: Option<u32>,
    ) -> anyhow::Result<()> {
        self.replace_transfer_limits_batch(handles, download_bps, upload_bps, None).await
    }

    // Callers hold membership_edit from validation through publication. The
    // same slot and info hash may now refer to a different imported torrent.
    fn validate_transfer_batch(&self, handles: &[ManagedTorrentHandle]) -> anyhow::Result<()> {
        let mut seen = HashSet::with_capacity(handles.len());
        let db = self.db.read();
        for handle in handles {
            anyhow::ensure!(
                db.torrents.get(&handle.id()).is_some_and(|current| Arc::ptr_eq(handle, current)),
                "torrent changed"
            );
            anyhow::ensure!(seen.insert(handle.id()), "duplicate torrent");
        }
        Ok(())
    }

    /// Commit a completed one-time rule together with its pause and peer totals.
    /// The caller stops the selected transfers first and serializes resume
    /// requests until this commit finishes. A failed save leaves the rules armed.
    pub async fn consume_share_targets(&self, handles: &[ManagedTorrentHandle]) -> anyhow::Result<()> {
        let _edit = self.membership_edit.lock().await;
        self.validate_transfer_batch(handles)?;
        let mut updates = Vec::with_capacity(handles.len());
        for handle in handles {
            let locked = handle.locked.read();
            anyhow::ensure!(
                locked.paused && matches!(locked.state, ManagedTorrentState::Paused(_)),
                "torrent is not paused"
            );
            anyhow::ensure!(handle.share_target() != 0, "share target is not armed");
            updates.push(TransferUpdate {
                handle: handle.clone(),
                payload: handle.payload_totals(),
                limits: Some((handle.shared().ratelimits.get_config(), 0)),
                save_pause: true,
            });
        }
        self.commit_transfer_updates(updates).await
    }

    /// Change rates and the share target atomically. None keeps a live value.
    /// The target is zero (off), a ratio in hundredths, or u16::MAX (on completion).
    pub async fn replace_transfer_limits_batch(
        &self,
        handles: &[ManagedTorrentHandle],
        download_bps: Option<u32>,
        upload_bps: Option<u32>,
        target: Option<u16>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(download_bps.into_iter().chain(upload_bps).all(|rate| rate <= 1_000_000_000),
            "rate exceeds the limiter's nanosecond resolution");
        anyhow::ensure!(target.is_none_or(valid_share_target), "invalid share target");
        let _edit = self.membership_edit.lock().await;
        self.validate_transfer_batch(handles)?;
        let mut updates = Vec::new();
        for handle in handles {
            let live = handle.rate_limits();
            let previous = handle.share_target();
            let next = LimitsConfig {
                download_bps: download_bps.map(NonZeroU32::new).unwrap_or(live.download_bps),
                upload_bps: upload_bps.map(NonZeroU32::new).unwrap_or(live.upload_bps),
            };
            let rule = target.unwrap_or(previous);
            if next != live || rule != previous {
                updates.push(TransferUpdate {
                    handle: handle.clone(),
                    payload: handle.payload_totals(),
                    limits: Some((next, rule)),
                    save_pause: false,
                });
            }
        }
        self.commit_transfer_updates(updates).await
    }

    pub async fn replace_file_priorities(
        &self,
        handle: &ManagedTorrentHandle,
        priorities: FilePriorityOverrides,
    ) -> anyhow::Result<()> {
        self.replace_file_choices(handle, None, Some(priorities)).await
    }

    async fn try_update_persistence_metadata(&self, handle: &ManagedTorrentHandle) {
        if let Some(p) = self.persistence.as_ref()
            && let Err(e) = p.update_metadata(handle.id(), handle).await
        {
            warn!(storage=?p, error=?e, "error updating metadata")
        }
    }

    pub async fn pause(&self, handle: &ManagedTorrentHandle) -> anyhow::Result<()> {
        handle.pause()?;
        self.try_update_persistence_metadata(handle).await;
        Ok(())
    }

    /// Change a physical pause flag as part of a caller-managed batch. An
    /// asynchronous failure between selection and resume must never trigger a retry.
    pub fn set_paused_in_batch(
        self: &Arc<Self>,
        handle: &ManagedTorrentHandle,
        paused: bool,
    ) -> anyhow::Result<()> {
        if paused {
            handle.pause()
        } else {
            handle.start_with_retry(|| self.make_peer_rx_managed_torrent(handle, true), false, false)
        }
    }

    /// Commit the batch's physical pause flags when no separate queue policy
    /// owns durable run intent. The store validates identities again at write time.
    pub async fn persist_pause_batch(&self, handles: &[ManagedTorrentHandle]) -> anyhow::Result<()> {
        let states: Vec<_> = handles.iter()
            .map(|h| (h.id(), h.info_hash(), h.is_paused()))
            .collect();
        if let Some(store) = &self.persistence {
            store.replace_pause_states(&states).await?;
        }
        for (handle, (_, _, paused)) in handles.iter().zip(states) {
            if !paused {
                handle.locked.write().paused_for_space = false;
            }
        }
        Ok(())
    }

    /// Quiesce I/O for a journaled removal. If the process stops before the
    /// row is removed, restoration must retain the user's saved pause choice.
    pub fn pause_for_removal(&self, handle: &ManagedTorrentHandle) -> anyhow::Result<()> {
        handle.pause()
    }

    pub async fn unpause(self: &Arc<Self>, handle: &ManagedTorrentHandle) -> anyhow::Result<()> {
        if handle.needs_space_review() {
            // An asynchronous failure since the space check must not turn the
            // resume into a new verification with network traffic enabled.
            self.set_paused_in_batch(handle, false)?;
            // Keep the first-start marker and pause flag in the same commit.
            if let Err(error) = self.persist_pause_batch(std::slice::from_ref(handle)).await {
                handle.pause().context("could not restore pause after a failed session write")?;
                return Err(error);
            }
        } else {
            handle.start_with_retry(|| self.make_peer_rx_managed_torrent(handle, true), false, true)?;
            self.try_update_persistence_metadata(handle).await;
        }
        Ok(())
    }

    /// Retry verification of a failed torrent while keeping peer traffic paused.
    pub async fn recheck_failed_paused(&self, handle: &ManagedTorrentHandle) -> anyhow::Result<()> {
        anyhow::ensure!(handle.with_state(|s| matches!(s, ManagedTorrentState::Error(_))), "torrent is not in an error state");
        handle.start(None, true)?;
        self.try_update_persistence_metadata(handle).await;
        Ok(())
    }

    pub async fn update_only_files(
        self: &Arc<Self>,
        handle: &ManagedTorrentHandle,
        only_files: &HashSet<usize>,
    ) -> anyhow::Result<()> {
        self.replace_file_choices(handle, Some(only_files), None).await
    }

    /// Replace either or both choices in a single persisted and scheduled edit.
    /// An omitted argument preserves that field, including the legacy all-files representation.
    pub async fn replace_file_choices(
        &self,
        handle: &ManagedTorrentHandle,
        only_files: Option<&HashSet<usize>>,
        priorities: Option<FilePriorityOverrides>,
    ) -> anyhow::Result<()> {
        let _edit = handle.selection_edit.lock().await;
        if only_files.is_none() && priorities.is_none() {
            return Ok(());
        }
        anyhow::ensure!(self.get(handle.id().into()).is_some_and(|current| Arc::ptr_eq(handle, &current)), "torrent changed");
        handle.with_metadata(|meta| -> anyhow::Result<()> {
            if let Some(files) = only_files {
                anyhow::ensure!(files.iter().all(|i| *i < meta.file_infos.len()), "only_files contains an invalid index");
            }
            if let Some(overrides) = &priorities {
                anyhow::ensure!(overrides.iter().all(|(index, level)|
                    *level != FilePriority::Normal && meta.file_infos.get(*index).is_some_and(|f| !f.attrs.padding)
                ), "invalid file priority override");
            }
            Ok(())
        })??;
        if only_files.is_some() {
            anyhow::ensure!(
                !handle.with_state(|s| matches!(s, ManagedTorrentState::Initializing(_))),
                "can't update initializing torrent"
            );
        }
        let (previous_files, previous_priorities) = handle.file_choices();
        let included = only_files.map(|files| {
            let mut list: Vec<_> = files.iter().copied().collect();
            list.sort_unstable();
            list
        });
        let new_files = included.as_deref().or(previous_files.as_deref());
        let new_priorities = priorities.as_ref().unwrap_or(&previous_priorities);
        if let Some(store) = &self.persistence {
            store.replace_file_choices(handle.id(), &handle.info_hash(), new_files, new_priorities)
                .await?;
        }
        if let Some((files, included)) = only_files.zip(included) {
            let new_priorities = priorities.unwrap_or_else(|| previous_priorities.clone());
            if let Err(error) = handle.apply_file_choices(files, included, new_priorities) {
                if let Some(store) = &self.persistence {
                    store.replace_file_choices(handle.id(), &handle.info_hash(), previous_files.as_deref(), &previous_priorities)
                        .await.context("could not restore the previous file choices")?;
                }
                return Err(error);
            }
        } else if let Some(priorities) = priorities {
            handle.apply_file_priorities(priorities);
        }
        Ok(())
    }

    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.listen_addr
    }

    pub fn announce_port(&self) -> Option<u16> {
        self.announce_port
    }

    async fn resolve_magnet(
        self: &Arc<Self>,
        info_hash: Id20,
        peer_rx: PeerStream,
        trackers: &[url::Url],
        peer_opts: Option<PeerConnectionOptions>,
    ) -> anyhow::Result<ResolveMagnetResult> {
        match read_metainfo_from_peer_receiver(
            self.peer_id,
            info_hash,
            Default::default(),
            peer_rx,
            Some(self.merge_peer_opts(peer_opts)),
            self.connector.clone(),
            self.client_name_and_version.clone(),
        )
        .await
        {
            ReadMetainfoResult::Found {
                info,
                info_bytes,
                rx,
                seen,
            } => {
                trace!(?info, "received result from DHT");
                let info = info.validate()?;
                Ok(ResolveMagnetResult {
                    metadata: TorrentMetadata::new(
                        info,
                        torrent_file_from_info_bytes(info_bytes.as_ref(), trackers)?,
                        info_bytes.0,
                    )?,
                    peer_rx: rx,
                    seen_peers: {
                        let seen = seen.into_iter().collect_vec();
                        for peer in &seen {
                            trace!(?peer, "seen")
                        }
                        seen
                    },
                })
            }
            ReadMetainfoResult::ChannelClosed { .. } => Err(MagnetSourcesExhausted.into()),
        }
    }

    pub async fn create_and_serve_torrent(
        self: &Arc<Self>,
        path: &Path,
        opts: CreateTorrentOptions<'_>,
    ) -> Result<(CreateTorrentResult, ManagedTorrentHandle), ApiError> {
        if !path.exists() {
            return Err(ApiError::from((
                StatusCode::BAD_REQUEST,
                "path doesn't exist",
            )));
        }

        let torrent = create_torrent(path, opts, &self.spawner)
            .await
            .with_status(StatusCode::BAD_REQUEST)?;

        let bytes = torrent.as_bytes()?;

        let handle = self
            .add_torrent(
                AddTorrent::TorrentFileBytes(bytes.clone()),
                Some(AddTorrentOptions {
                    paused: false,
                    overwrite: true,
                    output_folder: Some(
                        torrent
                            .output_folder
                            .to_str()
                            .context("invalid utf-8")?
                            .to_owned(),
                    ),
                    ..Default::default()
                }),
            )
            .await?
            .into_handle()
            .context("error adding to session")?;

        Ok((torrent, handle))
    }
}

pub(crate) struct ResolveMagnetResult {
    pub metadata: TorrentMetadata,
    pub peer_rx: PeerStream,
    pub seen_peers: Vec<SocketAddr>,
}

fn remove_files_and_dirs(infos: &FileInfos, files: &dyn TorrentStorage) {
    let mut all_dirs = HashSet::new();
    for (id, fi) in infos.iter().enumerate() {
        if fi.attrs.padding {
            continue;
        }
        let mut fname = &*fi.relative_filename;
        if let Err(e) = files.remove_file(id, fname) {
            warn!(?fi.relative_filename, error=?e, "could not delete file");
        } else {
            debug!(?fi.relative_filename, "deleted the file")
        }
        while let Some(parent) = fname.parent() {
            if parent != Path::new("") {
                all_dirs.insert(parent);
            }
            fname = parent;
        }
    }

    let all_dirs = {
        let mut v = all_dirs.into_iter().collect::<Vec<_>>();
        v.sort_unstable_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
        v
    };
    for dir in all_dirs {
        if let Err(e) = files.remove_directory_if_empty(dir) {
            warn!("error removing {dir:?}: {e:#}");
        } else {
            debug!("removed {dir:?}")
        }
    }
}

// Ad adapter for converting stats into the format that tracker_comms accepts.
struct TrackerUpdates {
    source: Weak<ManagedTorrent>,
    urls: tokio::sync::watch::Receiver<Vec<url::Url>>,
    observations: TrackerObservations,
}

struct PeerRxTorrentInfo {
    info_hash: Id20,
    session: Arc<Session>,
    source: Option<Weak<ManagedTorrent>>,
    observations: Option<TrackerObservations>,
    lookup_observer: Option<MagnetTrackerObserver>,
}

impl PeerRxTorrentInfo {
    fn record(&self, tracker: &url::Url, observation: TrackerObservation, retry: Option<tracker_comms::TrackerRetry>) {
        if let Some(reports) = &self.observations {
            reports.write().insert(tracker.clone(), ObservedTracker { report: observation, retry });
        }
        if let Some(report) = &self.lookup_observer {
            report(tracker, observation);
        }
    }
}

impl tracker_comms::TorrentStatsProvider for PeerRxTorrentInfo {
    fn on_announce(&self, tracker: &url::Url, seeders: Option<u64>, leechers: Option<u64>, interval: Duration) {
        self.record(tracker, TrackerObservation {
            seeders, leechers, failure: None, interval, received: std::time::Instant::now(), can_retry: false, retrying: false,
        }, None);
    }
    fn on_announce_backoff(&self, tracker: &url::Url, reason: tracker_comms::TrackerFailure, retry_in: Duration,
        retry: Option<tracker_comms::TrackerRetry>) {
        self.record(tracker, TrackerObservation {
            seeders: None, leechers: None, failure: Some(reason), interval: retry_in,
            received: std::time::Instant::now(), can_retry: false, retrying: false,
        }, retry);
    }
    fn get(&self) -> tracker_comms::TrackerCommsStats {
        // Bind tracker requests to their source, including temporary seeds.
        // A late poll must never report a replacement with the same hash.
        let mt = match &self.source {
            Some(source) => source.upgrade(),
            None => self.session.get(self.info_hash.into()),
        };
        let mt = match mt {
            Some(mt) => mt,
            None => {
                trace!(info_hash=?self.info_hash, "can't find torrent in the session, using default stats");
                return Default::default();
            }
        };
        let stats = mt.stats();

        use crate::torrent_state::stats::TorrentStatsState as TS;
        use tracker_comms::TrackerCommsStatsState as S;

        tracker_comms::TrackerCommsStats {
            // A completed file selection can still cover only part of the torrent.
            downloaded_bytes: stats.file_progress.iter().sum(),
            total_bytes: mt.with_metadata(|metadata| metadata.lengths().total_length()).unwrap_or_default(),
            uploaded_bytes: stats.uploaded_bytes,
            torrent_state: match stats.state {
                TS::Initializing { .. } => S::Initializing,
                TS::Live => S::Live,
                TS::Paused => S::Paused,
                TS::Error => S::None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use buffers::ByteBuf;
    use itertools::Itertools;
    use librqbit_core::torrent_metainfo::{TorrentMetaV1, torrent_from_bytes};

    use super::{is_bare_info_hash, torrent_file_from_info_bytes};

    #[test]
    fn test_is_bare_info_hash() {
        assert!(is_bare_info_hash(
            "08ada5a7a6183aae1e09d831df6748d566095a10"
        ));
        assert!(is_bare_info_hash(
            "08ADA5A7A6183AAE1E09D831DF6748D566095A10"
        ));
        // 40 characters, but a URL.
        assert!(!is_bare_info_hash(
            "https://nyaa.si/download/2164312.torrent"
        ));
        assert!(!is_bare_info_hash(
            "08ada5a7a6183aae1e09d831df6748d566095a1"
        ));
    }

    #[test]
    fn test_torrent_file_from_info_and_bytes() {
        fn get_trackers(info: &TorrentMetaV1<ByteBuf>) -> Vec<url::Url> {
            info.iter_announce()
                .filter_map(|t| std::str::from_utf8(t.as_ref()).ok().map(|t| t.to_owned()))
                .filter_map(|t| t.parse().ok())
                .collect_vec()
        }

        let orig_full_torrent =
            include_bytes!("../resources/ubuntu-21.04-desktop-amd64.iso.torrent");
        let parsed = torrent_from_bytes(&orig_full_torrent[..]).unwrap();
        let parsed_trackers = get_trackers(&parsed);

        let generated_torrent =
            torrent_file_from_info_bytes(parsed.info.raw_bytes.as_ref(), &parsed_trackers).unwrap();
        let generated_parsed = torrent_from_bytes(generated_torrent.as_ref()).unwrap();
        assert_eq!(parsed.info_hash, generated_parsed.info_hash);
        assert_eq!(parsed.info, generated_parsed.info);
        assert_eq!(parsed_trackers, get_trackers(&generated_parsed));
    }
}
