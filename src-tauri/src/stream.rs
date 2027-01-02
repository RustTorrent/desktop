use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex, Weak},
};

use anyhow::{Context, Result};
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Method, Response, StatusCode, header},
    routing::get,
};
use futures_util::StreamExt;
use librqbit::{ManagedTorrent, Session};
use tokio::net::TcpListener;
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::engine::FileRow;
mod activity;
use activity::Activity;
#[cfg(test)]
pub(crate) use activity::PieceWait;
pub(crate) use activity::{BufferSample, PendingReads, ReadActivity, RecoveryReason, RecoverySample, TransferState};
pub(crate) mod lan;
mod matroska;
mod mp4;
pub(crate) use mp4::is_mp4_family;

#[derive(Clone)]
struct Grant {
    token: Uuid,
    torrent: Weak<ManagedTorrent>,
    file: FileRow,
    lifetime: CancellationToken,
    cancel: CancellationToken,
    activity: Option<Activity>,
}

type Grants = Arc<Mutex<VecDeque<Grant>>>;

pub struct MediaServer {
    address: SocketAddr,
    grants: Grants,
    cancel: CancellationToken,
}

impl MediaServer {
    pub async fn start(session: &Session) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let grants = Grants::default();
        let router = Router::new()
            .route("/media/{token}", get(serve))
            .with_state(grants.clone());
        let cancel = session.cancellation_token().clone();
        let shutdown = cancel.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await;
        });
        Ok(Self {
            address,
            grants,
            cancel,
        })
    }

    pub fn url(&self, torrent: &Arc<ManagedTorrent>, file: FileRow) -> Result<String> {
        let grant = self.grant(torrent, file, None)?;
        Ok(self.url_for(grant.token))
    }

    pub(crate) fn observed_url(
        &self,
        torrent: &Arc<ManagedTorrent>,
        file: FileRow,
    ) -> Result<(String, ReadActivity)> {
        let activity = Activity::default();
        let grant = self.grant(torrent, file, Some(activity.clone()))?;
        Ok((
            self.url_for(grant.token),
            ReadActivity::new(&grant, &self.grants, activity),
        ))
    }

    fn url_for(&self, token: Uuid) -> String {
        format!("http://{}/media/{token}", self.address)
    }

    fn grant(
        &self,
        torrent: &Arc<ManagedTorrent>,
        file: FileRow,
        activity: Option<Activity>,
    ) -> Result<Grant> {
        let torrent = Arc::downgrade(torrent);
        let mut grants = self
            .grants
            .lock()
            .ok()
            .context("No se pudo abrir el reproductor")?;
        if activity.is_none()
            && let Some(grant) = grants.iter().find(|g| {
                g.activity.is_none() && g.torrent.ptr_eq(&torrent) && g.file.index == file.index
            })
        {
            return Ok(grant.clone());
        }
        if grants.len() >= 128 {
            let oldest = grants
                .iter()
                .position(|g| g.activity.is_none())
                .unwrap_or(0);
            if let Some(expired) = grants.remove(oldest) {
                expired.lifetime.cancel();
            }
        }
        let lifetime = self.cancel.child_token();
        let grant = Grant {
            token: Uuid::new_v4(),
            torrent,
            file,
            cancel: lifetime.child_token(),
            lifetime,
            activity,
        };
        grants.push_back(grant.clone());
        Ok(grant)
    }

    pub fn revoke(&self, torrent: &Arc<ManagedTorrent>) {
        self.revoke_grants(torrent, false);
    }

    pub(crate) fn revoke_for_recheck(&self, torrent: &Arc<ManagedTorrent>) {
        self.revoke_grants(torrent, true);
    }

    fn revoke_grants(&self, torrent: &Arc<ManagedTorrent>, recheck: bool) {
        let torrent = Arc::downgrade(torrent);
        if let Ok(mut grants) = self.grants.lock() {
            grants.retain(|g| {
                if g.torrent.ptr_eq(&torrent) {
                    if recheck && let Some(activity) = &g.activity {
                        activity.interrupt_for_recheck();
                    }
                    g.lifetime.cancel();
                    return false;
                }
                true
            });
        }
    }

    pub fn reset_after_error(&self, torrent: &Arc<ManagedTorrent>) {
        let selected = torrent.only_files();
        let torrent = Arc::downgrade(torrent);
        if let Ok(mut grants) = self.grants.lock() {
            grants.retain_mut(|grant| {
                if !grant.torrent.ptr_eq(&torrent) {
                    return true;
                }
                // Old range reads are registered against the failed piece tracker.
                grant.cancel.cancel();
                if let Some(activity) = &grant.activity {
                    activity.reset();
                }
                if selected
                    .as_ref()
                    .is_some_and(|s| !s.contains(&grant.file.index))
                {
                    // A previously complete excluded file must pass the new disk check.
                    grant.lifetime.cancel();
                    return false;
                }
                grant.cancel = grant.lifetime.child_token();
                true
            });
        }
    }

    pub fn retain_files(&self, torrent: &Arc<ManagedTorrent>, files: &[FileRow]) {
        let torrent = Arc::downgrade(torrent);
        if let Ok(mut grants) = self.grants.lock() {
            grants.retain(|grant| {
                let keep = !grant.torrent.ptr_eq(&torrent)
                    || files.iter().any(|f| {
                        f.index == grant.file.index
                            && (f.wanted || f.progress_bytes == Some(f.bytes))
                    });
                if !keep {
                    grant.lifetime.cancel();
                }
                keep
            });
        }
    }
}

/// Return an inclusive single range. Players use a fresh request after each seek.
fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (unit, spec) = value.trim().split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") || size == 0 {
        return None;
    }
    let (first, last) = spec.split_once('-')?;
    let number = |s: &str| {
        if s.bytes().all(|c| c.is_ascii_digit()) {
            s.parse::<u64>().ok()
        } else {
            None
        }
    };
    if first.is_empty() {
        let count = number(last)?;
        return (count > 0).then(|| (size.saturating_sub(count), size - 1));
    }
    let first = number(first)?;
    let last = if last.is_empty() {
        size - 1
    } else {
        number(last)?.min(size - 1)
    };
    (first <= last).then_some((first, last))
}

async fn serve(
    State(grants): State<Grants>,
    Path(token): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response<Body>, StatusCode> {
    let token = Uuid::parse_str(&token).map_err(|_| StatusCode::NOT_FOUND)?;
    let grant = grants
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .iter()
        .find(|g| g.token == token)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let torrent = grant.torrent.upgrade().ok_or(StatusCode::NOT_FOUND)?;
    let size = grant.file.bytes;
    let mut response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CONTENT_TYPE, grant.file.mime);
    let (offset, length) = if let Some(header) = headers.get(header::RANGE) {
        let range = header.to_str().ok().and_then(|v| byte_range(v, size));
        let Some((first, last)) = range else {
            return response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
        };
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {first}-{last}/{size}"),
        );
        (first, last - first + 1)
    } else {
        (0, size)
    };
    let body = if method == Method::HEAD || length == 0 {
        Body::empty()
    } else {
        let cancel = grant.cancel;
        let observed = if let Some(activity) = &grant.activity {
            // Keep arrival order across the optional Cues check. An index we
            // skip must never interrupt a seek or release its recovery buffer.
            let arrival = activity.arrive(offset, cancel.clone());
            if activity.optional_index(offset, torrent.is_paused())
                && cancel.run_until_cancelled(matroska::index_verified(
                    &torrent, grant.file.index, offset, size - offset,
                )).await == Some(Some(false))
                && arrival.skip_index(torrent.is_paused())
            {
                return Response::builder().status(StatusCode::SERVICE_UNAVAILABLE)
                    .header(header::CACHE_CONTROL, "private, no-store").body(Body::empty())
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
            }
            Some(arrival.accept().ok_or(StatusCode::GONE)?)
        } else {
            None
        };
        // librqbit waits for verified pieces and updates piece priority as this reader seeks.
        let reader = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(StatusCode::GONE),
            result = torrent.stream_range_with_request(
                grant.file.index, offset, length, observed.as_ref().map(|read| read.selector()),
            ) => result.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
        };
        if let Some(request) = observed {
            request.set_end(offset + length);
            // Inspect only a full opening GET from the integrated player.
            // A partial range must never fetch data outside its bounds.
            let inspect = offset == 0 && length == size && grant.file.wanted
                && grant.file.progress_bytes != Some(size) && is_mp4_family(&grant.file.path);
            body_from_reader(request.observe_stream(reader, inspect), cancel)
        } else {
            body_from_reader(reader, cancel)
        }
    };
    response
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

fn body_from_reader(
    reader: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    cancel: CancellationToken,
) -> Body {
    // A full TCP send buffer can leave the HTTP body unpolled indefinitely.
    // Keep the range in a task that still observes revocation.
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let stop = cancel.clone();
    tokio::spawn(async move {
        let mut reader = ReaderStream::with_capacity(reader, 64 * 1024);
        let forward = async {
            // Reserve space before reading so a slow player only queues one chunk.
            while let Ok(slot) = sender.reserve().await {
                let Some(chunk) = reader.next().await else { break };
                slot.send(chunk);
            }
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => {}
            _ = sender.closed() => {}
            _ = forward => {}
        }
    });
    let chunks = futures_util::stream::poll_fn(move |cx| receiver.poll_recv(cx))
        .take_until(cancel.clone().cancelled_owned());
    // Keep a single cancellation listener for this possibly multi-gigabyte
    // range. An interrupted HTTP body must end in a transport error, not EOF.
    let interrupted = futures_util::stream::once(async move {
        cancel
            .is_cancelled()
            .then(|| Err(std::io::Error::from(std::io::ErrorKind::Interrupted)))
    })
    .filter_map(futures_util::future::ready);
    Body::from_stream(chunks.chain(interrupted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_ranges_include_both_ends_and_clamp_at_eof() {
        assert_eq!(byte_range("bytes=0-0", 10), Some((0, 0)));
        assert_eq!(byte_range("bytes=1-99", 10), Some((1, 9)));
        assert_eq!(byte_range("bytes=9-", 10), Some((9, 9)));
        assert_eq!(byte_range("bytes=-2", 10), Some((8, 9)));
        assert_eq!(byte_range("bytes=-100", 10), Some((0, 9)));
        for invalid in [
            "bytes=10-",
            "bytes=-0",
            "bytes=-",
            "bytes=4-1",
            "bytes=+1-3",
            "bytes=1-2,4-5",
        ] {
            assert_eq!(byte_range(invalid, 10), None);
        }
        assert_eq!(byte_range("bytes=0-0", 0), None);
    }
}
