use super::*;

fn report(version: Result<Option<&str>, ()>) -> Check {
    Check { signed: Some(version.map(|v| v.map(str::to_owned))), ..Default::default() }
}

#[cfg(windows)]
#[test]
fn installer_busy_restores_the_notice_and_allows_an_explicit_retry() {
    use crate::update_recovery::{Outcome, Receipt};
    let mut library = LibraryUi::new();
    library.resume_after_update(Receipt { version: "1.2.3".parse().unwrap(), outcome: Outcome::Busy });
    library.preparation.checked(&report(Ok(Some("1.2.3"))));
    assert!(library.preparation.begin("1.2.3+build.2", false).is_none());
    assert!(library.notices.lock().unwrap().history.front().unwrap().unread);
    assert!(library.preparation.begin("1.2.3", true).is_some());
    library.preparation.finish(None);
    library.preparation.checked(&report(Ok(Some("1.2.4"))));
    assert!(library.preparation.begin("1.2.4", false).is_some());
}

#[test]
fn failed_preparations_retry_on_a_fresh_offer_and_respect_automatic_preferences() {
    let mut library = LibraryUi::new();
    library.updates = Some(UpdatePrefs { check: true, install: true });
    library.update_report = Some(report(Ok(Some("1.2.3"))));
    assert!(library.next_automatic_download().is_some());
    assert!(library.preparation.automatic_in_flight());
    library.preparation.finish(Some(Err(anyhow::anyhow!("offline"))));
    assert!(!library.preparation.automatic_in_flight());
    assert_eq!(library.preparation.error.as_deref(), Some("offline"));
    assert!(library.next_automatic_download().is_none());
    library.preparation.checked(&report(Ok(Some("1.2.3"))));
    let (_, stop) = library.next_automatic_download().unwrap();
    library.updates.as_mut().unwrap().install = false;
    library.preparation.disable_automatic();
    assert!(stop.is_cancelled());
    assert!(!library.preparation.automatic_in_flight());
    library.preparation.finish(None);
    assert!(library.next_automatic_download().is_none());
    library.updates.as_mut().unwrap().install = true;
    assert!(library.next_automatic_download().is_some());
    library.preparation.finish(Some(Err(anyhow::anyhow!("offline"))));
    let manual = library.preparation.begin("1.2.3", true).unwrap();
    assert!(!library.preparation.automatic_in_flight());
    library.preparation.disable_automatic();
    assert!(!manual.is_cancelled());
    library.preparation.checked(&report(Ok(None)));
    assert!(manual.is_cancelled());
}

#[cfg(windows)]
#[tokio::test]
async fn cancelling_and_discarding_win_over_late_results_and_repeated_checks() -> anyhow::Result<()> {
    let mut state = Preparation::default();
    let current = report(Ok(Some("1.2.3")));
    let stop = state.begin("1.2.3", false).unwrap();
    let verified = crate::updates::tests::signed_fixture("1.2.3").await?;
    state.cancel_download();
    assert!(stop.is_cancelled());
    assert!(state.begin("1.2.3", true).is_none());
    state.finish(Some(Ok(verified)));
    assert!(state.package.is_none() && state.error.is_none());
    state.checked(&current);
    assert!(state.begin("1.2.3", false).is_none());

    assert!(state.begin("1.2.3", true).is_some());
    state.finish(Some(Ok(crate::updates::tests::signed_fixture("1.2.3").await?)));
    state.checked(&current);
    assert!(state.confirmed(Some(&current)));
    assert!(!state.automatic_ready(Some(&current)));
    state.discard_package();
    assert!(state.package.is_none());
    state.checked(&current);
    assert!(state.begin("1.2.3", false).is_none());
    state.checked(&report(Ok(Some("1.2.4"))));
    assert!(state.begin("1.2.4", false).is_some());
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn late_space_loss_keeps_the_package_for_one_explicit_retry_and_unblocks_explorer() -> anyhow::Result<()> {
    use crate::notices::NoticeSource;
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    library.rows.clear();
    library.loaded = true;
    library.updates = Some(UpdatePrefs { check: true, install: true });
    library.update_report = Some(report(Ok(Some("1.2.3"))));
    library.preparation.package = Some(crate::updates::tests::signed_fixture("1.2.3").await?);
    assert!(library.automatic_install_ready(&desktop));
    library.handoff_update_with(&ctx, &desktop, |_| crate::updates::storage::check_space(Some(7), 0, 8));
    assert!(!library.accepts_shell_requests());
    tokio::time::timeout(Duration::from_secs(10), async {
        while library.busy {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    assert!(library.accepts_shell_requests() && !library.exit_requested);
    assert!(library.error.is_none());
    let visible = |ui: &LibraryUi| ui.notices.lock().unwrap().history.iter()
        .any(|notice| notice.source == NoticeSource::UpdateSpace);
    assert!(visible(&library));
    for result in [Err(()), Ok(Some("1.2.3"))] {
        assert!(library.sender.send((0, Ok(Change::Updated(report(result))))).is_ok());
        library.apply_events(&ctx, &desktop);
        assert!(library.preparation.package.is_some());
        assert!(library.preparation.error.as_ref().unwrap().contains(&format_bytes(1)));
        assert!(!library.automatic_install_ready(&desktop));
        assert!(library.next_automatic_download().is_none());
    }
    assert!(library.preparation.confirmed(library.update_report.as_ref()));
    library.handoff_update_with(&ctx, &desktop, |package| {
        assert_eq!(package.version, "1.2.3");
        Ok(())
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while library.busy {
            tokio::task::yield_now().await;
            library.apply_events(&ctx, &desktop);
        }
    }).await?;
    assert!(!visible(&library));
    assert!(library.exit_requested);
    desktop.engine.stop().await;
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn withdrawn_offer_cannot_return_from_a_deferred_handoff() -> anyhow::Result<()> {
    let mut state = Preparation::default();
    state.handoff_job = Some(4);
    state.handoff_offer = Some("1.2.3".to_owned());
    let package = crate::updates::tests::signed_fixture("1.2.3").await?;
    state.checked(&report(Ok(None)));
    state.checked(&report(Ok(Some("1.2.3"))));
    state.defer_install(4, package, "storage".into());
    assert!(state.package.is_none() && state.error.is_none() && state.handoff_job.is_none());
    assert!(state.begin("1.2.3", false).is_some());
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn verified_update_survives_offline_checks_and_waits_for_the_live_transfer_to_pause() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let raw = b"d4:infod6:lengthi1e4:name5:Atlas12:piece lengthi16384e6:pieces20:012345678901234567897:privatei1eee";
    let id = desktop.engine.add_bytes(raw.to_vec()).await?;
    desktop.engine.handle(id)?.wait_until_initialized().await?;
    library.rows = desktop.engine.list();
    assert!(library.rows.iter().any(|r| r.state != "paused"));
    library.updates = Some(UpdatePrefs { check: true, install: true });
    library.loaded = true;
    let ctx = Context::default();
    let deliver = |library: &mut LibraryUi, event| {
        assert!(library.sender.send((0, Ok(event))).is_ok());
        library.apply_events(&ctx, &desktop);
    };
    deliver(&mut library, Change::Updated(report(Ok(Some("1.2.3")))));
    assert_eq!(library.next_automatic_download().unwrap().0, "1.2.3");

    // A connectivity failure while receiving verified bytes must not invalidate them.
    deliver(&mut library, Change::Updated(report(Err(()))));
    let package = crate::updates::tests::signed_fixture("1.2.3").await?;
    deliver(&mut library, Change::DownloadedUpdate(Some(Ok(package))));
    assert!(library.preparation.package.is_some());
    deliver(&mut library, Change::Updated(report(Err(()))));
    assert!(library.preparation.package.is_some());
    desktop.engine.pause(id).await?;
    library.rows = desktop.engine.list();
    assert!(!library.automatic_install_ready(&desktop));
    deliver(&mut library, Change::Updated(report(Ok(Some("1.2.3")))));
    assert!(library.next_automatic_download().is_none());
    assert!(library.automatic_install_ready(&desktop));
    library.set_shell_delivery_pending(true);
    assert!(!library.automatic_install_ready(&desktop));
    assert!(library.accepts_shell_requests());
    library.set_shell_delivery_pending(false);
    assert!(library.automatic_install_ready(&desktop));
    let writing = desktop.engine.hold_library_mutation().await;
    assert!(!library.automatic_install_ready(&desktop));
    drop(writing);
    assert!(library.automatic_install_ready(&desktop), "the same prepared update can hand off when the write finishes");
    desktop.engine.resume(id).await?;
    // Its painted row still says paused.
    assert!(!library.automatic_install_ready(&desktop));
    desktop.engine.pause(id).await?;
    library.busy = true;
    assert!(!library.automatic_install_ready(&desktop));
    library.busy = false;
    library.play_after_selection = Some((std::sync::Weak::new(), None));
    assert!(!library.automatic_install_ready(&desktop));
    library.play_after_selection = None;
    deliver(&mut library, Change::Updated(report(Ok(None))));
    assert!(library.preparation.package.is_none());
    assert!(!library.automatic_install_ready(&desktop));
    desktop.engine.stop().await;
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn shell_delivery_waits_for_the_update_handoff_and_reopens_after_failure() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    let wait = Duration::from_secs(10);

    for (detached, helper_ready) in [(true, false), (false, true)] {
        assert!(library.accepts_shell_requests());
        if detached { library.settings(&desktop); }
        library.preparation.package = Some(crate::updates::tests::signed_fixture("1.2.3").await?);
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finish, decision) = std::sync::mpsc::channel::<bool>();
        library.handoff_update_with(&ctx, &desktop, move |package| {
            assert_eq!(package.version, "1.2.3");
            let _ = started.send(());
            anyhow::ensure!(decision.recv_timeout(wait)?, "supervisor unavailable");
            Ok(())
        });
        let job = library.job;
        if detached {
            let mut settings = dialogs::window::EditorSlot::default();
            settings.exchange(&mut library);
            library.native_editors.push(settings);
            assert!(!library.busy);
        }
        assert!(!library.accepts_shell_requests());
        tokio::time::timeout(wait, ready).await??;
        // A failure reported by a different operation must leave the handoff intact.
        assert!(library.sender.send((0, Err("unrelated read".into()))).is_ok());
        library.apply_events(&ctx, &desktop);
        assert!(!library.accepts_shell_requests());
        assert!(library.preparation.begin("1.2.3", true).is_none());

        finish.send(helper_ready)?;
        tokio::time::timeout(wait, async {
            while library.busy || library.native_editors.iter().any(|editor| editor.owns_job(job)) {
                tokio::task::yield_now().await;
                library.apply_events(&ctx, &desktop);
            }
        }).await?;
        assert_eq!(library.accepts_shell_requests(), !helper_ready);
        assert_eq!(library.exit_requested, helper_ready);
        if detached { library.native_editors.clear(); }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn a_withdrawn_or_replaced_download_cannot_restore_its_offer_on_completion() -> anyhow::Result<()> {
    let mut preparation = Preparation::default();
    for replacement in [None, Some("1.3.0")] {
        preparation.checked(&report(Ok(Some("1.2.3"))));
        let stop = preparation.begin("1.2.3", false).unwrap();
        let package = crate::updates::tests::signed_fixture("1.2.3").await?;
        // The worker has finished verification, but its completion is still in the UI queue.
        preparation.checked(&report(Ok(replacement)));
        assert!(stop.is_cancelled());
        preparation.checked(&report(Ok(Some("1.2.3"))));
        preparation.finish(Some(Ok(package)));
        assert!(preparation.package.is_none());
        assert!(preparation.error.is_none());
    }
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn early_space_failure_stays_actionable_until_the_offer_changes_or_the_msi_is_verified() -> anyhow::Result<()> {
    use crate::notices::{DesktopAlert, NoticeSource};
    use crate::updates::storage::{check_space, staging_error};

    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    let ctx = Context::default();
    let deliver = |library: &mut LibraryUi, event| {
        assert!(library.sender.send((0, Ok(event))).is_ok());
        library.apply_events(&ctx, &desktop);
    };
    let pending = |library: &LibraryUi| library.notices.lock().unwrap().history.iter()
        .filter(|n| n.source == NoticeSource::UpdateSpace)
        .map(|n| (n.id, n.unread, n.name.clone())).collect::<Vec<_>>();
    let version = "1.2.3";
    library.updates = Some(UpdatePrefs { check: true, install: true });
    deliver(&mut library, Change::Updated(report(Ok(Some(version)))));
    assert!(library.next_automatic_download().is_some());
    let failure = check_space(Some(8), 1024, 8).unwrap_err();
    let expected = crate::i18n::message(&failure.to_string());
    deliver(&mut library, Change::DownloadedUpdate(Some(Err(failure.context("private staging directory")))));
    assert!(library.preparation.package.is_none());
    assert!(!library.preparation.downloading());
    assert!(library.preparation.error.as_ref().unwrap().contains(&format_bytes(1024)));
    let notices = pending(&library);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].1);
    assert_eq!(notices[0].2, expected);
    {
        let mut center = library.notices.lock().unwrap();
        let Some(DesktopAlert::General { title, body }) = center.take_alert() else { panic!("missing space alert") };
        assert_eq!(title, tr("Actualización pendiente por falta de espacio"));
        assert_eq!(body, expected);
        assert!(center.take_alert().is_none());
        center.history.iter_mut().find(|n| n.id == notices[0].0).unwrap().unread = false;
    }
    for result in [Err(()), Ok(Some(version))] {
        deliver(&mut library, Change::Updated(report(result)));
        assert_eq!(pending(&library), [(notices[0].0, false, expected.clone())]);
        assert!(library.preparation.error.is_some());
    }

    // The same incident now hits a quota during a write. Refresh the reason
    // in place without reopening a read notification or notifying twice.
    assert!(library.next_automatic_download().is_some());
    let quota = staging_error(std::io::Error::from_raw_os_error(1295));
    let reason = crate::i18n::message(&quota.to_string());
    assert_ne!(reason, expected);
    deliver(&mut library, Change::DownloadedUpdate(Some(Err(quota))));
    assert_eq!(pending(&library), [(notices[0].0, false, reason)]);
    assert!(library.notices.lock().unwrap().take_alert().is_none());
    assert!(library.next_automatic_download().is_none());

    assert!(library.preparation.begin(version, true).is_some());
    let package = crate::updates::tests::signed_fixture(version).await?;
    deliver(&mut library, Change::DownloadedUpdate(Some(Ok(package))));
    assert!(pending(&library).is_empty() && library.preparation.error.is_none());
    assert!(library.preparation.confirmed(library.update_report.as_ref()));
    assert!(!library.automatic_install_ready(&desktop));
    desktop.engine.stop().await;
    Ok(())
}

#[cfg(windows)]
#[test]
fn stale_download_results_and_unrelated_errors_cannot_raise_space_alerts() {
    use crate::notices::NoticeSource;
    use crate::updates::storage::staging_error;
    let mut library = LibraryUi::new();
    let version = "1.2.3";
    let failure = || staging_error(std::io::Error::from_raw_os_error(112));
    let clear = |ui: &LibraryUi| {
        let mut center = ui.notices.lock().unwrap();
        assert!(!center.history.iter().any(|n| n.source == NoticeSource::UpdateSpace));
        assert!(center.take_alert().is_none());
    };
    for offer in [None, Some("1.2.4")] {
        assert!(library.preparation.begin(version, true).is_some());
        library.preparation.finish(Some(Err(failure())));
        library.sync_update_notice();
        assert!(library.preparation.error.is_some());
        library.preparation.checked(&report(Ok(offer)));
        library.sync_update_notice();
        clear(&library); // Withdraw even a queued tray alert before it is delivered.
        assert!(library.preparation.error.is_none());

        let cancel = library.preparation.begin(version, true).unwrap();
        library.preparation.checked(&report(Ok(offer)));
        assert!(cancel.is_cancelled());
        library.preparation.finish(Some(Err(failure())));
        library.sync_update_notice();
        clear(&library);
    }
    assert!(library.preparation.begin(version, true).is_some());
    library.preparation.cancel_download();
    library.preparation.finish(Some(Err(failure())));
    library.sync_update_notice();
    clear(&library);
    assert!(library.preparation.error.is_none());

    // Identical text is insufficient. Only a typed failure can appear in the tray.
    assert!(library.preparation.begin(version, true).is_some());
    library.preparation.finish(Some(Err(anyhow::Error::msg(failure().to_string()))));
    library.sync_update_notice();
    clear(&library);
    assert!(library.preparation.error.is_some());
}

#[cfg(windows)]
#[test]
fn the_running_window_is_never_an_automatic_install_target() {
    let now = Instant::now();
    let mut preparation = Preparation::default();
    assert!(!preparation.tray_ready(false, now));
    assert!(!preparation.tray_ready(true, now));
    assert!(!preparation.tray_ready(true, now + Duration::from_secs(29)));
    assert!(preparation.tray_ready(true, now + Duration::from_secs(30)));
    preparation.validation = Some(Arc::new(()));
    assert!(!preparation.tray_ready(true, now + Duration::from_secs(40)));
    assert!(!preparation.tray_ready(false, now + Duration::from_secs(41)));
    assert!(preparation.validation.is_none());
    assert!(!preparation.tray_ready(true, now + Duration::from_secs(42)));
}

#[cfg(windows)]
#[tokio::test]
async fn visible_startup_and_stale_preflight_cannot_handoff_an_installer() -> anyhow::Result<()> {
    use crate::updates::Validation;
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = workspace_tests::four_transfers(temp.path()).await?;
    library.rows.clear();
    library.loaded = true;
    library.updates = Some(UpdatePrefs { check: true, install: true });
    library.update_report = Some(report(Ok(Some("1.2.3"))));
    library.preparation.package = Some(crate::updates::tests::signed_fixture("1.2.3").await?);
    let ctx = Context::default();
    assert!(library.automatic_install_ready(&desktop));
    library.install_update_when_idle(&ctx, &desktop);
    assert!(library.preparation.validation.is_none() && !library.busy && !library.exit_requested);

    let token = Arc::new(());
    library.preparation.validation = Some(token.clone());
    library.finish_validation(&ctx, &desktop, 0, &token, Validation::Current);
    assert!(library.preparation.package.is_some() && library.accepts_shell_requests());
    library.hidden_in_tray = true;
    let new = Arc::new(());
    library.preparation.validation = Some(new.clone());
    library.finish_validation(&ctx, &desktop, 0, &token, Validation::Changed);
    assert!(library.preparation.package.is_some());
    library.finish_validation(&ctx, &desktop, 0, &new, Validation::Unavailable);
    assert!(library.preparation.package.is_some() && !library.automatic_install_ready(&desktop));

    library.update_report = Some(report(Ok(Some("1.2.3"))));
    library.preparation.validation = Some(new.clone());
    library.finish_validation(&ctx, &desktop, 0, &new, Validation::Changed);
    assert!(library.preparation.package.is_none() && library.next_automatic_download().is_none());
    let latest = report(Ok(Some("1.5.0")));
    library.preparation.checked(&latest);
    library.update_report = Some(latest);
    assert_eq!(library.next_automatic_download().unwrap().0, "1.5.0");
    assert!(!library.exit_requested && library.accepts_shell_requests());
    desktop.engine.stop().await;
    Ok(())
}
