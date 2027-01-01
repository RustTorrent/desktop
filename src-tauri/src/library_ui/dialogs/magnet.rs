use super::*;
use crate::engine::{MagnetLookup, MagnetLookupFailure};
use crate::engine::magnet_progress::{MagnetProgress, MagnetTrackerReport};
use crate::imports::{attach_trackers, editable_magnet_trackers, magnet_identity};

mod batch;

pub(in crate::library_ui) struct Draft {
    url: String,
    batch: Option<Box<batch::Batch>>,
    input_error: Option<String>,
    trackers: String,
    sources_for: Option<librqbit::dht::Id20>,
    focus_trackers: bool,
    search: Option<Search>,
}

struct Search {
    progress: MagnetProgress,
    reports: Vec<MagnetTrackerReport>,
    sampled: Option<(Instant, bool)>,
    failure: Option<MagnetLookupFailure>,
}

pub(super) enum Action { Start, Edit, Cancel }

impl Draft {
    pub(super) fn edits_link(&self, link: &str, request: Option<&crate::shell_open::OpenItem>) -> bool {
        if self.multiple() { return false; }
        let Some(crate::shell_open::OpenItem::Magnet(original)) = request else {
            return self.url.trim() == link;
        };
        // Preserve edits to tracker sources. Replacing the torrent itself releases
        // the old request so it can be reviewed independently.
        original == link && (self.url.trim() == link || magnet_identity(&self.url)
            .is_none_or(|current| magnet_identity(link) == Some(current)))
    }

    pub(super) fn new(url: String) -> Self {
        Self {
            sources_for: magnet_identity(&url),
            url,
            batch: None,
            input_error: None,
            trackers: String::new(),
            focus_trackers: false,
            search: None,
        }
    }

    fn sync_sources(&mut self) {
        // Keep the last valid identity across incomplete edits. A private tracker
        // from the previous magnet must never be attached to a different torrent.
        if let Some(hash) = magnet_identity(&self.url)
            && self
                .sources_for
                .replace(hash)
                .is_some_and(|old| old != hash)
        {
            self.trackers.clear();
        }
    }

    pub(super) fn searching(&self) -> bool {
        self.search.is_some()
    }

    pub(in crate::library_ui) fn failed(&mut self, reason: MagnetLookupFailure) {
        if let Some(search) = &mut self.search {
            search.failure = Some(reason);
        }
    }

    pub(super) fn can_retry(&self) -> bool {
        self.search.as_ref().is_some_and(|search| search.failure.is_some())
    }

    pub(super) fn form(&mut self, ui: &mut Ui, opening: bool, enter: bool, manual: bool, height: f32) -> (bool, bool) {
        let focus = self.prepare_links(ui, opening, manual);
        if self.multiple() {
            return (self.links_form(ui, focus, height), false);
        }
        let label = tr("Enlace magnet");
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.url)
                .id(ui.make_persistent_id("magnet-url"))
                .min_size(vec2(0., CONTROL_HEIGHT))
                .vertical_align(Align::Center)
                .hint_text("magnet:?xt=urn:btih:…")
                .desired_width(f32::INFINITY),
        );
        ui.ctx()
            .accesskit_node_builder(edit.id, |n| n.set_label(label));
        if focus {
            edit.request_focus();
        }
        if edit.changed() {
            self.input_error = None;
            self.sync_sources();
        }
        if let Some(message) = &self.input_error {
            ui.ctx().accesskit_node_builder(edit.id, |node| {
                node.set_invalid(egui::accesskit::Invalid::True);
                node.set_description(message.as_str());
            });
            ui.colored_label(Palette::of(ui).oxide, message);
        }
        let group = if self.trackers.is_empty() && !self.focus_trackers {
            "Añadir trackers"
        } else {
            "Trackers"
        };
        egui::CollapsingHeader::new(tr(group))
            .id_salt("magnet-trackers")
            .open(self.focus_trackers.then_some(true))
            .show(ui, |ui| {
                ui.label(tr("Una dirección por línea"));
                let area = ui.add(
                    egui::TextEdit::multiline(&mut self.trackers)
                        .id(ui.make_persistent_id("magnet-tracker-lines"))
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.ctx()
                    .accesskit_node_builder(area.id, |n| n.set_label(tr("Trackers del magnet")));
                if self.focus_trackers {
                    area.request_focus();
                    area.scroll_to_me(Some(Align::Center));
                    self.focus_trackers = false;
                }
            });
        (self.input_error.is_none() && !self.url.trim().is_empty(), enter && edit.lost_focus())
    }

    pub(super) fn start(&mut self) -> Result<(String, MagnetProgress), String> {
        // Check the original text before a URL round trip can strip embedded
        // control characters. Discovery validates the final URL again.
        if let Err(issue) = crate::imports::parse_magnet(&self.url) {
            let error = tr(issue.message()).to_owned();
            self.input_error = Some(error.clone());
            return Err(error);
        }
        self.sync_sources();
        let extra = self
            .trackers
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        let url = attach_trackers(self.url.trim().to_owned(), extra)?;
        let progress = MagnetProgress::default();
        self.search = Some(Search {
            progress: progress.clone(),
            reports: Vec::new(),
            sampled: None,
            failure: None,
        });
        Ok((url, progress))
    }

    pub(super) fn edit_sources(&mut self) {
        self.search = None;
        if let Some((url, trackers)) = editable_magnet_trackers(&self.url, &self.trackers) {
            self.url = url;
            self.trackers = trackers;
        }
        self.focus_trackers = true;
    }

    pub(super) fn show_search(&mut self, ui: &mut Ui, running: bool) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if running || search.failure.is_some() {
            search_status(ui, search.failure);
        }
        if running {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let now = Instant::now();
        if search.sampled.is_none_or(|(last, was_running)| {
            was_running != running
                || (running && now.duration_since(last) >= Duration::from_secs(1))
        }) {
            search.reports = search.progress.snapshot();
            search
                .reports
                .sort_by_key(|report| report.failure.is_none());
            search.sampled = Some((now, running));
        }
        let (first, rest) = search.reports.split_at(search.reports.len().min(2));
        for report in first {
            report_row(ui, report, running);
        }
        if !rest.is_empty() {
            ui.collapsing(tr("Otros trackers"), |ui| {
                for report in rest {
                    report_row(ui, report, running);
                }
            });
        }
    }

    pub(super) fn split_actions(&self, ui: &Ui) -> bool {
        if !self.searching() { return false; }
        let font = egui::TextStyle::Button.resolve(ui.style());
        let widths = ["Cancelar", "Editar fuentes…", "Reintentar"].map(|key| {
            let text = ui.painter().layout_no_wrap(tr(key).into(), font.clone(), ui.visuals().text_color());
            (text.size().x + 2. * TEXT_BUTTON_INSET).ceil().max(88.)
        });
        widths.iter().sum::<f32>() + 2. * ui.spacing().item_spacing.x > ui.available_width()
    }

    pub(super) fn footer(&self, ui: &mut Ui, can_start: bool, can_cancel: bool, split: bool) -> Option<Action> {
        let mut action = None;
        let show_edit = self.searching();
        let button = |key| egui::Button::new(tr(key)).min_size(vec2(88., CONTROL_HEIGHT));
        ui.scope(|ui| {
            ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
            if split && ui.add(button("Editar fuentes…")).clicked() { action = Some(Action::Edit); }
            ui.horizontal(|ui| {
                if ui.add_enabled(can_cancel, button("Cancelar")).clicked() { action = Some(Action::Cancel); }
                if show_edit && !split && ui.add(button("Editar fuentes…")).clicked() { action = Some(Action::Edit); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !show_edit || self.can_retry() {
                        let label = if self.multiple() { "Revisar enlaces" }
                            else if show_edit { "Reintentar" } else { "Ver archivos" };
                        if primary_button(ui, tr(label), can_start).on_hover_text("Ctrl+Enter").clicked() {
                            action = Some(Action::Start);
                        }
                    }
                });
            });
        });
        action
    }
}

fn search_status(ui: &mut Ui, failure: Option<MagnetLookupFailure>) {
    let searching = tr("Buscando los archivos del magnet…");
    let missing = tr("Ningún par ha enviado la lista de archivos.");
    let expired = tr("Se agotó el tiempo de espera de la lista de archivos.");
    let status = match failure {
        None => searching,
        Some(MagnetLookupFailure::SourcesExhausted) => missing,
        Some(MagnetLookupFailure::TimedOut) => expired,
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let icon_size = ui.text_style_height(&egui::TextStyle::Body);
    let width = ui.available_width();
    let text_width = (width - icon_size - ui.spacing().item_spacing.x).max(1.);
    let colors = Palette::of(ui);
    // Keep the footer under the pointer when a one-line search ends in a longer status.
    let height = [searching, missing, expired].iter().map(|label| {
        ui.painter().layout((*label).into(), font.clone(), colors.ink, text_width).size().y
    }).fold(icon_size, f32::max);
    ui.allocate_ui_with_layout(vec2(width, height), Layout::left_to_right(Align::Center), |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(icon_size, icon_size), Sense::hover());
        if failure.is_some() {
            icon(ui, rect, Icon::Warning, colors.secondary);
        } else {
            egui::Spinner::new().color(colors.secondary).paint_at(ui, rect);
        }
        ui.add(egui::Label::new(status).wrap());
    });
}

impl LibraryUi {
    pub(super) fn lookup_magnet(&mut self, ctx: &Context, d: &Arc<Desktop>, draft: &mut Draft, category: Option<String>) {
        let (url, progress) = match draft.start() {
            Ok(search) => search,
            Err(_) if draft.input_error.is_some() => { self.error = None; return; }
            Err(error) => { self.error = Some(error); return; }
        };
        let view = self.view.unwrap_or_else(|| ViewPrefs::load(&d.state_dir));
        let token = CancellationToken::new();
        self.cancel = Some(token.clone());
        let worker = d.clone();
        self.run(ctx, d, async move {
            match worker.engine.discover_magnet_observed(url, token, progress).await {
                Ok(None) => Ok(Change::Close),
                Ok(Some(MagnetLookup::Existing(transfer))) => Ok(Change::Present(Dialog::duplicate(transfer))),
                Ok(Some(MagnetLookup::Metadata { bytes, peers })) =>
                    Dialog::review_import(&worker, bytes, peers, view, category).await,
                Err(error) => match error.downcast_ref::<MagnetLookupFailure>() {
                    Some(reason) => Ok(Change::MagnetUnavailable(*reason)),
                    None => Err(crate::message(error)),
                },
            }
        });
    }
}

fn report_row(ui: &mut Ui, report: &MagnetTrackerReport, running: bool) {
    let name = match report.occurrence {
        Some(index) => format!("{} ({index})", report.origin),
        None => report.origin.clone(),
    };
    ui.add(egui::Label::new(RichText::new(&name).strong()).truncate())
        .on_hover_text(name);
    ui.horizontal_wrapped(|ui| {
        let status = report
            .failure
            .map(inspector::tracker_failure)
            .unwrap_or_else(|| tr("Anuncio recibido").to_owned());
        ui.label(status);
        if report.attempts > 1 {
            ui.weak(tf("{0} intentos", &[&report.attempts]));
        }
        if running && let Some(retry) = report.retry_in {
            ui.separator();
            let seconds = retry.as_secs();
            ui.weak(if seconds == 0 {
                tr("Reintento pendiente").to_owned()
            } else {
                tf("Reintento en {0} s", &[&seconds])
            });
        }
    });
}

#[cfg(test)]
mod tests;
