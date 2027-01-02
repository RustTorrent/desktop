use std::{
    any::TypeId,
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::{
    api::TorrentIdOrHash,
    bitv::{BitV, DiskBackedBitV},
    bitv_factory::BitVFactory,
    file_info::FilePriorityOverrides,
    session::TorrentId,
    spawn_utils::BlockingSpawner,
    storage::filesystem::FilesystemStorageFactory,
    torrent_state::ManagedTorrentHandle,
    type_aliases::BF,
};
use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use futures::{StreamExt, stream::BoxStream};
use itertools::Itertools;
use librqbit_core::Id20;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tracing::{debug, trace, warn};

use super::{SerializedTorrent, SessionPersistenceStore, TransferUpdate};

#[derive(Serialize, Deserialize, Default)]
struct SerializedSessionDatabase {
    torrents: HashMap<usize, SerializedTorrent>,
}

impl SerializedSessionDatabase {
    fn record(&self, id: TorrentId) -> anyhow::Result<SerializedTorrent> {
        self.torrents.get(&id).cloned().context("no torrent found")
    }
}

pub struct JsonSessionPersistenceStore {
    output_folder: PathBuf,
    db_filename: PathBuf,
    db_content: tokio::sync::RwLock<SerializedSessionDatabase>,
    spawner: BlockingSpawner,
    metainfo_limit: Option<u64>,
}

impl std::fmt::Debug for JsonSessionPersistenceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JSON database: {:?}", self.output_folder)
    }
}

impl JsonSessionPersistenceStore {
    pub async fn new(
        output_folder: PathBuf,
        spawner: BlockingSpawner,
        metainfo_limit: Option<u64>,
    ) -> anyhow::Result<Self> {
        let db_filename = output_folder.join("session.json");
        tokio::fs::create_dir_all(&output_folder)
            .await
            .with_context(|| {
                format!("couldn't create directory {output_folder:?} for session storage")
            })?;

        let db = match tokio::fs::File::open(&db_filename).await {
            Ok(f) => {
                let mut buf = Vec::new();
                let mut rdr = tokio::io::BufReader::new(f);
                rdr.read_to_end(&mut buf).await?;

                serde_json::from_reader(&buf[..]).context("error deserializing session database")?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(e) => {
                return Err(e).context(format!("error opening session file {db_filename:?}"));
            }
        };

        Ok(Self {
            db_filename,
            output_folder,
            db_content: tokio::sync::RwLock::new(db),
            spawner,
            metainfo_limit,
        })
    }

    async fn to_hash(&self, id: TorrentIdOrHash) -> anyhow::Result<Id20> {
        match id {
            TorrentIdOrHash::Id(id) => self
                .db_content
                .read()
                .await
                .torrents
                .get(&id)
                .map(|v| *v.info_hash())
                .context("not found"),
            TorrentIdOrHash::Hash(h) => Ok(h),
        }
    }

    fn flush_database(&self, db_content: &SerializedSessionDatabase) -> anyhow::Result<()> {
        self.spawner
            .block_in_place(|| self.flush_database_blocking(db_content))
    }

    fn flush_database_blocking(&self, db_content: &SerializedSessionDatabase) -> anyhow::Result<()> {
        let tmp_filename = self.db_filename.with_extension("json.tmp");
        let buf = serde_json::to_vec(db_content).context("error serializing")?;
        let mut tmp = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_filename)
            .with_context(|| format!("error opening {tmp_filename:?}"))?;
        tmp.write_all(&buf)
            .with_context(|| format!("error writing {tmp_filename:?}"))?;
        tmp.sync_all()?;
        drop(tmp);

        publish_session_index(&tmp_filename, &self.db_filename).context("error renaming persistence file")?;
        trace!(filename=?self.db_filename, "wrote persistence");
        Ok(())
    }

    fn torrent_bytes_filename(&self, info_hash: &Id20) -> PathBuf {
        self.output_folder.join(format!("{info_hash:?}.torrent"))
    }

    fn bitv_filename(&self, info_hash: &Id20) -> PathBuf {
        self.output_folder.join(format!("{info_hash:?}.bitv"))
    }

    async fn store_torrent(
        &self,
        id: TorrentId,
        torrent: &ManagedTorrentHandle,
    ) -> anyhow::Result<()> {
        if !torrent
            .shared
            .storage_factory
            .is_type_id(TypeId::of::<FilesystemStorageFactory>())
        {
            bail!("storages other than FilesystemStorageFactory are not supported");
        }

        let (payload_received, payload_sent) = torrent.payload_totals();
        let st = SerializedTorrent {
            trackers: torrent
                .shared()
                .trackers()
                .iter()
                .map(|u| u.to_string())
                .collect(),
            use_saved_trackers: true,
            info_hash: torrent.info_hash(),
            display_name: torrent.name(),
            // we don't serialize this here, but to a file instead.
            torrent_bytes: Default::default(),
            only_files: torrent.only_files().clone(),
            file_priorities: torrent.file_priorities(),
            ratelimits: torrent.rate_limits(),
            share_target: torrent.share_target(),
            payload_received,
            payload_sent,
            is_paused: torrent.is_paused(),
            paused_for_space: torrent.needs_space_review(),
            output_folder: torrent.shared().options.output_folder.clone(),
            output_folder_initialized: torrent.shared().output_folder_initialized(),
        };

        let torrent_bytes = torrent
            .metadata
            .load()
            .as_ref()
            .map(|i| i.torrent_bytes.clone())
            .filter(|bytes| !bytes.is_empty())
            .context("missing torrent metainfo")?;

        let mut db = self.db_content.write().await;
        let hash = torrent.info_hash();
        ensure!(
            db.torrents.get(&id).is_none_or(|row| row.info_hash() == &hash),
            "torrent changed"
        );
        let path = self.torrent_bytes_filename(&hash);
        // Once this synchronous transaction begins, cancellation cannot leave a
        // pending index insertion in memory or race a detached disk write.
        self.spawner.block_in_place(|| {
            let created = save_metainfo(&path, &torrent_bytes).context("could not save torrent metainfo")?;
            let previous = db.torrents.insert(id, st);
            if let Err(error) = self.flush_database_blocking(&db) {
                if let Some(record) = previous {
                    db.torrents.insert(id, record);
                } else {
                    db.torrents.remove(&id);
                }
                if created && !db.torrents.values().any(|row| row.info_hash() == &hash)
                    && let Err(e) = fs::remove_file(&path)
                {
                    warn!(error=?e, "could not remove unreferenced torrent metainfo");
                }
                return Err(error);
            }
            Ok(())
        })
    }
}

/// Return whether we created a new metainfo file, so a failed index insertion
/// can retire it. The caller holds the database lock through both writes.
fn save_metainfo(path: &Path, bytes: &[u8]) -> anyhow::Result<bool> {
    let created = match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(metadata.is_file(), "metainfo destination is not a regular file");
            if metadata.len() == bytes.len() as u64 {
                let mut file = fs::File::open(path)?;
                let mut buffer = [0; 16 * 1024];
                let mut matches = true;
                for chunk in bytes.chunks(buffer.len()) {
                    let block = &mut buffer[..chunk.len()];
                    file.read_exact(block)?;
                    if block != chunk {
                        matches = false;
                        break;
                    }
                }
                if matches {
                    return Ok(false);
                }
            }
            false
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error.into()),
    };
    let directory = path.parent().context("missing metainfo directory")?;
    let mut replacement = tempfile::NamedTempFile::new_in(directory)?;
    replacement.write_all(bytes)?;
    replacement.as_file().sync_all()?;
    replacement.persist(path).map_err(|error| replacement_error(path, error.error))?;
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    Ok(created)
}

fn publish_session_index(staged: &Path, destination: &Path) -> io::Result<()> {
    let publish = || fs::rename(staged, destination).map_err(|e| replacement_error(destination, e));
    #[cfg(windows)]
    for delay_ms in [10, 20, 40, 80, 160] {
        match publish() {
            Ok(()) => return Ok(()),
            // A reader without FILE_SHARE_DELETE can briefly block this atomic rename.
            Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => {}
            // The reader can disappear between the rename and the sharing-mode probe.
            Err(e) if delay_ms == 10 && e.raw_os_error() == Some(5) => {}
            Err(e) => return Err(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
    }
    publish()
}

fn replacement_error(_destination: &Path, error: std::io::Error) -> std::io::Error {
    #[cfg(windows)]
    if error.raw_os_error() == Some(5) {
        use std::os::windows::fs::OpenOptionsExt;
        // Windows can report ACCESS_DENIED when the destination is open without
        // FILE_SHARE_DELETE. Asking to open it with DELETE access distinguishes
        // a sharing violation from denied permissions without changing the file.
        let probe = fs::File::options().access_mode(0x0001_0000).share_mode(7).open(_destination);
        if let Err(lock) = probe
            && matches!(lock.raw_os_error(), Some(32 | 33))
        {
            return lock;
        }
    }
    error
}

#[async_trait::async_trait]
impl BitVFactory for JsonSessionPersistenceStore {
    async fn load(&self, id: TorrentIdOrHash) -> anyhow::Result<Option<Box<dyn BitV>>> {
        let h = self.to_hash(id).await?;
        let filename = self.bitv_filename(&h);
        match DiskBackedBitV::new(filename, self.spawner.clone()).await {
            Ok(bitv) => Ok(Some(bitv.into_dyn())),
            Err(e) => {
                if let Some(e) = e.downcast_ref::<std::io::Error>()
                    && matches!(e.kind(), std::io::ErrorKind::NotFound)
                {
                    return Ok(None);
                }
                return Err(e);
            }
        }
    }

    async fn clear(&self, id: TorrentIdOrHash) -> anyhow::Result<()> {
        let h = self.to_hash(id).await?;
        let filename = self.bitv_filename(&h);
        match tokio::fs::remove_file(&filename).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result.with_context(|| format!("error removing {filename:?}")),
        }
    }

    async fn store_initial_check(
        &self,
        id: TorrentIdOrHash,
        b: BF,
    ) -> anyhow::Result<Box<dyn BitV>> {
        let h = self.to_hash(id).await?;
        let filename = self.bitv_filename(&h);
        let tmp_filename = format!("{}.tmp", filename.to_str().context("bug")?);
        let mut dst = tokio::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_filename)
            .await
            .with_context(|| format!("error opening {filename:?}"))?;
        tokio::io::copy(&mut b.as_raw_slice(), &mut dst)
            .await
            .context("error writing bitslice to {filename:?}")?;
        tokio::fs::rename(&tmp_filename, &filename)
            .await
            .with_context(|| format!("error renaming {tmp_filename:?} to {filename:?}"))?;
        trace!(?filename, "stored initial check bitfield");
        Ok(DiskBackedBitV::new(filename.clone(), self.spawner.clone())
            .await
            .with_context(|| format!("error constructing MmapBitV from file {filename:?}"))?
            .into_dyn())
    }
}

#[async_trait]
impl SessionPersistenceStore for JsonSessionPersistenceStore {
    async fn replace_transfer_updates(&self, updates: &[TransferUpdate]) -> anyhow::Result<()> {
        let mut db = self.db_content.write().await;
        let mut previous = HashMap::with_capacity(updates.len());
        // Validate the whole selection before mutating any saved value.
        for update in updates {
            let id = update.handle.id();
            let row = db.torrents.get(&id)
                .filter(|row| row.info_hash == update.handle.info_hash())
                .context("torrent changed")?;
            let old = (row.ratelimits, row.share_target, row.payload_received, row.payload_sent, row.is_paused);
            ensure!(previous.insert(id, old).is_none(), "duplicate torrent");
        }
        for update in updates {
            let row = db.torrents.get_mut(&update.handle.id()).expect("record is locked");
            (row.payload_received, row.payload_sent) = update.payload;
            row.is_paused |= update.save_pause;
            if let Some(limits) = update.limits {
                (row.ratelimits, row.share_target) = limits;
            }
        }
        if let Err(error) = self.flush_database(&db) {
            for (id, old) in previous {
                let row = db.torrents.get_mut(&id).expect("record is locked");
                (row.ratelimits, row.share_target, row.payload_received, row.payload_sent, row.is_paused) = old;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn replace_pause_states(&self, states: &[(TorrentId, Id20, bool)]) -> anyhow::Result<()> {
        let mut db = self.db_content.write().await;
        let mut changes = Vec::new();
        for &(id, hash, paused) in states {
            let record = db.torrents.get(&id)
                .filter(|r| r.info_hash == hash)
                .context("torrent changed")?;
            if record.is_paused != paused || (!paused && record.paused_for_space) {
                changes.push((id, record.is_paused, record.paused_for_space, paused));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        for &(id, _, _, paused) in &changes {
            let record = db.torrents.get_mut(&id).expect("record is locked");
            record.is_paused = paused;
            record.paused_for_space &= paused;
        }
        if let Err(error) = self.flush_database(&db) {
            for (id, previous, previous_review, _) in changes {
                let record = db.torrents.get_mut(&id).expect("record is locked");
                record.is_paused = previous;
                record.paused_for_space = previous_review;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn replace_file_choices(&self, id: TorrentId, hash: &Id20, files: Option<&[usize]>, priorities: &FilePriorityOverrides) -> anyhow::Result<()> {
        let mut db = self.db_content.write().await;
        let record = db.torrents.get_mut(&id).filter(|r| r.info_hash() == hash).context("torrent changed")?;
        let previous_files = std::mem::replace(&mut record.only_files, files.map(<[usize]>::to_vec));
        let previous_priorities = std::mem::replace(&mut record.file_priorities, priorities.clone());
        if let Err(error) = self.flush_database(&db) {
            let record = db.torrents.get_mut(&id).expect("record is locked");
            record.only_files = previous_files;
            record.file_priorities = previous_priorities;
            return Err(error);
        }
        Ok(())
    }

    async fn replace_trackers(&self, id: TorrentId, urls: Vec<String>) -> anyhow::Result<()> {
        let mut db = self.db_content.write().await;
        let record = db.torrents.get_mut(&id).context("no torrent found")?;
        let previous = std::mem::replace(&mut record.trackers, urls);
        let was_saved = std::mem::replace(&mut record.use_saved_trackers, true);
        if let Err(error) = self.flush_database(&db) {
            let record = db.torrents.get_mut(&id).expect("record is locked");
            record.trackers = previous;
            record.use_saved_trackers = was_saved;
            return Err(error);
        }
        Ok(())
    }

    async fn next_id(&self) -> anyhow::Result<TorrentId> {
        Ok(self
            .db_content
            .read()
            .await
            .torrents
            .keys()
            .copied()
            .max()
            .map(|max| max + 1)
            .unwrap_or(0))
    }

    async fn delete(&self, id: TorrentId) -> anyhow::Result<()> {
        debug!(?id, "attempting to delete");
        let mut db = self.db_content.write().await;
        let removed = db.torrents.remove(&id);
        if let Some(t) = removed {
            debug!(?id, "deleted from in-memory db, flushing");
            if let Err(error) = self.flush_database(&db) {
                db.torrents.insert(id, t);
                return Err(error);
            }
            // A concurrent re-import must wait until its predecessor's files
            // are gone. Legacy duplicate rows can still share these files.
            if db.torrents.values().any(|row| row.info_hash() == t.info_hash()) {
                return Ok(());
            }
            self.spawner.block_in_place(|| {
                for tf in [
                    self.torrent_bytes_filename(&t.info_hash),
                    self.bitv_filename(&t.info_hash),
                ] {
                    if let Err(e) = fs::remove_file(&tf) {
                        if e.kind() != io::ErrorKind::NotFound {
                            warn!(error=?e, filename=?tf, "error removing");
                        }
                    } else {
                        debug!(filename=?tf, "removed");
                    }
                }
            });
        } else {
            bail!("error deleting: didn't find torrent id={id}")
        }

        Ok(())
    }

    async fn get(&self, id: TorrentId) -> anyhow::Result<SerializedTorrent> {
        let db = self.db_content.read().await;
        let mut st = db.record(id)?;
        let path = self.torrent_bytes_filename(&st.info_hash);
        let limit = self.metainfo_limit.unwrap_or(u64::MAX);
        let bytes: anyhow::Result<_> = async {
            let metadata = tokio::fs::metadata(&path).await?;
            ensure!(metadata.is_file(), "metainfo is not a regular file");
            ensure!(metadata.len() <= limit, "metainfo exceeds the configured limit");
            let file = tokio::fs::File::open(&path).await?;
            let mut bytes = Vec::new();
            file.take(limit.saturating_add(1)).read_to_end(&mut bytes).await?;
            ensure!(bytes.len() as u64 <= limit, "metainfo exceeds the configured limit");
            Ok(bytes)
        }.await;
        match bytes {
            Ok(bytes) => st.torrent_bytes = bytes.into(),
            Err(error) => warn!(?error, ?id, "saved torrent metainfo unavailable"),
        }
        Ok(st)
    }

    async fn get_record(&self, id: TorrentId) -> anyhow::Result<SerializedTorrent> {
        self.db_content.read().await.record(id)
    }

    async fn stream_all(
        &self,
    ) -> anyhow::Result<BoxStream<'_, anyhow::Result<(TorrentId, SerializedTorrent)>>> {
        let all_ids = self
            .db_content
            .read()
            .await
            .torrents
            .keys()
            .copied()
            .collect_vec();
        Ok(futures::stream::iter(all_ids)
            .then(move |id| async move { self.get(id).await.map(move |st| (id, st)) })
            .boxed())
    }

    async fn store(&self, id: TorrentId, torrent: &ManagedTorrentHandle) -> anyhow::Result<()> {
        self.store_torrent(id, torrent).await
    }

    async fn update_metadata(
        &self,
        id: TorrentId,
        torrent: &ManagedTorrentHandle,
    ) -> anyhow::Result<()> {
        // A successful retry can open a legacy output folder for the first
        // time. Preserve choices and trackers committed by other operations.
        let mut db = self.db_content.write().await;
        let record = db.torrents.get_mut(&id)
            .filter(|r| r.info_hash == torrent.info_hash())
            .context("torrent changed")?;
        let previous_paused = std::mem::replace(&mut record.is_paused, torrent.is_paused());
        let previous_folder = record.output_folder_initialized;
        record.output_folder_initialized |= torrent.shared().output_folder_initialized();
        if let Err(error) = self.flush_database(&db) {
            let record = db.torrents.get_mut(&id).expect("record is locked");
            record.is_paused = previous_paused;
            record.output_folder_initialized = previous_folder;
            return Err(error);
        }
        Ok(())
    }
}
