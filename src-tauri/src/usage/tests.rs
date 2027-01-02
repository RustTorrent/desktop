use super::*;
use axum::{
    Router,
    extract::Request,
    http::{Method, header},
};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

#[test]
fn windows_release_has_a_fixed_origin_and_tests_never_start_the_reporter() {
    assert_eq!(configured_origin(None, true, false).unwrap().as_str(), WINDOWS_ORIGIN);
    assert!(configured_origin(None, false, false).is_none());
    assert!(configured_origin(Some(""), true, false).is_none());
    assert!(configured_origin(Some("https://example.org/path"), true, false).is_none());
    for custom in [None, Some(WINDOWS_ORIGIN), Some("https://other.example.org/")] {
        assert!(configured_origin(custom, true, true).is_none());
    }
    assert!(!isolated_environment(|_| false));
    for variable in ["CI", "RUSTTORRENT_QA", "RUSTTORRENT_DISABLE_USAGE", "RUSTTORRENT_DATA_DIR"] {
        let isolated = isolated_environment(|key| key == variable);
        assert!(isolated && configured_origin(None, true, isolated).is_none());
    }
    assert!(origin().is_none());
    assert!(!enabled_for_new_profiles());
}

#[test]
fn a_new_default_never_overwrites_an_opt_out_or_moves_to_another_recipient() -> anyhow::Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    let official = Url::parse(WINDOWS_ORIGIN)?;
    let changed = Url::parse("https://other.example.org/")?;
    let enabled = || saved_preference(dir, Some(&official), true);
    // Profiles predating this release do not get a default on a missing file.
    assert!(!enabled());
    initialize_default(dir, true)?;
    assert!(enabled());
    assert!(!saved_preference(dir, Some(&official), false));
    assert!(!saved_preference(dir, Some(&changed), true));
    // A downgrade must not mistake the profile default for an explicit opt-in.
    let file = dir.join(CONSENT);
    assert!(serde_json::from_slice::<String>(&fs::read(&file)?).is_err());
    save_consent_for(dir, false, Some(&official))?;
    assert_eq!(fs::read_to_string(&file)?, "null");
    assert!(initialize_default(dir, true).is_err());
    assert!(!enabled());
    for existing in ["false", "true", "invalid", "", r#"{"default_for":"https://other.example.org/"}"#] {
        fs::write(&file, existing)?;
        assert!(initialize_default(dir, true).is_err());
        assert_eq!(fs::read_to_string(&file)?, existing);
        assert!(!enabled());
    }
    save_consent_for(dir, true, Some(&official))?;
    assert!(enabled());
    assert!(saved_preference(dir, Some(&official), false));
    assert!(!saved_preference(dir, Some(&changed), true));
    Ok(())
}

#[cfg(windows)]
#[test]
fn setup_only_initializes_a_fresh_profile_and_diagnostics_wins_afterwards() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let hive = winreg::RegKey::load_app_key(root.path().join("usage-test.hiv"), true)?;
    let official = Url::parse(WINDOWS_ORIGIN)?;
    let enabled = |path: &Path| saved_preference(path, Some(&official), true);
    let legacy = tempfile::tempdir()?;
    initialize_from_installer(legacy.path(), &hive)?;
    assert!(enabled(legacy.path()));
    assert!(hive.open_subkey(INSTALL_KEY).is_err());
    let (key, _) = hive.create_subkey(INSTALL_KEY)?;
    let missing = tempfile::tempdir()?;
    initialize_from_installer(missing.path(), &hive)?;
    assert!(enabled(missing.path()));

    for (choice, expected) in [("disabled", false), ("enabled", true)] {
        let profile = tempfile::tempdir()?;
        let dir = profile.path();
        let path = dir.join(CONSENT);
        key.set_value(INITIAL_USAGE, &choice)?;
        initialize_from_installer(dir, &hive)?;
        assert_eq!(enabled(dir), expected);
        if expected {
            assert!(!saved_preference(dir, Some(&official), false));
        } else {
            assert_eq!(fs::read(&path)?, b"null");
        }
        for saved in [!expected, expected] {
            save_consent_for(dir, saved, Some(&official))?;
            let bytes = fs::read(&path)?;
            key.set_value(INITIAL_USAGE, &if saved { "disabled" } else { "enabled" })?;
            assert!(initialize_from_installer(dir, &hive).is_err());
            assert_eq!(fs::read(&path)?, bytes);
            assert_eq!(enabled(dir), saved);
            assert_eq!(saved_preference(dir, Some(&official), false), saved);
        }
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn invalid_setup_values_and_read_failures_save_an_explicit_opt_out() -> anyhow::Result<()> {
    use winreg::{RegValue, enums::{REG_BINARY, REG_EXPAND_SZ, REG_SZ}};
    let root = tempfile::tempdir()?;
    let hive = winreg::RegKey::load_app_key(root.path().join("invalid-usage.hiv"), true)?;
    let (key, _) = hive.create_subkey(INSTALL_KEY)?;
    let official = Url::parse(WINDOWS_ORIGIN)?;
    let check = || -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        initialize_from_installer(profile.path(), &hive)?;
        assert_eq!(fs::read(profile.path().join(CONSENT))?, b"null");
        assert!(!saved_preference(profile.path(), Some(&official), true));
        Ok(())
    };
    for value in ["", "1", "ENABLED", "enabled ", "unknown"] {
        key.set_value(INITIAL_USAGE, &value)?;
        check()?;
    }
    key.set_value(INITIAL_USAGE, &1u32)?;
    check()?;
    for (vtype, text) in [
        (REG_EXPAND_SZ, "enabled\0"), (REG_BINARY, "enabled\0"),
        (REG_SZ, "enabled"), (REG_SZ, "enabled\0disabled\0"),
    ] {
        // Windows can include an adjacent NUL in an unterminated REG_SZ.
        // Keep a nonzero code unit just beyond the submitted slice and
        // verify the fixture before testing the consent decision.
        let backing: Vec<_> = text.encode_utf16().chain([0x21]).flat_map(u16::to_le_bytes).collect();
        let bytes = (&backing[..backing.len() - 2]).into();
        let raw = RegValue { bytes, vtype };
        key.set_raw_value(INITIAL_USAGE, &raw)?;
        assert_eq!(key.get_raw_value(INITIAL_USAGE)?.bytes.as_ref(), raw.bytes.as_ref());
        check()?;
    }
    for error in [io::ErrorKind::PermissionDenied, io::ErrorKind::InvalidData, io::ErrorKind::Other] {
        let profile = tempfile::tempdir()?;
        initialize_default(profile.path(), installer_choice(Err(error.into())))?;
        assert_eq!(fs::read(profile.path().join(CONSENT))?, b"null");
    }
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn disabled_setup_skips_the_probe_and_test_profiles_ignore_setup() -> anyhow::Result<()> {
    let profile = tempfile::tempdir()?;
    let dir = profile.path();
    initialize_new_profile(dir);
    assert!(!dir.join(CONSENT).exists());
    assert!(start(dir, &Handle::current()).is_none());

    let root = tempfile::tempdir()?;
    let hive = winreg::RegKey::load_app_key(root.path().join("disabled-usage.hiv"), true)?;
    let (key, _) = hive.create_subkey(INSTALL_KEY)?;
    key.set_value(INITIAL_USAGE, &"disabled")?;
    initialize_from_installer(dir, &hive)?;
    let official = Url::parse(WINDOWS_ORIGIN)?;
    let (sender, receiver) = watch::channel(saved_preference(dir, Some(&official), true));
    let (local, mut requests) = server().await?;
    let worker = tokio::spawn(run(dir.to_owned(), local, receiver, Duration::from_millis(10)));
    assert!(timeout(Duration::from_millis(100), requests.recv()).await.is_err());
    assert!(!dir.join(LAST_QUARTER).exists());
    sender.send(true)?;
    let pending = next(&mut requests, READY).await?;
    drop(sender);
    timeout(Duration::from_secs(3), worker).await??;
    drop(pending);
    Ok(())
}

#[test]
fn only_https_origins_without_credentials_paths_or_metadata_are_accepted() {
    assert!(parse_origin("https://metrics.example.org").is_some());
    for invalid in [
        "",
        "http://metrics.test",
        "https://metrics.test/v1",
        "https://user@metrics.test",
        "https://:secret@metrics.test",
        "https://metrics.test/?profile=x",
        "https://metrics.test/#id",
    ] {
        assert!(parse_origin(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn consent_belongs_to_the_profile_and_to_the_origin_shown_when_enabling() -> anyhow::Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let destination = Url::parse("https://metrics.example.org/")?;
    let equivalent = Url::parse("https://METRICS.example.org:443")?;
    let replacement = Url::parse("https://metrics.example.org:8443/")?;
    let first = first.path();
    assert!(!consent_for(first, Some(&destination)));
    for old in ["true", "false", "bad"] {
        fs::write(first.join(CONSENT), old)?;
        assert!(!consent_for(first, Some(&destination)));
    }
    assert!(save_consent_for(first, true, None).is_err());
    save_consent_for(first, true, Some(&destination))?;
    assert!(consent_for(first, Some(&equivalent)));
    assert!(!consent_for(second.path(), Some(&destination)));
    assert!(!consent_for(first, Some(&replacement)));
    assert!(!consent_for(first, None));
    save_consent_for(first, true, Some(&replacement))?;
    assert!(consent_for(first, Some(&replacement)));
    assert!(!consent_for(first, Some(&destination)));
    save_consent_for(first, false, Some(&replacement))?;
    assert!(!consent_for(first, Some(&replacement)));
    Ok(())
}

#[test]
fn restarts_clock_rollbacks_and_missed_days_never_replay_activity() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    assert_eq!(reserve(path, 190)?, Some(true));
    assert_eq!(reserve(path, 190)?, None);
    assert_eq!(reserve(path, 191)?, Some(false));
    assert_eq!(reserve(path, 192)?, Some(true));
    assert_eq!(reserve(path, 191)?, None);
    assert_eq!(reserve(path, 420)?, Some(true));
    assert_eq!(fs::read_to_string(path.join(LAST_QUARTER))?, "420");
    fs::write(path.join(LAST_QUARTER), "damaged")?;
    assert_eq!(reserve(path, 421)?, None);
    assert_eq!(reserve(path, 422)?, Some(false));
    Ok(())
}

// The local server controls every response and records exactly what reached the wire.
// A test can revoke consent while the readiness response is still pending.
type Received = (String, tokio::sync::oneshot::Sender<String>);

async fn server() -> anyhow::Result<(Url, mpsc::UnboundedReceiver<Received>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let origin = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let (tx, rx) = mpsc::unbounded_channel();
    let app = Router::new().fallback(move |request: Request| {
        let tx = tx.clone();
        async move {
            assert_eq!(request.method(), Method::GET);
            assert!(request.uri().query().is_none());
            assert_eq!(request.headers()[header::USER_AGENT], USER_AGENT);
            for key in [header::COOKIE, header::REFERER, header::AUTHORIZATION] {
                assert!(!request.headers().contains_key(key));
            }
            let path = request.uri().path().to_owned();
            assert!(
                axum::body::to_bytes(request.into_body(), 0)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let (reply, body) = tokio::sync::oneshot::channel();
            tx.send((path, reply)).unwrap();
            body.await.unwrap_or_default()
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((origin, rx))
}

async fn next(
    rx: &mut mpsc::UnboundedReceiver<Received>,
    path: &str,
) -> anyhow::Result<tokio::sync::oneshot::Sender<String>> {
    let (seen, reply) = timeout(Duration::from_secs(3), rx.recv()).await?.unwrap();
    assert_eq!(seen, path);
    Ok(reply)
}

#[tokio::test]
async fn consent_readiness_recovery_and_restart_use_only_the_three_fixed_paths()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (origin, mut requests) = server().await?;
    let (consent, rx) = watch::channel(false);
    let short = Duration::from_millis(20);
    let worker = tokio::spawn(run(dir.path().into(), origin.clone(), rx, short));
    assert!(timeout(short * 5, requests.recv()).await.is_err());
    consent.send(true)?;
    next(&mut requests, READY)
        .await?
        .send("<html>fallback</html>".into())
        .unwrap();
    assert!(timeout(short, requests.recv()).await.is_err());
    let pending = next(&mut requests, READY).await?;
    consent.send(false)?;
    pending.send("rusttorrent-metrics-v1".into()).unwrap();
    assert!(timeout(short * 5, requests.recv()).await.is_err());
    assert!(!dir.path().join(LAST_QUARTER).exists());
    consent.send(true)?;
    next(&mut requests, READY)
        .await?
        .send("rusttorrent-metrics-v1\n".into())
        .unwrap();
    for path in [OPEN, ACTIVE_DAY, ACTIVE_QUARTER] {
        next(&mut requests, path).await?.send("ok".into()).unwrap();
    }
    drop(consent);
    timeout(short * 50, worker).await??;

    let (consent, rx) = watch::channel(true);
    let worker = tokio::spawn(run(dir.path().into(), origin, rx, short));
    next(&mut requests, READY)
        .await?
        .send("rusttorrent-metrics-v1".into())
        .unwrap();
    next(&mut requests, OPEN).await?.send("ok".into()).unwrap();
    assert!(timeout(short * 5, requests.recv()).await.is_err());
    consent.send(false)?;
    // Yield so the worker observes revocation before opting in again.
    tokio::task::yield_now().await;
    consent.send(true)?;
    next(&mut requests, READY)
        .await?
        .send("rusttorrent-metrics-v1".into())
        .unwrap();
    assert!(timeout(short * 5, requests.recv()).await.is_err());
    assert!(!consent.is_closed());
    drop(consent);
    timeout(short * 50, worker).await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the separate activity Pages directory in RUSTTORRENT_TEST_ACTIVITY_SITE"]
async fn opt_in_accepts_the_static_pages_responses_over_loopback() -> anyhow::Result<()> {
    let site = PathBuf::from(std::env::var("RUSTTORRENT_TEST_ACTIVITY_SITE")?);
    let profile = tempfile::tempdir()?;
    let (destination, mut requests) = server().await?;
    let (consent, rx) = watch::channel(consent_for(profile.path(), Some(&destination)));
    let worker = tokio::spawn(run(profile.path().into(), destination.clone(), rx, PROBE_DELAY));
    assert!(timeout(Duration::from_millis(100), requests.recv()).await.is_err());
    save_consent_for(profile.path(), true, Some(&destination))?;
    consent.send(consent_for(profile.path(), Some(&destination)))?;
    for path in [READY, OPEN, ACTIVE_DAY, ACTIVE_QUARTER] {
        let body = fs::read_to_string(site.join(path.trim_start_matches('/')))?;
        next(&mut requests, path).await?.send(body).unwrap();
    }
    drop(consent);
    timeout(Duration::from_secs(3), worker).await??;
    Ok(())
}
