use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

struct Exchange {
    expected_id: Option<&'static str>,
    response: &'static [u8],
}

#[test]
fn retry_after_accepts_seconds_or_http_date_and_never_retries_early_on_overflow() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    assert_eq!(server_delay(" 45 ", now), Some(Duration::from_secs(45)));
    let future = httpdate::fmt_http_date(now + Duration::from_secs(120));
    assert_eq!(server_delay(&future, now), Some(Duration::from_secs(120)));
    assert_eq!(server_delay(&httpdate::fmt_http_date(now - Duration::from_secs(1)), now), Some(Duration::ZERO));
    assert_eq!(server_delay("wait a while", now), None);
    assert_eq!(server_delay("999999999999999999999999999", now), Some(Duration::from_secs(u64::MAX)));
}

async fn serve<'a>(listener: &TcpListener, mut north: &'a [Exchange], mut south: &'a [Exchange]) -> anyhow::Result<()> {
    while !north.is_empty() || !south.is_empty() {
        let (mut socket, _) = listener.accept().await?;
        let mut request = String::new();
        let mut reader = BufReader::new(&mut socket);
        reader.read_line(&mut request).await?;
        let mut header = String::new();
        loop {
            header.clear();
            let n = reader.read_line(&mut header).await?;
            if n == 0 || header == "\r\n" { break; }
        }
        let (path, query) = request.split_whitespace().nth(1)
            .and_then(|target| target.split_once('?')).context("missing tracker request")?;
        let plan = match path {
            "/north" => &mut north,
            "/south" => &mut south,
            _ => bail!("unexpected announce path"),
        };
        let (step, remaining) = plan.split_first().context("unexpected extra announce")?;
        *plan = remaining;
        let mut sent = query.split('&').filter_map(|part| {
            let (key, value) = part.split_once('=')?;
            (urlencoding::decode_binary(key.as_bytes()).as_ref() == b"trackerid").then_some(value)
        });
        anyhow::ensure!(sent.next() == step.expected_id && sent.next().is_none(),
            "incorrect tracker session on {path}");
        anyhow::ensure!(query.split('&').any(|part| part == "source=fixture%2b"), "changed original query");
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", step.response.len());
        socket.write_all(head.as_bytes()).await?;
        socket.write_all(step.response).await?;
    }
    Ok(())
}

async fn check_monitors(listener: &TcpListener, north: &[Exchange], south: &[Exchange]) -> anyhow::Result<()> {
    let mut urls = HashSet::new();
    for (name, plan) in [("north", north), ("south", south)] {
        if !plan.is_empty() {
            let preset = if name == "south" { "&tr%61ckerid=config%26id" } else { "" };
            urls.insert(Url::parse(&format!("http://{}/{name}?source=fixture%2b{preset}", listener.local_addr()?))?);
        }
    }
    let mut peers = TrackerComms::start(
        Id20::new([3; 20]), Id20::new([7; 20]), urls, Box::new(()), None, 4240,
        reqwest::Client::builder().no_proxy().build()?,
        UdpTrackerClient::new(CancellationToken::new(), None).await?,
    ).context("tracker monitors did not start")?;
    let receive = async {
        anyhow::ensure!(peers.next().await == Some("127.0.0.1:6881".parse()?), "missing final peer");
        anyhow::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(45), async {
        tokio::try_join!(serve(listener, north, south), receive)
    }).await??;
    Ok(())
}

#[tokio::test]
async fn http_announces_keep_opaque_tracker_ids_per_monitor_across_retries() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let first = Some("%FF%26%2B%20%2F%3F");
    let rotated = Some("%00%26%3D");
    let last = b"d8:intervali600e5:peers6:\x7f\x00\x00\x01\x1a\xe1e";
    let north = [
        Exchange { expected_id: None, response: b"d8:intervali1e5:peers0:10:tracker id6:\xff&+ /?e" },
        Exchange { expected_id: first, response: b"d8:intervali1e5:peers0:e" },
        Exchange { expected_id: first, response: b"d8:intervali1e5:peers0:10:tracker id3:\x00&=e" },
        Exchange { expected_id: rotated, response: b"d14:failure reason4:wait10:tracker id3:bade" },
        Exchange { expected_id: rotated, response: last },
    ];
    let south = [
        Exchange { expected_id: Some("config%26id"), response: b"d8:intervali1e5:peers0:10:tracker id4:\xfe:+=e" },
        Exchange { expected_id: Some("%FE%3A%2B%3D"), response: b"d8:intervali600e5:peers0:e" },
    ];
    check_monitors(&listener, &north, &south).await?;
    // Starting a new monitor for the same URL never reuses the old session.
    check_monitors(&listener, &[Exchange { expected_id: None, response: last }], &[]).await
}
