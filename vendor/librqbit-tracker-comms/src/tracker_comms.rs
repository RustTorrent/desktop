use std::collections::HashSet;
use std::net::SocketAddr;
use std::net::SocketAddrV4;
use std::net::SocketAddrV6;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use anyhow::bail;
use backon::ExponentialBuilder;
use backon::BackoffBuilder;
use futures::FutureExt;
use futures::StreamExt;
use futures::future::Either;
use futures::stream::BoxStream;
use futures::stream::FuturesUnordered;
use tracing::Instrument;
use tracing::debug;
use tracing::debug_span;
use tracing::trace;
use tracing::trace_span;
use url::Url;

use crate::tracker_comms_http;
use crate::tracker_comms_udp;
use crate::tracker_comms_udp::UdpTrackerClient;
use librqbit_core::hash_id::Id20;

pub struct TrackerComms {
    info_hash: Id20,
    peer_id: Id20,
    stats: Box<dyn TorrentStatsProvider>,
    force_tracker_interval: Option<Duration>,
    tx: Sender,
    // This MUST be set as trackers don't work with 0 port.
    announce_port: u16,
    reqwest_client: reqwest::Client,
    key: u32,
}

#[derive(Default)]
pub enum TrackerCommsStatsState {
    #[default]
    None,
    Initializing,
    Paused,
    Live,
}

#[derive(Default)]
pub struct TrackerCommsStats {
    pub uploaded_bytes: u64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub torrent_state: TrackerCommsStatsState,
}

impl TrackerCommsStats {
    pub fn get_left_to_download_bytes(&self) -> u64 {
        if self.total_bytes == 0 && matches!(self.torrent_state, TrackerCommsStatsState::None) {
            // The magnet is still looking for metadata. Don't announce it as a seed.
            return 1;
        }
        self.total_bytes.saturating_sub(self.downloaded_bytes)
    }

    pub fn is_completed(&self) -> bool {
        self.get_left_to_download_bytes() == 0
    }
}

pub trait TorrentStatsProvider: Send + Sync {
    fn get(&self) -> TrackerCommsStats;
    fn on_announce(&self, _tracker: &Url, _seeders: Option<u64>, _leechers: Option<u64>, _interval: Duration) {}
    fn on_announce_failure(&self, _tracker: &Url, _reason: TrackerFailure, _retry_in: Duration) {}
    fn on_announce_backoff(&self, tracker: &Url, reason: TrackerFailure, retry_in: Duration, _retry: Option<TrackerRetry>) {
        self.on_announce_failure(tracker, reason, retry_in);
    }
}

/// A single wake-up for the failed attempt on one exact monitor.
pub struct TrackerRetry {
    pub eligible_at: Instant,
    pub wake: tokio::sync::oneshot::Sender<()>,
}

#[derive(Debug)]
struct RetryAfter(Duration);

impl std::fmt::Display for RetryAfter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tracker requested a retry delay")
    }
}

fn server_delay(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|c| c.is_ascii_digit()) {
        return Some(Duration::from_secs(value.parse().unwrap_or(u64::MAX)));
    }
    Some(httpdate::parse_http_date(value).ok()?.duration_since(now).unwrap_or_default())
}

/// Fixed categories are safe to surface even for trackers with private URLs or messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde_derive::Serialize)]
pub enum TrackerFailure {
    Connection,
    Timeout,
    Resolve,
    Http(u16),
    Rejected,
    InvalidResponse,
}

impl std::fmt::Display for TrackerFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for TrackerFailure {}

impl TrackerFailure {
    fn from_error(error: &anyhow::Error) -> Self {
        if let Some(reason) = error.downcast_ref::<Self>() {
            return *reason;
        }
        if error.downcast_ref::<tokio::time::error::Elapsed>().is_some()
            || error.downcast_ref::<reqwest::Error>().is_some_and(|e| e.is_timeout())
        {
            return Self::Timeout;
        }
        Self::Connection
    }
}

impl TorrentStatsProvider for () {
    fn get(&self) -> TrackerCommsStats {
        Default::default()
    }
}

type Sender = tokio::sync::mpsc::Sender<SocketAddr>;

enum SupportedTracker {
    Udp(Url),
    Http(Url),
}

impl std::fmt::Debug for SupportedTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SupportedTracker::Udp(u) => std::fmt::Display::fmt(u, f),
            SupportedTracker::Http(u) => std::fmt::Display::fmt(u, f),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum UdpTrackerResolveResult {
    One(SocketAddr),
    Two(SocketAddrV4, SocketAddrV6),
}

async fn udp_tracker_to_socket_addrs(
    host: url::Host<&str>,
    port: u16,
) -> anyhow::Result<UdpTrackerResolveResult> {
    let res = match host {
        url::Host::Domain(name) => {
            // Use the first IPv4 and the first IPv6 addresses only.

            let mut v4: Option<SocketAddrV4> = None;
            let mut v6: Option<SocketAddrV6> = None;
            for addr in tokio::net::lookup_host((name, port))
                .await
                .with_context(|| format!("error looking up hostname {name}"))?
            {
                match (v4, v6, addr) {
                    (None, _, SocketAddr::V4(addr)) => v4 = Some(addr),
                    (_, None, SocketAddr::V6(addr)) => v6 = Some(addr),
                    _ => continue,
                }
            }
            let res = match (v4, v6) {
                (Some(v4), Some(v6)) => UdpTrackerResolveResult::Two(v4, v6),
                (Some(v4), None) => UdpTrackerResolveResult::One(v4.into()),
                (None, Some(v6)) => UdpTrackerResolveResult::One(v6.into()),
                _ => anyhow::bail!("zero addresses returned looking up {name}"),
            };
            trace!(?res, "resolved");
            res
        }
        url::Host::Ipv4(addr) => UdpTrackerResolveResult::One((addr, port).into()),
        url::Host::Ipv6(addr) => UdpTrackerResolveResult::One((addr, port).into()),
    };
    Ok(res)
}

impl TrackerComms {
    async fn wait_after_failure(&self, tracker: &Url, reason: TrackerFailure, backoff: Duration,
        server_minimum: Duration, next_manual: &mut Instant) {
        let now = Instant::now();
        let delay = backoff.max(server_minimum);
        let eligible = now.checked_add(server_minimum).map(|at| at.max(*next_manual));
        let (wake, mut listen) = tokio::sync::oneshot::channel();
        let retry = eligible.filter(|at| at.saturating_duration_since(now) < delay)
            .map(|eligible_at| TrackerRetry { eligible_at, wake });
        self.stats.on_announce_backoff(tracker, reason, delay, retry);
        tokio::select! {
            biased;
            Ok(()) = &mut listen => { *next_manual = Instant::now() + Duration::from_secs(60); }
            _ = tokio::time::sleep(delay) => {}
        }
    }
    // TODO: fix too many args
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        info_hash: Id20,
        peer_id: Id20,
        trackers: HashSet<Url>,
        stats: Box<dyn TorrentStatsProvider>,
        force_interval: Option<Duration>,
        announce_port: u16,
        reqwest_client: reqwest::Client,
        udp_client: UdpTrackerClient,
    ) -> Option<BoxStream<'static, SocketAddr>> {
        let trackers = trackers
            .into_iter()
            .filter_map(|t| match t.scheme() {
                "http" | "https" => Some(SupportedTracker::Http(t)),
                "udp" => Some(SupportedTracker::Udp(t)),
                _ => {
                    debug!("unsupported tracker URL: {}", t);
                    None
                }
            })
            .collect::<Vec<_>>();
        if trackers.is_empty() {
            debug!(?info_hash, "trackers list is empty");
            return None;
        }

        tracing::trace!(?trackers);

        let (tx, mut rx) = tokio::sync::mpsc::channel::<SocketAddr>(16);

        let s = async_stream::stream! {
            use futures::StreamExt;
            let comms = Arc::new(Self {
                info_hash,
                peer_id,
                stats,
                force_tracker_interval: force_interval,
                tx,
                announce_port,
                reqwest_client,
                key: rand::random(),
            });
            let mut futures = FuturesUnordered::new();
            for tracker in trackers {
                futures.push(comms.add_tracker(tracker, &udp_client))
            }
            while !(futures.is_empty()) {
                tokio::select! {
                    addr = rx.recv() => {
                        if let Some(addr) = addr {
                            yield addr;
                        }
                    }
                    e = futures.next(), if !futures.is_empty() => {
                        if let Some(Err(e)) = e {
                            debug!("error: {e}");
                        }
                    }
                }
            }
        };

        Some(s.boxed())
    }

    fn add_tracker(
        &self,
        url: SupportedTracker,
        client: &UdpTrackerClient,
    ) -> Either<
        impl std::future::Future<Output = anyhow::Result<()>> + '_ + Send,
        impl std::future::Future<Output = anyhow::Result<()>> + '_ + Send,
    > {
        let info_hash = self.info_hash;
        match url {
            SupportedTracker::Udp(url) => {
                let span = debug_span!(parent: None, "udp_tracker", tracker = %url, info_hash = ?info_hash);
                self.task_single_tracker_monitor_udp(url, client.clone())
                    .instrument(span)
                    .right_future()
            }
            SupportedTracker::Http(url) => {
                let span = debug_span!(
                    parent: None,
                    "http_tracker",
                    tracker = %url,
                    info_hash = ?info_hash
                );
                self.task_single_tracker_monitor_http(url)
                    .instrument(span)
                    .left_future()
            }
        }
    }

    async fn task_single_tracker_monitor_http(&self, tracker_url: Url) -> anyhow::Result<()> {
        trace!(url=%tracker_url, "starting monitor");
        let mut event = Some(tracker_comms_http::TrackerRequestEvent::Started);
        // Two URLs on the same host can represent different tracker accounts.
        // Keep the opaque ID inside the monitor for this exact announce URL.
        let mut tracker_id: Option<Vec<u8>> = None;
        let mut next_manual = Instant::now();

        loop {
            let mut backoff = ExponentialBuilder::new().without_max_times().with_jitter().with_factor(2.)
                .with_min_delay(Duration::from_secs(10)).with_max_delay(Duration::from_secs(600)).build();
            let (interval, issued_id) = loop {
                match self.tracker_one_request_http(&tracker_url, event, tracker_id.as_deref()).await {
                    Ok(result) => break result,
                    Err(error) => {
                        let reason = TrackerFailure::from_error(&error);
                        let minimum = error.downcast_ref::<RetryAfter>().map_or(Duration::ZERO, |r| r.0);
                        let retry_in = backoff.next().expect("unbounded HTTP backoff");
                        debug!(?retry_in, ?reason, "tracker announce failed");
                        self.wait_after_failure(&tracker_url, reason, retry_in, minimum, &mut next_manual).await;
                    }
                }
            };

            event = None;
            if let Some(issued_id) = issued_id {
                tracker_id = Some(issued_id);
            }
            let interval = self.force_tracker_interval.unwrap_or(interval);
            debug!("sleeping for {:?} after calling tracker", interval);
            tokio::time::sleep(interval).await;
        }
    }

    async fn tracker_one_request_http(
        &self,
        tracker_url: &Url,
        event: Option<tracker_comms_http::TrackerRequestEvent>,
        tracker_id: Option<&[u8]>,
    ) -> anyhow::Result<(Duration, Option<Vec<u8>>)> {
        let stats = self.stats.get();
        let request = tracker_comms_http::TrackerRequest {
            info_hash: &self.info_hash,
            peer_id: &self.peer_id,
            port: self.announce_port,
            uploaded: stats.uploaded_bytes,
            downloaded: stats.downloaded_bytes,
            left: stats.get_left_to_download_bytes(),
            compact: true,
            no_peer_id: false,
            event,
            ip: None,
            numwant: None,
            key: Some(self.key),
            trackerid: tracker_id,
        };

        let mut url = tracker_url.clone();

        let mut queries = request.as_querystring();
        if let Some(url_query) = url.query() {
            for part in url_query.split('&') {
                if tracker_id.is_some() {
                    let key = part.split_once('=').map_or(part, |(key, _)| key);
                    if urlencoding::decode_binary(key.as_bytes()).as_ref() == b"trackerid" {
                        continue;
                    }
                }
                // Preserve the original query bytes, including encoded passkeys.
                queries.push('&');
                queries.push_str(part);
            }
        }
        url.set_query(Some(&queries));

        let response = self.reqwest_client.get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .await?;
        if !response.status().is_success() {
            let failure = anyhow::Error::new(TrackerFailure::Http(response.status().as_u16()));
            if let Some(delay) = response.headers().get(reqwest::header::RETRY_AFTER)
                .and_then(|h| h.to_str().ok()).and_then(|h| server_delay(h, SystemTime::now()))
            {
                return Err(failure.context(RetryAfter(delay)));
            }
            return Err(failure);
        }
        let same_origin = response.url().origin() == tracker_url.origin();
        let bytes = response.bytes().await?;
        if bencode::from_bytes_with_rest::<tracker_comms_http::TrackerError>(&bytes).is_ok() {
            return Err(TrackerFailure::Rejected.into());
        }
        let response = bencode::from_bytes_with_rest::<tracker_comms_http::TrackerResponse>(&bytes)
            .map_err(|e| {
                tracing::trace!("error deserializing TrackerResponse: {e:#}");
                e.into_kind()
            })
            .context(TrackerFailure::InvalidResponse)?
            .0;

        let interval = response.interval.max(response.min_interval.unwrap_or(0));
        let interval = Duration::from_secs(interval.max(1));
        self.stats.on_announce(tracker_url, response.complete, response.incomplete, self.force_tracker_interval.unwrap_or(interval));
        for peer in response.iter_peers() {
            self.tx.send(peer).await?;
        }
        // A redirected tracker can supply peers. Only the original origin
        // can issue a session ID that will be sent back to this announce URL.
        let issued_id = response.tracker_id
            .filter(|id| same_origin && !id.0.is_empty())
            .map(|id| id.0.to_vec());
        Ok((interval, issued_id))
    }

    async fn task_single_tracker_monitor_udp(
        &self,
        url: Url,
        client: UdpTrackerClient,
    ) -> anyhow::Result<()> {
        if url.scheme() != "udp" {
            bail!("expected UDP scheme in {}", url);
        }
        let (host, port) = (
            url.host().context("missing host")?,
            url.port().context("missing port")?,
        );

        let mut last_interval = Duration::from_secs(60);
        let mut next_manual = Instant::now();
        let mut prev_addrs: Option<UdpTrackerResolveResult> = None;
        loop {
            let mut lookup_backoff = ExponentialBuilder::new().without_max_times()
                .with_max_delay(Duration::from_secs(60)).with_jitter().build();
            let addrs = loop {
                match udp_tracker_to_socket_addrs(host.clone(), port).instrument(trace_span!("resolve", ?host)).await {
                    Ok(addrs) => break addrs,
                    Err(_) if prev_addrs.is_some() => break prev_addrs.unwrap(),
                    Err(_) => {
                        let delay = lookup_backoff.next().expect("unbounded DNS backoff");
                        self.wait_after_failure(&url, TrackerFailure::Resolve, delay, Duration::ZERO, &mut next_manual).await;
                    }
                }
            };

            prev_addrs = Some(addrs);

            let result = match addrs {
                UdpTrackerResolveResult::One(addr) => {
                    self.tracker_one_request_udp(&url, addr, &client)
                        .instrument(trace_span!("udp request", ?addr))
                        .await
                }
                UdpTrackerResolveResult::Two(v4, v6) => {
                    let (r4, r6) = tokio::join!(
                        self.tracker_one_request_udp(&url, v4.into(), &client)
                            .instrument(trace_span!("udp request", addr=?v4)),
                        self.tracker_one_request_udp(&url, v6.into(), &client)
                            .instrument(trace_span!("udp request", addr=?v6))
                    );
                    r4.or(r6)
                }
            };
            match result {
                Ok(interval) => {
                    last_interval = interval;
                    tokio::time::sleep(interval).await;
                }
                Err(error) => self.wait_after_failure(&url, TrackerFailure::from_error(&error), last_interval,
                    Duration::ZERO, &mut next_manual).await,
            }
        }
    }

    async fn tracker_one_request_udp(
        &self,
        tracker_url: &Url,
        addr: SocketAddr,
        client: &UdpTrackerClient,
    ) -> anyhow::Result<Duration> {
        use tracker_comms_udp::*;

        let stats = self.stats.get();
        let request = AnnounceFields {
            info_hash: self.info_hash,
            peer_id: self.peer_id,
            downloaded: stats.downloaded_bytes,
            left: stats.get_left_to_download_bytes(),
            uploaded: stats.uploaded_bytes,
            event: match stats.torrent_state {
                TrackerCommsStatsState::None => EVENT_NONE,
                TrackerCommsStatsState::Initializing => EVENT_STARTED,
                TrackerCommsStatsState::Paused => EVENT_STOPPED,
                TrackerCommsStatsState::Live => {
                    if stats.is_completed() {
                        EVENT_COMPLETED
                    } else {
                        EVENT_STARTED
                    }
                }
            },
            key: self.key,
            port: self.announce_port,
        };

        match client.announce(addr, request).await {
            Ok(response) => {
                trace!(len = response.addrs.len(), "received announce response");
                let sleep = Duration::from_secs(response.interval.max(5) as u64);
                self.stats.on_announce(tracker_url, Some(response.seeders.into()), Some(response.leechers.into()), sleep);
                for addr in response.addrs {
                    self.tx.send(addr).await.context("rx closed")?;
                }
                Ok(sleep)
            }
            Err(e) => {
                debug!(?addr, "error reading announce response: {e:#}");
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod http_tests;
