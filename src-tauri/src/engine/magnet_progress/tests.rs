use super::*;
use crate::engine::{Engine, MagnetLookup, MagnetLookupFailure, tests::offline_options};
use anyhow::{Context, Result};
use librqbit::{ListenerOptions, Session, SessionOptions};
use std::{fs, time::Instant};
use tokio::{
    net::TcpListener,
    sync::Notify,
    time::{sleep, timeout},
};
use url::Url;

#[tokio::test]
async fn an_exhausted_explicit_peer_can_send_metadata_when_the_same_magnet_is_retried() -> Result<()> {
    timeout(Duration::from_secs(15), async {
        let temp = tempfile::tempdir()?;
        let seed_dir = temp.path().join("seed");
        fs::create_dir(&seed_dir)?;
        let file = seed_dir.join("Route.txt");
        fs::write(&file, b"Route")?;
        let seed = Session::new_with_opts(seed_dir, SessionOptions {
            listen: Some(ListenerOptions { listen_addr: ([127, 0, 0, 1], 0).into(), ..Default::default() }),
            ..offline_options()
        }).await?;
        let (meta, handle) = seed.create_and_serve_torrent(&file, Default::default()).await?;
        handle.wait_until_completed().await?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("session"), false).await?;
        let gateway = TcpListener::bind(("127.0.0.1", 0)).await?;
        let link = format!("{}&x.pe={}", meta.as_magnet(), gateway.local_addr()?);

        // The first TCP connection closes before sending metadata. No tracker or DHT can add more peers.
        let reject = async { gateway.accept().await.map(drop) };
        let (first, accepted) = tokio::join!(engine.discover_magnet(link.clone(), CancellationToken::new()), reject);
        accepted?;
        let exhausted = first.err().expect("a disconnected sole peer must exhaust the address stream");
        assert_eq!(exhausted.downcast_ref::<MagnetLookupFailure>(), Some(&MagnetLookupFailure::SourcesExhausted));
        assert_eq!(format!("{exhausted:#}"), MagnetLookupFailure::SourcesExhausted.to_string());
        assert!(engine.list().is_empty());

        // Serve that same address on the second attempt, keeping the magnet and all its sources unchanged.
        let seed_addr = seed.listen_addr().unwrap();
        let relay = tokio::spawn(async move {
            let (mut incoming, _) = gateway.accept().await?;
            let mut outgoing = tokio::net::TcpStream::connect(seed_addr).await?;
            tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await
        });
        let retry = engine.discover_magnet(link.clone(), CancellationToken::new()).await?;
        let Some(MagnetLookup::Metadata { bytes, .. }) = retry else { anyhow::bail!("metadata expected on retry"); };
        assert_eq!(librqbit::torrent_from_bytes(&bytes)?.info_hash, meta.info_hash());
        assert!(engine.list().is_empty());
        engine.import_prepared(bytes, None, vec![], true, None).await?;
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(engine.discover_magnet(link.clone(), cancelled).await?.is_none());
        assert!(matches!(engine.discover_magnet(link, CancellationToken::new()).await?, Some(MagnetLookup::Existing(_))));
        relay.abort();
        engine.stop().await;
        seed.stop().await;
        Ok(())
    }).await.context("explicit peer retry timed out")?
}

#[tokio::test]
async fn a_stalled_magnet_tracker_times_out_without_exposing_its_url_and_invalid_links_do_not_offer_a_retry() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let engine = Engine::new(temp.path().join("downloads"), temp.path().join("session"), false).await?;
    let tracker = TcpListener::bind(("127.0.0.1", 0)).await?;
    let base = "magnet:?xt=urn:btih:1111111111111111111111111111111111111111";
    let link = format!("{base}&tr=http://{}/announce?token=private-test", tracker.local_addr()?);
    let lookup = engine.discover_magnet_with_timeout(link, CancellationToken::new(), Default::default(), Duration::from_secs(1));
    // Retaining the accepted socket keeps the HTTP request outstanding until the metadata deadline.
    let (result, connection) = tokio::join!(lookup, timeout(Duration::from_secs(3), tracker.accept()));
    let _socket = connection??;
    let error = result.err().expect("metadata deadline must expire");
    assert_eq!(error.downcast_ref::<MagnetLookupFailure>(), Some(&MagnetLookupFailure::TimedOut));
    assert_eq!(format!("{error:#}"), MagnetLookupFailure::TimedOut.to_string());
    for invalid in ["magnet:?xt=invalid", base] {
        let error = engine.discover_magnet(invalid.into(), CancellationToken::new()).await.err().expect("invalid or missing source");
        assert!(!error.is::<MagnetLookupFailure>());
    }
    // Reject unsupported or malformed topics before deciding whether a source
    // is needed. Keep the useful reason without echoing private query values.
    use crate::imports::MagnetIssue;
    for (ambiguous, reason) in [
        (format!("{base}&dn=private\r\n{base}"), MagnetIssue::Invalid),
        (format!("{base}&xt=urn:btih:{}", "2".repeat(40)), MagnetIssue::Conflict),
        (format!("{base}&xt=urn:btmh:1220{}", "A".repeat(56)), MagnetIssue::Invalid),
        (format!("magnet:?xt=urn:btmh:1220{}&dn=private", "A".repeat(64)), MagnetIssue::V2Only),
    ] {
        let error = engine
            .discover_magnet(ambiguous, CancellationToken::new())
            .await
            .err()
            .expect("ambiguous magnet");
        assert_eq!(error.downcast_ref::<MagnetIssue>(), Some(&reason));
        assert_eq!(format!("{error:#}"), reason.message());
        assert!(!error.is::<MagnetLookupFailure>());
    }
    assert!(engine.list().is_empty());
    engine.stop().await;
    Ok(())
}

#[test]
fn same_origin_trackers_keep_their_own_result_and_ordinal_without_retaining_credentials() {
    let progress = MagnetProgress::default();
    let guard = progress.completion_guard();
    let first = Url::parse("udp://user:word@tracker.test:8010/passkey?token=private").unwrap();
    let second = Url::parse("udp://tracker.test:8010/other-key").unwrap();
    let observer = progress.observer(&[first.to_string(), first.to_string(), second.to_string()]);
    let mut observation = TrackerObservation {
        can_retry: false, retrying: false,
        failure: Some(TrackerFailure::Rejected),
        seeders: None,
        leechers: None,
        received: Instant::now(),
        interval: Duration::from_secs(60),
    };
    observer(&second, observation);
    observation.received = Instant::now();
    observation.failure = None;
    observer(&first, observation);
    observer(&first, observation);
    let rows = progress.snapshot();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].origin, "udp://tracker.test:8010");
    assert_eq!(rows[1].origin, rows[0].origin);
    assert_eq!((rows[0].occurrence, rows[1].occurrence), (Some(1), Some(2)));
    assert_eq!(rows[0].attempts, 2);
    assert_eq!(rows[0].failure, None);
    assert_eq!(rows[1].attempts, 1);
    assert_eq!(rows[1].failure, Some(TrackerFailure::Rejected));
    assert!(rows[1].retry_in.unwrap() > Duration::ZERO);
    drop(guard);
    assert!(progress.snapshot().iter().all(|r| r.retry_in.is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn metadata_lookup_reports_a_refusal_before_another_tracker_supplies_the_seed() -> Result<()>
{
    timeout(Duration::from_secs(15), async {
        let temp = tempfile::tempdir()?;
        let seed_dir = temp.path().join("seed");
        fs::create_dir(&seed_dir)?;
        let sample = seed_dir.join("sample.bin");
        fs::write(&sample, b"local magnet import fixture")?;
        let seeder = Session::new_with_opts(
            seed_dir,
            SessionOptions {
                listen: Some(ListenerOptions {
                    listen_addr: ([127, 0, 0, 1], 0).into(),
                    ..Default::default()
                }),
                ..offline_options()
            },
        )
        .await?;
        let (meta, handle) = seeder
            .create_and_serve_torrent(&sample, Default::default())
            .await?;
        handle.wait_until_completed().await?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let seed_port = seeder.listen_addr().unwrap().port();
        let allow_metadata = Arc::new(Notify::new());
        let gate = allow_metadata.clone();
        let router = axum::Router::new()
            .route(
                "/secret/announce",
                axum::routing::get(|| async { axum::http::StatusCode::FORBIDDEN }),
            )
            .route(
                "/working",
                axum::routing::get(move || {
                    let gate = gate.clone();
                    async move {
                        gate.notified().await;
                        let mut reply = b"d8:intervali60e5:peers6:".to_vec();
                        reply.extend([127, 0, 0, 1]);
                        reply.extend(seed_port.to_be_bytes());
                        reply.push(b'e');
                        reply
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let engine = Engine::new(
            temp.path().join("downloads"),
            temp.path().join("state"),
            false,
        )
        .await?;
        let mut magnet = Url::parse(&meta.as_magnet().to_string())?;
        magnet
            .query_pairs_mut()
            .append_pair("tr", &format!("{origin}/secret/announce?token=key"));
        let refused_only = magnet.to_string();
        magnet
            .query_pairs_mut()
            .append_pair("tr", &format!("{origin}/working"));
        let progress = MagnetProgress::default();
        let first = engine.discover_magnet_observed(
            magnet.into(),
            CancellationToken::new(),
            progress.clone(),
        );
        let verify_failure = async {
            loop {
                let reports = progress.snapshot();
                if let Some(report) = reports
                    .iter()
                    .find(|r| r.origin == origin && r.occurrence == Some(1))
                {
                    assert_eq!(report.failure, Some(TrackerFailure::Http(403)));
                    assert_eq!(report.attempts, 1);
                    assert!(report.retry_in.is_some());
                    assert!(engine.list().is_empty());
                    allow_metadata.notify_one();
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            anyhow::Ok(())
        };
        let (found, ()) = tokio::try_join!(first, verify_failure)?;
        let Some(MagnetLookup::Metadata { bytes, .. }) = found else {
            anyhow::bail!("Expected metadata from the other tracker");
        };
        assert_eq!(
            librqbit::torrent_from_bytes(&bytes)?.info_hash,
            meta.info_hash()
        );
        assert!(
            progress
                .snapshot()
                .iter()
                .any(|r| r.occurrence == Some(2) && r.failure.is_none())
        );
        assert!(
            progress
                .snapshot()
                .iter()
                .any(|r| r.occurrence == Some(1) && r.failure == Some(TrackerFailure::Http(403)))
        );
        assert!(progress.snapshot().iter().all(|r| r.retry_in.is_none()));
        assert!(engine.list().is_empty());

        let cancelled = MagnetProgress::default();
        let stop = CancellationToken::new();
        let second = engine.discover_magnet_observed(refused_only, stop.clone(), cancelled.clone());
        let cancel_after_response = async {
            while cancelled.snapshot().is_empty() {
                sleep(Duration::from_millis(10)).await;
            }
            stop.cancel();
        };
        let (result, ()) = tokio::join!(second, cancel_after_response);
        assert!(result?.is_none());
        assert_eq!(cancelled.snapshot()[0].retry_in, None);
        assert!(engine.list().is_empty());
        engine.stop().await;
        seeder.stop().await;
        server.abort();
        Ok(())
    })
    .await
    .context("Magnet metadata feedback timed out")?
}
