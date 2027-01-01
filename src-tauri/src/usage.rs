use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{Client, StatusCode, Url};
use tokio::{runtime::Handle, sync::watch};

const CONSENT: &str = "usage-consent.json";
const WINDOWS_ORIGIN: &str = "https://metrics.rusttorrent.com/";
const LAST_QUARTER: &str = "usage-last-quarter.json";
const QUARTER_SECONDS: u64 = 15 * 60;
const READY: &str = "/metrics/v1/ready.txt";
const OPEN: &str = "/metrics/v1/open.txt";
const ACTIVE_DAY: &str = "/metrics/v1/active-day.txt";
const ACTIVE_QUARTER: &str = "/metrics/v1/active-quarter.txt";
const USER_AGENT: &str = "RustTorrent-Usage/1";
const PROBE_DELAY: Duration = Duration::from_secs(QUARTER_SECONDS);

fn parse_origin(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn configured_origin(custom: Option<&str>, windows_release: bool, isolated: bool) -> Option<Url> {
    if isolated {
        return None;
    }
    match custom {
        Some(value) => parse_origin(value),
        None if windows_release => parse_origin(WINDOWS_ORIGIN),
        None => None,
    }
}

fn official_windows_release() -> bool {
    cfg!(all(windows, not(debug_assertions)))
        && option_env!("RUSTTORRENT_UPDATE_URL").is_none()
        && option_env!("RUSTTORRENT_UPDATE_KEY").is_none()
}

fn isolated_environment(present: impl Fn(&str) -> bool) -> bool {
    ["RUSTTORRENT_DATA_DIR", "RUSTTORRENT_DISABLE_USAGE", "RUSTTORRENT_QA", "CI"]
        .into_iter().any(present)
}

pub(crate) fn origin() -> Option<&'static Url> {
    static ORIGIN: LazyLock<Option<Url>> = LazyLock::new(|| {
        // No probe or activity request from test binaries, automation or isolated profiles.
        let isolated = cfg!(test) || isolated_environment(|name| std::env::var_os(name).is_some());
        configured_origin(option_env!("RUSTTORRENT_USAGE_ORIGIN"), official_windows_release(), isolated)
    });
    ORIGIN.as_ref()
}

pub(crate) fn enabled_for_new_profiles() -> bool {
    official_windows_release() && origin().is_some_and(|url| url.as_str() == WINDOWS_ORIGIN)
}

// Keep the default distinct from the explicit opt-in string. Older clients
// will ignore this record. All versions interpret a saved null as disabled.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDefault {
    default_for: String,
}

#[cfg(any(windows, test))]
fn initialize_default(dir: &Path, enabled: bool) -> anyhow::Result<()> {
    // Never replace an existing choice. A missing or incomplete record is off.
    let file = fs::File::create_new(dir.join(CONSENT))?;
    let initial = enabled.then(|| ProfileDefault { default_for: WINDOWS_ORIGIN.to_owned() });
    serde_json::to_writer(&file, &initial)?;
    Ok(())
}

#[cfg(windows)]
const INSTALL_KEY: &str = r"Software\RustTorrent\Desktop\UserInstall";
#[cfg(windows)]
const INITIAL_USAGE: &str = "InitialUsage";

#[cfg(windows)]
fn installer_choice(value: io::Result<winreg::RegValue>) -> bool {
    match value {
        // Installers through 0.200.0 had no usage setting.
        Err(error) => error.kind() == io::ErrorKind::NotFound,
        // Require the exact, terminated REG_SZ. Reject expandable strings,
        // truncated values, trailing bytes and everything except "enabled".
        Ok(raw) => raw.vtype == winreg::enums::REG_SZ
            && raw.bytes.iter().copied().eq("enabled\0".encode_utf16().flat_map(u16::to_le_bytes)),
    }
}

#[cfg(windows)]
fn initialize_from_installer(dir: &Path, user: &winreg::RegKey) -> anyhow::Result<()> {
    let value = user.open_subkey_with_flags(INSTALL_KEY, winreg::enums::KEY_QUERY_VALUE)
        .and_then(|key| key.get_raw_value(INITIAL_USAGE));
    initialize_default(dir, installer_choice(value))
}

#[cfg(windows)]
pub(crate) fn initialize_new_profile(dir: &Path) {
    if enabled_for_new_profiles() {
        // Only the owner of a fresh profile reads the installer preference.
        // Later launches and Diagnostics always use the saved profile choice.
        let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let _ = initialize_from_installer(dir, &user);
    }
}

pub(crate) fn consent(dir: &Path) -> bool {
    consent_for(dir, origin())
}

fn consent_for(dir: &Path, destination: Option<&Url>) -> bool {
    saved_preference(dir, destination, enabled_for_new_profiles())
}

fn saved_preference(dir: &Path, destination: Option<&Url>, allow_default: bool) -> bool {
    let Some(destination) = destination else { return false };
    let Ok(bytes) = fs::read(dir.join(CONSENT)) else { return false };
    if let Ok(saved) = serde_json::from_slice::<String>(&bytes) {
        return saved == destination.as_str();
    }
    // Legacy booleans, opt-outs, malformed files and other destinations stay off.
    allow_default && destination.as_str() == WINDOWS_ORIGIN
        && serde_json::from_slice::<ProfileDefault>(&bytes)
            .is_ok_and(|saved| saved.default_for == destination.as_str())
}

pub(crate) fn save_consent(dir: &Path, enabled: bool) -> anyhow::Result<()> {
    save_consent_for(dir, enabled, origin())
}

fn save_consent_for(dir: &Path, enabled: bool, destination: Option<&Url>) -> anyhow::Result<()> {
    anyhow::ensure!(!enabled || destination.is_some(), "Esta compilación no tiene un servidor de estadísticas configurado.");
    let recipient = destination.filter(|_| enabled).map(Url::as_str);
    crate::folders::write_json(&dir.join(CONSENT), &recipient)
}

pub(crate) fn start(profile: &Path, runtime: &Handle) -> Option<watch::Sender<bool>> {
    let origin = origin()?.clone();
    let (tx, rx) = watch::channel(consent(profile));
    runtime.spawn(run(profile.to_owned(), origin, rx, PROBE_DELAY));
    Some(tx)
}

async fn run(
    profile: PathBuf,
    origin: Url,
    mut consent: watch::Receiver<bool>,
    probe_delay: Duration,
) {
    let mut opened = false;
    loop {
        let enabled = *consent.borrow_and_update();
        if enabled {
            tokio::select! {
                biased;
                changed = consent.changed() => {
                    if changed.is_err() { return }
                    continue;
                }
                _ = report(&profile, &origin, &mut opened, probe_delay) => {}
            }
        }
        if consent.changed().await.is_err() {
            return;
        }
    }
}

fn resource(origin: &Url, path: &str) -> Url {
    let mut url = origin.clone();
    url.set_path(path);
    url
}

async fn ready(client: &Client, origin: &Url) -> Result<bool, reqwest::Error> {
    let mut response = client.get(resource(origin, READY)).send().await?;
    if response.status() != StatusCode::OK {
        return Ok(false);
    }
    let mut marker = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if marker.len() + chunk.len() > 32 {
            return Ok(false);
        }
        marker.extend_from_slice(&chunk);
    }
    Ok(matches!(
        marker.as_slice(),
        b"rusttorrent-metrics-v1" | b"rusttorrent-metrics-v1\n" | b"rusttorrent-metrics-v1\r\n"
    ))
}

// The primary process holds the profile's session lock. Reserve a bucket on disk before
// sending so a failed response, a restart or a toggle cannot double-count the profile.
fn reserve(profile: &Path, quarter: u64) -> anyhow::Result<Option<bool>> {
    let path = profile.join(LAST_QUARTER);
    let previous: Option<u64> = match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => Some(value),
            Err(_) => {
                // Activity for the current bucket is unknown. Resume next quarter.
                crate::folders::write_json(&path, &quarter)?;
                return Ok(None);
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    if previous.is_some_and(|last| last >= quarter) {
        return Ok(None);
    }
    crate::folders::write_json(&path, &quarter)?;
    let new_day = previous.is_none_or(|last| last / 96 < quarter / 96);
    Ok(Some(new_day))
}

async fn report(
    profile: &Path,
    origin: &Url,
    opened: &mut bool,
    probe_delay: Duration,
) -> Option<()> {
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let mut backoff = probe_delay;
    let max_delay = probe_delay * 4;
    loop {
        match ready(&client, origin).await {
            Ok(true) => break,
            Ok(false) => backoff = max_delay,
            Err(_) => {}
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(max_delay);
    }
    let send = |path| client.get(resource(origin, path)).send();
    if !*opened {
        *opened = true;
        let _ = send(OPEN).await;
    }
    let mut attempted = None;
    loop {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let quarter = now / QUARTER_SECONDS;
        if attempted != Some(quarter) {
            attempted = Some(quarter);
            if let Ok(Some(first_today)) = reserve(profile, quarter) {
                if first_today {
                    let _ = send(ACTIVE_DAY).await;
                }
                let _ = send(ACTIVE_QUARTER).await;
            }
        }
        // Recheck the wall clock after sleep or a clock adjustment. Never replay past buckets.
        tokio::time::sleep(Duration::from_secs(
            (QUARTER_SECONDS - now % QUARTER_SECONDS).min(60),
        ))
        .await;
    }
}

#[cfg(test)]
mod tests;
