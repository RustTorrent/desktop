use super::*;

#[cfg(windows)]
#[test]
fn tray_activity_uses_the_latest_sample_and_never_exposes_a_transfer() {
    use crate::library_ui::bytes;
    let mut center = Notices::default();
    let mut rows = [
        transfer(1, "downloading", None),
        transfer(2, "complete", None),
        transfer(3, "queued", None),
        transfer(4, "checking", None),
        transfer(5, "checking", None),
        transfer(6, "error", Some("write failure in private-folder")),
    ];
    rows[0].name = "Private download".into();
    rows[0].download_bps = 1536;
    rows[0].upload_bps = 512;
    rows[1].upload_bps = 512;
    rows[4].manual_transfer_state = Some("paused");
    let rendered = |notices: &Notices| {
        let buf = notices.activity.tip();
        String::from_utf16(&buf[..buf.iter().position(|c| *c == 0).unwrap()]).unwrap()
    };
    for _ in 0..2 {
        center.sample(&rows, false);
        assert_eq!(rendered(&center), format!(
            "RustTorrent\n{} {}/s · {} {}/s\n{} 2 · {} 1 · {} 1\n{} 1 · {} 1",
            tr("Bajada"), bytes(1536), tr("Subida"), bytes(1024),
            tr("En curso"), tr("En cola"), tr("En pausa"), tr("Con errores"), tr("Completadas"),
        ));
    }
    rows[0].upload_bps = u64::MAX;
    center.sample(&rows, false);
    assert!(rendered(&center).contains(&format!("{} {}/s", tr("Subida"), bytes(u64::MAX))));
    for missing in [3, 3, 1] {
        center.sample_library(&[], false, missing);
        assert_eq!(rendered(&center), format!("RustTorrent\n{} {missing}", tr("Con errores")));
    }
    center.sample_library(&[], false, 0);
    assert_eq!(rendered(&center), "RustTorrent");
}

fn release_report(version: &str) -> crate::updates::Check {
    let catalogue = serde_json::json!({
        "platform": "Windows x64", "version": version, "channel": "preview", "notes": ["Changes"]
    });
    crate::updates::Check {
        catalogue: Some(crate::updates::catalogue::Edition::parse(&serde_json::to_vec(&catalogue).unwrap())),
        ..Default::default()
    }
}

#[test]
fn public_release_notice_links_directly_to_the_published_version() {
    let profile = tempfile::tempdir().unwrap();
    let mut report = release_report("9.0.0");
    report.catalogue.as_mut().unwrap().as_mut().unwrap().channel = "stable".into();
    let mut notices = Notices::default();
    notices.record_release(profile.path(), &report, "8.0.0");
    let notice = notices.history.front().unwrap();
    assert_eq!(notice.name, tr("Consulta las novedades y el instalador en GitHub."));
    assert!(matches!(&notice.source, NoticeSource::Release(url)
        if url.as_str() == "https://github.com/RustTorrent/desktop/releases/tag/v9.0.0"));
}

#[test]
fn a_share_pause_reports_its_cause_once_even_across_different_refresh_rates() {
    for (target, title) in [
        (100, tr("Ratio alcanzado · En pausa")),
        (u16::MAX, tr("Descarga completada · En pausa")),
    ] {
        let mut notices = Notices::default();
        let mut row = transfer(1, "downloading", None);
        row.share_pause.target = target;
        let sample = |n: &mut Notices, r: &TorrentRow| n.observe(std::slice::from_ref(r));
        assert!(sample(&mut notices, &row).is_none());
        row.payload = Some((8192, 8192));
        row.state = "complete";
        assert!(sample(&mut notices, &row).is_none());
        row.state = "paused";
        row.share_pause.target = 0;
        row.share_pause.last = Some((1, target));
        let (heading, detail) = sample(&mut notices, &row).unwrap().into_text(false);
        assert_eq!(heading, title);
        assert!(!detail.contains(&row.name));
        assert!(sample(&mut notices, &row).is_none());
        row.state = "complete";
        assert!(sample(&mut notices, &row).is_none());
        row.state = "paused";
        assert!(sample(&mut notices, &row).is_none());
        assert_eq!(notices.history.len(), 1);
        row.share_pause.last = Some((2, target));
        assert!(sample(&mut notices, &row).is_some());
    }
}

#[test]
fn release_alert_is_once_per_newer_version_and_profile() {
    let profile = tempfile::tempdir().unwrap();
    let separate = tempfile::tempdir().unwrap();
    let preferences = profile.path().join("native-updates.json");
    let saved_preferences = br#"{"check":false,"install":false}"#;
    std::fs::write(&preferences, saved_preferences).unwrap();
    let installed = "1.9.9";
    let edition = release_report("1.11.0");
    let mut center = Notices::default();
    center.record_release(profile.path(), &edition, installed);
    assert_eq!(center.history.len(), 1);
    let item = &center.history[0];
    assert!(item.unread);
    assert!(matches!(&item.source, NoticeSource::Release(url) if url.as_str().ends_with("/windows-preview-1.11.0")));
    #[cfg(windows)]
    assert!(center.take_alert().is_some());
    center.history.clear();
    center.record_release(profile.path(), &edition, installed);
    assert!(center.history.is_empty());
    let mut restarted = Notices::default();
    for version in ["1.11.0", "1.11.0+build.8", "1.10.0"] {
        restarted.record_release(profile.path(), &release_report(version), installed);
    }
    assert!(restarted.history.is_empty());
    #[cfg(windows)]
    assert!(restarted.take_alert().is_none());
    restarted.record_release(profile.path(), &release_report("1.12.0"), installed);
    assert_eq!(restarted.history.len(), 1);
    assert!(restarted.history[0].title.contains("1.12.0"));
    let mut fresh = Notices::default();
    fresh.record_release(separate.path(), &edition, installed);
    assert_eq!(fresh.history.len(), 1);
    assert_eq!(std::fs::read(preferences).unwrap(), saved_preferences);
}

#[test]
fn release_stays_in_the_bell_while_the_profile_cannot_save_the_marker() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("unavailable");
    let marker = state.join("last-announced-release.json");
    let mut center = Notices::default();
    let report = release_report("2.0.0");
    center.record_release(&state, &report, "1.0.0");
    assert_eq!(center.history.len(), 1);
    center.history[0].unread = false;
    center.record_release(&state, &report, "1.0.0");
    center.record_release(&state, &release_report("1.9.0"), "1.0.0");
    assert_eq!(center.history.len(), 1);
    assert!(!center.history[0].unread);
    #[cfg(windows)]
    assert!(center.take_alert().is_none());

    center.history.clear();
    std::fs::create_dir(&state).unwrap();
    center.record_release(&state, &report, "1.0.0");
    assert_eq!(std::fs::read(&marker).unwrap(), br#""2.0.0""#);
    assert!(center.history.is_empty());
    #[cfg(windows)]
    assert!(center.take_alert().is_some());
    center.record_release(&state, &report, "1.0.0");
    let mut restarted = Notices::default();
    restarted.record_release(&state, &report, "1.0.0");
    assert!(restarted.history.is_empty());
    #[cfg(windows)]
    assert!(center.take_alert().is_none() && restarted.take_alert().is_none());
}

#[test]
fn unreadable_marker_never_replaces_a_newer_saved_version() {
    let state = tempfile::tempdir().unwrap();
    let marker = state.path().join("last-announced-release.json");
    std::fs::create_dir(&marker).unwrap();
    let report = release_report("2.0.0");
    let mut center = Notices::default();
    center.record_release(state.path(), &report, "1.0.0");
    assert_eq!(center.history.len(), 1);
    #[cfg(windows)]
    assert!(center.take_alert().is_none());

    std::fs::remove_dir(&marker).unwrap();
    std::fs::write(&marker, br#""3.0.0""#).unwrap();
    center.record_release(state.path(), &report, "1.0.0");
    assert_eq!(std::fs::read(&marker).unwrap(), br#""3.0.0""#);
    assert!(center.history.is_empty());
    #[cfg(windows)]
    assert!(center.take_alert().is_none());
}

#[test]
fn failed_checks_and_current_or_previous_releases_leave_the_profile_untouched() {
    use crate::updates::{Check, catalogue::Failure};
    let profile = tempfile::tempdir().unwrap();
    let mut center = Notices::default();
    for report in [
        Check::default(),
        Check { catalogue: Some(Err(Failure::Network)), signed: Some(Err(())), ..Default::default() },
        release_report("1.0.0-rc.3"), release_report("1.0.0+flavor"), release_report("0.99.0"),
        release_report("not-a-version"),
    ] {
        center.record_release(profile.path(), &report, "1.0.0");
    }
    assert!(center.history.is_empty());
    assert_eq!(std::fs::read_dir(profile.path()).unwrap().count(), 0);
    #[cfg(windows)]
    assert!(center.take_alert().is_none());
}

fn disk_full() -> String {
    let code = if cfg!(windows) { 112 } else { 28 };
    format!("write file\ncaused by: {}", std::io::Error::from_raw_os_error(code))
}

fn transfer(id: usize, state: &'static str, error: Option<&str>) -> TorrentRow {
    TorrentRow {
        id,
        info_hash: format!("{id:040x}"),
        name: format!("Transferencia {id}"),
        state,
        manual_transfer_state: None,
        needs_space_review: false,
        can_locate_folder: false,
        queue_position: None,
        progress_available: true,
        progress_bytes: 0,
        fetched_bytes: 0,
        verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
        total_bytes: 1024,
        download_bps: 0,
        upload_bps: 0,
        peers: 0,
        seeders: 0,
        leechers: 0,
        unknown_peers: 0,
        error: error.map(str::to_owned),
        discovery_hint: None,
    }
}

#[test]
fn opening_a_library_never_sends_bulk_alerts_for_existing_transfers() {
    let rows = [
        transfer(1, "complete", None),
        transfer(2, "error", Some(&disk_full())),
        transfer(3, "error", Some("other error")),
        transfer(4, "paused", None),
    ];
    let mut notices = Notices::default();
    assert!(notices.observe(&rows).is_none());
    let stored = notices.history.len();
    assert!(!notices.history.iter().any(|n| n.name == "Transferencia 1"));
    assert!(notices.observe(&rows).is_none());
    assert_eq!(notices.history.len(), stored);
}

#[cfg(windows)]
#[test]
fn a_slow_library_refresh_cannot_undo_a_newer_tray_sample() {
    let mut notices = Notices::default();
    let live = [transfer(1, "downloading", None)];
    let complete = [transfer(1, "complete", None)];
    notices.sample_library(&live, false, 0);
    let delayed = notices.last_sample.unwrap();
    notices.sample_library(&complete, false, 0);
    // Advance the sampling clock explicitly so the test also works with coarse timers.
    notices.last_sample = Some(delayed + std::time::Duration::from_millis(1));
    let stamp = notices.history[0].id;
    assert!(matches!(notices.take_alert(), Some(DesktopAlert::Transfer { .. })));
    assert!(!notices.apply_snapshot(delayed, &live, true, 1));
    assert!(!notices.missing_metainfo && !notices.queue_retrying);
    assert!(notices.apply_snapshot(delayed + std::time::Duration::from_secs(1), &complete, false, 0));
    assert!(notices.take_alert().is_none());
    assert_eq!(notices.history.len(), 1);
    assert_eq!(notices.history[0].id, stamp);
}

#[cfg(windows)]
#[test]
fn a_saved_profile_keeps_its_event_time_and_replaces_the_obsolete_failure_text() {
    let mut notices = Notices::default();
    notices.bandwidth_result(Some("Failed".into()));
    let first = &notices.history[0];
    let original = (first.id, first.received);
    notices.bandwidth_result(None);
    let saved = &notices.history[0];
    assert_eq!((saved.id, saved.received), original);
    assert_eq!(saved.status, NoticeStatus::Resolved);
    assert_eq!(saved.name, tr("Se han guardado los límites."));
    notices.bandwidth_result(Some("Failed".into()));
    assert_ne!(notices.history[0].id, original.0);
}

#[test]
fn a_disk_full_error_is_reported_once_and_can_be_reported_again_after_recovery() {
    let mut notices = Notices::default();
    let mut healthy = [transfer(4, "downloading", None)];
    healthy[0].verified_peer_bytes = 128;
    let failed = [transfer(4, "error", Some(&disk_full()))];
    assert!(notices.observe(&healthy).is_none());
    let expected = (
        tr("No queda espacio en el disco de descarga.").to_owned(),
        "Transferencia 4".to_owned(),
    );
    assert_eq!(notices.observe(&failed).map(|a| a.into_text(true)), Some(expected.clone()));
    assert!(notices.observe(&failed).is_none());
    assert_eq!(notices.history.len(), 1);
    assert!(notices.history[0].unread);
    assert_eq!(notices.history[0].source, NoticeSource::Torrent(failed[0].info_hash.clone()));
    assert_eq!(notices.history[0].title, expected.0);
    assert!(notices.observe(&[transfer(4, "checking", None)]).is_none());
    assert_eq!(notices.history[0].status, NoticeStatus::Problem);
    // Changed selection, old files found by a recheck and unverified peer
    // traffic can all change progress before the new writer succeeds.
    let mut retry = transfer(4, "downloading", None);
    retry.fetched_bytes = 128;
    retry.total_bytes = 512;
    retry.progress_bytes = 256;
    assert!(notices.observe(&[retry]).is_none());
    assert_eq!(notices.history[0].status, NoticeStatus::Problem);
    assert!(notices.observe(&[transfer(4, "paused", None)]).is_none());
    assert_eq!(notices.history[0].status, NoticeStatus::Problem);
    assert!(notices.observe(&failed).is_none());
    assert!(notices.observe(&healthy).is_none());
    assert_eq!(notices.history[0].status, NoticeStatus::Resolved);
    assert_eq!(notices.observe(&failed).map(|a| a.into_text(true)), Some(expected));
    assert_eq!(notices.history.len(), 2);
}

#[test]
fn completion_requires_a_previous_download_and_is_not_replayed() {
    let mut notices = Notices::default();
    assert!(
        notices
            .observe(&[
                transfer(3, "complete", None),
                transfer(5, "downloading", None)
            ])
            .is_none()
    );
    let done = [transfer(3, "complete", None), transfer(5, "complete", None)];
    assert_eq!(
        notices.observe(&done).map(|a| a.into_text(true)),
        Some((
            tr("Descarga completada").to_owned(),
            "Transferencia 5".into()
        ))
    );
    assert!(notices.observe(&done).is_none());
    assert_eq!(notices.history.len(), 1);
    assert_eq!(notices.history[0].source, NoticeSource::Torrent(done[1].info_hash.clone()));
}

#[test]
fn a_different_cause_updates_only_the_open_incident_for_that_torrent() {
    let mut center = Notices::default();
    let old_error = disk_full();
    center.sample(&[transfer(1, "error", Some(&old_error)), transfer(2, "error", Some(&old_error))], false);
    assert_eq!(center.history.len(), 2);
    for notice in &mut center.history { notice.unread = false; }
    let rows = [transfer(1, "error", Some("permission denied")), transfer(2, "error", Some(&old_error))];
    center.sample(&rows, false);
    center.sample(&rows, false);
    assert_eq!(center.history.len(), 2);
    assert_eq!(center.history[0].name, rows[0].name);
    assert_eq!(center.history[0].title, issue_message(crate::diagnostics::IssueKind::Permission));
    assert!(center.history[0].unread && !center.history[1].unread);
    assert_eq!(center.history[1].name, rows[1].name);
    assert!(center.history.iter().all(|notice| notice.status == NoticeStatus::Problem));

    // Removing one failed download retires its action while the recovered
    // download keeps a record of its most recent cause.
    center.sample(&[transfer(1, "complete", None)], false);
    assert_eq!(center.history.len(), 1);
    assert_eq!(center.history[0].name, rows[0].name);
    assert_eq!(center.history[0].status, NoticeStatus::Resolved);
}

#[test]
fn every_open_problem_survives_busy_history_and_only_the_newest_archived_notices_remain() {
    let error = disk_full();
    let mut center = Notices::default();
    let mut rows: Vec<_> = (0..128).map(|id| if id < 64 {
        transfer(id, "error", Some(&error))
    } else {
        transfer(id, "downloading", None)
    }).collect();
    center.sample(&rows, true);
    center.metainfo_status(true);
    #[cfg(windows)] {
        center.install_result(crate::update_recovery::Outcome::Failed);
        center.bandwidth_result(Some("Cannot save limits".into()));
    }
    let system_problems = if cfg!(windows) { 4 } else { 2 };
    for row in &mut rows[64..] { row.state = "complete"; }
    center.sample(&rows, true);
    for row in &mut rows[..32] { row.error = Some("permission denied".into()); }
    center.sample(&rows, true);
    let profile = tempfile::tempdir().unwrap();
    center.record_release(profile.path(), &release_report("2.0.0"), "1.0.0");
    assert_eq!(center.history.len(), 64 + system_problems + HISTORY_LIMIT);
    let pending: std::collections::HashSet<_> = center.history.iter().filter_map(|notice| {
        match &notice.source {
            NoticeSource::Torrent(hash) if notice.status == NoticeStatus::Problem => Some(hash),
            _ => None,
        }
    }).collect();
    assert!(rows[..64].iter().all(|row| pending.contains(&row.info_hash)));
    assert_eq!(center.history.iter().filter(|n| n.status == NoticeStatus::Problem).count(), 64 + system_problems);
    assert!(matches!(center.history[0].source, NoticeSource::Release(_)));

    for row in &mut rows[..64] {
        row.state = "downloading";
        row.error = None;
        row.verified_peer_bytes = 16_384;
    }
    center.sample(&rows, false);
    center.metainfo_status(false);
    #[cfg(windows)] {
        center.install_result(crate::update_recovery::Outcome::Installed);
        center.bandwidth_result(None);
    }
    assert_eq!(center.history.len(), HISTORY_LIMIT);
    assert!(center.history.iter().all(|notice| notice.status != NoticeStatus::Problem));
    assert_eq!(center.history[1].source, NoticeSource::Torrent(rows[31].info_hash.clone()));
    assert_eq!(center.history[1].status, NoticeStatus::Resolved);
    assert!(!center.history.iter().any(|notice| notice.source == NoticeSource::Torrent(rows[63].info_hash.clone())));
}

#[cfg(windows)]
#[test]
fn installing_the_update_closes_the_previous_problem_without_a_stale_balloon() {
    use crate::update_recovery::Outcome;
    let mut center = Notices::default();
    center.install_result(Outcome::Installed);
    assert!(center.history.is_empty());
    center.install_result(Outcome::Failed);
    center.install_result(Outcome::Busy);
    assert_eq!(center.history.len(), 1);
    assert_eq!(center.history[0].status, NoticeStatus::Problem);
    center.install_result(Outcome::Installed);
    assert_eq!(center.history.len(), 1);
    let last = &center.history[0];
    assert_eq!(last.status, NoticeStatus::Resolved);
    assert_eq!(last.title, tr("Actualización instalada"));
    assert!(last.name.is_empty());
    assert!(center.take_alert().is_none());
}

#[cfg(windows)]
#[test]
fn windows_transfer_alerts_use_the_name_preference_only_at_delivery() {
    let private_name = "Private family archive.mkv";
    for show_names in [false, true] {
        let mut center = Notices::default();
        let mut row = transfer(1, "downloading", None);
        row.name = private_name.into();
        center.sample(std::slice::from_ref(&row), false);
        for error in [disk_full(), "permission denied".into()] {
            row.state = "error";
            row.error = Some(error);
            center.sample(std::slice::from_ref(&row), false);
            let alert = center.take_alert().unwrap();
            let title = issue_message(row.issue_kind().unwrap());
            let body = if show_names { private_name } else { tr("Abre RustTorrent para ver la transferencia.") };
            assert_eq!(alert.into_text(show_names), (title.into(), body.into()));
            assert_eq!(center.history.len(), 1);
            assert_eq!(center.history[0].name, private_name);
        }
        row.state = "downloading";
        row.error = None;
        row.verified_peer_bytes = 1;
        center.sample(std::slice::from_ref(&row), false);
        row.state = "complete";
        center.sample(&[row], false);
        let alert = center.take_alert().unwrap();
        let body = if show_names { private_name } else { tr("Abre RustTorrent para ver la transferencia.") };
        assert_eq!(alert.into_text(show_names), (tr("Descarga completada").into(), body.into()));
    }
}

#[cfg(windows)]
#[test]
fn pending_balloons_are_discarded_when_the_transfer_is_removed_or_recovers() {
    let error = disk_full();
    for removed in [false, true] {
        let mut center = Notices::default();
        let mut live = transfer(1, "downloading", None);
        live.verified_peer_bytes = 128;
        center.sample(std::slice::from_ref(&live), false);
        center.sample(&[transfer(1, "error", Some(&error))], false);
        if removed { center.sample(&[], false); }
        center.sample(&[live], false);
        assert!(center.take_alert().is_none());
    }
}

#[cfg(windows)]
#[test]
fn aggregated_transfer_alerts_keep_the_count_for_both_name_preferences() {
    let error = disk_full();
    for show_names in [false, true] {
        let mut center = Notices::default();
        center.sample(&[], false);
        center.sample(&[transfer(1, "error", Some(&error)), transfer(2, "error", Some(&error))], false);
        let alert = center.take_alert().unwrap();
        assert_eq!(alert.into_text(show_names), ("RustTorrent".into(), crate::i18n::tf("{0} avisos de transferencias", &[&2])));
    }
}

#[test]
fn a_returned_folder_resolves_its_alert_after_verification_even_when_paused() {
    let raw = format!("restore\n\nCaused by:\n    0: {}\n    1: {}",
        crate::engine::SAVED_FOLDER_UNAVAILABLE, std::io::Error::from_raw_os_error(2));
    for state in ["paused", "queued"] {
        let mut notices = Notices::default();
        assert!(notices.observe(&[transfer(3, "error", Some(&raw))]).is_none());
        assert_eq!(notices.history[0].title, tr("La carpeta de descarga ya no está disponible."));
        let mut row = transfer(3, state, None);
        row.progress_available = false;
        let _ = notices.observe(std::slice::from_ref(&row));
        assert_eq!(notices.history[0].status, NoticeStatus::Problem);
        row.progress_available = true;
        assert!(notices.observe(std::slice::from_ref(&row)).is_none());
        assert_eq!(notices.history.len(), 1);
        assert_eq!(notices.history[0].status, NoticeStatus::Resolved);
    }
}

#[test]
fn a_drive_write_incident_has_one_notification_across_retries() {
    let mut notices = Notices::default();
    notices.sample(&[transfer(3, "downloading", None)], false);
    let mut failed = transfer(3, "error", Some("erreur d’écriture"));
    failed.can_locate_folder = true;
    let expected = tr("La carpeta de descarga ya no está disponible.");
    notices.sample(std::slice::from_ref(&failed), false);
    assert_eq!(notices.history[0].title, expected);
    #[cfg(windows)]
    assert_eq!(notices.take_alert().map(|a| a.into_text(true)), Some((expected.into(), failed.name.clone())));
    notices.sample(&[transfer(3, "checking", None)], false);
    notices.sample(std::slice::from_ref(&failed), false);
    assert_eq!(notices.history.len(), 1);
    #[cfg(windows)]
    assert!(notices.take_alert().is_none());
    let mut recovered = transfer(3, "downloading", None);
    recovered.verified_peer_bytes = 512;
    notices.sample(&[recovered], false);
    assert_eq!(notices.history[0].status, NoticeStatus::Resolved);
}

#[test]
fn background_queue_failures_notify_once_until_recovery() {
    let mut notices = Notices::default();
    notices.sample(&[], false);
    notices.sample(&[], true);
    assert_eq!(notices.history[0].source, NoticeSource::DownloadQueue);
    assert_eq!(notices.history[0].status, NoticeStatus::Problem);
    assert!(notices.history[0].unread);
    #[cfg(windows)]
    assert!(notices.take_alert().is_some());
    notices.sample(&[], true);
    assert_eq!(notices.history.len(), 1);
    #[cfg(windows)]
    assert!(notices.take_alert().is_none());
    notices.sample(&[], false);
    assert_eq!(notices.history[0].title, tr("La cola se ha recuperado"));
    assert_eq!(notices.history[0].status, NoticeStatus::Resolved);
    notices.sample(&[], true);
    assert_eq!(notices.history.len(), 2);
}

#[test]
fn local_verification_is_quiet_and_only_peer_repairs_raise_a_download_notification() {
    let mut notices = Notices::default();
    let queued = transfer(1, "queued", None);
    let hash = queued.info_hash.clone();
    notices.sample(&[queued], false);
    notices.local_check_started(&hash);
    // The entire check fits between two background samples.
    notices.sample(&[transfer(1, "complete", None)], false);
    assert!(notices.history.is_empty());
    #[cfg(windows)]
    assert!(notices.take_alert().is_none());

    // The sampler may still see the old seeder between starting the command
    // and the engine taking its lock. Its historical traffic is not a repair.
    notices.local_check_started(&hash);
    let mut last_seeder = transfer(1, "complete", None);
    last_seeder.fetched_bytes = 32768;
    notices.sample(&[last_seeder], false);
    assert!(notices.history.is_empty());

    notices.local_check_started(&hash);
    notices.sample(&[transfer(1, "checking", None)], false);
    notices.sample(&[transfer(1, "complete", None)], false);
    assert!(notices.history.is_empty());

    // The peer finished the repair before the next sample saw "downloading".
    notices.local_check_started(&hash);
    notices.sample(&[transfer(1, "checking", None)], false);
    let mut repaired = transfer(1, "complete", None);
    repaired.fetched_bytes = 16384;
    repaired.verified_peer_bytes = 16384;
    notices.sample(std::slice::from_ref(&repaired), false);
    notices.sample(&[repaired], false);
    assert_eq!(notices.history.len(), 1);
    #[cfg(windows)]
    assert_eq!(notices.take_alert().unwrap().into_text(true).0, tr("Descarga completada"));
}

#[test]
fn queue_changes_are_quiet_and_a_short_scheduled_download_notifies_once() {
    let mut notices = Notices::default();
    for state in ["downloading", "queued", "paused", "queued"] {
        assert!(notices.observe(&[transfer(7, state, None)]).is_none());
    }
    let done = [transfer(7, "complete", None)];
    assert_eq!(notices.observe(&done).unwrap().into_text(true).0, tr("Descarga completada"));
    assert!(notices.observe(&done).is_none());
    assert_eq!(notices.history.len(), 1);
}
