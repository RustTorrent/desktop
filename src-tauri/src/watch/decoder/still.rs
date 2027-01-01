use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::matroska::preview::{PreviewTrack, marker_gap_ms};
use crate::{
    player::{VideoFrame, paused_frame},
    stream::ReadActivity,
};

mod input;

// A second click supersedes the first. Only one auxiliary decoder can own
// buffers, including while a cancelled decoder is releasing its native handles.
static DECODER: Semaphore = Semaphore::const_new(1);

#[derive(Default)]
pub(super) struct Still {
    header: Option<Arc<input::Header>>,
    request: Option<Request>,
    preroll: Option<paused_frame::Signature>,
    resuming: Option<paused_frame::Handoff>,
    held: bool,
}

struct Request {
    at: i64,
    cancel: CancellationToken,
    frame: mpsc::Receiver<paused_frame::PausedPicture>,
    displayed: bool,
    handoff: Option<paused_frame::Handoff>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Still {
    pub(super) fn new(track: Option<PreviewTrack>, prefix: Option<(&[u8], u64)>) -> Self {
        Self {
            header: input::Header::new(track, prefix).map(Arc::new),
            ..Self::default()
        }
    }

    pub(super) fn reset(&mut self) {
        self.request = None;
        self.preroll = None;
        self.resuming = None;
        self.held = false;
    }

    pub(super) fn resume(&mut self) {
        if let Some(mut request) = self.request.take() {
            self.resuming = request.handoff.take();
        }
        self.held = false;
        self.preroll = None;
    }

    pub(super) fn interrupt_handoff(&mut self, pause: bool) {
        if let Some(handoff) = &mut self.resuming {
            handoff.restart();
            self.held |= pause;
        }
    }

    pub(super) fn resuming(&self) -> bool { self.resuming.is_some() && !self.held }

    pub(super) fn ended(&mut self) {
        self.resuming = None;
        self.held = true;
    }

    pub(super) fn remember_preroll(&mut self, frame: &VideoFrame) {
        if !self.request.as_ref().is_some_and(|r| r.displayed) {
            self.preroll = paused_frame::Signature::from_frame(frame);
        }
    }

    pub(super) fn present(
        &mut self,
        frame: Option<VideoFrame>,
        now: Instant,
    ) -> Option<VideoFrame> {
        if self.held || self.request.as_ref().is_some_and(|r| r.displayed) {
            return None;
        }
        let Some(handoff) = &mut self.resuming else {
            return frame;
        };
        let released = match frame {
            Some(frame) => handoff.observe(frame, now),
            None => handoff.expire(now),
        };
        if handoff.finished() {
            self.resuming = None;
        }
        released
    }

    pub(super) fn take(&mut self) -> Option<(i64, VideoFrame)> {
        let request = self.request.as_mut()?;
        let result = request.frame.try_recv().ok()?;
        request.handoff = result
            .neighbours
            .handoff(&result.frame, self.preroll.take());
        request.displayed = true;
        Some((request.at, result.frame))
    }

    pub(super) fn request(
        &mut self,
        at: i64,
        source: &ReadActivity,
        stop: &CancellationToken,
        runtime: &tokio::runtime::Handle,
        resources: &std::path::Path,
        monitor: [u32; 2],
    ) {
        if self.request.as_ref().is_some_and(|r| r.at == at) {
            return;
        }
        self.request = None;
        self.resuming = None;
        let Some(header) = self.header.clone() else {
            return;
        };
        let cancel = stop.child_token();
        let (output, frame) = mpsc::sync_channel(1);
        self.request = Some(Request {
            at,
            cancel: cancel.clone(),
            frame,
            displayed: false,
            handoff: None,
        });
        let source = source.clone();
        let revoked = source.lifetime();
        let resources = PathBuf::from(resources);
        runtime.spawn(async move {
            let prepare = async {
                // Coalesce rapid keyboard and accessibility seeks.
                tokio::time::sleep(Duration::from_millis(60)).await;
                let track = header.resolve(&source).await?;
                let (slot, gop) = input::prepare(&source, &track, at).await?;
                Some((slot, track, gop))
            };
            let result = tokio::select! {
                _ = revoked.cancelled() => None,
                result = cancel.run_until_cancelled(prepare) => result.flatten(),
            };
            drop(source);
            let Some((slot, track, gop)) = result else {
                return;
            };
            let cancel_worker = cancel.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _slot = slot;
                let stopped = || cancel_worker.is_cancelled() || revoked.is_cancelled();
                if stopped() {
                    return;
                }
                let gap = marker_gap_ms(gop.timestamps_us.len());
                if !stopped()
                    && let Some(mut frame) = paused_frame::decode(
                        &resources,
                        &gop.bytes,
                        gap,
                        (gop.selected, gop.timestamps_us.len()),
                        track.dimensions(),
                        monitor,
                        stopped,
                    )
                    && !stopped()
                {
                    frame.frame.media_pts_us = Some(gop.timestamps_us[gop.selected]);
                    let _ = output.send(frame);
                }
            })
            .await;
        });
    }
}
