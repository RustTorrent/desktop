use crate::{engine::TorrentRow, i18n::tr};
use std::collections::{HashMap, VecDeque};

const HISTORY_LIMIT: usize = 40;

pub(crate) fn transfer_error(raw: &str) -> &'static str {
    issue_message(crate::diagnostics::classify(raw))
}

pub(crate) fn issue_message(kind: crate::diagnostics::IssueKind) -> &'static str {
    use crate::diagnostics::IssueKind;
    tr(match kind {
        IssueKind::DiskFull => "No queda espacio en el disco de descarga.",
        IssueKind::DiskQuota => "Se ha alcanzado la cuota de almacenamiento de la carpeta de descarga.",
        IssueKind::Permission => "RustTorrent no tiene permiso para acceder a la carpeta de descarga.",
        IssueKind::FileInUse => "Otro proceso está usando un archivo de la descarga.",
        IssueKind::DriveUnavailable => "La carpeta de descarga ya no está disponible.",
        IssueKind::Io | IssueKind::Other => "La transferencia necesita atención.",
    })
}

#[derive(PartialEq, Debug)]
pub(crate) enum NoticeSource {
    Torrent(String),
    Metainfo,
    DownloadQueue,
    #[cfg(windows)]
    Bandwidth,
    #[cfg(windows)]
    Installer,
    #[cfg(windows)]
    UpdateSpace,
    Release(url::Url),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NoticeStatus {
    Info,
    Problem,
    Resolved,
}

#[derive(Debug)]
pub(crate) enum DesktopAlert {
    Transfer { hash: String, title: String, name: String, status: NoticeStatus },
    General { title: String, body: String },
}

impl DesktopAlert {
    pub(crate) fn into_text(self, show_transfer_names: bool) -> (String, String) {
        match self {
            Self::Transfer { title, name, .. } => (title, if show_transfer_names {
                name
            } else {
                tr("Abre RustTorrent para ver la transferencia.").into()
            }),
            Self::General { title, body } => (title, body),
        }
    }
}

pub(crate) struct Notice {
    pub(crate) id: u64,
    pub(crate) received: chrono::DateTime<chrono::Utc>,
    pub(crate) source: NoticeSource,
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) unread: bool,
    pub(crate) status: NoticeStatus,
}

impl Notice {
    pub(crate) fn new(
        source: NoticeSource, status: NoticeStatus, title: impl Into<String>, name: impl Into<String>,
    ) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Neither the slot nor the transfer hash uniquely identifies a notification.
        // IDs and receipt times last only for this session.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            received: chrono::Utc::now(),
            source, status, title: title.into(), name: name.into(), unread: true,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Observation {
    scheduled: bool,
    incident: Option<crate::diagnostics::IssueKind>,
    local_check: bool,
    share_pause: Option<u64>,
}

struct AnnouncedRelease {
    version: String,
    marker_saved: bool,
}

#[derive(Default)]
pub(crate) struct Notices {
    pub(crate) history: VecDeque<Notice>,
    last_release: Option<AnnouncedRelease>,
    observed: HashMap<String, Observation>,
    loaded: bool,
    queue_retrying: bool,
    missing_metainfo: bool,
    #[cfg(windows)]
    last_sample: Option<std::time::Instant>,
    #[cfg(windows)]
    pub(crate) activity: crate::windows_tray::Activity,
    #[cfg(windows)]
    desktop_alert: Option<DesktopAlert>,
    #[cfg(windows)]
    installer_alert: Option<(String, String)>,
    #[cfg(windows)]
    update_space_alert: Option<u64>,
    #[cfg(windows)]
    release_alert: Option<(String, String)>,
}

impl Notices {
    pub(crate) fn contains_transfer(&self, hash: &str) -> bool {
        self.observed.contains_key(hash)
    }

    fn trim_history(&mut self) {
        if self.history.len() <= HISTORY_LIMIT { return; }
        let mut archived = 0;
        self.history.retain(|notice| {
            if notice.status == NoticeStatus::Problem { return true; }
            archived += 1;
            archived <= HISTORY_LIMIT
        });
    }

    pub(crate) fn metainfo_status(&mut self, missing: bool) {
        if missing == self.missing_metainfo { return; }
        self.missing_metainfo = missing;
        if missing {
            self.history.retain(|notice| notice.source != NoticeSource::Metainfo);
            self.history.push_front(Notice::new(
                NoticeSource::Metainfo, NoticeStatus::Problem, tr("Se necesita el .torrent original"),
                tr("Abre el archivo .torrent original para recuperar esta transferencia."),
            ));
        } else if let Some(notice) = self.history.iter_mut().find(|notice| notice.source == NoticeSource::Metainfo) {
            notice.title = tr("No quedan índices pendientes.").into();
            notice.name.clear();
            notice.status = NoticeStatus::Resolved;
            self.trim_history();
        }
    }

    #[cfg(windows)]
    pub(crate) fn update_space(&mut self, error: Option<&str>) {
        let Some(error) = error else {
            self.update_space_alert = None;
            self.history.retain(|n| n.source != NoticeSource::UpdateSpace);
            return;
        };
        let title = tr("Actualización pendiente por falta de espacio");
        let detail = crate::i18n::message(error);
        if let Some(current) = self.history.iter_mut().find(|n| n.source == NoticeSource::UpdateSpace) {
            current.title = title.into();
            current.name = detail;
            return;
        }
        let notice = Notice::new(NoticeSource::UpdateSpace, NoticeStatus::Problem, title, detail);
        self.update_space_alert = Some(notice.id);
        self.history.push_front(notice);
        self.trim_history();
    }

    #[cfg(windows)]
    pub(crate) fn install_result(&mut self, outcome: crate::update_recovery::Outcome) {
        use crate::update_recovery::Outcome;
        let (status, title, detail) = match outcome {
            Outcome::Installed => {
                self.installer_alert = None;
                if let Some(previous) = self.history.iter_mut().find(|n|
                    n.source == NoticeSource::Installer && n.status == NoticeStatus::Problem)
                {
                    previous.title = tr("Actualización instalada").into();
                    previous.name.clear();
                    previous.status = NoticeStatus::Resolved;
                    self.trim_history();
                }
                return;
            }
            Outcome::Busy => (NoticeStatus::Problem, "Hay otra instalación en curso",
                "Cuando termine, vuelve a intentarlo desde Ajustes → Actualizaciones."),
            Outcome::Failed => (NoticeStatus::Problem, "Windows no pudo instalar la actualización",
                "Puedes volver a intentarlo desde Ajustes → Actualizaciones."),
            Outcome::Restart => (NoticeStatus::Info, "La actualización requiere reiniciar Windows",
                "Guarda tu trabajo y reinicia el equipo cuando te venga bien."),
        };
        let title = tr(title).to_owned();
        let name = tr(detail).to_owned();
        self.installer_alert = Some((title.clone(), name.clone()));
        self.history.retain(|n| n.source != NoticeSource::Installer);
        self.history.push_front(Notice::new(NoticeSource::Installer, status, title, name));
        self.trim_history();
    }
    #[cfg(windows)]
    pub(crate) fn bandwidth_result(&mut self, error: Option<String>) -> Option<(String, String)> {
        let previous = self.history.iter_mut().find(|n| n.source == NoticeSource::Bandwidth);
        let Some(detail) = error else {
            if let Some(previous) = previous.filter(|n| n.status == NoticeStatus::Problem) {
                previous.status = NoticeStatus::Resolved;
                previous.name = tr("Se han guardado los límites.").into();
                self.trim_history();
            }
            return None;
        };
        if previous.is_some_and(|n| n.status == NoticeStatus::Problem && n.name == detail) {
            return None;
        }
        self.history.retain(|n| n.source != NoticeSource::Bandwidth);
        let title = tr("Perfil de velocidad").to_owned();
        self.history.push_front(Notice::new(
            NoticeSource::Bandwidth, NoticeStatus::Problem, title.clone(), detail.clone(),
        ));
        Some((title, detail))
    }

    pub(crate) fn record_release(&mut self, state: &std::path::Path, report: &crate::updates::Check, installed: &str) {
        let Some(Ok(edition)) = &report.catalogue else { return };
        if !edition.compare(installed).is_gt() {
            return;
        }
        let already_shown = match &self.last_release {
            Some(last) => match edition.compare(&last.version) {
                std::cmp::Ordering::Less => return,
                std::cmp::Ordering::Equal if last.marker_saved => return,
                std::cmp::Ordering::Equal => true,
                std::cmp::Ordering::Greater => false,
            },
            None => false,
        };
        let marker = state.join("last-announced-release.json");
        let can_write = match std::fs::read(&marker) {
            Ok(data) => {
                if let Ok(previous) = serde_json::from_slice::<String>(&data)
                    && semver::Version::parse(&previous).is_ok()
                    && !edition.compare(&previous).is_gt()
                {
                    if self.last_release.as_ref().is_some_and(|last| !last.marker_saved) {
                        self.history.retain(|n| !matches!(n.source, NoticeSource::Release(_)));
                    }
                    self.last_release = Some(AnnouncedRelease {
                        version: previous,
                        marker_saved: true,
                    });
                    return;
                }
                true
            }
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        // Keep the bell usable while the profile is unavailable. A later check
        // retries the write before Windows gets a once-per-profile notification.
        let marker_saved = can_write && crate::folders::write_json(&marker, &edition.version).is_ok();
        self.last_release = Some(AnnouncedRelease {
            version: edition.version.clone(),
            marker_saved,
        });
        let title = crate::i18n::tf("Versión {0} disponible", &[&edition.version]);
        #[cfg(windows)]
        if marker_saved {
            self.release_alert = Some((title.clone(), tr("Abre RustTorrent para ver las novedades.").into()));
        }
        if already_shown {
            return;
        }
        self.history.retain(|n| !matches!(n.source, NoticeSource::Release(_)));
        self.history.push_front(Notice::new(
            NoticeSource::Release(edition.release_url()), NoticeStatus::Info, title,
            tr("Consulta las novedades y el instalador en GitHub."),
        ));
        self.trim_history();
    }

    pub(crate) fn apply_snapshot(
        &mut self, _started: std::time::Instant, rows: &[TorrentRow], queue_retrying: bool, missing: usize,
    ) -> bool {
        // The tray can sample a newer state while a library refresh reads slow file details.
        // Replaying an old 'downloading' row would announce the same completion twice.
        #[cfg(windows)]
        if self.last_sample.is_some_and(|sample| sample > _started) {
            return false;
        }
        self.sample_library(rows, queue_retrying, missing);
        true
    }

    pub(crate) fn sample_library(&mut self, rows: &[TorrentRow], queue_retrying: bool, missing: usize) {
        self.sample(rows, queue_retrying);
        self.metainfo_status(missing > 0);
        #[cfg(windows)]
        self.activity.include_missing(missing);
    }

    pub(crate) fn sample(&mut self, rows: &[TorrentRow], queue_retrying: bool) {
        let already_loaded = self.loaded;
        let transfer_alert = self.observe(rows);
        let first_failure = queue_retrying && !self.queue_retrying;
        if self.queue_retrying && !queue_retrying
            && let Some(notice) = self.history.iter_mut().find(|n| n.source == NoticeSource::DownloadQueue)
        {
            notice.title = tr("La cola se ha recuperado").into();
            notice.name = tr("RustTorrent ha aplicado el orden de descarga pendiente.").into();
            notice.status = NoticeStatus::Resolved;
            self.trim_history();
        }
        self.queue_retrying = queue_retrying;
        let alert = if first_failure {
            let title = tr("No se pudo avanzar la cola");
            let body = tr("RustTorrent volverá a intentarlo. Comprueba el espacio y los permisos de las carpetas de descarga y del perfil.");
            self.history.push_front(Notice::new(NoticeSource::DownloadQueue, NoticeStatus::Problem, title, body));
            already_loaded.then(|| DesktopAlert::General { title: title.into(), body: body.into() })
        } else {
            transfer_alert
        };
        #[cfg(windows)] {
            self.last_sample = Some(std::time::Instant::now());
            // A second sample can arrive before the tray consumes the first.
            // Discard its balloon as soon as that transfer is removed or recovers.
            if let Some(DesktopAlert::Transfer { hash, status, .. }) = &self.desktop_alert
                && !self.observed.get(hash).is_some_and(|row| *status != NoticeStatus::Problem || row.incident.is_some())
            {
                self.desktop_alert = None;
            }
            if alert.is_some() { self.desktop_alert = alert; }
        }
        #[cfg(not(windows))] let _ = alert;
    }

    #[cfg(windows)]
    pub(crate) fn needs_sample(&self) -> bool {
        self.last_sample.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(3))
    }

    #[cfg(windows)]
    pub(crate) fn take_alert(&mut self) -> Option<DesktopAlert> {
        self.desktop_alert.take()
            .or_else(|| self.installer_alert.take().map(|(title, body)| DesktopAlert::General { title, body }))
            .or_else(|| {
                let id = self.update_space_alert.take()?;
                let notice = self.history.iter().find(|n| n.id == id && n.unread)?;
                Some(DesktopAlert::General { title: notice.title.clone(), body: notice.name.clone() })
            })
            .or_else(|| self.release_alert.take().map(|(title, body)| DesktopAlert::General { title, body }))
    }

    pub(crate) fn local_check_started(&mut self, hash: &str) {
        self.observed.entry(hash.to_owned()).or_default().local_check = true;
    }

    fn observe(&mut self, rows: &[TorrentRow]) -> Option<DesktopAlert> {
        let mut next = HashMap::with_capacity(rows.len());
        let mut fresh = Vec::new();
        #[cfg(windows)]
        { self.activity = Default::default(); }
        for row in rows {
            #[cfg(windows)]
            self.activity.record(row);
            let old = self.observed.get(&row.info_hash).copied().unwrap_or_default();
            let scheduled = matches!(row.state, "downloading" | "queued")
                || (old.local_check && row.state == "checking");
            let failure = row.issue_kind();
            // A recovered drive can return to a verified pause or its queue slot.
            let folder_rechecked = old.incident == Some(crate::diagnostics::IssueKind::DriveUnavailable)
                && row.progress_available && matches!(row.state, "paused" | "queued");
            // A retry starts another live writer even if every peer is stalled.
            // A verified peer piece proves a write succeeded in this live session.
            let writing_again = row.state == "downloading" && row.verified_peer_bytes > 0;
            let receipt = row.share_pause.last;
            let paused = receipt.filter(|(id, _)| Some(*id) != old.share_pause);
            let healthy = failure.is_none()
                && (writing_again || row.state == "complete" || folder_rechecked || paused.is_some());
            let incident = if healthy { None } else { failure.or(old.incident) };
            // A short disk check can finish between tray samples. A new live
            // session has received zero bytes if the data was entirely local.
            let local_check = old.local_check && row.state != "complete" && failure.is_none();
            next.insert(row.info_hash.clone(), Observation {
                scheduled, incident, local_check, share_pause: receipt.map(|(id, _)| id),
            });
            let (title, status) = if let Some(kind) = failure {
                if old.incident == failure { continue; }
                crate::diagnostics::transfer_issue(kind);
                (issue_message(kind), NoticeStatus::Problem)
            } else if let Some((_, target)) = paused {
                let reason = if target == u16::MAX {
                    tr("Descarga completada · En pausa")
                } else {
                    tr("Ratio alcanzado · En pausa")
                };
                (reason, NoticeStatus::Info)
            } else if row.state == "complete"
                && !row.share_pause.due(row.payload)
                && old.scheduled
                && (!old.local_check || row.verified_peer_bytes > 0)
            {
                (tr("Descarga completada"), NoticeStatus::Info)
            } else { continue; };
            fresh.push(Notice::new(NoticeSource::Torrent(row.info_hash.clone()), status, title, row.name.clone()));
        }
        // Reconcile the previous batch in one pass, including when a whole
        // drive goes away and hundreds of transfers change cause together.
        self.history.retain_mut(|notice| {
            if notice.status != NoticeStatus::Problem { return true; }
            let NoticeSource::Torrent(hash) = &notice.source else { return true };
            let Some(current) = next.get(hash) else { return false };
            if current.incident.is_none() {
                notice.status = NoticeStatus::Resolved;
                return true;
            }
            self.observed.get(hash).is_some_and(|old| old.incident == current.incident)
        });
        let added = fresh.len();
        for notice in fresh { self.history.push_front(notice); }
        self.trim_history();
        self.observed = next;
        if std::mem::replace(&mut self.loaded, true) && added > 0
            && let Some(last) = self.history.front()
            && let NoticeSource::Torrent(hash) = &last.source
        {
            return Some(if added == 1 {
                DesktopAlert::Transfer { hash: hash.clone(), title: last.title.clone(), name: last.name.clone(), status: last.status }
            } else {
                DesktopAlert::General { title: "RustTorrent".into(), body: crate::i18n::tf("{0} avisos de transferencias", &[&added]) }
            });
        }
        None
    }
}

#[cfg(test)]
#[path = "notices/tests.rs"]
mod event_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(windows)]
    fn identifies_the_windows_disk_full_chain_in_any_ui_language() {
        assert_eq!(transfer_error("error writing to file 0\nCaused by:\n  Speicherplatz fehlt. (os error 112)"), tr("No queda espacio en el disco de descarga."));
        assert_eq!(transfer_error("connection reset"), tr("La transferencia necesita atención."));
    }
}
