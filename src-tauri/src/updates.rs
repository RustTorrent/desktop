use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature, StreamVerifier};
use semver::Version;
use serde::Deserialize;

pub(crate) mod catalogue;
pub(crate) mod storage;
#[cfg(windows)]
mod resume;
#[cfg(windows)]
pub(crate) mod guard;
#[cfg(all(windows, test))]
mod installer_qa;

#[cfg(windows)]
pub(crate) use guard::open_package_reader;

const WINDOWS_FEED: &str = "https://updates.rusttorrent.com/latest.json";
const UNVERIFIED: &str = "No se pudo verificar el instalador. Vuelve a buscar actualizaciones.";
const NETWORK: &str = "No se pudo descargar la actualización. Comprueba la conexión y vuelve a intentarlo.";

struct Channel {
    endpoint: url::Url,
    key: PublicKey,
}

impl Channel {
    fn parse(endpoint: &str, key: &str) -> Option<Self> {
        let endpoint = url::Url::parse(endpoint).ok()?;
        if endpoint.scheme() != "https" || endpoint.host().is_none()
            || !endpoint.username().is_empty() || endpoint.password().is_some()
            || endpoint.query().is_some() || endpoint.fragment().is_some()
        {
            return None;
        }
        let decoded = STANDARD.decode(key.trim()).ok()?;
        let key = PublicKey::decode(std::str::from_utf8(&decoded).ok()?).ok()?;
        Some(Self { endpoint, key })
    }
}

#[cfg(all(test, windows, not(debug_assertions)))]
#[test]
fn public_windows_release_checks_the_cloudflare_manifest_with_the_embedded_key() {
    if option_env!("RUSTTORRENT_UPDATE_URL").is_none() && option_env!("RUSTTORRENT_UPDATE_KEY").is_none() {
        let channel = CHANNEL.as_ref().expect("Windows release update channel");
        assert_eq!(channel.endpoint.as_str(), "https://updates.rusttorrent.com/latest.json");
    }
}

static CHANNEL: LazyLock<Option<Channel>> = LazyLock::new(|| {
    match (option_env!("RUSTTORRENT_UPDATE_URL"), option_env!("RUSTTORRENT_UPDATE_KEY")) {
        (Some(url), Some(key)) => Channel::parse(url, key),
        (None, None) if cfg!(all(windows, not(debug_assertions))) => {
            let key = STANDARD.encode(include_str!("../update.pub").as_bytes());
            Channel::parse(WINDOWS_FEED, &key)
        }
        // Never fall back to the public feed for a partially configured custom channel.
        _ => None,
    }
});
const LIMIT: u64 = 512 * 1024 * 1024;
static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Deserialize)]
struct Artifact {
    url: String,
    signature: String,
}
#[derive(Deserialize)]
struct Manifest {
    version: String,
    platforms: HashMap<String, Artifact>,
}

impl Manifest {
    fn upgrade_for(mut self, installed: &str, platform: &str) -> Result<Option<(String, Artifact)>> {
        let version = Version::parse(&self.version)?;
        if !version.cmp_precedence(&Version::parse(installed)?).is_gt() {
            return Ok(None);
        }
        // The publisher can withdraw a platform while leaving other installers available.
        Ok(self.platforms.remove(platform).map(|artifact| (self.version, artifact)))
    }
}

pub fn configured() -> bool {
    CHANNEL.is_some()
}

// Only the canonical GitHub release asset may be requested from the public channel.
// Its redirect targets have expiring query strings. Never expose them to the UI.
fn validate_release(version: &str, url: &str, signature: &Signature) -> Result<()> {
    let parsed = Version::parse(version)?;
    ensure!(parsed.pre.is_empty() && parsed.build.is_empty(), UNVERIFIED);
    let name = format!("RustTorrent-{version}-windows-x64.msi");
    let expected = format!("https://github.com/RustTorrent/desktop/releases/download/v{version}/{name}");
    ensure!(url == expected, UNVERIFIED);
    // These are structural checks. The whole file must still pass verify_stored.
    let field = |prefix: &str, value: &str| {
        signature.trusted_comment().split('\t')
            .filter_map(|s| s.strip_prefix(prefix)).eq([value])
    };
    ensure!(field("file:", &name) && field("version:", version), UNVERIFIED);
    Ok(())
}

fn allowed_redirect(official: bool, initial: &url::Url, target: &url::Url) -> bool {
    if target.scheme() != "https" || !target.username().is_empty()
        || target.password().is_some() || target.fragment().is_some()
    {
        return false;
    }
    if !official { return true; }
    initial.host_str() == Some("github.com") && target.port().is_none()
        && matches!(target.host_str(), Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com"))
}

fn client(channel: &Channel) -> Result<reqwest::Client> {
    let official = channel.endpoint.as_str() == WINDOWS_FEED;
    Ok(reqwest::Client::builder()
        .https_only(true)
        .referer(false)
        .retry(reqwest::retry::never())
        .read_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            let chain = attempt.previous();
            if chain.len() <= 5 && chain.first().is_some_and(|url| allowed_redirect(official, url, attempt.url())) {
                attempt.follow()
            } else {
                attempt.error(UNVERIFIED)
            }
        }))
        .connect_timeout(Duration::from_secs(12))
        .user_agent(concat!("RustTorrent/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

async fn latest(client: &reqwest::Client, channel: &Channel, installed: &str) -> Result<Option<(String, Artifact)>> {
    let response = client
        .get(channel.endpoint.clone())
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .timeout(Duration::from_secs(8))
        .send()
        .await?
        .error_for_status()?;
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        ensure!(
            body.len() + chunk.len() <= 512 * 1024,
            "El índice de versiones supera el tamaño permitido."
        );
        body.extend_from_slice(&chunk);
    }
    let manifest: Manifest = serde_json::from_slice(&body)?;
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let offer = manifest.upgrade_for(installed, &platform)?;
    if channel.endpoint.as_str() == WINDOWS_FEED && let Some((version, artifact)) = &offer {
        let text = STANDARD.decode(artifact.signature.trim())?;
        ensure!(text.len() <= 16 * 1024, UNVERIFIED);
        let signature = Signature::decode(std::str::from_utf8(&text)?)?;
        channel.key.verify_stream(&signature)?;
        validate_release(version, &artifact.url, &signature)?;
    }
    Ok(offer)
}

// Consume the authenticated offer once. In the normal automatic path the
// download can start without a second manifest round trip. Installation
// always makes its own independent request, even for a just-downloaded MSI.
struct Offer {
    checked: std::time::Instant,
    version: String,
    artifact: Artifact,
}

impl Offer {
    fn take(self, version: &str) -> Option<(String, Artifact)> {
        (self.version == version && self.checked.elapsed() < Duration::from_secs(30))
            .then_some((self.version, self.artifact))
    }
}

static OFFER: std::sync::Mutex<Option<Offer>> = std::sync::Mutex::new(None);

async fn check_signed(channel: &Channel) -> Result<Option<String>> {
    let result = latest(&client(channel)?, channel, env!("CARGO_PKG_VERSION")).await;
    let mut slot = OFFER.lock().unwrap_or_else(|e| e.into_inner());
    *slot = None;
    let Some((version, artifact)) = result? else { return Ok(None) };
    *slot = Some(Offer { checked: std::time::Instant::now(), version: version.clone(), artifact });
    Ok(Some(version))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Validation {
    Current,
    Changed,
    Unavailable,
}

impl Validation {
    fn compare(version: &str, signature: &str, fresh: Result<Option<(String, Artifact)>>) -> Self {
        match fresh {
            Ok(Some((offered, file))) if offered == version => {
                if file.signature.trim() == signature { Self::Current } else { Self::Changed }
            }
            Ok(_) => Self::Changed,
            Err(_) => Self::Unavailable,
        }
    }
}

#[cfg(windows)]
impl Package {
    pub(crate) fn validate_latest(&self) -> impl Future<Output = Validation> + Send + 'static + use<> {
        let version = self.version.clone();
        let signature = STANDARD.encode(self.signature_text.as_bytes());
        async move {
            let Some(channel) = CHANNEL.as_ref() else { return Validation::Unavailable };
            let Ok(client) = client(channel) else { return Validation::Unavailable };
            let fresh = latest(&client, channel, env!("CARGO_PKG_VERSION")).await;
            Validation::compare(&version, &signature, fresh)
        }
    }
}

#[derive(Debug)]
struct OfferChanged;

impl std::fmt::Display for OfferChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("La versión disponible ha cambiado.")
    }
}

impl std::error::Error for OfferChanged {}

pub(crate) fn offer_changed(error: &anyhow::Error) -> bool {
    error.is::<OfferChanged>()
}

#[derive(Default)]
pub(crate) struct Check {
    pub(crate) language: crate::i18n::Preference,
    pub(crate) catalogue: Option<Result<catalogue::Edition, catalogue::Failure>>,
    pub(crate) signed: Option<Result<Option<String>, ()>>,
}

impl Check {
    pub(crate) fn installable(&self) -> Option<&str> {
        self.signed.as_ref()?.as_ref().ok()?.as_deref()
    }
}

pub(crate) async fn check(language: crate::i18n::Preference) -> Check {
    let catalogue = async {
        if catalogue::available() {
            Some(catalogue::read(language).await)
        } else {
            None
        }
    };
    let signed = async {
        if let Some(channel) = CHANNEL.as_ref() {
            Some(check_signed(channel).await.map_err(|_| ()))
        } else {
            None
        }
    };
    // Release notes are optional. Bound their impact on automatic downloads
    // when only the independent catalogue server is slow.
    let notes = async {
        match tokio::time::timeout(Duration::from_secs(4), catalogue).await {
            Ok(value) => value,
            Err(_) => Some(Err(catalogue::Failure::Network)),
        }
    };
    let (catalogue, signed) = tokio::join!(notes, signed);
    Check { language, catalogue, signed }
}

fn verify_package(
    verifier: &mut StreamVerifier<'_>,
    signature: &Signature,
    release: &str,
    suffix: &str,
) -> Result<()> {
    verifier
        .finalize()
        .context("La firma del instalador no es válida.")?;
    let fields = signature.trusted_comment();
    let version = format!("version:{release}");
    ensure!(
        fields.split('\t').any(|field| field == version),
        "La firma no corresponde a esta versión."
    );
    ensure!(
        fields
            .split('\t')
            .filter_map(|field| field.strip_prefix("file:"))
            .any(|name| name.ends_with(suffix)),
        "La firma corresponde a un instalador de otra plataforma."
    );
    Ok(())
}

pub(crate) struct Package {
    pub(crate) version: String,
    // Drop the open handle before its staging owner tries to remove the file.
    file: std::fs::File,
    #[cfg(windows)]
    stage: guard::Stage,
    #[cfg(windows)]
    signature_text: String,
    #[cfg(target_os = "linux")]
    path: tempfile::TempPath,
    #[cfg(target_os = "linux")]
    image: std::path::PathBuf,
}

pub(crate) async fn download(version: &str, progress: &storage::Progress) -> Result<Package> {
    let _guard = INSTALL
        .try_lock()
        .context("Ya hay una actualización en curso.")?;
    let channel = CHANNEL.as_ref().context("No hay un canal de actualización configurado.")?;
    let cached = OFFER.lock().unwrap_or_else(|e| e.into_inner()).take()
        .and_then(|offer| offer.take(version));
    download_from(&client(channel)?, channel, env!("CARGO_PKG_VERSION"), version, progress, cached)
        .await.map_err(download_error)
}

#[cfg(windows)]
pub(crate) fn transient(error: &anyhow::Error) -> bool {
    resume::transient(error) || error.downcast_ref::<reqwest::Error>()
        .is_some_and(|e| !e.is_redirect() && (e.is_timeout() || e.is_body()))
}

fn download_error(error: anyhow::Error) -> anyhow::Error {
    #[cfg(windows)]
    if storage::space_message(&error).is_some() { return error; }
    // The UI and local log must not inherit a redirect URL, server response or path.
    if error.is::<reqwest::Error>() {
        return error.context(NETWORK);
    }
    #[cfg(windows)]
    if resume::transient(&error) { return error.context(NETWORK); }
    if error.is::<std::io::Error>() {
        return error.context("No se pudo preparar la actualización.");
    }
    error.context(UNVERIFIED)
}

async fn download_from(
    client: &reqwest::Client, channel: &Channel, installed: &str, version: &str, progress: &storage::Progress,
    cached: Option<(String, Artifact)>,
) -> Result<Package> {
    let (release, artifact) = match cached {
        Some(offer) => offer,
        None => latest(client, channel, installed).await?.ok_or(OfferChanged)?,
    };
    if release != version { return Err(OfferChanged.into()); }
    let signature_text = String::from_utf8(STANDARD.decode(artifact.signature.trim())?)?;
    let sig = Signature::decode(&signature_text)?;
    #[cfg(windows)]
    {
        ensure!(signature_text.len() <= SIGNATURE_LIMIT, "La firma supera el tamaño permitido.");
        // Reject an unsupported signing key or algorithm before downloading a potentially large MSI.
        channel.key.verify_stream(&sig)?;
    }
    #[cfg(target_os = "linux")]
    let mut verifier = channel.key.verify_stream(&sig)?;
    #[cfg(windows)]
    let (file, stage) = guard::Stage::create().map_err(storage::staging_error)?;
    #[cfg(target_os = "linux")]
    let image = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .context("Abre la AppImage instalada para actualizarla.")?;
    #[cfg(target_os = "linux")]
    let temporary =
        tempfile::NamedTempFile::new_in(image.parent().context("Ruta de AppImage no válida")?)?;
    #[cfg(target_os = "linux")]
    let (file, path) = temporary.into_parts();
    let mut package = Package {
        version: release,
        file,
        #[cfg(windows)]
        stage,
        #[cfg(windows)]
        signature_text,
        #[cfg(target_os = "linux")]
        path,
        #[cfg(target_os = "linux")]
        image,
    };
    #[cfg(target_os = "linux")]
    let response = client
        .get(artifact.url)
        .timeout(Duration::from_secs(600))
        .send()
        .await?
        .error_for_status()?;
    #[cfg(windows)]
    {
        let helper_bytes = std::env::current_exe()?.metadata()?.len();
        let available = || package.stage.package_path().parent().and_then(|dir| fs2::available_space(dir).ok());
        resume::fetch(client, &artifact.url, &mut package.file, available, helper_bytes, progress).await?;
    }
    #[cfg(target_os = "linux")]
    storage::write_body(response, &mut package.file, None, |chunk| { verifier.update(chunk); }, progress).await?;
    #[cfg(target_os = "linux")]
    verify_package(&mut verifier, &sig, &package.version, ".AppImage")?;
    package.file.sync_all().map_err(storage::staging_error)?;
    #[cfg(windows)]
    {
        drop(package.file);
        package.file = open_package_reader(package.stage.package_path())?;
        package.stage.check_identity(&package.file)?;
        let key = channel.key.clone();
        let installed = installed.to_owned();
        return tokio::task::spawn_blocking(move || {
            verify_stored(&mut package.file, &installed, &package.version, &package.signature_text, &key)?;
            Ok(package)
        }).await?;
    }
    #[cfg(target_os = "linux")]
    Ok(package)
}

#[cfg(windows)]
const SIGNATURE_LIMIT: usize = 16 * 1024;

#[cfg(windows)]
fn verify_stored(
    file: &mut std::fs::File,
    installed: &str,
    version: &str,
    signature_text: &str,
    key: &PublicKey,
) -> Result<()> {
    use std::io::{Read, Seek};

    ensure!(Version::parse(version)?.cmp_precedence(&Version::parse(installed)?).is_gt(),
        "Esta actualización no es posterior a la versión instalada.");
    let metadata = guard::regular_metadata(file)?;
    ensure!((1..=LIMIT).contains(&metadata.len()), "Tamaño de instalador no válido.");
    ensure!(signature_text.len() <= SIGNATURE_LIMIT, "La firma supera el tamaño permitido.");
    let signature = Signature::decode(signature_text)?;
    let mut verifier = key.verify_stream(&signature)?;
    file.rewind()?;
    let mut block = [0; 65536];
    let mut size = 0;
    loop {
        let read = file.read(&mut block)?;
        if read == 0 { break; }
        size += read as u64;
        ensure!(size <= metadata.len(), "El tamaño del instalador ha cambiado.");
        verifier.update(&block[..read]);
    }
    ensure!(size == metadata.len(), "El instalador está incompleto.");
    verify_package(&mut verifier, &signature, version, ".msi")?;
    file.rewind()?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn verify_handoff(file: &mut std::fs::File, version: &str, signature_text: &str) -> Result<()> {
    let channel = CHANNEL.as_ref().context("No hay un canal de actualización configurado.")?;
    verify_stored(file, env!("CARGO_PKG_VERSION"), version, signature_text, &channel.key)
}

impl Package {
    #[cfg(windows)]
    pub(crate) fn install(&mut self, hidden_in_tray: bool) -> Result<()> {
        crate::update_handoff::launch(&self.file, self.stage.package_path(), &self.version,
            &self.signature_text, hidden_in_tray)?;
        self.stage.handed_off();
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn install(self, _hidden_in_tray: bool) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        self.file
            .set_permissions(std::fs::Permissions::from_mode(0o755))?;
        self.path.persist(&self.image)?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[cfg(windows)]
    use std::io::Write;

    #[test]
    fn the_public_channel_accepts_only_its_release_and_download_service() -> Result<()> {
        let feed = url::Url::parse(WINDOWS_FEED)?;
        let github = url::Url::parse("https://github.com/RustTorrent/desktop/releases/download/v1.2.3/RustTorrent-1.2.3-windows-x64.msi")?;
        let asset = url::Url::parse("https://release-assets.githubusercontent.com/some/path?expiring=fixture")?;
        assert!(allowed_redirect(true, &github, &asset));
        assert!(!allowed_redirect(true, &feed, &asset));
        for bad in ["https://github.com/another/package", "https://release-assets.githubusercontent.com.invalid/",
                    "https://release-assets.githubusercontent.com:8080/", "https://user@objects.githubusercontent.com/",
                    "http://objects.githubusercontent.com/", "https://127.0.0.1/"] {
            assert!(!allowed_redirect(true, &github, &url::Url::parse(bad)?));
        }
        assert!(allowed_redirect(false, &feed, &url::Url::parse("https://mirror.example.org/a.msi")?));
        let demo = String::from_utf8(STANDARD.decode(SIGNATURE)?)?;
        let sig = Signature::decode(&demo)?;
        assert!(validate_release("1.2.3", github.as_str(), &sig).is_err());
        // Metadata can look correct before authentication. It never waives file verification.
        let label = demo.replace("RustTorrent-test.msi", "RustTorrent-1.2.3-windows-x64.msi");
        let sig = Signature::decode(&label)?;
        validate_release("1.2.3", github.as_str(), &sig)?;
        assert!(validate_release("1.2.3", asset.as_str(), &sig).is_err());
        assert!(validate_release("1.2.3", &format!("{github}?extra"), &sig).is_err());
        assert!(validate_release("1.2.4", github.as_str(), &sig).is_err());
        let verifier = PublicKey::decode(PUBLIC_KEY)?;
        let mut stream = verifier.verify_stream(&sig)?;
        stream.update(b"RustTorrent updater test");
        assert!(verify_package(&mut stream, &sig, "1.2.3", ".msi").is_err());
        Ok(())
    }

    const PUBLIC_KEY: &str = "untrusted comment: minisign public key: 7C28407A36FE967E\nRWR+lv42ekAofM3Je7T68JBxg+1pGJB9/oYFwozCjprP0n15IeLIlu4H\n";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSK2x2NDJla0FvZkxJYVMyZFJ4bklabTFyN0xWci9vVnp5UmNGL0w0MUg3Wkw3YXJyT1VXMk41VG5qZzlSMEIyZkFaMmdBWGlNQlBVWGRvOVYvV0tzVUpSMzZzSTkrbkEwPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MzM4NTkxCWZpbGU6UnVzdFRvcnJlbnQtdGVzdC5tc2kJdmVyc2lvbjoxLjIuMwpxd083ZnV5cm1SeHRaM2JhOWRBVUlvQk1vVHdub2ZVOG5KR3NQR2liU0RvaW9pb0xrQ3RFbEFmNHZLaWU1RkRtYW5RTVFaMTVjMGI5WkNFMzZMSjlBZz09Cg==";

    #[test]
    fn configured_channel_requires_a_public_key_and_a_credential_free_https_url() {
        let key = STANDARD.encode(PUBLIC_KEY);
        let url = "https://feed.example.test/stable/latest.json";
        assert!(Channel::parse(url, &key).is_some());
        assert!(Channel::parse(url, "wrong key").is_none());
        for url in ["http://feed.example.test/latest.json", "https://user:token@feed.example.test",
                    "https://feed.example.test/?token=example", "https://feed.example.test/#token", ""] {
            assert!(Channel::parse(url, &key).is_none());
        }
    }

    #[test]
    fn signed_manifest_ignores_build_metadata_when_selecting_an_upgrade() -> Result<()> {
        let manifest = || serde_json::from_str::<Manifest>(
            r#"{"version":"1.2.3+build.2","platforms":{"windows-x86_64":{"url":"https://example.invalid/test.msi","signature":"fixture"}}}"#,
        );
        assert!(manifest()?.upgrade_for("1.2.3+build.1", "windows-x86_64")?.is_none());
        assert!(manifest()?.upgrade_for("1.2.4", "windows-x86_64")?.is_none());
        assert!(manifest()?.upgrade_for("1.0.0", "linux-x86_64")?.is_none());
        let (version, _) = manifest()?.upgrade_for("1.2.3-rc.1", "windows-x86_64")?.unwrap();
        assert_eq!(version, "1.2.3+build.2");
        Ok(())
    }

    #[test]
    fn signed_update_authenticates_the_bytes_version_and_package_type() -> Result<()> {
        // Generated with the same signer as the release workflow, using a test-only key.
        let public = PublicKey::decode(PUBLIC_KEY)?;
        let signature = Signature::decode(std::str::from_utf8(&STANDARD.decode(SIGNATURE)?)?)?;
        let verify = |data: &[u8], version, suffix| -> Result<()> {
            let mut verifier = public.verify_stream(&signature)?;
            for block in data.chunks(7) {
                verifier.update(block);
            }
            verify_package(&mut verifier, &signature, version, suffix)
        };
        let data = b"RustTorrent updater test";
        verify(data, "1.2.3", ".msi")?;
        assert!(verify(b"RustTorrent updater tesT", "1.2.3", ".msi").is_err());
        assert!(verify(data, "9.0.0", ".msi").is_err());
        assert!(verify(data, "1.2.3", ".AppImage").is_err());
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) async fn signed_fixture(version: &str) -> Result<Package> {
        use axum::{Router, routing::get};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}", listener.local_addr()?);
        let index = serde_json::json!({"version":"1.2.3", "platforms": {
            "windows-x86_64": {"url":format!("{base}/package"), "signature":SIGNATURE}
        }}).to_string();
        let server = Router::new()
            .route("/latest.json", get(move || async move { index }))
            .route("/package", get(|| async { "RustTorrent updater test" }));
        let task = tokio::spawn(async move { axum::serve(listener, server).await });
        let channel = Channel {
            endpoint: url::Url::parse(&format!("{base}/latest.json"))?,
            key: PublicKey::decode(PUBLIC_KEY)?,
        };
        let client = reqwest::Client::builder().no_proxy().build()?;
        let result = download_from(&client, &channel, "1.0.0", version, &storage::Progress::default(), None).await;
        task.abort();
        result
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn verified_windows_update_waits_for_handoff_without_allowing_replacement() -> Result<()> {
        assert!(signed_fixture("1.2.2").await.is_err());
        let mut prepared = signed_fixture("1.2.3").await?;
        let path = prepared.stage.package_path().to_path_buf();
        let directory = path.parent().unwrap();
        assert_eq!(path.file_name().unwrap(), "package.msi");
        assert_eq!(std::fs::read(&path)?, b"RustTorrent updater test");
        assert!(std::fs::write(&path, "replacement").is_err());
        assert!(prepared.file.write_all(b"replacement").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(directory, directory.with_extension("moved")).is_err());
        drop(prepared);
        assert!(!directory.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cancelling_an_update_only_removes_its_own_file() -> Result<()> {
        let first = signed_fixture("1.2.3").await?;
        let second = signed_fixture("1.2.3").await?;
        let first_path = first.stage.package_path().to_owned();
        let directory = first_path.parent().unwrap();
        let sentinel = directory.join("other.txt");
        std::fs::write(&sentinel, "keep")?;
        assert_ne!(directory, second.stage.package_path().parent().unwrap());
        drop(first);
        assert!(!first_path.exists());
        assert_eq!(std::fs::read(&sentinel)?, b"keep");
        assert!(second.stage.package_path().exists());
        std::fs::remove_file(sentinel)?;
        std::fs::remove_dir(directory)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_refuses_a_replaced_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("package.msi");
        std::fs::write(&path, "first")?;
        let first = guard::FileId::read(&std::fs::File::open(&path)?)?;
        std::fs::rename(&path, directory.path().join("first.msi"))?;
        std::fs::write(&path, "replacement")?;
        assert!(guard::remove_if_same(&path, first).is_err());
        assert_eq!(std::fs::read(&path)?, b"replacement");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn staging_directory_is_exclusive_and_privately_secured_at_creation() -> Result<()> {
        let directory = guard::private_stage_directory()?;
        let result = (|| -> Result<()> {
            let file = crate::update_handoff::pin_stage(&directory)?;
            crate::diagnostics::privacy::verify_private_directory(&file)?;
            let parent = directory.parent().unwrap();
            let parents = crate::folders::pin_directories(parent, parent)?;
            let error = crate::diagnostics::privacy::create_new_private_directory(
                parents.last().unwrap(), &directory,
            ).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
            Ok(())
        })();
        std::fs::remove_dir(directory)?;
        result
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn handoff_rechecks_the_stored_bytes_version_and_installed_precedence() -> Result<()> {
        use std::io::{Seek, SeekFrom};

        let mut prepared = signed_fixture("1.2.3").await?;
        let key = PublicKey::decode(PUBLIC_KEY)?;
        let text = &prepared.signature_text;
        prepared.file.seek(SeekFrom::End(0))?;
        verify_stored(&mut prepared.file, "1.2.3-rc.1", "1.2.3", text, &key)?;
        assert_eq!(prepared.file.stream_position()?, 0);
        assert!(verify_stored(&mut prepared.file, "1.2.3+old", "1.2.3", text, &key).is_err());
        assert!(verify_stored(&mut prepared.file, "1.0.0", "1.2.4", text, &key).is_err());
        let mut substituted = tempfile::tempfile()?;
        substituted.write_all(b"RustTorrent updater tesT")?;
        assert!(verify_stored(&mut substituted, "1.0.0", "1.2.3", text, &key).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod freshness {
    use super::*;
    use std::time::Instant;

    fn artifact() -> Artifact {
        Artifact { url: "https://example.org/installer".into(), signature: "signed".into() }
    }

    #[test]
    fn reuse_a_recent_offer_only_for_the_matching_download() {
        let offer = |age| Offer {
            checked: Instant::now() - Duration::from_secs(age),
            version: "1.3.0".into(),
            artifact: artifact(),
        };
        assert!(offer(0).take("1.3.0").is_some());
        assert!(offer(0).take("1.2.0").is_none());
        assert!(offer(30).take("1.3.0").is_none());
        assert!(offer_changed(&download_error(OfferChanged.into())));
    }

    #[test]
    fn a_superseded_withdrawn_changed_or_unconfirmed_release_cannot_launch() {
        let compare = |fresh| Validation::compare("1.3.0", "signed", fresh);
        let offered = |version: &str| Ok(Some((version.to_owned(), artifact())));
        assert_eq!(compare(offered("1.3.0")), Validation::Current);
        assert_eq!(compare(offered("1.6.0")), Validation::Changed);
        assert_eq!(compare(Ok(None)), Validation::Changed);
        assert_eq!(compare(Err(anyhow::anyhow!("offline"))), Validation::Unavailable);
        let mut replacement = artifact();
        replacement.signature = "other".into();
        assert_eq!(compare(Ok(Some(("1.3.0".into(), replacement)))), Validation::Changed);
    }
}
