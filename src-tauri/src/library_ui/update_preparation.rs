use super::*;
use crate::updates::{Check, Package, storage::Progress};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Preparation {
    active: Option<Download>,
    #[cfg(windows)]
    tray_since: Option<Instant>,
    #[cfg(windows)]
    validation: Option<Arc<()>>,
    pub(super) handoff_job: Option<u64>,
    #[cfg(windows)]
    handoff_offer: Option<String>,
    // A manual download, cancellation or late space failure requires an explicit
    // decision even if the monitor confirms the same version again.
    manual_only: Option<String>,
    attempted: bool,
    #[cfg(windows)]
    previous_install: Option<semver::Version>,
    pub(super) package: Option<Package>,
    pub(super) error: Option<String>,
    // A space problem can precede the first byte of the MSI. Key it to the
    // offer, independently of whether a verified package is available.
    space_offer: Option<String>,
}

struct Download {
    version: String,
    cancel: CancellationToken,
    manual: bool,
    progress: Arc<Progress>,
}

impl Preparation {
    #[cfg(windows)]
    pub(super) fn restore_attempt(&mut self, version: semver::Version) {
        let same_version = |offer: &str|
            semver::Version::parse(offer).is_ok_and(|v| v.cmp_precedence(&version).is_eq());
        if let Some(active) = &self.active && !active.manual && same_version(&active.version) {
            active.cancel.cancel();
        }
        if self.package.as_ref().is_some_and(|p| same_version(&p.version)) {
            self.package = None;
        }
        if self.space_offer.as_deref().is_some_and(same_version) {
            self.clear_error();
        }
        self.previous_install = Some(version);
    }

    #[cfg(windows)]
    pub(super) fn tray_ready(&mut self, idle: bool, now: Instant) -> bool {
        // A quick hide and restore must never turn into an app restart.
        if !idle {
            self.tray_since = None;
            if self.handoff_job.is_none() {
                self.validation = None;
            }
            return false;
        }
        let since = *self.tray_since.get_or_insert(now);
        self.validation.is_none() && now.saturating_duration_since(since) >= Duration::from_secs(30)
    }

    pub(super) fn accepting_download(&self) -> bool {
        self.active.as_ref().is_some_and(|d| !d.cancel.is_cancelled())
    }

    pub(super) fn downloading(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn automatic_in_flight(&self) -> bool {
        self.active.as_ref().is_some_and(|d| !d.manual && !d.cancel.is_cancelled())
    }

    pub(super) fn progress(&self) -> Option<(u64, Option<u64>)> {
        self.active.as_ref().map(|d| d.progress.snapshot())
    }

    pub(super) fn cancel_download(&mut self) {
        if let Some(active) = &self.active && !active.cancel.is_cancelled() {
            self.manual_only = Some(active.version.clone());
            // Keep this job until the worker acknowledges cancellation. Its
            // queued result cannot be mistaken for a subsequent download.
            active.cancel.cancel();
        }
    }

    fn clear_error(&mut self) {
        self.space_offer = None;
        self.error = None;
    }

    pub(super) fn discard_package(&mut self) {
        #[cfg(windows)]
        { self.validation = None; }
        if let Some(package) = self.package.take() {
            self.manual_only = Some(package.version.clone());
            self.clear_error();
        }
    }

    pub(super) fn automatic_ready(&self, report: Option<&Check>) -> bool {
        self.manual_only.is_none() && self.confirmed(report)
    }

    pub(super) fn disable_automatic(&mut self) {
        self.attempted = false;
        if let Some(download) = &self.active && !download.manual {
            download.cancel.cancel();
        }
    }

    pub(super) fn checked(&mut self, report: &Check) {
        // A failed check says nothing about a previously authenticated package.
        let Some(Ok(offer)) = &report.signed else { return };
        let offered = offer.as_deref();
        #[cfg(windows)]
        if self.handoff_offer.as_deref() != offered {
            self.handoff_offer = None;
        }
        if self.manual_only.as_deref() != offered {
            self.manual_only = None;
        }
        if let Some(download) = &self.active && Some(download.version.as_str()) != offered {
            download.cancel.cancel();
        }
        if self.package.as_ref().is_some_and(|p| Some(p.version.as_str()) != offered) {
            self.package = None;
            #[cfg(windows)]
            { self.validation = None; }
        }
        // One automatic attempt per successful check. An ordinary repaint never retries a failure.
        self.attempted = self.package.is_some() || self.active.as_ref().is_some_and(|d| !d.cancel.is_cancelled());
        if self.space_offer.is_none() || self.space_offer.as_deref() != offered {
            self.clear_error();
        }
    }

    pub(super) fn begin(&mut self, version: &str, manual: bool) -> Option<CancellationToken> {
        if self.handoff_job.is_some() || self.active.is_some() || self.package.is_some() || (!manual && self.attempted) { return None }
        if !manual && self.manual_only.as_deref() == Some(version) { return None }
        #[cfg(windows)]
        if !manual && self.previous_install.as_ref().is_some_and(|previous|
            semver::Version::parse(version).is_ok_and(|v| v.cmp_precedence(previous).is_eq()))
        {
            return None;
        }
        let token = CancellationToken::new();
        if manual { self.manual_only = Some(version.to_owned()); }
        self.active = Some(Download {
            version: version.to_owned(), cancel: token.clone(), manual, progress: Arc::default(),
        });
        self.attempted = true;
        // Keep one incident across automatic retries. A repeated failure
        // should update its missing byte count without ringing the tray again.
        if self.space_offer.as_deref() != Some(version) { self.clear_error(); }
        Some(token)
    }

    pub(super) fn finish(&mut self, result: Option<anyhow::Result<Package>>) {
        let Some(download) = self.active.take() else { return };
        self.clear_error();
        if download.cancel.is_cancelled() { return }
        match result {
            Some(Ok(package)) if package.version == download.version => self.package = Some(package),
            Some(Err(error)) => {
                #[cfg(windows)]
                if let Some(reason) = crate::updates::storage::space_message(&error) {
                    self.space_offer = Some(download.version);
                    self.error = Some(reason.to_owned());
                    return;
                }
                self.error = Some(crate::message(error));
            }
            _ => {}
        }
    }

    pub(super) fn confirmed(&self, report: Option<&Check>) -> bool {
        self.package.as_ref().is_some_and(|p| report.and_then(Check::installable) == Some(p.version.as_str()))
    }

    #[cfg(windows)]
    pub(super) fn defer_install(&mut self, job: u64, package: Package, error: String) {
        if self.handoff_job != Some(job) { return }
        self.handoff_job = None;
        // A withdrawn offer invalidates even an otherwise reusable package.
        if self.handoff_offer.take().as_deref() != Some(package.version.as_str()) { return }
        self.manual_only = Some(package.version.clone());
        self.space_offer = Some(package.version.clone());
        self.package = Some(package);
        self.error = Some(error);
    }
}

impl LibraryUi {
    #[cfg(windows)]
    pub(super) fn sync_update_notice(&self) {
        let reason = self.preparation.space_offer.as_ref().and(self.preparation.error.as_deref());
        self.notices.lock().unwrap_or_else(|e| e.into_inner()).update_space(reason);
    }

    pub(crate) fn accepts_shell_requests(&self) -> bool {
        #[cfg(windows)]
        if self.exit_requested { return false; }
        self.preparation.handoff_job.is_none()
    }

    #[cfg(windows)]
    pub(crate) fn resume_after_update(&mut self, result: crate::update_recovery::Receipt) {
        // A fresh process checks its channel immediately. Leave the failed version
        // available for manual retry without sending a tray session into a restart loop.
        let outcome = result.confirmed_outcome();
        self.preparation.restore_attempt(result.version);
        self.sync_update_notice();
        self.notices.lock().unwrap_or_else(|e| e.into_inner()).install_result(outcome);
    }
    fn next_automatic_download(&mut self) -> Option<(String, CancellationToken)> {
        let prefs = self.updates.unwrap_or_default();
        if !prefs.check || !prefs.install || self.checking_updates.is_some() { return None }
        let version = self.update_report.as_ref()?.installable()?;
        let token = self.preparation.begin(version, false)?;
        Some((version.to_owned(), token))
    }

    pub(super) fn prepare_update(&mut self, ctx: &Context, desktop: &Arc<Desktop>) {
        let Some((version, token)) = self.next_automatic_download() else { return };
        self.spawn_download(ctx, desktop, version, token);
    }

    fn spawn_download(&self, ctx: &Context, desktop: &Arc<Desktop>, version: String, token: CancellationToken) {
        let Some(active) = &self.preparation.active else { return };
        let progress = active.progress.clone();
        let (sender, wake) = (self.sender.clone(), ctx.clone());
        desktop.runtime.spawn(async move {
            let result = fetch(version, token, progress).await;
            let _ = sender.send((0, Ok(Change::DownloadedUpdate(result))));
            wake.request_repaint_of(egui::ViewportId::ROOT);
        });
    }

    pub(super) fn request_update_install(&mut self, ctx: &Context, desktop: &Arc<Desktop>, pending_settings: bool) {
        if self.busy || self.checking_updates.is_some() { return }
        let Some(version) = self.update_report.as_ref().and_then(Check::installable) else { return };
        if self.preparation.confirmed(self.update_report.as_ref()) {
            if self.install_block(pending_settings).is_some() { return }
            self.handoff_update(ctx, desktop, false);
        } else if let Some(token) = self.preparation.begin(version, true) {
            self.spawn_download(ctx, desktop, version.to_owned(), token);
        }
    }

    pub(super) fn refresh_offer(&mut self) {
        // A replacement may have shipped while the package was downloading.
        // Never allow that stale offer to start another download on repaint.
        self.preparation.package = None;
        self.preparation.clear_error();
        if let Some(report) = self.update_report.as_mut() {
            report.signed = None;
        }
        if let Some(monitor) = &self.update_monitor {
            self.checking_updates = Some(crate::i18n::active());
            monitor.check_now();
        }
    }

    #[cfg(not(windows))]
    pub(super) fn handoff_update(&mut self, ctx: &Context, desktop: &Arc<Desktop>, hidden: bool) {
        self.handoff_update_with(ctx, desktop, move |package| package.install(hidden));
    }

    #[cfg(windows)]
    pub(super) fn handoff_update(&mut self, ctx: &Context, desktop: &Arc<Desktop>, hidden: bool) {
        if self.busy || !self.accepts_shell_requests() || self.preparation.validation.is_some() {
            return;
        }
        let Some(package) = &self.preparation.package else { return };
        let validate = package.validate_latest();
        let token = Arc::new(());
        self.preparation.validation = Some(token.clone());
        let task = async move { Ok(Change::InstallValidated(token, validate.await)) };
        if hidden {
            // Keep Explorer and the tray responsive while checking the feed.
            let (tx, wake) = (self.sender.clone(), ctx.clone());
            desktop.runtime.spawn(async move {
                let _ = tx.send((0, task.await));
                wake.request_repaint_of(egui::ViewportId::ROOT);
            });
        } else {
            // Explicit confirmation belongs to the attached or detached editor.
            self.run(ctx, desktop, task);
            self.preparation.handoff_job = Some(self.job);
        }
    }

    #[cfg(windows)]
    pub(super) fn finish_validation(
        &mut self, ctx: &Context, desktop: &Arc<Desktop>, job: u64,
        token: &Arc<()>, validation: crate::updates::Validation,
    ) {
        use crate::updates::Validation;
        let automatic = job == 0;
        if !automatic {
            if self.preparation.handoff_job != Some(job) { return; }
            self.preparation.handoff_job = None;
        }
        if !self.preparation.validation.as_ref().is_some_and(|active| Arc::ptr_eq(active, token)) {
            return;
        }
        self.preparation.validation = None;
        if !self.preparation.confirmed(self.update_report.as_ref()) { return; }
        match validation {
            Validation::Changed => self.refresh_offer(),
            Validation::Unavailable => {
                // Keep the verified bytes while offline, without starting MSI.
                if let Some(report) = &mut self.update_report {
                    report.signed = Some(Err(()));
                }
                if let Some(monitor) = &self.update_monitor {
                    monitor.retry_package(Instant::now());
                }
            }
            Validation::Current => {
                if self.checking_updates.is_some() { return; }
                if automatic && (!self.hidden_in_tray || !self.automatic_install_ready(desktop)) {
                    return;
                }
                if !automatic && (self.detached_file.is_some() || self.watch.is_some()
                    || self.play_after_selection.is_some() || self.shell_delivery_pending
                    || !self.queue.is_empty() || !self.magnet_batches.is_empty()
                    || !self.native_editors.is_empty()
                    || !matches!(self.dialog, Some(Dialog::Settings(_))))
                {
                    return;
                }
                self.handoff_update_with(ctx, desktop, move |package| package.install(automatic));
            }
        }
    }

    fn handoff_update_with(
        &mut self,
        ctx: &Context,
        desktop: &Arc<Desktop>,
        #[cfg(windows)] install: impl FnOnce(&mut Package) -> anyhow::Result<()> + Send + 'static,
        #[cfg(target_os = "linux")] install: impl FnOnce(Package) -> anyhow::Result<()> + Send + 'static,
    ) {
        if self.busy || !self.accepts_shell_requests() { return }
        let Some(package) = self.preparation.package.take() else { return };
        self.preparation.attempted = true;
        self.preparation.clear_error();
        #[cfg(windows)]
        {
            self.sync_update_notice();
            self.preparation.handoff_offer = Some(package.version.clone());
        }
        self.run(ctx, desktop, async move {
            tokio::task::spawn_blocking(move || {
                #[cfg(windows)]
                {
                    let mut package = package;
                    if let Err(error) = install(&mut package) {
                        if let Some(reason) = crate::updates::storage::space_message(&error) {
                            return Ok(Change::InstallDeferred(package, reason.to_owned()));
                        }
                        return Err(crate::message(error));
                    }
                }
                #[cfg(target_os = "linux")]
                install(package).map_err(crate::message)?;
                Ok(Change::Installed)
            }).await.map_err(crate::message)?
        });
        // A detached Settings window owns its own busy flag. The handoff is
        // process-wide and must defer Explorer even when the manager is idle.
        self.preparation.handoff_job = Some(self.job);
    }
}

async fn fetch(version: String, cancel: CancellationToken, progress: Arc<Progress>) -> Option<anyhow::Result<Package>> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = crate::updates::download(&version, &progress) => Some(result),
    }
}
