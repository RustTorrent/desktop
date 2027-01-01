use super::*;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

#[derive(Default)]
struct Receiver {
    url: Mutex<String>,
    position: AtomicI64,
    paused: AtomicBool,
    stopped: AtomicUsize,
}

async fn play(State(state): State<Arc<Receiver>>, req: Request) -> StatusCode {
    let session = req
        .headers()
        .get("X-Apple-Session-ID")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(uuid::Uuid::parse_str(session).is_ok());
    let bytes = axum::body::to_bytes(req.into_body(), 2048).await.unwrap();
    let body = std::str::from_utf8(&bytes).unwrap();
    let url = body
        .lines()
        .find_map(|s| s.strip_prefix("Content-Location: "))
        .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let range = http
        .get(url)
        .header(header::RANGE, "bytes=3-5")
        .send()
        .await
        .unwrap();
    assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(range.bytes().await.unwrap().as_ref(), b"def");
    *state.url.lock().unwrap() = url.into();
    StatusCode::OK
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn sender_serves_a_real_range_then_pauses_seeks_and_revokes_the_url() -> Result<()> {
    let source = TcpListener::bind("127.0.0.1:0").await?;
    let path = format!("/media/{}", uuid::Uuid::new_v4());
    let url = format!("http://{}{path}", source.local_addr()?);
    let fixture = Router::new().route(
        &path,
        get(|headers: HeaderMap| async move {
            assert_eq!(headers.get(header::RANGE).unwrap(), "bytes=3-5");
            (
                StatusCode::PARTIAL_CONTENT,
                [(header::CONTENT_RANGE, "bytes 3-5/8")],
                "def",
            )
        }),
    );
    let upstream = tokio::spawn(async move {
        axum::serve(source, fixture).await.unwrap();
    });
    let hardware = Arc::new(Receiver::default());
    let api = Router::new()
        .route("/server-info", get(|| async { "<plist><dict><key>deviceid</key><string>QA</string></dict></plist>" }))
        .route("/play", post(play))
        .route("/playback-info", get(|State(s): State<Arc<Receiver>>| async move {
            format!("<plist><dict><key>duration</key><real>120</real><key>position</key><real>{}</real><key>rate</key><real>{}</real></dict></plist>",
                s.position.load(Ordering::Acquire), usize::from(!s.paused.load(Ordering::Acquire)))
        }))
        .route("/rate", post(|State(s): State<Arc<Receiver>>, req: Request| async move {
            s.paused.store(req.uri().query() == Some("value=0"), Ordering::Release);
            StatusCode::OK
        }))
        .route("/scrub", post(|State(s): State<Arc<Receiver>>, req: Request| async move {
            assert_eq!(req.uri().query(), Some("position=40.000"));
            s.position.store(40, Ordering::Release);
            StatusCode::OK
        }))
        .route("/stop", post(|State(s): State<Arc<Receiver>>| async move {
            s.stopped.fetch_add(1, Ordering::AcqRel);
            StatusCode::OK
        })).with_state(hardware.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = protocol::receiver(&listener.local_addr()?.to_string()).unwrap();
    let tv = tokio::spawn(async move {
        axum::serve(listener, api).await.unwrap();
    });
    let (cmd, input) = async_channel::unbounded_channel();
    let (out, mut event) = async_channel::unbounded_channel();
    let cancel = CancellationToken::new();
    let worker = tokio::spawn(transmit(
        url,
        address,
        0.,
        cancel.clone(),
        input,
        move |n| {
            let _ = out.send(n);
        },
    ));
    tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(notice) = event.recv().await {
            if matches!(notice, Notice::Reading) {
                cmd.send(Control::Pause(true)).unwrap();
                cmd.send(Control::Seek(40_000)).unwrap();
            }
            if matches!(
                notice,
                Notice::Status(PlaybackStatus {
                    state: PlayState::Paused,
                    time_ms: 40_000,
                    ..
                })
            ) {
                return;
            }
        }
        panic!("session ended before the receiver confirmed the controls");
    })
    .await?;
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), worker).await???;
    assert_eq!(hardware.stopped.load(Ordering::Acquire), 1);
    let grant = hardware.url.lock().unwrap().clone();
    let client = reqwest::Client::builder().no_proxy().build()?;
    if let Ok(response) = client.get(grant).send().await {
        assert!(!response.status().is_success());
    }
    upstream.abort();
    tv.abort();
    Ok(())
}

#[test]
fn address_requires_an_explicit_local_ipv4_receiver() {
    assert_eq!(protocol::receiver("192.168.1.15").unwrap().port(), 7000);
    assert_eq!(protocol::receiver("10.0.0.2:8192").unwrap().port(), 8192);
    for text in [
        "https://example.com",
        "8.8.8.8:7000",
        "0.0.0.0",
        "224.0.0.251",
        "127.0.0.1:0",
    ] {
        assert!(protocol::receiver(text).is_none());
    }
}

#[test]
fn a_receiver_port_can_be_pasted_separately_and_bad_replacements_preserve_the_address() {
    let ctx = egui::Context::default();
    let id = egui::Id::new("receiver");
    let mut address = "192.168.1.20:".to_owned();
    let frame = |address: &mut String, events| {
        let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::field_input::structured(ui, id, address, 21, receiver_fragment, |ui, edit| ui.add(edit));
            });
        });
    };
    frame(&mut address, vec![]);
    ctx.memory_mut(|m| m.request_focus(id));
    let end = address.len();
    crate::field_input::select_chars(&ctx, id, end..end);
    frame(&mut address, vec![egui::Event::Paste("7000".into())]);
    assert_eq!(address, "192.168.1.20:7000");
    assert_eq!(protocol::receiver(&address).unwrap().port(), 7000);
    crate::field_input::select_chars(&ctx, id, end..end + 4);
    for bad in ["65536", "80:90", "81\n", "192.168.1.22", "tv.local"] {
        frame(&mut address, vec![egui::Event::Paste(bad.into())]);
        assert_eq!(address, "192.168.1.20:7000");
    }
    frame(&mut address, vec![egui::Event::Paste("65535".into())]);
    assert_eq!(protocol::receiver(&address).unwrap().port(), 65535);
    crate::field_input::select_chars(&ctx, id, 0..end + 5);
    frame(&mut address, vec![egui::Event::Paste("10.0.0.8".into())]);
    assert_eq!(protocol::receiver(&address).unwrap().to_string(), "10.0.0.8:7000");
}

#[tokio::test]
async fn protected_receiver_is_rejected_before_a_media_source_is_opened() -> Result<()> {
    let tv = TcpListener::bind("127.0.0.1:0").await?;
    let address = protocol::receiver(&tv.local_addr()?.to_string()).unwrap();
    let api = Router::new().route("/server-info", get(|| async { StatusCode::UNAUTHORIZED }));
    let server = tokio::spawn(async move {
        axum::serve(tv, api).await.unwrap();
    });
    let (_commands, inbox) = async_channel::unbounded_channel();
    // A validated source would be needed if the sender proceeded to create a relay.
    let result = transmit(
        "invalid".into(),
        address,
        0.,
        CancellationToken::new(),
        inbox,
        |_| {},
    )
    .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "El receptor AirPlay requiere autenticación o emparejamiento."
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn rejecting_play_never_stops_the_receivers_existing_media() -> Result<()> {
    let tv = TcpListener::bind("127.0.0.1:0").await?;
    let address = protocol::receiver(&tv.local_addr()?.to_string()).unwrap();
    let stopped = Arc::new(AtomicUsize::new(0));
    let count = stopped.clone();
    let api = Router::new()
        .route(
            "/server-info",
            get(|| async { "<plist><dict></dict></plist>" }),
        )
        .route("/play", post(|| async { StatusCode::FORBIDDEN }))
        .route(
            "/stop",
            post(move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }),
        );
    let server = tokio::spawn(async move {
        axum::serve(tv, api).await.unwrap();
    });
    let (_commands, inbox) = async_channel::unbounded_channel();
    let source = format!("http://127.0.0.1:1/media/{}", uuid::Uuid::new_v4());
    let error = transmit(source, address, 0., CancellationToken::new(), inbox, |_| {})
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "El receptor AirPlay requiere autenticación o emparejamiento."
    );
    assert_eq!(stopped.load(Ordering::SeqCst), 0);
    server.abort();
    Ok(())
}
