use std::time::{Duration, Instant};

use librqbit::ManagedTorrent;
pub(crate) use librqbit::{PeerCoverage, ReadPiece};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Peer {
    #[serde(skip)]
    pub connection_id: Option<u64>,
    pub address: String,
    pub client: Option<String>,
    pub role: &'static str,
    pub available_pieces: Option<u32>,
    pub total_pieces: u32,
    pub useful_pieces: Option<u32>,
    pub missing_selected_pieces: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub announces_read_piece: Option<bool>,
    pub downloaded_bytes: u64,
    pub uploaded_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Announce {
    #[serde(skip)]
    pub manual_retry: Option<Instant>,
    #[serde(skip)]
    pub retrying: bool,
    pub url: String,
    pub failure: Option<librqbit::TrackerFailure>,
    pub retry_in_seconds: Option<u64>,
    pub seeders: Option<u64>,
    pub leechers: Option<u64>,
    pub age_seconds: u64,
    pub stale: bool,
}

#[derive(Default, Serialize)]
pub(crate) struct Swarm {
    /// Monotonic time of the peer inventory, before formatting or UI delivery.
    #[serde(skip)]
    pub sampled_at: Option<Instant>,
    pub peers: Vec<Peer>,
    pub trackers: Vec<Announce>,
    pub coverage: Option<PeerCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_piece: Option<ReadPiece>,
}

impl Swarm {
    pub(crate) fn peers(handle: &ManagedTorrent) -> Self {
        let Some(state) = handle.live() else {
            return Self::default();
        };
        Self::from_peers(state.peer_piece_coverage_snapshot())
    }

    pub(crate) fn peers_for_read(handle: &ManagedTorrent, file_id: usize, offset: u64) -> Self {
        handle.peer_piece_coverage_for_read(file_id, offset).map(Self::from_peers).unwrap_or_default()
    }

    fn from_peers(stats: librqbit::PeerStatsSnapshot) -> Self {
        let sampled_at = Some(Instant::now());
        let total_pieces = stats.total_pieces;
        let missing_selected_pieces = stats.coverage.map(|summary| summary.missing);
        let mut peers: Vec<_> = stats
            .peers
            .into_iter()
            .map(|(address, stats)| Peer {
                address,
                connection_id: stats.connection_id,
                client: stats.client_name,
                role: match stats.seeder {
                    Some(true) => "seed",
                    Some(false) => "leech",
                    None => "unknown",
                },
                available_pieces: stats.available_pieces,
                total_pieces,
                useful_pieces: stats.useful_pieces,
                missing_selected_pieces,
                announces_read_piece: stats.announces_read_piece,
                downloaded_bytes: stats.counters.fetched_bytes,
                uploaded_bytes: stats.counters.uploaded_bytes,
            })
            .collect();
        peers.sort_unstable_by(|a, b| a.address.cmp(&b.address));
        Self {
            sampled_at,
            peers,
            coverage: stats.coverage,
            read_piece: stats.read_piece,
            ..Self::default()
        }
    }

    pub(crate) fn trackers(handle: &ManagedTorrent) -> Self {
        let active = handle.live().is_some();
        let trackers = handle
            .shared()
            .tracker_observations()
            .into_iter()
            .map(|(url, report)| {
                let age = report.received.elapsed();
                Announce {
                    manual_retry: (active && report.can_retry).then_some(report.received),
                    retrying: active && report.retrying,
                    url: url.into(),
                    failure: report.failure,
                    retry_in_seconds: report.failure.filter(|_| active).map(|_| {
                        let remaining = report.interval.saturating_sub(age);
                        remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)
                    }),
                    seeders: report.seeders,
                    leechers: report.leechers,
                    age_seconds: age.as_secs(),
                    stale: !active || age > report.interval.saturating_add(Duration::from_secs(30)),
                }
            })
            .collect();
        Self {
            trackers,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use anyhow::{Context, Result};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::{sleep, timeout},
    };
    mod availability;
    mod coverage;
    mod retry;

    fn metainfo_with_tracker(url: &str) -> Vec<u8> {
        let mut bytes = format!("d8:announce{}:{url}4:infod6:lengthi32768e4:name6:a.flac12:piece lengthi16384e6:pieces40:", url.len()).into_bytes();
        bytes.extend([7; 40]);
        bytes.extend(b"ee");
        bytes
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_http_announce_reports_backoff_then_clears_on_automatic_retry() -> Result<()> {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let tmp = tempfile::tempdir()?;
        let tracker = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/private-key/announce", tracker.local_addr()?);
        let allowed = Arc::new(AtomicBool::new(false));
        let flag = allowed.clone();
        let app = axum::Router::new().fallback(move || {
            let allowed = flag.load(Ordering::Acquire);
            async move {
                if allowed {
                    (axum::http::StatusCode::OK, "d8:completei2e10:incompletei1e8:intervali600e12:min intervali60e5:peers0:e")
                } else {
                    (axum::http::StatusCode::FORBIDDEN, "private tracker message")
                }
            }
        });
        let service = tokio::spawn(async move { axum::serve(tracker, app).await });
        let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
        let id = engine.add_bytes(metainfo_with_tracker(&url)).await?;
        let handle = engine.handle(id)?;
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(report) = Swarm::trackers(&handle).trackers.first() {
                    assert_eq!(report.failure, Some(librqbit::TrackerFailure::Http(403)));
                    assert!(report.retry_in_seconds.is_some_and(|s| s > 0));
                    assert_eq!((report.seeders, report.leechers), (None, None));
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        }).await?;
        allowed.store(true, Ordering::Release);
        timeout(Duration::from_secs(30), async {
            loop {
                if let Some(report) = Swarm::trackers(&handle).trackers.first()
                    && report.failure.is_none()
                {
                    assert_eq!((report.seeders, report.leechers), (Some(2), Some(1)));
                    assert_eq!(report.retry_in_seconds, None);
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        }).await?;
        assert_eq!(handle.shared().tracker_observations()[0].1.interval, Duration::from_secs(600));
        engine.stop().await;
        service.abort();
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn udp_rejection_has_no_unconfirmed_counts_or_countdown_while_paused() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tracker = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let url = format!("udp://{}/announce", tracker.local_addr()?);
        let service = tokio::spawn(async move {
            let mut datagram = [0; 128];
            let (_, sender) = tracker.recv_from(&mut datagram).await?;
            let mut refusal = 3u32.to_be_bytes().to_vec();
            refusal.extend_from_slice(&datagram[12..16]);
            refusal.extend_from_slice(b"private account message");
            tracker.send_to(&refusal, sender).await?;
            anyhow::Ok(())
        });
        let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
        let id = engine.add_bytes(metainfo_with_tracker(&url)).await?;
        let handle = engine.handle(id)?;
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(report) = Swarm::trackers(&handle).trackers.first() {
                    assert_eq!(report.failure, Some(librqbit::TrackerFailure::Rejected));
                    assert_eq!(report.seeders, None);
                    assert!(report.retry_in_seconds.is_some());
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        }).await?;
        engine.pause(id).await?;
        assert_eq!(Swarm::trackers(&handle).trackers[0].retry_in_seconds, None);
        engine.stop().await;
        service.await??;
        Ok(())
    }

    async fn assert_role(
        engine: &Engine,
        id: usize,
        role: &str,
        available: Option<u32>,
        counts: (u32, u32, u32),
    ) -> Result<()> {
        timeout(Duration::from_secs(5), async {
            loop {
                let handle = engine.handle(id)?;
                let state = Swarm::peers(&handle);
                let row = &engine.list()[0];
                if state.peers.first().is_some_and(|p| {
                    p.role == role && p.available_pieces == available && p.total_pieces == 2
                        && p.useful_pieces == available && p.missing_selected_pieces == Some(2)
                }) && state.coverage == Some(PeerCoverage { missing: 2, announced: available.unwrap_or(0) })
                    && (row.seeders, row.leechers, row.unknown_peers) == counts
                {
                    return Ok(());
                }
                sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .with_context(|| format!("No llegó el estado {role} con {available:?} piezas"))?
    }

    async fn accept_peer(listener: &TcpListener) -> Result<tokio::net::TcpStream> {
        timeout(Duration::from_secs(5), async {
            let (mut client, _) = listener.accept().await?;
            let mut hello = [0; 68];
            client.read_exact(&mut hello).await?;
            hello[20..28].fill(0);
            hello[48..].copy_from_slice(b"-RT0001-123456789012");
            hello[63..68].copy_from_slice(format!("{:05}", listener.local_addr()?.port()).as_bytes());
            client.write_all(&hello).await?;
            Ok(client)
        }).await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn real_announces_and_peer_bitfield_classify_without_guessing() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let tracker = TcpListener::bind("127.0.0.1:0").await?;
        let tracker_url = format!("http://{}/announce", tracker.local_addr()?);
        let peer = TcpListener::bind("127.0.0.1:0").await?;
        let mut reply = b"d8:completei12e10:incompletei0e8:intervali600e5:peers6:".to_vec();
        reply.extend([127, 0, 0, 1]);
        reply.extend(peer.local_addr()?.port().to_be_bytes());
        reply.push(b'e');
        let service = axum::Router::new().fallback(move || {
            let reply = reply.clone();
            async move { reply }
        });
        let tracker_task = tokio::spawn(async move { axum::serve(tracker, service).await });
        let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
        let id = engine.add_bytes(metainfo_with_tracker(&tracker_url)).await?;
        let mut client = accept_peer(&peer).await?;
        assert_role(&engine, id, "unknown", None, (0, 0, 1)).await?;
        client.write_all(&[0, 0, 0, 2, 5, 0]).await?;
        assert_role(&engine, id, "leech", Some(0), (0, 1, 0)).await?;
        client.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 0]).await?;
        assert_role(&engine, id, "leech", Some(1), (0, 1, 0)).await?;
        // A duplicate and an index in the wire padding contribute no pieces.
        client.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 0]).await?;
        client.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 2]).await?;
        client.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 1]).await?;
        assert_role(&engine, id, "seed", Some(2), (1, 0, 0)).await?;
        let handle = engine.handle(id)?;
        let first = Swarm::peers(&handle);
        let identity = first.peers[0].connection_id.context("missing live connection identity")?;
        let sampled_at = first.sampled_at.context("missing peer sample time")?;
        let json = serde_json::to_value(&first)?;
        assert!(json.get("sampledAt").is_none() && json["peers"][0].get("connectionId").is_none());
        let active = Swarm::trackers(&handle);
        assert!(active.peers.is_empty());
        assert_eq!(active.trackers.len(), 1);
        assert_eq!(
            (active.trackers[0].seeders, active.trackers[0].leechers),
            (Some(12), Some(0))
        );
        assert!(!active.trackers[0].stale);
        drop(client);
        timeout(Duration::from_secs(5), async {
            loop {
                let row = &engine.list()[0];
                if (row.peers, row.seeders, row.leechers, row.unknown_peers) == (0, 0, 0, 0)
                    && Swarm::peers(&handle).peers.is_empty()
                {
                    break;
                }
                sleep(Duration::from_millis(15)).await;
            }
        }).await.context("disconnected peer remained in the active swarm")?;
        let report = &Swarm::trackers(&handle).trackers[0];
        assert_eq!((report.seeders, report.leechers, report.stale), (Some(12), Some(0), false));
        engine.pause(id).await?;
        assert!(Swarm::peers(&handle).peers.is_empty());
        assert!(Swarm::trackers(&handle).trackers[0].stale);
        engine.resume(id).await?;
        let mut client = accept_peer(&peer).await?;
        assert_role(&engine, id, "unknown", None, (0, 0, 1)).await?;
        let reconnected = Swarm::peers(&handle);
        assert_eq!(reconnected.peers[0].address, first.peers[0].address);
        assert_ne!(reconnected.peers[0].connection_id.context("missing reconnected peer identity")?, identity);
        assert!(reconnected.sampled_at.is_some_and(|time| time > sampled_at));
        // This connection omits BITFIELD and advertises its first piece via HAVE.
        client.write_all(&[0, 0, 0, 5, 4, 0, 0, 0, 1]).await?;
        assert_role(&engine, id, "leech", Some(1), (0, 1, 0)).await?;
        engine.pause(id).await?;
        engine
            .set_tracker_list(id, vec![tracker_url], vec![])
            .await?;
        assert!(Swarm::trackers(&handle).trackers.is_empty());
        engine.stop().await;
        tracker_task.abort();
        Ok(())
    }
}
