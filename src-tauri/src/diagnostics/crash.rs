//! A crash can offer a report on the next run. Only a user's explicit Send
//! reaches the network. No report queue, machine identifier or log attachment.

use super::{ACTIVE, PANIC_PENDING, SESSION_OPEN};
use std::{
    fs::File,
    io::{self, Write},
    panic::Location,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ENDPOINT: &str = "https://metrics.rusttorrent.com/crashes/v1/reports";
const AGENT: &str = "RustTorrent-Crash/1";
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(10);
const READY: u8 = 0;
const SENDING: u8 = 1;
const SENT: u8 = 2;

/// Time is local to the private marker. Only a coarse duration leaves the app.
pub(super) fn arm(file: &mut File) -> io::Result<()> {
    let start = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    writeln!(file, "rt1 {} {}", env!("CARGO_PKG_VERSION"), start.as_secs())?;
    file.sync_data()
}

/// Never hash the build machine's absolute path. Only compile-time locations
/// inside the two project source trees have a stable site across checkouts.
fn source(file: &str) -> Option<(&'static str, &'static str, &str)> {
    for root in ["vendor/librqbit/src/", "vendor\\librqbit\\src\\"] {
        if let Some((_, suffix)) = file.rsplit_once(root) {
            return Some(("engine", "librqbit/", suffix));
        }
    }
    let suffix = file.rsplit_once("src-tauri/src/").or_else(|| file.rsplit_once("src-tauri\\src\\"))
        .map(|(_, suffix)| suffix)
        .or_else(|| file.strip_prefix("src/"))
        .or_else(|| file.strip_prefix("src\\"))?;
    let module = suffix.split(['/', '\\', '.']).next()?;
    let component = match module {
        "engine" | "folders" | "bandwidth" | "space_wait" => "engine",
        "watch" | "player" | "stream" => "player",
        "library_ui" | "windows_tray" | "windows_session" | "notices" => "library",
        "updates" | "update_handoff" | "update_recovery" => "updater",
        "startup" | "windows_startup" => "startup",
        _ => "other",
    };
    Some((component, "desktop/", suffix))
}

// FNV-1a over normalized public source, a separator, line and column (u32 LE).
// This is a grouping label for a particular build, never a device fingerprint.
fn site(file: &str, line: u32, column: u32) -> Option<(&'static str, u64)> {
    let (area, prefix, suffix) = source(file)?;
    if !suffix.ends_with(".rs") || suffix.split(['/', '\\']).any(|s| matches!(s, "" | "." | "..")) {
        return None;
    }
    let bytes = prefix.bytes().chain(suffix.bytes().map(|b| if b == b'\\' { b'/' } else { b }))
        .chain([0]).chain(line.to_le_bytes()).chain(column.to_le_bytes());
    let code = bytes.fold(0xcbf29ce484222325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    Some((area, code))
}

pub(super) fn write_site(file: &mut File, location: Option<&Location<'_>>) -> io::Result<()> {
    // No panic payload, backtrace, thread name or dynamic string is inspected.
    match location.and_then(|p| site(p.file(), p.line(), p.column())) {
        Some((area, code)) => writeln!(file, "{area} {code:016x}"),
        None => file.write_all(b"unknown unknown\n"),
    }
}

#[derive(Clone, serde::Serialize)]
struct Payload {
    schema: u8,
    reference: String,
    version: String,
    platform: &'static str,
    kind: &'static str,
    component: &'static str,
    uptime: &'static str,
    site: String,
}

#[derive(Clone)]
pub(crate) struct Report {
    payload: Payload,
    recorded: SystemTime,
    state: Arc<AtomicU8>,
}

pub(crate) fn take_pending() -> Option<Report> {
    let store = ACTIVE.lock().ok()?.upgrade()?;
    let mut recorder = store.lock().ok()?;
    recorder.pending.take().filter(Report::is_fresh)
}

fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("windows", "aarch64") => Some("windows-aarch64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        _ => None,
    }
}

fn fresh(recorded: SystemTime, now: SystemTime) -> bool {
    now.duration_since(recorded).is_ok_and(|age| age <= MAX_AGE)
}

fn version_ok(version: &str) -> bool {
    version.split('.').count() == 3 && version.split('.').all(|part| {
        (1..=8).contains(&part.len()) && (part == "0" || !part.starts_with('0'))
            && part.bytes().all(|b| b.is_ascii_digit())
    })
}

fn category(value: &str) -> Option<&'static str> {
    ["engine", "player", "library", "updater", "startup", "other", "unknown"]
        .into_iter().find(|c| *c == value)
}

fn duration_bucket(seconds: u64) -> &'static str {
    match seconds {
        0..60 => "under_1m",
        60..600 => "1m_to_10m",
        600..3600 => "10m_to_1h",
        _ => "over_1h",
    }
}

/// Older releases only left a generic session marker. Power loss, Task
/// Manager, a forced shutdown or a failed update alone cannot trigger a prompt.
pub(super) fn recover(bytes: &[u8], recorded: SystemTime, now: SystemTime) -> Option<Report> {
    if bytes.len() > 128 || !fresh(recorded, now) {
        return None;
    }
    let (panic, rest) = if let Some(rest) = bytes.strip_prefix(PANIC_PENDING) {
        (true, rest)
    } else {
        (false, bytes.strip_prefix(SESSION_OPEN)?)
    };
    let text = std::str::from_utf8(rest).ok()?.strip_prefix("rt1 ")?;
    let (header, event) = text.split_once('\n')?;
    let (version, start) = header.split_once(' ')?;
    if start.is_empty() || !start.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let elapsed = recorded.duration_since(UNIX_EPOCH).ok()?.as_secs().checked_sub(start.parse().ok()?)?;
    let (kind, component, site) = if panic {
        let detail = event.strip_suffix("native_exception\n").unwrap_or(event).strip_suffix('\n')?;
        let (area, code) = detail.split_once(' ')?;
        ("panic", area, code)
    } else if event == "native_exception\n" {
        ("native_exception", "unknown", "unknown")
    } else {
        return None;
    };
    validated(version, kind, component, site, duration_bucket(elapsed), recorded)
}

/// Consume a local review that never reached the screen. The file's own
/// modification time is irrelevant, even across many tray-only sessions.
pub(super) fn deferred(bytes: &[u8], now: SystemTime) -> Option<Report> {
    if bytes.len() > 128 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?.strip_suffix('\n')?;
    let mut fields = text.strip_prefix("review1 ")?.split(' ');
    let stamp = fields.next()?;
    if !stamp.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let recorded = UNIX_EPOCH.checked_add(Duration::from_nanos(stamp.parse().ok()?))?;
    if !fresh(recorded, now) { return None; }
    let report = validated(
        fields.next()?, fields.next()?, fields.next()?, fields.next()?, fields.next()?, recorded,
    )?;
    fields.next().is_none().then_some(report)
}

fn validated(
    version: &str, kind: &str, component: &str, site: &str, uptime: &str, recorded: SystemTime,
) -> Option<Report> {
    if !version_ok(version) || (site != "unknown"
        && (site.len() != 16 || !site.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))))
    {
        return None;
    }
    let kind = match kind {
        "panic" => "panic",
        "native_exception" if component == "unknown" && site == "unknown" => "native_exception",
        _ => return None,
    };
    let uptime = ["under_1m", "1m_to_10m", "10m_to_1h", "over_1h"].into_iter().find(|s| *s == uptime)?;
    Some(Report {
        payload: Payload {
            schema: 1,
            reference: uuid::Uuid::new_v4().to_string(),
            version: version.to_owned(),
            platform: platform()?,
            kind,
            component: category(component)?,
            uptime,
            site: site.to_owned(),
        },
        recorded,
        state: Arc::new(AtomicU8::new(READY)),
    })
}

impl Report {
    pub(crate) fn is_fresh(&self) -> bool { fresh(self.recorded, SystemTime::now()) }

    /// Persist only validated fields of an unseen review. No report reference,
    /// network state, session start time, or original marker bytes are stored.
    pub(super) fn defer(&self, file: &mut File) -> io::Result<()> {
        let stamp = self.recorded.duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_nanos();
        writeln!(file, "review1 {stamp} {} {} {} {} {}",
            self.version(), self.kind(), self.component(), self.site(), self.uptime())?;
        file.sync_data()
    }

    pub(crate) fn reference(&self) -> &str { &self.payload.reference }
    pub(crate) fn version(&self) -> &str { &self.payload.version }
    pub(crate) fn platform(&self) -> &str { self.payload.platform }
    pub(crate) fn kind(&self) -> &str { self.payload.kind }
    pub(crate) fn component(&self) -> &str { self.payload.component }
    pub(crate) fn uptime(&self) -> &str { self.payload.uptime }
    pub(crate) fn site(&self) -> &str { &self.payload.site }

    pub(crate) async fn submit(&self) -> Result<(), ()> {
        self.submit_once(|| async {
            let client = reqwest::Client::builder()
                .https_only(true)
                .no_proxy()
                .referer(false)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .user_agent(AGENT)
                .connect_timeout(Duration::from_secs(4))
                .timeout(TIMEOUT)
                .build().map_err(|_| ())?;
            let response = client.post(ENDPOINT).json(&self.payload).send().await.map_err(|_| ())?;
            (response.status() == reqwest::StatusCode::NO_CONTENT).then_some(()).ok_or(())
        }).await
    }

    async fn submit_once<F: Future<Output = Result<(), ()>>>(&self, transmit: impl FnOnce() -> F) -> Result<(), ()> {
        if !self.is_fresh() { return Err(()); }
        match self.state.compare_exchange(READY, SENDING, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {}
            Err(SENT) => return Ok(()),
            Err(_) => return Err(()),
        }
        // A cancelled or failed operation can only be retried by another
        // explicit Send. All retries have the same idempotency reference.
        struct Attempt<'a>(&'a AtomicU8);
        impl Drop for Attempt<'_> {
            fn drop(&mut self) {
                let _ = self.0.compare_exchange(SENDING, READY, Ordering::AcqRel, Ordering::Acquire);
            }
        }
        let _attempt = Attempt(&self.state);
        tokio::time::timeout(TIMEOUT, transmit()).await.map_err(|_| ())??;
        self.state.store(SENT, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn fixture() -> Report {
    let now = SystemTime::now();
    let start = now.duration_since(UNIX_EPOCH).unwrap().as_secs() - 94;
    let marker = format!("panic_report\nrt1 0.212.0 {start}\nengine 5badce005badce00\n");
    recover(marker.as_bytes(), now, now).unwrap()
}

#[cfg(test)]
mod tests;
