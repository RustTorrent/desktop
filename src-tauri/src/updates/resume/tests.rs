use std::io::Read;

use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const FIRST: &str = "200 OK\r\nETag: \"build-A\"\r\nContent-Length: 6\r\n\r\nabc";
const PART: &str = "206 Partial Content\r\nETag: \"build-A\"\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\nd";
const LAST: &str = "206 Partial Content\r\nETag: \"build-A\"\r\nContent-Range: bytes 4-5/6\r\nContent-Length: 2\r\n\r\nef";
const UNAVAILABLE: &str = "503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
const HELPER: u64 = 1024;

// Raw HTTP permits a real short body followed by EOF. Keep accepting requests
// after the script ends so an unexpected retry is visible in the assertions.
async fn serve(listener: TcpListener, replies: &[&str], requests: &mut Vec<String>) -> Result<()> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut input = BufReader::new(&mut socket);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            ensure!(input.read_line(&mut request).await? > 0);
        }
        let reply = replies.get(requests.len()).copied().unwrap_or("400 Unexpected\r\nContent-Length: 0\r\n\r\n");
        requests.push(request);
        let (status, body) = reply.split_once("\r\n").unwrap();
        socket.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\n{body}").as_bytes()).await?;
        socket.shutdown().await?;
    }
}

struct Outcome {
    requests: Vec<String>,
    bytes: Vec<u8>,
    progress: (u64, Option<u64>),
    result: Result<()>,
}

async fn run(replies: &[&str], mut available: impl FnMut(u64) -> Option<u64>) -> Result<Outcome> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/installer", listener.local_addr()?);
    let client = Client::builder().no_proxy().retry(reqwest::retry::never()).build()?;
    let mut file = tempfile::tempfile()?;
    let progress = Progress::default();
    let mut requests = Vec::new();
    let operation = fetch(&client, &url, &mut file, || available(progress.snapshot().0), HELPER, &progress);
    let result = tokio::select! {
        result = timeout(Duration::from_secs(20), operation) => result?,
        server = serve(listener, replies, &mut requests) => return Err(server.unwrap_err()),
    };
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Outcome { requests, bytes, progress: progress.snapshot(), result })
}

fn header<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request.lines().filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then(|| value.trim()))
}

#[tokio::test]
async fn each_cut_resumes_at_the_written_offset_even_after_a_busy_server() -> Result<()> {
    let mut offsets = Vec::new();
    let run = run(&[FIRST, UNAVAILABLE, PART, LAST], |written| {
        offsets.push(written);
        Some(HELPER + 6 - written)
    }).await?;
    run.result?;
    assert_eq!(run.requests.len(), 4);
    assert_eq!(offsets, [0, 3, 4]);
    let ranges = [None, Some("bytes=3-"), Some("bytes=3-"), Some("bytes=4-")];
    for (request, expected) in run.requests.iter().zip(ranges) {
        assert_eq!(header(request, "accept-encoding"), Some("identity"));
        assert_eq!(header(request, "range"), expected);
        assert_eq!(header(request, "if-range"), expected.map(|_| "\"build-A\""));
    }
    assert_eq!(run.bytes, b"abcdef");
    assert_eq!(run.progress, (6, Some(6)));
    Ok(())
}

#[tokio::test]
async fn full_response_after_if_range_truncates_even_a_longer_prefix() -> Result<()> {
    let replacement = "200 OK\r\nETag: \"build-B\"\r\nContent-Length: 2\r\n\r\nXY";
    let run = run(&[FIRST, replacement], |_| None).await?;
    run.result?;
    assert_eq!(header(&run.requests[1], "range"), Some("bytes=3-"));
    assert_eq!(run.progress, (2, Some(2)));
    assert_eq!(run.bytes, b"XY");
    Ok(())
}

#[tokio::test]
async fn weak_validator_or_missing_length_forces_a_fresh_request() -> Result<()> {
    let weak = "200 OK\r\nETag: W/\"build-A\"\r\nContent-Length: 6\r\n\r\nabc";
    let chunked = "200 OK\r\nETag: \"build-A\"\r\nTransfer-Encoding: chunked\r\n\r\n3\r\ndef\r\n";
    let full = "200 OK\r\nContent-Length: 2\r\n\r\nOK";
    let run = run(&[weak, chunked, full], |_| None).await?;
    run.result?;
    assert_eq!(run.requests.len(), 3);
    for request in run.requests {
        assert_eq!(header(&request, "range"), None);
        assert_eq!(header(&request, "if-range"), None);
    }
    assert_eq!(run.bytes, b"OK");
    assert_eq!(run.progress, (2, Some(2)));
    Ok(())
}

#[tokio::test]
async fn rejected_range_never_appends_or_retries() -> Result<()> {
    let changed = "206 Partial Content\r\nETag: \"build-B\"\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\nXYZ";
    let run = run(&[FIRST, changed], |_| None).await?;
    assert!(!transient(&run.result.unwrap_err()));
    assert_eq!(run.requests.len(), 2);
    assert_eq!(run.bytes, b"abc");
    assert_eq!(run.progress, (3, Some(6)));
    Ok(())
}

#[test]
fn only_one_strong_validator_and_the_exact_requested_suffix_are_accepted() {
    let tag = HeaderValue::from_static("\"build-A\"");
    let fixture = |range: &str, validator: &str, len: usize| -> Response {
        axum::http::Response::builder().status(206)
            .header(CONTENT_RANGE, range).header(ETAG, validator)
            .body(reqwest::Body::from(vec![0; len])).unwrap().into()
    };
    let valid = "bytes 3-5/6";
    assert!(validate_range(&fixture(valid, "\"build-A\"", 3), &tag, 3, 6).is_ok());
    for invalid in ["bytes 2-5/6", "bytes 3-4/6", "bytes 3-5/7", "bytes 3-5/*", "items 3-5/6"] {
        assert!(validate_range(&fixture(invalid, "\"build-A\"", 3), &tag, 3, 6).is_err());
    }
    assert!(validate_range(&fixture(valid, "\"build-A\"", 2), &tag, 3, 6).is_err());
    let mut duplicate = fixture(valid, "\"build-A\"", 3);
    duplicate.headers_mut().append(CONTENT_RANGE, HeaderValue::from_static(valid));
    assert!(validate_range(&duplicate, &tag, 3, 6).is_err());
    duplicate.headers_mut().append(ETAG, tag);
    assert!(strong_tag(duplicate.headers()).is_none());
    for malformed in ["", "unquoted", "W/\"weak\"", "\"a b\"", "\"a\",\"b\"", "\""] {
        assert!(strong_tag(fixture(valid, malformed, 3).headers()).is_none());
    }
}

#[tokio::test]
async fn declining_disk_budget_stops_before_writing_the_suffix() -> Result<()> {
    let run = run(&[FIRST, PART], |written| Some(HELPER + if written == 0 { 6 } else { 2 })).await?;
    let error = run.result.unwrap_err();
    assert!(storage::is_space_error(&error));
    assert!(!transient(&error));
    assert_eq!(run.requests.len(), 2);
    assert_eq!(run.bytes, b"abc");
    Ok(())
}

#[tokio::test]
async fn terminal_status_retry_after_or_unexpected_body_is_never_retried() -> Result<()> {
    for reply in [
        "404 Not Found\r\nContent-Length: 0\r\n\r\n",
        "416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
        "429 Too Many Requests\r\nContent-Length: 0\r\n\r\n",
        "503 Unavailable\r\nRetry-After: 600\r\nContent-Length: 0\r\n\r\n",
        "503 Unavailable\r\nRetry-After: invalid\r\nContent-Length: 0\r\n\r\n",
        "200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 1\r\n\r\nX",
        "200 OK\r\nContent-Range: bytes 0-0/2\r\nContent-Length: 1\r\n\r\nX",
        "200 OK\r\nContent-Length: 9999999999\r\n\r\n",
        PART,
    ] {
        let run = run(&[reply], |_| None).await?;
        assert!(!transient(&run.result.unwrap_err()));
        assert_eq!(run.requests.len(), 1);
        assert!(run.bytes.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn exhausted_transient_responses_can_be_rechecked_later() -> Result<()> {
    let run = run(&[UNAVAILABLE; BACKOFF.len() + 1], |_| None).await?;
    assert_eq!(run.requests.len(), BACKOFF.len() + 1);
    assert!(transient(&run.result.unwrap_err().context("download")));
    assert!(run.bytes.is_empty());
    Ok(())
}
