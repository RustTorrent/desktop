use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, State},
    http::{HeaderMap, Method, Response, StatusCode, header},
    routing::get,
};
use futures_util::StreamExt;
use reqwest::{Client, Url};
use tokio::{
    net::{TcpListener, UdpSocket},
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Stream {
    client: Client,
    source: Url,
    receiver: IpAddr,
    started: watch::Sender<bool>,
    cancel: CancellationToken,
}

/// One URL for one verified file and one receiver, scoped to this playback session.
pub(crate) struct LocalRelay {
    url: String,
    read: watch::Receiver<bool>,
    cancel: CancellationToken,
}

impl LocalRelay {
    pub(crate) async fn start(source: String, receiver: IpAddr) -> Result<Self> {
        let source = Url::parse(&source)?;
        ensure!(
            source.scheme() == "http"
                && source.host_str() == Some("127.0.0.1")
                && source.port().is_some()
                && source.username().is_empty()
                && source.password().is_none()
                && source
                    .path()
                    .strip_prefix("/media/")
                    .is_some_and(|s| Uuid::parse_str(s).is_ok()),
            "La dirección del reproductor local no es válida."
        );
        ensure!(
            matches!(receiver, IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() || ip.is_loopback()),
            "Introduce la dirección IPv4 local del televisor."
        );
        let host = if receiver.is_loopback() {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            // UDP connect selects the interface without transmitting a discovery packet.
            let route = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
            route.connect(SocketAddr::new(receiver, 7000)).await?;
            route.local_addr()?.ip()
        };
        let listener = TcpListener::bind((host, 0))
            .await
            .context("No se pudo abrir la conexión al televisor.")?;
        let address = listener.local_addr()?;
        let token_path = format!("/media/{}", Uuid::new_v4());
        let url = format!("http://{address}{token_path}");
        let (started, read) = watch::channel(false);
        let cancel = CancellationToken::new();
        let state = Arc::new(Stream {
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()?,
            source,
            receiver,
            started,
            cancel: cancel.clone(),
        });
        let app = Router::new()
            .route(&token_path, get(send_file))
            .with_state(state);
        let stop = cancel.clone();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(stop.cancelled_owned())
            .await;
        });
        Ok(Self { url, read, cancel })
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    pub(crate) async fn read_started(&self) -> bool {
        let mut read = self.read.clone();
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => false,
            result = read.wait_for(|started| *started) => result.is_ok(),
        }
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn send_file(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(stream): State<Arc<Stream>>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response<Body>, StatusCode> {
    if peer.ip() != stream.receiver {
        return Err(StatusCode::NOT_FOUND);
    }
    let mut request = stream.client.request(method.clone(), stream.source.clone());
    if let Some(range) = headers.get(header::RANGE) {
        request = request.header(header::RANGE, range);
    }
    let upstream = tokio::select! {
        biased;
        _ = stream.cancel.cancelled() => return Err(StatusCode::GONE),
        result = request.send() => result.map_err(|_| StatusCode::BAD_GATEWAY)?,
    };
    let status = upstream.status();
    let mut response = Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header("X-Content-Type-Options", "nosniff");
    for key in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::ACCEPT_RANGES,
        header::CONTENT_RANGE,
    ] {
        if let Some(value) = upstream.headers().get(&key) {
            response = response.header(key, value);
        }
    }
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        let cancel = stream.cancel.clone();
        let mut reported = false;
        let chunks = upstream
            .bytes_stream()
            .inspect(move |result| {
                if !reported
                    && status.is_success()
                    && result.as_ref().is_ok_and(|bytes| !bytes.is_empty())
                {
                    reported = true;
                    stream.started.send_replace(true);
                }
            })
            .take_until(cancel.cancelled_owned());
        Body::from_stream(chunks)
    };
    response
        .body(body)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn relay_accepts_only_a_local_media_grant_and_its_chosen_receiver() -> Result<()> {
        let token = Uuid::new_v4();
        let source = format!("http://127.0.0.1:1234/media/{token}");
        let receiver = Ipv4Addr::LOCALHOST.into();
        assert!(
            LocalRelay::start(source.clone(), Ipv4Addr::new(192, 0, 2, 1).into())
                .await
                .is_err()
        );
        assert!(
            LocalRelay::start(format!("http://example.org/media/{token}"), receiver)
                .await
                .is_err()
        );
        let state = Arc::new(Stream {
            client: Client::builder().no_proxy().build()?,
            source: source.parse()?,
            receiver,
            started: watch::channel(false).0,
            cancel: CancellationToken::new(),
        });
        let other = SocketAddr::from(([127, 0, 0, 2], 7000));
        let result = send_file(
            ConnectInfo(other),
            State(state),
            Method::GET,
            HeaderMap::new(),
        )
        .await;
        assert!(matches!(result, Err(StatusCode::NOT_FOUND)));
        Ok(())
    }

    #[tokio::test]
    async fn stopping_the_relay_interrupts_requests_waiting_for_a_piece() -> Result<()> {
        let source = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let path = format!("/media/{}", Uuid::new_v4());
        let url = format!("http://{}{path}", source.local_addr()?);
        let received = Arc::new(tokio::sync::Notify::new());
        let upstream = received.clone();
        let app = Router::new().route(
            &path,
            get(move || async move {
                upstream.notify_one();
                std::future::pending::<StatusCode>().await
            }),
        );
        let origin = tokio::spawn(async move {
            let _ = axum::serve(source, app).await;
        });
        let relay = LocalRelay::start(url, Ipv4Addr::LOCALHOST.into()).await?;
        let waiting = tokio::spawn(
            Client::builder()
                .no_proxy()
                .build()?
                .get(relay.url())
                .send(),
        );
        tokio::time::timeout(Duration::from_secs(5), received.notified()).await?;
        drop(relay);
        let result = tokio::time::timeout(Duration::from_secs(5), waiting).await??;
        assert!(result.is_err() || result.unwrap().status() == StatusCode::GONE);
        origin.abort();
        Ok(())
    }

    #[tokio::test]
    async fn relay_proves_a_real_range_read_and_retires_its_address() -> Result<()> {
        let source = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let path = format!("/media/{}", Uuid::new_v4());
        let url = format!("http://{}{path}", source.local_addr()?);
        let app = Router::new().route(
            &path,
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get(header::RANGE).and_then(|v| v.to_str().ok()),
                    Some("bytes=2-5")
                );
                (
                    StatusCode::PARTIAL_CONTENT,
                    [(header::CONTENT_RANGE, "bytes 2-5/8")],
                    "cdef",
                )
            }),
        );
        let origin = tokio::spawn(async move { axum::serve(source, app).await.unwrap() });
        let relay = LocalRelay::start(url, Ipv4Addr::LOCALHOST.into()).await?;
        let client = Client::builder().no_proxy().build()?;
        let target = relay.url().to_owned();
        let wrong = target.replace("/media/", "/library/");
        assert_eq!(
            client.get(wrong).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        client
            .head(&target)
            .header(header::RANGE, "bytes=2-5")
            .send()
            .await?
            .error_for_status()?;
        assert!(!*relay.read.borrow());
        let result = client
            .get(&target)
            .header(header::RANGE, "bytes=2-5")
            .send()
            .await?;
        assert_eq!(result.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(result.headers()[header::CONTENT_RANGE], "bytes 2-5/8");
        assert_eq!(result.text().await?, "cdef");
        assert!(tokio::time::timeout(Duration::from_secs(3), relay.read_started()).await?);
        drop(relay);
        let retired = client.get(&target).send().await;
        assert!(retired.is_err() || !retired.unwrap().status().is_success());
        origin.abort();
        Ok(())
    }
}
