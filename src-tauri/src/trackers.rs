use std::{borrow::Cow, collections::HashSet};

use anyhow::{Result, ensure};
use serde::Serialize;
use url::Url;

use crate::engine::supported_tracker;

pub(crate) mod editor;

pub(crate) const MAX_TRACKERS: usize = 256;

// HTTP(S) hosts are already canonical in serialized URLs. The URL parser
// treats UDP as a non-special scheme and preserves the case of its DNS name.
// Fold just that host for comparison, keeping the actual announce URL intact.
pub(crate) fn comparison_key(address: &str) -> Cow<'_, str> {
    if address.starts_with("udp://")
        && address.bytes().any(|b| b.is_ascii_uppercase())
        && let Ok(url) = Url::parse(address)
    {
        use url::Position::{AfterHost, BeforeHost};
        if url[BeforeHost..AfterHost].bytes().any(|b| b.is_ascii_uppercase()) {
            let start = url[..BeforeHost].len();
            let end = url[..AfterHost].len();
            let mut key = String::from(url);
            key[start..end].make_ascii_lowercase();
            return Cow::Owned(key);
        }
    }
    Cow::Borrowed(address)
}

pub(crate) fn import_url(line: &str) -> Option<Url> {
    if !valid_tracker_text(line) {
        return None;
    }
    Url::parse(line).ok().filter(supported_tracker)
}

fn valid_tracker_text(line: &str) -> bool {
    line.len() <= 8192 && !line.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[derive(Debug, Serialize)]
pub struct TrackerList {
    pub urls: Vec<String>,
    pub private: bool,
}

/// Trackers may place private keys in the path, authentication or query.
/// Only show the network origin outside the explicit tracker editor.
pub(crate) fn safe_endpoint(raw: &str) -> String {
    let Ok(url) = Url::parse(raw) else {
        return "…".into();
    };
    if !url.has_host() {
        return "…".into();
    }
    format!(
        "{}://{}",
        url.scheme(),
        &url[url::Position::BeforeHost..url::Position::AfterPort]
    )
}

pub(crate) fn redact_urls(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for token in text.split_inclusive(char::is_whitespace) {
        let word = token.trim_end();
        let whitespace = &token[word.len()..];
        let lower = word.to_ascii_lowercase();
        let scheme_start = |end: usize| {
            word[..end]
                .char_indices()
                .rev()
                .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
                .last()
                .map_or(end, |(start, _)| start)
        };
        let url = word.find("://").map(scheme_start);
        let encoded = lower.find("%3a%2f%2f").map(scheme_start);
        let magnet = lower.find("magnet:?");
        let secret = ["passkey=", "token=", "password=", "auth=", "api_key="]
            .iter()
            .filter_map(|key| lower.find(key).map(|pos| pos + key.len()))
            .min();
        let start = [url, encoded, magnet, secret].into_iter().flatten().min();
        if let Some(start) = start {
            result.push_str(&word[..start]);
            if url == Some(start) {
                let address = word[start..].trim_end_matches([')', ',', ';', '.', '\"', '\'']);
                result.push_str(&safe_endpoint(address));
            } else if magnet == Some(start) {
                result.push_str("magnet:…");
            } else {
                result.push('…');
            }
        } else {
            result.push_str(word);
        }
        result.push_str(whitespace);
    }
    result
}

fn normalize(line: &str, line_number: usize, original: &HashSet<&str>) -> Result<Option<Url>> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    // Exact URLs already present in an imported torrent can have a legacy
    // protocol or long private path. Editing another row must preserve them.
    if !original.contains(line) {
        ensure!(
            valid_tracker_text(line),
            "La dirección de la línea {line_number} contiene espacios o caracteres no válidos."
        );
    }
    let url = Url::parse(line)
        .map_err(|_| anyhow::anyhow!("Revisa la dirección del tracker en la línea {line_number}."))?;
    ensure!(
        supported_tracker(&url) || original.contains(url.as_str()),
        "Revisa la línea {line_number}. Usa HTTP, HTTPS o UDP. Los trackers UDP necesitan un puerto."
    );
    Ok(Some(url))
}

pub fn parse_selection(lines: Vec<String>, current: &[String]) -> Result<Vec<Url>> {
    let original = current.iter().map(String::as_str).collect();
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(url) = normalize(line, index + 1, &original)?
            && seen.insert(url.clone())
        {
            urls.push(url);
        }
    }
    ensure!(
        urls.len() <= MAX_TRACKERS.max(current.len()),
        "Se admiten hasta 256 trackers por torrent."
    );
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn public_views_never_include_credentials_path_tokens_or_magnet_parameters() {
        let url = "https://user:pass@[::1]:8443/private/abc/announce?passkey=supersecret#fragment";
        assert_eq!(safe_endpoint(url), "https://[::1]:8443");
        let trace =
            format!("io error (url={url})\nretry magnet:?xt=private&tr=https%3A%2F%2Fsecret");
        let output = redact_urls(&trace);
        assert!(output.contains("https://[::1]:8443") && output.contains("magnet:…"));
        for secret in [
            "user",
            "pass",
            "private",
            "abc",
            "supersecret",
            "fragment",
            "%2F",
            "xt=",
        ] {
            assert!(!output.contains(secret), "{output}");
        }
        assert_eq!(
            redact_urls("https://host.test/secret?next=magnet:?xt=secret"),
            "https://host.test"
        );
        assert_eq!(
            redact_urls("access_token=secret tr=https%3A%2F%2Fprivate"),
            "access_token=… tr=…"
        );
    }
    use crate::engine::Engine;
    use std::time::Duration;
    use tokio::{sync::mpsc, time::timeout};

    async fn expect_announce(
        receiver: &mut mpsc::UnboundedReceiver<String>,
        path: &str,
        stage: &str,
    ) -> Result<()> {
        let announced = timeout(Duration::from_secs(4), receiver.recv())
            .await
            .with_context(|| format!("No hubo anuncio en {stage}"))?;
        assert_eq!(announced.as_deref(), Some(path), "{stage}");
        Ok(())
    }

    async fn announce_server() -> Result<(
        String,
        mpsc::UnboundedReceiver<String>,
        tokio::task::JoinHandle<std::io::Result<()>>,
    )> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let (events, announcements) = mpsc::unbounded_channel();
        let app = axum::Router::new().fallback(move |request: axum::http::Uri| {
            let events = events.clone();
            async move {
                if request.query().is_some_and(|q| q.contains("info_hash=")) {
                    let _ = events.send(request.path().to_string());
                }
                b"d8:intervali60e5:peers0:e".to_vec()
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        Ok((origin, announcements, server))
    }

    fn torrent(trackers: &[&str], private: bool) -> Vec<u8> {
        let first = trackers[0];
        let mut bytes =
            format!("d8:announce{}:{first}13:announce-listll", first.len()).into_bytes();
        for url in trackers {
            bytes.extend(format!("{}:{url}", url.len()).as_bytes());
        }
        bytes.extend(b"ee4:infod6:lengthi5e4:name10:sample.wav12:piece lengthi16384e6:pieces20:");
        // The only piece contains the five bytes "hello".
        bytes.extend([
            0xaa, 0xf4, 0xc6, 0x1d, 0xdc, 0xc5, 0xe8, 0xa2, 0xda, 0xbe, 0xde, 0x0f, 0x3b, 0x48,
            0x2c, 0xd9, 0xae, 0xa9, 0x43, 0x4d,
        ]);
        if private {
            bytes.extend(b"7:privatei1e");
        }
        bytes.extend(b"ee");
        bytes
    }

    #[test]
    fn normalizes_addresses_and_reports_invalid_line_without_private_tokens() -> Result<()> {
        let parsed = parse_selection(
            vec![
                "  HTTP://EXAMPLE.ORG:80/a?key=sample  ".into(),
                "http://example.org/a?key=sample".into(),
                "udp://tracker.example:42".into(),
            ],
            &[],
        )?;
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].as_str(), "http://example.org/a?key=sample");
        let err = parse_selection(
            vec![
                "https://example.org/a".into(),
                "udp://tracker.example/secret".into(),
            ],
            &[],
        )
        .unwrap_err();
        assert!(err.to_string().contains("2"));
        assert!(!err.to_string().contains("secret"));
        Ok(())
    }

    #[tokio::test]
    async fn a_tracker_draft_cannot_save_or_claim_an_idempotent_retry_on_a_reimport() -> Result<()> {
        use crate::engine::TransferTarget;
        let temp = tempfile::tempdir()?;
        let downloads = temp.path().join("downloads");
        let state = temp.path().join("session");
        let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
        let first = "http://127.0.0.1:1/a?passkey=example%2Fa";
        let second = "http://127.0.0.1:1/a?passkey=example%2Fb";
        let metadata = torrent(&[first, second], true);
        let id = engine.import_prepared(metadata.clone(), None, vec![], true, None).await?.id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let original = TransferTarget::from_handle(&handle);
        let urls = Engine::trackers_for(&handle)?.urls;
        drop(handle);
        let removed = engine.remove_group_confirmed(std::slice::from_ref(&original), None).await;
        assert_eq!(removed.removed, [(id, original.hash.clone())]);
        assert!(removed.errors.is_empty());

        let next = engine.import_prepared(metadata, None, vec![], true, None).await?.id;
        let current = engine.handle(next)?;
        current.wait_until_initialized().await?;
        let target = TransferTarget::from_handle(&current);
        assert_eq!((target.id, &target.hash), (id, &original.hash));
        assert_eq!(Engine::trackers_for(&current)?.urls, urls);
        assert!(!original.same_instance(&target));
        drop(current);
        let reversed: Vec<_> = urls.iter().cloned().rev().collect();
        for proposed in [&urls, &reversed] {
            let error = engine.set_tracker_list_confirmed(&original, urls.clone(), proposed.clone()).await.unwrap_err();
            assert!(error.to_string().contains("ha cambiado"));
            assert!(!error.to_string().contains("passkey"));
        }
        assert_eq!(engine.tracker_list(next)?.urls, urls);
        let saved = engine.set_tracker_list_confirmed(&target, urls.clone(), reversed.clone()).await?;
        assert_eq!(saved.urls, reversed);
        let repeated = engine.set_tracker_list_confirmed(&target, urls.clone(), reversed.clone()).await?;
        assert_eq!(repeated.urls, reversed);
        assert!(engine.set_tracker_list_confirmed(&original, urls, reversed.clone()).await.is_err());
        engine.stop().await;
        drop(engine);
        let restored = Engine::new(downloads, state, false).await?;
        assert_eq!(restored.tracker_list(next)?.urls, reversed);
        restored.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_imports_compare_udp_hosts_without_merging_different_private_keys() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("session"), false).await?;
        let old = "udp://LOCALHOST:1/announce?key=A";
        let old_alias = "udp://localhost:1/announce?key=A";
        let new = "udp://LOCALHOST:1/announce?key=B";
        let new_alias = "udp://localhost:1/announce?key=B";
        let other = "udp://localhost:1/announce?key=b";
        let id = engine.import_prepared(torrent(&[old], false), None, vec![], true, None).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        let mut review = engine.duplicate_torrent(&torrent(&[old_alias, new, new_alias, other], false))?.unwrap();
        let same = engine.duplicate_torrent(&torrent(&[new_alias, other], false))?.unwrap();
        assert_eq!(review.candidate_count(), 2);
        assert!(review.same_offer(&same));
        engine.set_tracker_list(id, vec![old.into()], vec![old.into(), new_alias.into()]).await?;
        assert!(review.same_offer(&same));
        assert!(engine.refresh_duplicate(&mut review)?);
        assert!(review.already_present(0));
        assert!(!review.already_present(1));
        assert_eq!(engine.merge_duplicate_trackers(&review, &[0, 1]).await?, 1);
        assert_eq!(engine.tracker_list(id)?.urls, [old, new_alias, other]);
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn repeated_import_compares_full_urls_and_appends_to_the_live_list() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("session");
        let downloads = temp.path().join("downloads");
        let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
        let old = "http://127.0.0.1:1/old";
        let first = "http://user:password@127.0.0.1:1/secret?passkey=a";
        let second = "http://127.0.0.1:1/another?token=b";
        let concurrent = "http://127.0.0.1:1/later";
        let bytes = torrent(&[old], false);
        let id = engine.import_prepared(bytes.clone(), None, vec![], true, None).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        let repeat = torrent(&[old, first, first, second, "udp://127.0.0.1/missing-port"], false);
        let mut review = engine.duplicate_torrent(&repeat)?.unwrap();
        let mut magnet = Url::parse(&format!("magnet:?xt=urn:btih:{}", review.hash))?;
        for tracker in [first, first, old, second] {
            magnet.query_pairs_mut().append_pair("tr", tracker);
        }
        let link = engine.duplicate_magnet(magnet.as_str()).unwrap();
        assert_eq!(review.candidate_count(), 2);
        assert_eq!(link.candidate_count(), 2);
        assert!(review.same_offer(&link));
        assert!(!engine.refresh_duplicate(&mut review)?);
        let swapped = engine.duplicate_torrent(&torrent(&[second, first], false))?.unwrap();
        assert!(!review.same_offer(&swapped));
        let other_key = "http://user:password@127.0.0.1:1/secret?passkey=other";
        let other = engine.duplicate_torrent(&torrent(&[other_key, second], false))?.unwrap();
        assert!(!review.same_offer(&other));
        assert_eq!(review.endpoints().collect::<Vec<_>>(), ["http://127.0.0.1:1"; 2]);
        assert_eq!(engine.tracker_list(id)?.urls, [old]);
        // An editor removed an original tracker and added one candidate while
        // the duplicate review was open. Keep its order and its removal.
        engine.set_tracker_list(id, vec![old.into()], vec![concurrent.into(), first.into()]).await?;
        assert!(engine.refresh_duplicate(&mut review)?);
        assert!(review.already_present(0));
        assert!(!review.already_present(1));
        assert_eq!(review.available_slots, MAX_TRACKERS - 2);
        let reopened = engine.duplicate_magnet(magnet.as_str()).unwrap();
        // The original URL was removed while the dialog was open. Reopening the
        // full magnet offers it again, so this is a different review.
        assert_eq!(reopened.candidate_count(), 2);
        assert!(!review.same_offer(&reopened));
        let remaining = engine.duplicate_torrent(&torrent(&[first, second], false))?.unwrap();
        assert_eq!(remaining.candidate_count(), 1);
        assert!(review.same_offer(&remaining));
        let blocked = state.join("session.json.tmp");
        std::fs::create_dir(&blocked)?;
        assert!(engine.merge_duplicate_trackers(&review, &[0, 1]).await.is_err());
        assert_eq!(engine.tracker_list(id)?.urls, [concurrent, first]);
        assert!(!engine.refresh_duplicate(&mut review)?);
        std::fs::remove_dir(blocked)?;
        assert_eq!(engine.merge_duplicate_trackers(&review, &[0, 1]).await?, 1);
        assert_eq!(engine.merge_duplicate_trackers(&link, &[1, 0]).await?, 0);
        assert_eq!(engine.tracker_list(id)?.urls, [concurrent, first, second]);
        assert_eq!(engine.list()[0].state, "paused");
        engine.stop().await;
        drop(engine);
        let engine = Engine::new(downloads, state, false).await?;
        assert_eq!(engine.tracker_list(id)?.urls, [concurrent, first, second]);
        assert!(engine.check_duplicate(&review).is_err());
        assert!(engine.refresh_duplicate(&mut review).is_err());
        assert!(engine.merge_duplicate_trackers(&review, &[0]).await.is_err());
        let stale = engine.duplicate_torrent(&repeat)?.unwrap();
        engine.remove(id).await?;
        engine.import_prepared(bytes, None, vec![], true, None).await?;
        let replacement = engine.duplicate_torrent(&repeat)?.unwrap();
        assert!(!stale.same_offer(&replacement));
        assert!(engine.merge_duplicate_trackers(&stale, &[0]).await.is_err());
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn private_duplicate_never_offers_or_merges_alternate_trackers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("state"), false).await?;
        let original = "http://127.0.0.1:1/authorized";
        let bytes = torrent(&[original], true);
        let id = engine.import_prepared(bytes, None, vec![], true, None).await?.id;
        let other = "http://127.0.0.1:1/other";
        let review = engine.duplicate_torrent(&torrent(&[other], true))?.unwrap();
        let link = format!("magnet:?xt=urn:btih:{}&tr={other}", review.hash);
        for review in [review, engine.duplicate_magnet(&link).unwrap()] {
            assert!(review.private);
            assert_eq!(review.available_slots, 0);
            assert_eq!(review.candidate_count(), 0);
            assert!(engine.merge_duplicate_trackers(&review, &[]).await.is_err());
            assert_eq!(engine.tracker_list(id)?.urls, [original]);
        }
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn repeated_import_caps_the_preview_and_commits_only_the_selected_destinations() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("state"), false).await?;
        let urls: Vec<_> = (0..513).map(|i| format!("http://127.0.0.1:1/announce?key={i}")).collect();
        let refs: Vec<_> = urls.iter().map(String::as_str).collect();
        let original = torrent(&refs[..255], false);
        let id = engine.import_prepared(original, None, vec![], true, None).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        let initial = engine.tracker_list(id)?.urls;
        let mut review = engine.duplicate_torrent(&torrent(&refs[..257], false))?.unwrap();
        assert_eq!(review.available_slots, 1);
        assert!(!review.truncated);
        assert_eq!(review.candidate_count(), 2);
        assert!(engine.merge_duplicate_trackers(&review, &[0, 1]).await.is_err());
        assert!(engine.merge_duplicate_trackers(&review, &[2]).await.is_err());
        assert_eq!(engine.tracker_list(id)?.urls, initial);
        assert_eq!(engine.merge_duplicate_trackers(&review, &[]).await?, 0);
        assert_eq!(engine.merge_duplicate_trackers(&review, &[1, 1]).await?, 1);
        assert!(engine.refresh_duplicate(&mut review)?);
        assert_eq!(review.available_slots, 0);
        assert!(!review.already_present(0));
        assert!(review.already_present(1));
        let full = engine.tracker_list(id)?.urls;
        assert_eq!(full.len(), 256);
        assert_eq!(full[255], urls[256]);
        assert!(!full.contains(&urls[255]));
        // The last free slot was taken while the earlier review was open.
        assert!(engine.merge_duplicate_trackers(&review, &[0]).await.is_err());
        let many = engine.duplicate_torrent(&torrent(&refs, false))?.unwrap();
        assert!(many.truncated);
        assert!(!many.same_offer(&many.clone()));
        assert_eq!(many.candidate_count(), 256);
        assert_eq!(many.available_slots, 0);
        assert!(engine.merge_duplicate_trackers(&many, &[0]).await.is_err());
        assert_eq!(engine.tracker_list(id)?.urls, full);
        // Removing a reviewed candidate from another editor makes its original index
        // available again. The remaining offer and its stable row order are unchanged.
        engine.set_tracker_list(id, full, initial.clone()).await?;
        assert!(engine.refresh_duplicate(&mut review)?);
        assert_eq!(review.available_slots, 1);
        assert!(!review.already_present(1));
        assert!(!engine.refresh_duplicate(&mut review)?);
        assert_eq!(engine.merge_duplicate_trackers(&review, &[0]).await?, 1);
        assert_eq!(engine.tracker_list(id)?.urls.last(), Some(&urls[255]));
        engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn live_duplicate_only_announces_to_the_selected_candidate_after_confirmation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (origin, mut announcements, server) = announce_server().await?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("session"), false).await?;
        let original = format!("{origin}/original");
        let id = engine.add_bytes(torrent(&[&original], false)).await?;
        expect_announce(&mut announcements, "/original", "initial transfer").await?;

        let mut magnet = Url::parse(&format!("magnet:?xt=urn:btih:{}", engine.list()[0].info_hash))?;
        for path in ["/declined", "/approved"] {
            magnet.query_pairs_mut().append_pair("tr", &format!("{origin}{path}"));
        }
        let review = engine.duplicate_magnet(magnet.as_str()).unwrap();
        assert_eq!(review.candidate_count(), 2);
        assert!(timeout(Duration::from_millis(250), announcements.recv()).await.is_err());
        assert_eq!(engine.merge_duplicate_trackers(&review, &[1]).await?, 1);
        expect_announce(&mut announcements, "/approved", "explicit confirmation").await?;
        assert_eq!(engine.merge_duplicate_trackers(&review, &[1]).await?, 0);
        assert_eq!(engine.tracker_list(id)?.urls, [original, format!("{origin}/approved")]);
        assert!(timeout(Duration::from_millis(250), announcements.recv()).await.is_err());
        engine.stop().await;
        server.abort();
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn private_tracker_edits_announce_live_and_persist_removals() -> Result<()> {
        timeout(Duration::from_secs(20), async {
            let temp = tempfile::tempdir()?;
            let state = temp.path().join("session");
            let downloads = temp.path().join("downloads");
            let (origin, mut announcements, task) = announce_server().await?;
            let first = format!("{origin}/first");
            let second = format!("{origin}/second");
            let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
            let id = engine.add_bytes(torrent(&[&first], true)).await?;
            expect_announce(&mut announcements, "/first", "importación").await?;
            let initial = engine.tracker_list(id)?;
            assert!(initial.private);
            assert!(engine
                .set_tracker_list_confirmed(&engine.transfer_target(id, "old-infohash"), initial.urls.clone(), vec![second.clone()])
                .await.is_err());
            assert_eq!(engine.tracker_list(id)?.urls, initial.urls);
            let original_reader = engine.media_url(id, 0).await?;
            // A failed disk commit must never start announcing to the proposed address.
            let blocked_temp_file = state.join("session.json.tmp");
            std::fs::create_dir(&blocked_temp_file)?;
            assert!(
                engine
                    .set_tracker_list(id, initial.urls.clone(), vec![second.clone()])
                    .await
                    .is_err()
            );
            assert_eq!(engine.tracker_list(id)?.urls, initial.urls);
            std::fs::remove_dir(&blocked_temp_file)?;
            let edited = engine
                .set_tracker_list(
                    id,
                    initial.urls.clone(),
                    vec![second.clone(), first.clone(), second.clone()],
                )
                .await?;
            assert_eq!(edited.urls, [second.clone(), first.clone()]);
            expect_announce(&mut announcements, "/second", "edición en caliente").await?;
            // A second copy of the same request may arrive after its first commit.
            // A read-only session must accept it without persisting or reannouncing.
            std::fs::create_dir(&blocked_temp_file)?;
            let retry = engine.set_tracker_list(
                id, initial.urls.clone(), vec![format!(" {second} "), first.clone(), second.clone()],
            ).await?;
            assert_eq!(retry.urls, edited.urls);
            std::fs::remove_dir(blocked_temp_file)?;
            assert!(
                timeout(Duration::from_millis(250), announcements.recv())
                    .await
                    .is_err()
            );
            assert!(
                engine
                    .set_tracker_list(id, initial.urls, vec![])
                    .await
                    .is_err()
            );
            assert_eq!(engine.media_url(id, 0).await?, original_reader);
            engine.set_file_selection(id, vec![0]).await?;
            engine.pause(id).await?;
            engine.stop().await;
            drop(engine);
            let restored = Engine::new(downloads.clone(), state.clone(), false).await?;
            assert_eq!(restored.tracker_list(id)?.urls, edited.urls);
            assert_eq!(restored.list()[0].state, "paused");
            restored.resume(id).await?;
            expect_announce(&mut announcements, "/second", "reanudar tras reinicio").await?;
            let empty = restored.set_tracker_list(id, edited.urls, vec![]).await?;
            assert!(empty.urls.is_empty());
            restored.stop().await;
            drop(restored);
            let restored = Engine::new(downloads, state, false).await?;
            assert!(restored.tracker_list(id)?.urls.is_empty());
            let added = restored
                .set_tracker_list(id, vec![], vec![first.clone()])
                .await?;
            assert_eq!(added.urls, [first]);
            expect_announce(
                &mut announcements,
                "/first",
                "añadir a lista vacía restaurada",
            )
            .await?;
            restored.stop().await;
            task.abort();
            Ok(())
        })
        .await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upgrades_paused_v020_session_and_keeps_tracker_edits_on_restart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("session");
        let downloads = temp.path().join("downloads");
        let first = "http://127.0.0.1:1/publisher";
        let backup = "http://127.0.0.1:2/publisher?passkey=example%2Fkey";
        let legacy_tracker = "wss://127.0.0.1:3/private/token";
        let original = torrent(&[first, backup, legacy_tracker], true);
        let hash = librqbit::torrent_from_bytes(&original)?
            .info_hash
            .as_string();
        let folder = downloads.join(&hash);
        let payload = folder.join("sample.wav");
        std::fs::create_dir_all(&folder)?;
        std::fs::create_dir_all(&state)?;
        std::fs::write(&payload, b"hello")?;
        std::fs::write(state.join(format!("{hash}.torrent")), original)?;
        // Exact 0.2.0 schema. Its tracker HashSet could be serialized in any order.
        let legacy = serde_json::json!({"torrents": {"17": {
            "info_hash": hash, "trackers": [backup, legacy_tracker, first], "output_folder": folder,
            "only_files": null, "is_paused": true
        }}});
        std::fs::write(state.join("session.json"), serde_json::to_vec(&legacy)?)?;

        let upgraded = Engine::new(downloads.clone(), state.clone(), false).await?;
        let rows = upgraded.list();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, 17);
        assert_eq!(rows[0].state, "paused");
        assert_eq!(upgraded.folder_status(17)?.path, folder);
        let handle = upgraded.checked_handle(17, &hash)?;
        let target = crate::engine::TransferTarget::from_handle(&handle);
        let initial = Engine::trackers_for(&handle)?;
        drop(handle);
        assert!(initial.private);
        assert_eq!(initial.urls, [first, backup, legacy_tracker]);
        let mut draft = editor::TrackerDraft::new(&initial.urls);
        assert!(draft.remove(draft.entries()[0].id));
        assert!(draft.move_before(draft.entries()[1].id, draft.entries()[0].id));
        assert_eq!(upgraded.tracker_list(17)?.urls, initial.urls);
        let edited = upgraded
            .set_tracker_list_confirmed(&target, draft.original().to_vec(), draft.lines())
            .await?;
        assert_eq!(edited.urls, [legacy_tracker, backup]);
        upgraded.stop().await;
        drop(upgraded);

        let restored = Engine::new(downloads, state, false).await?;
        assert_eq!(restored.list()[0].id, 17);
        assert_eq!(restored.list()[0].state, "paused");
        assert_eq!(restored.folder_status(17)?.path, folder);
        assert_eq!(restored.tracker_list(17)?.urls, [legacy_tracker, backup]);
        assert_eq!(std::fs::read(payload)?, b"hello");
        restored.stop().await;
        Ok(())
    }
}
