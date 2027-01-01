use super::{Engine, MAX_MAGNET_BYTES, MAX_TORRENT_BYTES, supported_tracker};
use anyhow::{Result, ensure};
use bencode::raw_value::RawValue;
use librqbit::{TorrentMetadata, dht::Id20};
use serde::Serialize;
use sha1w::{ISha1, Sha1};
use std::{path::PathBuf, sync::Arc};
use url::Url;

mod hybrid;
#[cfg(test)]
mod tests;

const INVALID_META: &str = "No se pudieron preparar los metadatos para compartir.";

#[derive(Clone)]
pub(crate) struct ShareTransfer {
    pub title: String,
    pub private: bool,
    hash: Id20,
    trackers: Vec<Url>,
    metadata: Arc<TorrentMetadata>,
}

impl Engine {
    pub(crate) fn share_transfer(&self, id: usize, hash: &str) -> Result<ShareTransfer> {
        let handle = self.checked_handle(id, hash)?;
        let metadata = handle
            .with_metadata(Arc::clone)
            .map_err(|_| anyhow::anyhow!(INVALID_META))?;
        Ok(ShareTransfer {
            title: metadata
                .info
                .name()
                .map(|name| name.into_owned())
                .unwrap_or_else(|| hash.to_owned()),
            private: metadata.info.info().private,
            hash: handle.info_hash(),
            trackers: handle
                .shared()
                .trackers()
                .into_iter()
                .filter(supported_tracker)
                .collect(),
            metadata,
        })
    }

    pub(crate) fn managed_output_folders(&self) -> Vec<PathBuf> {
        self.session.with_torrents(|rows| {
            rows.map(|(_, handle)| handle.output_folder().to_owned())
                .collect()
        })
    }
}

impl ShareTransfer {
    pub(crate) fn tracker_count(&self) -> usize {
        self.trackers.len()
    }

    pub(crate) fn same_sources(&self, other: &Self) -> bool {
        self.hash == other.hash && self.private == other.private && self.trackers == other.trackers
    }

    fn selected_trackers(&self, include: bool) -> Result<&[Url]> {
        ensure!(
            !self.private || (include && !self.trackers.is_empty()),
            "Para compartir un torrent privado, incluye su tracker."
        );
        Ok(if include { &self.trackers } else { &[] })
    }

    pub(crate) fn magnet(&self, include_trackers: bool) -> Result<String> {
        let trackers = self.selected_trackers(include_trackers)?;
        let mut magnet = Url::parse(&format!("magnet:?xt=urn:btih:{}", self.hash.as_string()))?;
        {
            let mut query = magnet.query_pairs_mut();
            query.append_pair("dn", &self.title);
            for tracker in trackers {
                query.append_pair("tr", tracker.as_str());
            }
        }
        ensure!(
            magnet.as_str().len() <= MAX_MAGNET_BYTES,
            "El enlace es demasiado largo. Guarda el archivo .torrent."
        );
        Ok(magnet.into())
    }

    pub(crate) fn torrent_bytes(&self, include_trackers: bool) -> Result<Vec<u8>> {
        let trackers = self.selected_trackers(include_trackers)?;
        let raw_info = self.metadata.info_bytes.as_ref();
        let mut digest = Sha1::new();
        digest.update(raw_info);
        ensure!(digest.finish() == self.hash.0, INVALID_META);
        // Announce tiers and all other outer fields may contain private URLs.
        // Only carry over the hashed info dictionary and any BEP 52 piece layers.
        let export = SharedMetadata {
            announce: trackers.first().map(Url::as_str),
            announce_list: if trackers.len() > 1 {
                trackers.chunks(1).collect()
            } else {
                Vec::new()
            },
            info: RawValue(raw_info),
            piece_layers: hybrid::verified_layers(raw_info, &self.metadata.torrent_bytes)?,
        };
        let mut output = Vec::with_capacity(raw_info.len());
        bencode::bencode_serialize_to_writer(&export, &mut output)
            .map_err(|_| anyhow::anyhow!(INVALID_META))?;
        ensure!(
            output.len() <= MAX_TORRENT_BYTES,
            "Los metadatos superan el límite de 16 MiB."
        );
        Ok(output)
    }
}

#[derive(Serialize)]
struct SharedMetadata<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    announce: Option<&'a str>,
    #[serde(rename = "announce-list", skip_serializing_if = "Vec::is_empty")]
    announce_list: Vec<&'a [Url]>,
    info: RawValue<&'a [u8]>,
    #[serde(rename = "piece layers", skip_serializing_if = "Option::is_none")]
    piece_layers: Option<hybrid::PieceLayers<'a>>,
}
