use crate::player::{PlayState, PlaybackStatus};
use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use reqwest::{Client, Method, Response, StatusCode};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};
use uuid::Uuid;

pub(super) fn receiver(text: &str) -> Option<SocketAddrV4> {
    let value = text.trim();
    let address = value.parse::<SocketAddrV4>().ok().or_else(|| {
        value
            .parse::<Ipv4Addr>()
            .ok()
            .map(|ip| SocketAddrV4::new(ip, 7000))
    })?;
    let ip = address.ip();
    (address.port() != 0 && (ip.is_private() || ip.is_link_local() || ip.is_loopback()))
        .then_some(address)
}

pub(super) struct Remote {
    address: SocketAddrV4,
    session: Uuid,
    client: Client,
}

impl Remote {
    pub fn new(address: SocketAddrV4) -> Result<Self> {
        Ok(Self {
            address,
            session: Uuid::new_v4(),
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(3))
                .build()?,
        })
    }

    async fn request(&self, method: Method, path: &str, body: Option<String>) -> Result<Response> {
        let mut req = self
            .client
            .request(method, format!("http://{}{path}", self.address))
            .header("X-Apple-Session-ID", self.session.to_string())
            .header(
                "User-Agent",
                concat!("RustTorrent/", env!("CARGO_PKG_VERSION")),
            );
        if let Some(body) = body {
            req = req.header("Content-Type", "text/parameters").body(body);
        }
        let response = req
            .send()
            .await
            .context("El receptor AirPlay no responde.")?;
        if matches!(response.status().as_u16(), 401 | 403 | 470) {
            bail!("El receptor AirPlay requiere autenticación o emparejamiento.");
        }
        Ok(response)
    }

    pub async fn play(&self, url: &str, fraction: f64) -> Result<()> {
        let body = format!(
            "Content-Location: {url}\nStart-Position: {:.6}\n",
            fraction.clamp(0., 1.)
        );
        let response = self.request(Method::POST, "/play", Some(body)).await?;
        ensure!(
            response.status().is_success(),
            "El receptor no admite la reproducción por URL de AirPlay."
        );
        Ok(())
    }

    pub async fn probe(&self) -> Result<()> {
        // Check the user-selected endpoint before exposing the file on the LAN.
        // Legacy receivers may implement either of these read-only endpoints.
        for path in ["/server-info", "/playback-info"] {
            let response = self.request(Method::GET, path, None).await?;
            if response.status().is_success() {
                let info = limited_bytes(response).await?;
                if info.starts_with(b"bplist00")
                    || (info.windows(6).any(|s| s == b"<plist")
                        && info.windows(5).any(|s| s == b"<dict"))
                {
                    return Ok(());
                }
            }
        }
        bail!("El receptor no admite la reproducción por URL de AirPlay.")
    }

    pub async fn post(&self, path: &str) -> Result<()> {
        let response = self
            .request(Method::POST, path, Some(String::new()))
            .await?;
        ensure!(
            response.status().is_success(),
            "El receptor AirPlay rechazó el control de reproducción."
        );
        Ok(())
    }

    pub async fn stop(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(1), self.post("/stop")).await;
    }

    pub async fn status(&self, paused: bool) -> Result<Option<PlaybackStatus>> {
        let response = self.request(Method::GET, "/playback-info", None).await?;
        if response.status().is_success() {
            let body = limited_bytes(response).await?;
            if let Ok(xml) = std::str::from_utf8(&body)
                && let Some(status) = plist_status(xml)
            {
                return Ok(Some(status));
            }
        }
        // Some URL receivers implement the original text position endpoint only.
        let scrub = self.request(Method::GET, "/scrub", None).await?;
        if scrub.status() == StatusCode::METHOD_NOT_ALLOWED {
            return Ok(None);
        }
        ensure!(
            scrub.status().is_success(),
            "El receptor no ofrece el estado de reproducción de AirPlay."
        );
        let body = limited_bytes(scrub).await?;
        let body = std::str::from_utf8(&body)
            .context("El receptor envió un estado AirPlay no compatible.")?;
        let mut length = 0;
        let mut at = 0;
        for line in body.lines() {
            if let Some((key, raw)) = line.split_once(':') {
                match key.trim() {
                    "duration" => length = millis(raw),
                    "position" => at = millis(raw),
                    _ => {}
                }
            }
        }
        Ok(status(length, at, paused))
    }
}

async fn limited_bytes(mut response: Response) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            buffer.len().saturating_add(chunk.len()) <= 64 * 1024,
            "Respuesta de AirPlay demasiado grande."
        );
        buffer.extend_from_slice(&chunk);
    }
    Ok(buffer)
}

fn millis(raw: &str) -> i64 {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.)
        .map_or(0, |secs| (secs * 1000.) as i64)
}

fn status(length: i64, at: i64, paused: bool) -> Option<PlaybackStatus> {
    (length > 0).then_some(PlaybackStatus {
        state: if paused {
            PlayState::Paused
        } else {
            PlayState::Playing
        },
        time_ms: at.min(length),
        length_ms: length,
        seekable: true,
    })
}

fn plist_status(xml: &str) -> Option<PlaybackStatus> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let (mut depth, mut length, mut at, mut rate) = (0usize, 0, 0, None);
    let mut key = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) if e.name().as_ref() == b"dict" => depth += 1,
            Event::End(e) if e.name().as_ref() == b"dict" => depth = depth.checked_sub(1)?,
            Event::Start(e) if depth == 1 && e.name().as_ref() == b"key" => {
                key = reader.read_text(e.name()).ok()?.decode().ok()?.into_owned();
            }
            Event::Start(e) if depth == 1 && matches!(e.name().as_ref(), b"real" | b"integer") => {
                let raw = reader.read_text(e.name()).ok()?;
                let raw = raw.decode().ok()?;
                match key.as_str() {
                    "duration" => length = millis(&raw),
                    "position" => at = millis(&raw),
                    "rate" => rate = raw.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
                    _ => {}
                }
                key.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    status(length, at, rate? == 0.)
}
