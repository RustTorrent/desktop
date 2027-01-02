use std::path::PathBuf;

use crate::{
    api::TorrentIdOrHash, bitv::BitV, bitv_factory::BitVFactory, session::TorrentId,
    file_info::FilePriorityOverrides, torrent_state::ManagedTorrentHandle, type_aliases::BF,
};
use anyhow::Context;
use futures::{StreamExt, stream::BoxStream};
use librqbit_core::{Id20, spawn_utils::spawn};
use sqlx::{Pool, Postgres};
use tracing::debug_span;

use super::{SerializedTorrent, SessionPersistenceStore, TransferUpdate, valid_share_target};

#[derive(Debug)]
pub struct PostgresSessionStorage {
    pool: Pool<Postgres>,
}

#[derive(sqlx::FromRow)]
struct TorrentsTableRecord {
    id: i32,
    info_hash: Vec<u8>,
    torrent_bytes: Vec<u8>,
    trackers: Vec<String>,
    output_folder: String,
    only_files: Option<Vec<i32>>,
    file_priorities: String,
    ratelimits: String,
    share_target: i32,
    payload_received: String,
    payload_sent: String,
    is_paused: bool,
    paused_for_space: bool,
}

impl TorrentsTableRecord {
    fn into_serialized_torrent(self) -> Option<(TorrentId, SerializedTorrent)> {
        Some((
            self.id as TorrentId,
            SerializedTorrent {
                info_hash: Id20::from_bytes(&self.info_hash).ok()?,
                display_name: None,
                torrent_bytes: self.torrent_bytes.into(),
                trackers: self.trackers,
                use_saved_trackers: true,
                output_folder: PathBuf::from(self.output_folder),
                output_folder_initialized: false,
                only_files: self
                    .only_files
                    .map(|v| v.into_iter().map(|v| v as usize).collect()),
                is_paused: self.is_paused,
                paused_for_space: self.paused_for_space,
                file_priorities: serde_json::from_str(&self.file_priorities).ok()?,
                ratelimits: serde_json::from_str(&self.ratelimits).ok()?,
                share_target: u16::try_from(self.share_target).ok()
                    .filter(|&n| valid_share_target(n))
                    .unwrap_or_default(),
                payload_received: self.payload_received.parse().unwrap_or_default(),
                payload_sent: self.payload_sent.parse().unwrap_or_default(),
            },
        ))
    }
}

impl PostgresSessionStorage {
    pub async fn new(connection_string: &str) -> anyhow::Result<Self> {
        use sqlx::postgres::PgPoolOptions;

        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(connection_string)
            .await?;

        macro_rules! exec {
            ($q:expr) => {
                sqlx::query($q)
                    .execute(&pool)
                    .await
                    .context($q)
                    .context("error running query")?;
            };
        }

        exec!("CREATE SEQUENCE IF NOT EXISTS torrents_id AS integer;");

        exec!(
            "CREATE TABLE IF NOT EXISTS torrents (
          id INTEGER PRIMARY KEY DEFAULT nextval('torrents_id'),
          info_hash BYTEA NOT NULL,
          torrent_bytes BYTEA NOT NULL,
          trackers TEXT[] NOT NULL,
          output_folder TEXT NOT NULL,
          only_files INTEGER[],
          is_paused BOOLEAN NOT NULL
        )"
        );

        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS have_bitfield BYTEA");
        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS file_priorities TEXT NOT NULL DEFAULT '{}'");
        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS ratelimits TEXT NOT NULL DEFAULT '{}'");
        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS paused_for_space BOOLEAN NOT NULL DEFAULT FALSE");
        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS share_target INTEGER NOT NULL DEFAULT 0");
        // Decimal strings preserve the full unsigned range without a signed BIGINT cast.
        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS payload_received TEXT NOT NULL DEFAULT '0'");
        exec!("ALTER TABLE torrents ADD COLUMN IF NOT EXISTS payload_sent TEXT NOT NULL DEFAULT '0'");

        Ok(Self { pool })
    }
}

#[async_trait::async_trait]
impl SessionPersistenceStore for PostgresSessionStorage {
    async fn replace_transfer_updates(&self, updates: &[TransferUpdate]) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        for update in updates {
            let limits = update.limits.map(|(rates, _)| serde_json::to_string(&rates)).transpose()?;
            let result = sqlx::query(
                "UPDATE torrents SET payload_received = $1, payload_sent = $2,
                 ratelimits = COALESCE($3, ratelimits), share_target = COALESCE($4, share_target),
                 is_paused = is_paused OR $5
                 WHERE id = $6 AND info_hash = $7"
            )
            .bind(update.payload.0.to_string())
            .bind(update.payload.1.to_string())
            .bind(limits)
            .bind(update.limits.map(|(_, target)| i32::from(target)))
            .bind(update.save_pause)
            .bind::<i32>(update.handle.id().try_into()?)
            .bind(&update.handle.info_hash().0[..])
            .execute(&mut *tx)
            .await?;
            anyhow::ensure!(result.rows_affected() == 1, "torrent changed");
        }
        tx.commit().await?;
        Ok(())
    }

    async fn replace_pause_states(&self, states: &[(TorrentId, Id20, bool)]) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        for &(id, hash, paused) in states {
            let affected = sqlx::query("UPDATE torrents SET is_paused = $1, paused_for_space = paused_for_space AND $1 WHERE id = $2 AND info_hash = $3")
                .bind(paused)
                .bind::<i32>(id.try_into()?)
                .bind(&hash.0[..])
                .execute(&mut *tx)
                .await?
                .rows_affected();
            anyhow::ensure!(affected == 1, "torrent changed");
        }
        tx.commit().await?;
        Ok(())
    }

    async fn replace_file_choices(&self, id: TorrentId, hash: &Id20, files: Option<&[usize]>, priorities: &FilePriorityOverrides) -> anyhow::Result<()> {
        let files = files.map(|indices| {
            indices.iter().copied().map(i32::try_from).collect::<Result<Vec<_>, _>>()
        }).transpose()?;
        let result = sqlx::query("UPDATE torrents SET only_files = $1, file_priorities = $2 WHERE id = $3 AND info_hash = $4")
            .bind(files)
            .bind(serde_json::to_string(priorities)?)
            .bind::<i32>(id.try_into()?)
            .bind(&hash.0[..])
            .execute(&self.pool)
            .await?;
        anyhow::ensure!(result.rows_affected() == 1, "torrent changed");
        Ok(())
    }
    async fn replace_trackers(&self, id: TorrentId, urls: Vec<String>) -> anyhow::Result<()> {
        sqlx::query("UPDATE torrents SET trackers = $1 WHERE id = $2")
            .bind(urls)
            .bind::<i32>(id.try_into()?)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn next_id(&self) -> anyhow::Result<TorrentId> {
        let (id,): (i32,) = sqlx::query_as("SELECT nextval('torrents_id')::int")
            .fetch_one(&self.pool)
            .await
            .context("error executing SELECT nextval")?;
        Ok(id as usize)
    }

    async fn store(&self, id: TorrentId, torrent: &ManagedTorrentHandle) -> anyhow::Result<()> {
        let torrent_bytes = torrent
            .metadata
            .load()
            .as_ref()
            .map(|i| i.torrent_bytes.clone())
            .filter(|bytes| !bytes.is_empty())
            .context("missing torrent metainfo")?;
        let q = "INSERT INTO torrents (id, info_hash, torrent_bytes, trackers, output_folder, only_files, is_paused, file_priorities, ratelimits, paused_for_space, share_target)
        VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
          ON CONFLICT(id) DO UPDATE SET torrent_bytes=EXCLUDED.torrent_bytes
          WHERE torrents.info_hash=EXCLUDED.info_hash";
        let result = sqlx::query(q)
            .bind::<i32>(id.try_into()?)
            .bind(&torrent.info_hash().0[..])
            .bind(torrent_bytes.as_ref())
            .bind(
                torrent
                    .shared()
                    .trackers()
                    .iter()
                    .map(|t| t.to_string())
                    .collect::<Vec<_>>(),
            )
            .bind(
                torrent
                    .shared()
                    .options
                    .output_folder
                    .to_str()
                    .context("output_folder")?
                    .to_owned(),
            )
            .bind(torrent.only_files().map(|o| {
                o.into_iter()
                    .filter_map(|o| o.try_into().ok())
                    .collect::<Vec<i32>>()
            }))
            .bind(torrent.is_paused())
            .bind(serde_json::to_string(&torrent.file_priorities())?)
            .bind(serde_json::to_string(&torrent.rate_limits())?)
            .bind(torrent.needs_space_review())
            .bind(i32::from(torrent.share_target()))
            .execute(&self.pool)
            .await
            .context("error executing INSERT INTO torrents")?;
        anyhow::ensure!(result.rows_affected() == 1, "torrent changed");
        Ok(())
    }

    async fn delete(&self, id: TorrentId) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM torrents WHERE id = $1")
            .bind::<i32>(id.try_into()?)
            .execute(&self.pool)
            .await
            .context("error executing DELETE FROM torrents")?;
        Ok(())
    }

    async fn get(&self, id: TorrentId) -> anyhow::Result<SerializedTorrent> {
        let row = sqlx::query_as::<_, TorrentsTableRecord>("SELECT * FROM torrents WHERE id = $1")
            .bind::<i32>(id.try_into()?)
            .fetch_one(&self.pool)
            .await
            .context("error executing SELECT * FROM torrents")?;
        row.into_serialized_torrent()
            .context("bug")
            .map(|(_, st)| st)
    }

    async fn update_metadata(
        &self,
        id: TorrentId,
        torrent: &ManagedTorrentHandle,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE torrents SET is_paused = $1 WHERE id = $2 AND info_hash = $3")
            .bind(torrent.is_paused())
            .bind::<i32>(id.try_into()?)
            .bind(&torrent.info_hash().0[..])
            .execute(&self.pool)
            .await
            .context("error executing UPDATE torrents")?;
        Ok(())
    }

    async fn stream_all(
        &self,
    ) -> anyhow::Result<BoxStream<'_, anyhow::Result<(TorrentId, SerializedTorrent)>>> {
        let torrents = sqlx::query_as::<_, TorrentsTableRecord>("SELECT * FROM torrents")
            .fetch_all(&self.pool)
            .await
            .context("error executing SELECT * FROM torrents")?
            .into_iter()
            .filter_map(TorrentsTableRecord::into_serialized_torrent)
            .map(Ok);
        Ok(futures::stream::iter(torrents).boxed())
    }
}

struct PgBitfield {
    torrent_id: TorrentIdOrHash,
    inmem: BF,
    pool: Pool<Postgres>,
}

impl BitV for PgBitfield {
    fn as_slice(&self) -> &bitvec::prelude::BitSlice<u8, bitvec::prelude::Msb0> {
        self.inmem.as_bitslice()
    }

    fn as_slice_mut(&mut self) -> &mut bitvec::prelude::BitSlice<u8, bitvec::prelude::Msb0> {
        self.inmem.as_mut_bitslice()
    }

    fn into_dyn(self) -> Box<dyn BitV> {
        Box::new(self)
    }

    fn as_bytes(&self) -> &[u8] {
        self.inmem.as_raw_slice()
    }

    fn flush(&mut self, _flush_async: bool) -> anyhow::Result<()> {
        // TODO: make flush async, and don't spawn this, to avoid allocations and capture the result.
        spawn(
            debug_span!("pg_update_bitfield", id=?self.torrent_id),
            "pg_update_bitfield",
            {
                let hb = self.as_bytes().to_owned();
                let pool = self.pool.clone();
                let torrent_id = self.torrent_id;

                macro_rules! exec {
                    ($q:expr, $bf:expr, $id:expr) => {
                        sqlx::query($q)
                            .bind($bf)
                            .bind($id)
                            .execute(&pool)
                            .await
                            .context($q)
                            .context("error executing query")
                    };
                }

                async move {
                    match torrent_id {
                        TorrentIdOrHash::Id(id) => {
                            let id: i32 = id.try_into()?;
                            exec!(
                                "UPDATE torrents SET have_bitfield = $1 WHERE id = $2",
                                &hb,
                                id
                            )?;
                        }
                        TorrentIdOrHash::Hash(h) => {
                            exec!(
                                "UPDATE torrents SET have_bitfield = $1 WHERE info_hash = $2",
                                &hb,
                                &h.0[..]
                            )?;
                        }
                    };
                    Ok::<_, anyhow::Error>(())
                }
            },
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl BitVFactory for PostgresSessionStorage {
    async fn load(&self, id: TorrentIdOrHash) -> anyhow::Result<Option<Box<dyn BitV>>> {
        #[derive(sqlx::FromRow)]
        struct HaveBitfield {
            have_bitfield: Option<Vec<u8>>,
        }

        macro_rules! exec {
            ($q:expr, $v:expr) => {
                sqlx::query_as($q)
                    .bind($v)
                    .fetch_one(&self.pool)
                    .await
                    .context($q)
                    .context("error executing query")?
            };
        }

        let hb: HaveBitfield = match id {
            TorrentIdOrHash::Id(id) => {
                let id: i32 = id.try_into()?;
                exec!("SELECT have_bitfield FROM torrents WHERE id = $1", id)
            }
            TorrentIdOrHash::Hash(h) => {
                exec!(
                    "SELECT have_bitfield FROM torrents WHERE info_hash = $1",
                    &h.0[..]
                )
            }
        };

        let hb = hb.have_bitfield;
        Ok(hb.map(|b| {
            PgBitfield {
                torrent_id: id,
                inmem: BF::from_boxed_slice(b.into_boxed_slice()),
                pool: self.pool.clone(),
            }
            .into_dyn()
        }))
    }

    async fn store_initial_check(
        &self,
        id: TorrentIdOrHash,
        b: BF,
    ) -> anyhow::Result<Box<dyn BitV>> {
        let mut bf = PgBitfield {
            torrent_id: id,
            inmem: b,
            pool: self.pool.clone(),
        };
        bf.flush(false)?;
        Ok(bf.into_dyn())
    }

    async fn clear(&self, id: TorrentIdOrHash) -> anyhow::Result<()> {
        macro_rules! exec {
            ($q:expr, $v:expr) => {
                sqlx::query($q)
                    .bind($v)
                    .execute(&self.pool)
                    .await
                    .context($q)
                    .context("error executing query")?
            };
        }

        match id {
            TorrentIdOrHash::Id(id) => {
                let id: i32 = id.try_into()?;
                exec!("UPDATE torrents SET have_bitfield = NULL WHERE id = $1", id);
            }
            TorrentIdOrHash::Hash(h) => {
                exec!(
                    "UPDATE torrents SET have_bitfield = NULL WHERE info_hash = $1",
                    &h.0[..]
                );
            }
        }
        Ok(())
    }
}
