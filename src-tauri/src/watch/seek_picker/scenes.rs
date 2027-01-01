use super::{SeekPicker, Watch};
use crate::engine::scenes::{Edit, Scene};
use crate::i18n::tr;
use crate::player::PlayState;
use eframe::egui;
use tokio::sync::oneshot;

type Reply = Result<Vec<Scene>, String>;

struct Request {
    reply: oneshot::Receiver<Reply>,
    editing: bool,
}

#[derive(Default)]
pub(in crate::watch) struct Scenes {
    pub(in crate::watch) entries: Vec<Scene>,
    revision: Option<u64>,
    request: Option<Request>,
    pub(super) load_error: Option<String>,
}

impl Scenes {
    pub(super) fn loading(&self) -> bool {
        self.request.as_ref().is_some_and(|r| !r.editing)
    }

    pub(super) fn editing(&self) -> bool {
        self.request.as_ref().is_some_and(|r| r.editing)
    }
}

impl Watch {
    pub(in crate::watch) fn scene_time(&self) -> Option<i64> {
        let status = self.playback_status()?;
        if self.scrub.active() || self.pending_seek.is_some() || self.reading.waiting_preview || self.reading.notice.is_some()
            || self.resume_at.is_some() || self.local_timeline.reopening
            || !matches!(status.state, PlayState::Playing | PlayState::Paused)
            || !self.can_seek() || status.time_ms < 0 || status.time_ms >= self.length()
        {
            return None;
        }
        if !self.file.audio_only && self.cast.receiver.is_none() && !self.airplay_running() && self.frame.is_none() {
            return None;
        }
        Some(status.time_ms)
    }

    pub(in crate::watch) fn open_scene_editor(&mut self, ctx: &egui::Context) {
        if let Some(at) = self.scene_time() && !self.scenes.editing() {
            self.seek_picker = Some(SeekPicker::new_scene(ctx, at, &self.scenes.entries));
        }
    }

    pub(in crate::watch) fn poll_scenes(&mut self, ctx: &egui::Context) {
        let completed = self.scenes.request.as_mut().and_then(|request| {
            use oneshot::error::TryRecvError;
            let reply = match request.reply.try_recv() {
                Ok(reply) => reply,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Closed) => Err(tr(if request.editing {
                    "No se pudo guardar el cambio."
                } else { "No se pudieron cargar las escenas." }).into()),
            };
            Some((request.editing, reply))
        });
        if let Some((editing, reply)) = completed {
            self.scenes.request = None;
            match reply {
                Ok(entries) => {
                    self.scenes.entries = entries;
                    self.scenes.load_error = None;
                    if editing && let Some(picker) = self.seek_picker.as_mut() {
                        picker.focus_scene = picker.scene_editor.take().map(|editor| editor.at_ms());
                        picker.edit_error = None;
                    }
                }
                Err(error) if editing => {
                    if let Some(picker) = self.seek_picker.as_mut() {
                        picker.edit_error = Some(error);
                    } else {
                        self.message = Some(error);
                    }
                    // Another window may have renamed or removed the original.
                    self.scenes.revision = None;
                }
                Err(error) => self.scenes.load_error = Some(error),
            }
        }
        if self.scenes.request.is_none()
            && self.scenes.revision != Some(self.desktop.engine.scenes_revision())
        {
            self.request_scenes(ctx, None);
        }
    }

    pub(super) fn request_scenes(&mut self, ctx: &egui::Context, edit: Option<Edit>) {
        let app = self.desktop.clone();
        let file = self.file.clone();
        let ctx = ctx.clone();
        let (send, reply) = oneshot::channel();
        self.scenes.revision = Some(app.engine.scenes_revision());
        self.scenes.request = Some(Request { reply, editing: edit.is_some() });
        self.desktop.runtime.spawn(async move {
            let result = match edit {
                Some(edit) => app.engine.edit_scene(file.id, &file.hash, file.index, edit).await,
                None => app.engine.scenes(file.id, &file.hash, file.index).await,
            };
            let _ = send.send(result.map_err(crate::message));
            ctx.request_repaint();
        });
    }
}
