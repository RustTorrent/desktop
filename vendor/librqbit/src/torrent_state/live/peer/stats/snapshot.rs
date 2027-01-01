use std::{collections::HashMap, sync::atomic::Ordering};

use serde::{Deserialize, Serialize};

use crate::{
    stream_connect::ConnectionKind,
    torrent_state::live::peer::{Peer, PeerState},
};

#[derive(Serialize, Deserialize)]
pub struct PeerCounters {
    pub incoming_connections: u32,
    pub fetched_bytes: u64,
    pub uploaded_bytes: u64,
    pub total_time_connecting_ms: u64,
    pub connection_attempts: u32,
    pub connections: u32,
    pub errors: u32,
    pub fetched_chunks: u32,
    pub downloaded_and_checked_pieces: u32,
    pub total_piece_download_ms: u64,
    pub times_stolen_from_me: u32,
    pub times_i_stole: u32,
}

#[derive(Serialize)]
pub struct PeerStats {
    /// Process-local identity of this live connection, including reconnects to the same address.
    #[serde(skip)]
    pub connection_id: Option<u64>,
    pub counters: PeerCounters,
    pub state: &'static str,
    pub conn_kind: Option<ConnectionKind>,
    pub client_name: Option<String>,
    /// Unknown until a valid BITFIELD or HAVE has arrived on this connection.
    pub seeder: Option<bool>,
    /// Number of distinct pieces advertised by this connection.
    pub available_pieces: Option<u32>,
    /// Announced pieces still needed for the selected files, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub useful_pieces: Option<u32>,
    /// Whether this peer advertises the requested missing piece, if its inventory is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub announces_read_piece: Option<bool>,
}

impl From<&super::atomic::PeerCountersAtomic> for PeerCounters {
    fn from(counters: &super::atomic::PeerCountersAtomic) -> Self {
        Self {
            incoming_connections: counters.incoming_connections.load(Ordering::Relaxed),
            fetched_bytes: counters.fetched_bytes.load(Ordering::Relaxed),
            uploaded_bytes: counters.uploaded_bytes.load(Ordering::Relaxed),
            total_time_connecting_ms: counters.total_time_connecting_ms.load(Ordering::Relaxed),
            connection_attempts: counters
                .outgoing_connection_attempts
                .load(Ordering::Relaxed),
            connections: counters.outgoing_connections.load(Ordering::Relaxed),
            errors: counters.errors.load(Ordering::Relaxed),
            fetched_chunks: counters.fetched_chunks.load(Ordering::Relaxed),
            downloaded_and_checked_pieces: counters
                .downloaded_and_checked_pieces
                .load(Ordering::Relaxed),
            total_piece_download_ms: counters.total_piece_download_ms.load(Ordering::Relaxed),
            times_i_stole: counters.times_i_stole.load(Ordering::Relaxed),
            times_stolen_from_me: counters.times_stolen_from_me.load(Ordering::Relaxed),
        }
    }
}

impl From<&Peer> for PeerStats {
    fn from(peer: &Peer) -> Self {
        let live = peer.get_live();
        Self {
            connection_id: live.map(|live| live.connection_id),
            counters: peer.stats.counters.as_ref().into(),
            state: peer.get_state().name(),
            conn_kind: live.map(|l| l.connection_kind),
            client_name: live.and_then(|l| l.client_name.clone()),
            seeder: live.and_then(|l| l.seeder),
            available_pieces: live.and_then(|l| l.seeder.map(|_| l.available_pieces)),
            useful_pieces: None,
            announces_read_piece: None,
        }
    }
}

#[derive(Serialize)]
pub struct PeerStatsSnapshot {
    pub peers: HashMap<String, PeerStats>,
    pub total_pieces: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<PeerCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_piece: Option<ReadPiece>,
}

/// Zero-based torrent piece covering the requested file offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ReadPiece {
    Missing(u32),
    Verified(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PeerCoverage {
    pub missing: u32,
    /// Number of distinct missing pieces announced by one or more connected peers.
    pub announced: u32,
}

#[derive(Clone, Copy, Default, Deserialize)]
pub enum PeerStatsFilterState {
    #[serde(rename = "all")]
    All,
    #[default]
    #[serde(rename = "live")]
    Live,
}

impl PeerStatsFilterState {
    pub(crate) fn matches(&self, s: &PeerState) -> bool {
        matches!((self, s), (Self::All, _) | (Self::Live, PeerState::Live(_)))
    }
}

#[derive(Default, Deserialize)]
pub struct PeerStatsFilter {
    #[serde(default)]
    pub state: PeerStatsFilterState,
}
