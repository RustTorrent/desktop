//! Resume only within one preparation, on its original open staging handle.
//! Neither a validator nor a partly written installer is reused by a later job.
use std::fs::File;
use std::io::{ErrorKind, Seek};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Response, StatusCode, header::*};
use tokio::time::{sleep, timeout};

use super::storage::{self, Progress, StreamSpace};

// The client also bounds each idle read. This deadline includes all attempts
// and leaves room for a large installer on a slow but active connection.
const DEADLINE: Duration = Duration::from_secs(30 * 60);
const BACKOFF: [u64; 3] = [1, 2, 4];

#[derive(Debug)]
struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Se interrumpió la descarga de la actualización.")
    }
}

impl std::error::Error for Interrupted {}

pub(super) fn transient(error: &anyhow::Error) -> bool {
    error.is::<Interrupted>()
}

fn connection_error(error: reqwest::Error) -> anyhow::Error {
    // is_connect() alone includes TLS verification failures. Only retry a
    // timeout or a transport failure, never a builder or redirect rejection.
    if error.is_builder() || error.is_redirect() { return error.without_url().into(); }
    if error.is_timeout() { return Interrupted.into(); }
    let error = anyhow::Error::new(error.without_url());
    let retry = error.chain().filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| matches!(e.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe | ErrorKind::TimedOut | ErrorKind::UnexpectedEof
            | ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable));
    if retry { Interrupted.into() } else { error }
}

fn single(headers: &HeaderMap, key: HeaderName) -> Option<&HeaderValue> {
    let values = headers.get_all(key);
    let mut values = values.iter();
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn strong_tag(headers: &HeaderMap) -> Option<&HeaderValue> {
    let tag = single(headers, ETAG)?;
    let opaque = tag.as_bytes().strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    opaque.iter().all(|&b| matches!(b, 0x21 | 0x23..=0x7e | 0x80..=0xff)).then_some(tag)
}

const INVALID: &str = "Respuesta de descarga de la actualización no válida.";

fn validate_range(response: &Response, tag: &HeaderValue, offset: u64, total: u64) -> Result<()> {
    let headers = response.headers();
    ensure!(strong_tag(headers) == Some(tag), INVALID);
    let expected = format!("bytes {offset}-{}/{total}", total - 1);
    ensure!(single(headers, CONTENT_RANGE).is_some_and(|range| {
        range.as_bytes().eq_ignore_ascii_case(expected.as_bytes())
    }), INVALID);
    // Chunked responses have no exact length hint. The stream bounds every
    // write by the original total and we require that exact size at EOF.
    ensure!(response.content_length().is_none_or(|length| length == total - offset), INVALID);
    Ok(())
}

struct Download<'a, A> {
    file: &'a mut File,
    available: A,
    helper_bytes: u64,
    progress: &'a Progress,
    space: StreamSpace,
    tag: Option<HeaderValue>,
}

impl<A: FnMut() -> Option<u64>> Download<'_, A> {
    async fn attempt(&mut self, client: &Client, url: &str) -> Result<()> {
        let (offset, total) = self.progress.snapshot();
        let range = self.tag.as_ref().zip(total).filter(|(_, n)| offset > 0 && offset < *n);
        let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
        if let Some((tag, _)) = range {
            request = request.header(RANGE, format!("bytes={offset}-")).header(IF_RANGE, tag);
        }
        let response = request.send().await.map_err(connection_error)?;
        let headers = response.headers();
        let allow_retry = !headers.contains_key(RETRY_AFTER);
        let status = response.status();
        if allow_retry && matches!(status.as_u16(), 408 | 500 | 502 | 503 | 504) {
            return Err(Interrupted.into());
        }
        ensure!(headers.get_all(CONTENT_ENCODING).iter().all(|v| {
            v.as_bytes().eq_ignore_ascii_case(b"identity")
        }), INVALID);
        ensure!(!headers.get_all(CONTENT_TYPE).iter().any(|v| {
            v.as_bytes().get(..10).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"multipart/"))
        }), INVALID);
        match status {
            StatusCode::OK => {
                // If-Range can legally return a new representation. A full
                // response always replaces the prefix, even for the same ETag.
                ensure!(!headers.contains_key(CONTENT_RANGE), INVALID);
                self.progress.begin(response.content_length())?;
                self.tag = strong_tag(headers).cloned();
                self.file.set_len(0).map_err(storage::staging_error)?;
                self.file.rewind().map_err(storage::staging_error)?;
            }
            StatusCode::PARTIAL_CONTENT => {
                let (tag, total) = range.context(INVALID)?;
                validate_range(&response, tag, offset, total)?;
                ensure!(self.file.metadata()?.len() == offset && self.file.stream_position()? == offset, INVALID);
            }
            _ => anyhow::bail!("No se pudo descargar la actualización (HTTP {}).", status.as_u16()),
        }

        let written = storage::write_stream(response, self.file, &mut self.available, self.helper_bytes,
            |_| {}, self.progress, &mut self.space).await;
        if let Err(error) = written {
            // write_stream reads raw bytes. A cut in the framed body can be
            // reported as a decoder error. Disk and size errors stay terminal.
            if allow_retry && error.is::<reqwest::Error>() {
                return Err(Interrupted.into());
            }
            return Err(error);
        }
        let (size, total) = self.progress.snapshot();
        ensure!(size > 0 && total.is_none_or(|n| n == size), INVALID);
        Ok(())
    }
}

pub(super) async fn fetch(
    client: &Client, url: &str, file: &mut File, available: impl FnMut() -> Option<u64>,
    helper_bytes: u64, progress: &Progress,
) -> Result<()> {
    let mut download = Download {
        file, available, helper_bytes, progress, space: StreamSpace::new(), tag: None,
    };
    // Keep the request and delay in the caller's future. Dropping it on
    // cancellation stops both before the caller releases the staging guard.
    timeout(DEADLINE, async {
        for seconds in BACKOFF {
            match download.attempt(client, url).await {
                Err(error) if transient(&error) => sleep(Duration::from_secs(seconds)).await,
                result => return result,
            }
        }
        download.attempt(client, url).await
    }).await.unwrap_or_else(|_| Err(Interrupted.into()))
}

#[cfg(test)]
mod tests;
