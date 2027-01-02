//! A local .torrent draft can move between the library and its own viewport.
use super::*;
use crate::engine::create::Plan;
use jobs::{Export, Job, Outcome};
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

mod jobs;
mod layout;
mod publish;
#[cfg(test)]
mod tests;

const PRIVATE_HINT: &str = "Un torrent privado necesita un tracker.";
const MAX_TRACKER_TEXT: usize = 256 * 8192;

struct Saved {
    path: PathBuf,
    metadata: Arc<Vec<u8>>,
}

static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);

pub(in crate::library_ui) struct Creator {
    id: u64,
    plan: Option<Arc<Plan>>,
    piece: Option<u32>,
    private: bool,
    text: String,
    urls: Result<Vec<Url>, String>,
    preview: bool,
    filter: String,
    visible: Vec<usize>,
    reset_scroll: bool,
    work: Option<Job>,
    error: Option<String>,
    saved: Option<Saved>,
    publish: Option<publish::Review>,
}

impl Default for Creator {
    fn default() -> Self {
        Self {
            id: NEXT_DRAFT.fetch_add(1, Ordering::Relaxed),
            plan: None, piece: None, private: false, text: String::new(), urls: Ok(Vec::new()),
            preview: false, filter: String::new(), visible: Vec::new(), reset_scroll: true,
            work: None, error: None, saved: None, publish: None,
        }
    }
}

impl LibraryUi {
    pub(in crate::library_ui) fn new_creator(&mut self) {
        if self.busy || self.dialog.is_some() { return; }
        self.error = None;
        self.dialog = Some(Dialog::Create(Box::default()));
    }
}

pub(in crate::library_ui) fn shortcut(ctx: &Context) -> bool {
    ctx.input_mut(|i| {
        let fresh = i.raw.events.iter().any(|event| matches!(event,
            egui::Event::Key { key: Key::N, pressed: true, repeat: false, modifiers, .. }
                if modifiers.matches_exact(egui::Modifiers::COMMAND)));
        fresh && i.consume_key(egui::Modifiers::COMMAND, Key::N)
    })
}

fn parse(text: &str) -> Result<Vec<Url>, String> {
    if text.len() > MAX_TRACKER_TEXT {
        return Err(tr("La lista de trackers es demasiado larga.").to_owned());
    }
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() { continue; }
        let url = crate::trackers::import_url(line)
            .ok_or_else(|| tf("Revisa el tracker de la línea {0}.", &[&(i + 1)]))?;
        if !seen.insert(crate::trackers::comparison_key(url.as_str()).into_owned()) { continue; }
        if urls.len() >= crate::trackers::MAX_TRACKERS {
            return Err(tr("Se admiten hasta 256 trackers por torrent.").to_owned());
        }
        urls.push(url);
    }
    Ok(urls)
}

impl Creator {
    fn edited(&mut self) {
        self.publish = None;
        self.saved = None;
        self.error = None;
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(outcome) = self.work.as_mut().and_then(|job| job.poll(ctx)) else { return };
        let inspecting = self.work.take().is_some_and(|job| job.inspecting());
        self.complete(outcome, inspecting);
    }

    fn complete(&mut self, outcome: Outcome, inspecting: bool) {
        match outcome {
            Outcome::Inspected(plan) => {
                self.edited();
                self.plan = Some(plan);
                self.preview = false;
                self.filter.clear();
                self.visible.clear();
            }
            Outcome::Saved(path) => {
                self.error = None;
                self.saved = Some(path);
                self.preview = false;
            }
            Outcome::Failed(msg) => {
                // A failed replacement must never export the last successful selection.
                if inspecting {
                    self.plan = None;
                    self.filter.clear();
                    self.visible.clear();
                }
                self.error = Some(msg);
                self.saved = None;
                self.preview = false;
            }
            Outcome::Dismissed => {}
        }
    }

    fn hint(&self) -> Option<&str> {
        match self.urls.as_ref() {
            Err(msg) => Some(msg),
            Ok(urls) if self.private && urls.is_empty() => Some(tr(PRIVATE_HINT)),
            _ => None,
        }
    }

    fn ready(&self) -> bool {
        self.publish.is_none() && self.work.is_none() && self.plan.is_some() && self.hint().is_none()
    }

    fn submit(&mut self, ctx: &Context, desktop: &Arc<Desktop>) {
        let (Some(plan), Ok(trackers)) = (self.plan.as_ref(), parse(&self.text)) else { return };
        if !self.ready() || (self.private && trackers.is_empty()) { return; }
        let export = Export { plan: plan.clone(), trackers, private: self.private, piece: self.piece };
        self.edited();
        self.work = Some(Job::export(ctx, desktop, export));
    }

    pub(super) fn escape(&mut self) -> bool {
        if self.publish.take().is_some() {
            return true;
        }
        if let Some(job) = &self.work {
            // Wait for the worker's receipt. Saving may already have succeeded.
            job.cancel();
        } else if self.preview && !self.filter.is_empty() {
            self.reset_scroll = true;
            self.filter.clear();
            self.visible.clear();
        } else if self.preview {
            self.preview = false;
        } else {
            return false;
        }
        true
    }
}
