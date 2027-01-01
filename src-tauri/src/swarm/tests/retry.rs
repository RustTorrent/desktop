use super::*;
use crate::engine::TransferTarget;
use axum::response::IntoResponse;
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};

async fn wait_report(handle: &ManagedTorrent, url: &str, predicate: impl Fn(&Announce) -> bool) -> Result<Announce> {
    Ok(timeout(Duration::from_secs(8), async {
        loop {
            if let Some(report) = Swarm::trackers(handle).trackers.into_iter().find(|r| r.url == url && predicate(r)) {
                return report;
            }
            sleep(Duration::from_millis(15)).await;
        }
    }).await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_wakes_only_the_selected_failed_http_monitor_with_its_session() -> Result<()> {
    use axum::http::{StatusCode, Uri};
    let tmp = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let primary = format!("{origin}/north?key=fixture");
    let healthy = format!("{origin}/south");
    let limited = format!("{origin}/later");
    let attempts = Arc::new(AtomicUsize::new(0));
    let healthy_count = Arc::new(AtomicUsize::new(0));
    let valid_session = Arc::new(AtomicBool::new(true));
    let release = Arc::new(tokio::sync::Notify::new());
    let app = axum::Router::new()
        .route("/north", axum::routing::get({
            let attempts = attempts.clone();
            let valid_session = valid_session.clone();
            let release = release.clone();
            move |uri: Uri| {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                let release = release.clone();
                if attempt > 0 {
                    let query = uri.query().unwrap_or("");
                    if !query.split('&').any(|q| q == "trackerid=token") || query.contains("event=started") {
                        valid_session.store(false, Ordering::SeqCst);
                    }
                }
                async move {
                    match attempt {
                        0 => (StatusCode::OK, "d8:intervali1e5:peers0:10:tracker id5:tokene"),
                        2 => {
                            release.notified().await;
                            (StatusCode::OK, "d8:completei4e8:intervali1e5:peers0:e")
                        }
                        _ => (StatusCode::FORBIDDEN, ""),
                    }
                }
            }
        }))
        .route("/south", axum::routing::get({
            let count = healthy_count.clone();
            move || {
                count.fetch_add(1, Ordering::SeqCst);
                async { "d8:intervali600e5:peers0:e" }
            }
        }))
        .route("/later", axum::routing::get(|| async {
            (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "600")], "").into_response()
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
    let bytes = metainfo_with_tracker(&primary);
    let id = engine.add_bytes(bytes.clone()).await?;
    let handle = engine.handle(id)?;
    let target = TransferTarget::from_handle(&handle);
    engine.set_tracker_list(id, vec![primary.clone()], vec![primary.clone(), healthy.clone(), limited.clone()]).await?;
    let limited_report = wait_report(&handle, &limited, |r| r.failure.is_some()).await?;
    assert!(limited_report.manual_retry.is_none() && limited_report.retry_in_seconds.is_some_and(|s| s >= 590));
    let failed = wait_report(&handle, &primary, |r| r.manual_retry.is_some()).await?;
    let stamp = failed.manual_retry.unwrap();
    assert!(!engine.retry_tracker(&target, &healthy, stamp).await?);
    assert!(!engine.retry_tracker(&target, &limited, stamp).await?);
    assert!(!engine.retry_tracker(&target, &primary, stamp + Duration::from_secs(1)).await?);
    assert!(engine.retry_tracker(&target, &primary, stamp).await?);
    let in_flight = wait_report(&handle, &primary, |r| r.retrying).await?;
    assert!(in_flight.manual_retry.is_none());
    assert!(!engine.retry_tracker(&target, &primary, stamp).await?);
    release.notify_one();
    wait_report(&handle, &primary, |r| r.seeders == Some(4) && !r.retrying).await?;
    let again = wait_report(&handle, &primary, |r| r.failure.is_some() && !r.retrying).await?;
    assert!(again.manual_retry.is_none(), "a new failure cannot immediately trigger another manual announce");
    assert!(valid_session.load(Ordering::SeqCst));
    assert_eq!(healthy_count.load(Ordering::SeqCst), 1);
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    engine.pause(id).await?;
    assert!(!engine.retry_tracker(&target, &primary, stamp).await?);
    engine.remove(id).await?;
    engine.add_bytes(bytes).await?;
    assert!(engine.retry_tracker(&target, &primary, stamp).await.is_err());
    engine.stop().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_alternatives_and_a_paused_torrent_cannot_receive_a_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let first = format!("{origin}/publisher");
    let alternate = format!("{origin}/alternative");
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let service = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        if uri.path() == "/alternative" { counter.fetch_add(1, Ordering::SeqCst); }
        async { axum::http::StatusCode::SERVICE_UNAVAILABLE }
    });
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let engine = Engine::new(tmp.path().join("files"), tmp.path().join("profile"), false).await?;
    let mut bytes = metainfo_with_tracker(&first);
    bytes.truncate(bytes.len() - 2);
    bytes.extend_from_slice(b"7:privatei1eee");
    let id = engine.add_bytes(bytes).await?;
    let handle = engine.handle(id)?;
    let target = TransferTarget::from_handle(&handle);
    engine.set_tracker_list(id, vec![first.clone()], vec![first.clone(), alternate.clone()]).await?;
    let stamp = wait_report(&handle, &first, |r| r.manual_retry.is_some()).await?.manual_retry.unwrap();
    assert!(!engine.retry_tracker(&target, &alternate, stamp).await?);
    engine.pause(id).await?;
    assert!(!engine.retry_tracker(&target, &first, stamp).await?);
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    engine.stop().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_wakes_the_same_udp_tracker_before_its_automatic_backoff() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let url = format!("udp://{}/announce", socket.local_addr()?);
    let server = tokio::spawn(async move {
        for reply in [3_u32, 0, 1] {
            let mut packet = [0; 128];
            let (_, sender) = socket.recv_from(&mut packet).await?;
            let action = u32::from_be_bytes(packet[8..12].try_into()?);
            anyhow::ensure!(action == u32::from(reply == 1), "unexpected UDP request");
            let mut response = reply.to_be_bytes().to_vec();
            response.extend_from_slice(&packet[12..16]);
            match reply {
                0 => response.extend_from_slice(&7_u64.to_be_bytes()),
                1 => for value in [600_u32, 2, 4] { response.extend_from_slice(&value.to_be_bytes()); },
                _ => response.extend_from_slice(b"unavailable"),
            }
            socket.send_to(&response, sender).await?;
        }
        anyhow::Ok(())
    });
    let engine = Engine::new(tmp.path().join("files"), tmp.path().join("state"), false).await?;
    let id = engine.add_bytes(metainfo_with_tracker(&url)).await?;
    let handle = engine.handle(id)?;
    let stamp = wait_report(&handle, &url, |r| r.manual_retry.is_some()).await?.manual_retry.unwrap();
    assert!(engine.retry_tracker(&TransferTarget::from_handle(&handle), &url, stamp).await?);
    let recovered = wait_report(&handle, &url, |r| r.seeders == Some(4)).await?;
    assert_eq!(recovered.leechers, Some(2));
    assert!(recovered.manual_retry.is_none() && !recovered.retrying);
    engine.stop().await;
    server.await??;
    Ok(())
}
