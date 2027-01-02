pub mod json;
#[cfg(feature = "postgres")]
pub mod postgres;

use std::path::PathBuf;

use anyhow::Context;
use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;
use librqbit_core::Id20;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    limits::LimitsConfig,
    AddTorrentOptions, bitv_factory::BitVFactory, session::TorrentId,
    file_info::FilePriorityOverrides,
    torrent_state::ManagedTorrentHandle,
};

#[derive(Serialize, Deserialize, Clone)]
pub struct SerializedTorrent {
    #[serde(
        serialize_with = "serialize_info_hash",
        deserialize_with = "deserialize_info_hash"
    )]
    info_hash: Id20,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
    #[serde(skip)]
    torrent_bytes: Bytes,
    trackers: Vec<String>,
    // Older session files stored an unordered set. Restore their metainfo order.
    #[serde(default)]
    use_saved_trackers: bool,
    output_folder: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) output_folder_initialized: bool,
    only_files: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "FilePriorityOverrides::is_empty")]
    file_priorities: FilePriorityOverrides,
    #[serde(default, skip_serializing_if = "LimitsConfig::is_unlimited")]
    ratelimits: LimitsConfig,
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "read_share_target")]
    pub(crate) share_target: u16,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) payload_received: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) payload_sent: u64,
    is_paused: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    paused_for_space: bool,
}

fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    value == &T::default()
}

pub(crate) fn valid_share_target(value: u16) -> bool {
    matches!(value, 0..=10_000 | u16::MAX)
}

// Ignore an invalid or future rule without losing the rest of the transfer.
fn read_share_target<'de, D: Deserializer<'de>>(input: D) -> Result<u16, D::Error> {
    Ok(serde_json::Value::deserialize(input)?
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| valid_share_target(n))
        .unwrap_or_default())
}

impl SerializedTorrent {
    pub(crate) fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }

    pub(crate) fn paused(&self) -> bool {
        self.is_paused || self.paused_for_space
    }

    pub fn info_hash(&self) -> &Id20 {
        &self.info_hash
    }
    pub(crate) fn take_torrent_bytes(&mut self) -> Bytes {
        std::mem::take(&mut self.torrent_bytes)
    }

    pub(crate) fn into_repair_options(mut self, supplied_trackers: &[url::Url]) -> anyhow::Result<AddTorrentOptions> {
        if !self.use_saved_trackers {
            // An info hash does not identify the announce list. Older sessions
            // kept an unordered set. The supplied file can restore its order
            // but must not add trackers to the saved transfer.
            let order: std::collections::HashMap<_, _> = supplied_trackers.iter().enumerate()
                .map(|(position, url)| (url, position)).collect();
            self.trackers.sort_by_cached_key(|raw| {
                url::Url::parse(raw).ok().and_then(|url| order.get(&url).copied()).unwrap_or(usize::MAX)
            });
            self.use_saved_trackers = true;
        }
        self.into_options()
    }

    pub(crate) fn into_options(self) -> anyhow::Result<AddTorrentOptions> {
        Ok(AddTorrentOptions {
            paused: self.paused(),
            paused_for_space: self.paused_for_space,
            output_folder: Some(
                self.output_folder
                    .to_str()
                    .context("broken path")?
                    .to_owned(),
            ),
            only_files: self.only_files,
            file_priorities: self.file_priorities,
            ratelimits: self.ratelimits,
            tracker_override: self.use_saved_trackers.then_some(self.trackers),
            overwrite: true,
            ..Default::default()
        })
    }
}

/// A checkpoint updates only totals. A limits edit commits the same
/// snapshot alongside the speed caps and the optional pause rule.
pub(crate) struct TransferUpdate {
    pub handle: ManagedTorrentHandle,
    pub payload: (u64, u64),
    pub limits: Option<(LimitsConfig, u16)>,
    /// Only consuming an armed target also persists the physical pause.
    /// A checkpoint or a manual edit must preserve the stored run intent.
    pub save_pause: bool,
}

#[async_trait]
pub trait SessionPersistenceStore: core::fmt::Debug + Send + Sync + BitVFactory {
    async fn replace_transfer_updates(&self, updates: &[TransferUpdate]) -> anyhow::Result<()>;
    async fn replace_pause_states(&self, states: &[(TorrentId, Id20, bool)]) -> anyhow::Result<()>;
    async fn replace_file_choices(&self, id: TorrentId, hash: &Id20, files: Option<&[usize]>, priorities: &FilePriorityOverrides) -> anyhow::Result<()>;
    async fn replace_trackers(&self, id: TorrentId, urls: Vec<String>) -> anyhow::Result<()>;
    async fn next_id(&self) -> anyhow::Result<TorrentId>;
    async fn store(&self, id: TorrentId, torrent: &ManagedTorrentHandle) -> anyhow::Result<()>;
    async fn delete(&self, id: TorrentId) -> anyhow::Result<()>;
    async fn get(&self, id: TorrentId) -> anyhow::Result<SerializedTorrent>;
    async fn get_record(&self, id: TorrentId) -> anyhow::Result<SerializedTorrent> {
        self.get(id).await
    }
    async fn update_metadata(
        &self,
        id: TorrentId,
        torrent: &ManagedTorrentHandle,
    ) -> anyhow::Result<()>;
    async fn stream_all(
        &self,
    ) -> anyhow::Result<BoxStream<'_, anyhow::Result<(TorrentId, SerializedTorrent)>>>;
}

fn serialize_info_hash<S>(id: &Id20, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    id.as_string().serialize(serializer)
}

fn deserialize_info_hash<'de, D>(deserializer: D) -> Result<Id20, D::Error>
where
    D: Deserializer<'de>,
{
    Id20::deserialize(deserializer)
}
