use std::{collections::HashMap, path::PathBuf, sync::mpsc};

use eframe::egui;
use tokio::runtime::Handle;

use super::decoder::{self, FileProgress};

enum Update {
    Read(u64, anyhow::Result<HashMap<usize, FileProgress>>),
    Forgot(anyhow::Result<()>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn reopening_the_list_recovers_from_an_unreadable_history_and_forgetting_keeps_the_other_episode() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reproductor.json");
        let hash = "a".repeat(40);
        std::fs::write(&path, b"{")?;
        let mut list = PlaylistHistory::new(path.clone(), hash.clone());
        let ctx = egui::Context::default();
        let runtime = Handle::current();
        let timeout = Duration::from_secs(5);
        tokio::time::timeout(timeout, async {
            while list.poll(true, &runtime, &ctx).is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await?;
        assert!(list.files.is_empty());
        list.poll(false, &runtime, &ctx);
        std::fs::write(&path, serde_json::to_vec(&serde_json::json!({
            "files": [[format!("{hash}/2"), 37000]],
            "finished": [format!("{hash}/1")], "speed": 1.0, "volume": 80, "muted": false
        }))?)?;
        tokio::time::timeout(timeout, async {
            while list.files.len() != 2 {
                list.poll(true, &runtime, &ctx);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await?;
        list.forget(1, &runtime, &ctx);
        tokio::time::timeout(timeout, async {
            while list.files.contains_key(&1) {
                list.poll(true, &runtime, &ctx);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await?;
        assert_eq!(list.files.get(&2), Some(&FileProgress::Resume(37000)));
        assert_eq!(decoder::file_progress(&path, &hash)?, list.files);
        Ok(())
    }
}

/// Each player window owns one torrent. All profile I/O runs off the render thread.
pub(super) struct PlaylistHistory {
    path: PathBuf,
    hash: String,
    pub(super) files: HashMap<usize, FileProgress>,
    revision: Option<u64>,
    loading: bool,
    failed_read: bool,
    sender: mpsc::Sender<Update>,
    updates: mpsc::Receiver<Update>,
}

impl PlaylistHistory {
    pub(super) fn new(path: PathBuf, hash: String) -> Self {
        let (sender, updates) = mpsc::channel();
        Self {
            path, hash, files: HashMap::new(), revision: None,
            loading: false, failed_read: false, sender, updates,
        }
    }

    pub(super) fn poll(&mut self, visible: bool, runtime: &Handle, ctx: &egui::Context) -> Option<&'static str> {
        let mut notice = None;
        for update in self.updates.try_iter() {
            match update {
                Update::Read(revision, result) => {
                    self.loading = false;
                    if revision != decoder::progress_revision() {
                        continue;
                    }
                    self.revision = Some(revision);
                    match result {
                        Ok(files) => {
                            self.files = files;
                            self.failed_read = false;
                        }
                        Err(_) => {
                            self.files.clear();
                            self.failed_read = true;
                            if visible {
                                notice = Some("No se pudo leer el progreso de reproducción.");
                            }
                        }
                    }
                }
                Update::Forgot(Err(_)) => notice = Some("No se pudo olvidar el progreso de este archivo."),
                Update::Forgot(Ok(())) => {}
            }
        }
        if !visible {
            if self.failed_read {
                self.revision = None;
            }
            return notice;
        }
        let revision = decoder::progress_revision();
        if !self.loading && self.revision != Some(revision) {
            self.loading = true;
            let path = self.path.clone();
            let hash = self.hash.clone();
            self.run(runtime, ctx, move || Update::Read(revision, decoder::file_progress(&path, &hash)));
        }
        notice
    }

    pub(super) fn forget(&self, index: usize, runtime: &Handle, ctx: &egui::Context) {
        let path = self.path.clone();
        let key = format!("{}/{}", self.hash, index);
        self.run(runtime, ctx, move || Update::Forgot(decoder::forget_saved_position(&path, &key)));
    }

    fn run(&self, runtime: &Handle, ctx: &egui::Context, work: impl FnOnce() -> Update + Send + 'static) {
        let sender = self.sender.clone();
        let viewport = ctx.viewport_id();
        let repaint = ctx.clone();
        runtime.spawn_blocking(move || {
            if sender.send(work()).is_ok() {
                repaint.request_repaint_of(viewport);
                repaint.request_repaint_of(egui::ViewportId::ROOT);
            }
        });
    }
}
