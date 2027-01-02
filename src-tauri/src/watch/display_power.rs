//! A local video may defer idle sleep only while it keeps presenting frames.
//! The expiry runs off the UI thread: a minimized window can stop repainting.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::runtime::Handle;
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            Power::{
                PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
                PowerRequestSystemRequired, PowerSetRequest,
            },
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    },
    core::PWSTR,
};

use crate::player::PlayState;

const GRACE: Duration = Duration::from_secs(8);
const RETRY: Duration = Duration::from_secs(30);

// Power requests are counted. Make exactly one pair per active interval.
// Never include a media name, folder, peer or transfer identifier in the reason.
struct Request(OwnedHandle);

impl Request {
    fn acquire() -> windows::core::Result<Self> {
        let mut reason: Vec<u16> = "RustTorrent video playback\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        // SAFETY: context points to a terminated UTF-16 reason for the entire
        // call. PowerCreateRequest returns a new handle owned by this request.
        unsafe {
            let raw = PowerCreateRequest(&context)?;
            let owned = OwnedHandle::from_raw_handle(raw.0);
            PowerSetRequest(raw, PowerRequestSystemRequired)?;
            if let Err(error) = PowerSetRequest(raw, PowerRequestDisplayRequired) {
                let _ = PowerClearRequest(raw, PowerRequestSystemRequired);
                return Err(error);
            }
            Ok(Self(owned))
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let raw = HANDLE(self.0.as_raw_handle());
        // SAFETY: both counts were acquired before constructing Self. The
        // owned handle remains open until this destructor returns.
        unsafe {
            let _ = PowerClearRequest(raw, PowerRequestDisplayRequired);
            let _ = PowerClearRequest(raw, PowerRequestSystemRequired);
        }
    }
}

struct Held<T> {
    _request: T,
    until: Instant,
}

type Slot<T> = Arc<Mutex<Option<Held<T>>>>;

fn expire<T: Send + 'static>(runtime: &Handle, slot: &Slot<T>, mut deadline: Instant) {
    let weak = Arc::downgrade(slot);
    runtime.spawn(async move {
        loop {
            tokio::time::sleep_until(deadline.into()).await;
            let Some(slot) = weak.upgrade() else { return };
            let mut held = slot.lock().unwrap();
            let Some(current) = held.as_ref() else { return };
            if current.until <= Instant::now() {
                *held = None;
                return;
            }
            deadline = current.until;
        }
    });
}

#[derive(Default)]
pub(super) struct DisplayPower {
    hidden_in_tray: bool,
    held: Option<Slot<Request>>,
    last_frame: Option<i64>,
    retry: Option<Instant>,
}

impl DisplayPower {
    pub(super) fn active(&self) -> bool {
        self.held.as_ref().is_some_and(|slot| slot.lock().unwrap().is_some())
    }

    pub(super) fn release(&mut self) {
        self.held = None;
        self.last_frame = None;
    }

    fn set_hidden_in_tray(&mut self, hidden: bool) {
        // The tray hides every viewport. A hidden HWND need not be minimized,
        // and there may be no further render pass after the close command.
        self.hidden_in_tray = hidden;
        if hidden {
            self.release();
        }
    }

    fn present(&mut self, runtime: &Handle, stamp: i64, now: Instant) {
        if self.hidden_in_tray
            || self.last_frame == Some(stamp)
            || self.retry.is_some_and(|at| at > now)
        {
            return;
        }
        self.last_frame = Some(stamp);
        let until = now + GRACE;
        if let Some(slot) = &self.held {
            let mut held = slot.lock().unwrap();
            if let Some(active) = held.as_mut().filter(|h| h.until > now) {
                active.until = until;
                return;
            }
        }
        // A system sleep can retire requests even if no UI timeouts ran.
        self.held = None;
        let Ok(request) = Request::acquire() else {
            self.retry = Some(now + RETRY);
            return;
        };
        self.retry = None;
        let slot = Arc::new(Mutex::new(Some(Held { _request: request, until })));
        expire(runtime, &slot, until);
        self.held = Some(slot);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Activity {
    Stop,
    Waiting,
    Frame(i64),
}

fn activity(visible: bool, state: Option<PlayState>, picture: Option<i64>) -> Activity {
    match state {
        Some(PlayState::Playing) if visible => picture.map_or(Activity::Waiting, Activity::Frame),
        Some(PlayState::Buffering) if visible => Activity::Waiting,
        _ => Activity::Stop,
    }
}

impl super::Watch {
    pub(crate) fn set_hidden_in_tray(&mut self, hidden: bool) {
        self.display_power.set_hidden_in_tray(hidden);
    }

    pub(super) fn update_display_power(&mut self, ctx: &eframe::egui::Context, new_picture: bool) {
        let visible = self.options.keep_screen_on
            && !self.file.audio_only
            && self.local_output()
            && self.failure.is_none()
            && self.resume_at.is_none()
            && self.pause_request != Some(true)
            && !self.local_file_ended
            && !ctx.input(|i| i.viewport().minimized == Some(true))
            && (self.detached || self.media.as_ref().is_some_and(|m| m.library_visible()));

        // Repaints, seeking, album artwork and repeated decoder callbacks for a
        // paused picture must not extend a stalled transfer's grace period.
        let picture = self.status.filter(|_| {
            new_picture && self.frame.is_some() && self.reading.notice.is_none()
                && self.pending_seek.is_none() && !self.reading.waiting_preview
        }).map(|s| self.frame_pts_us.unwrap_or_else(|| s.time_ms.saturating_mul(1000)));
        match activity(visible, self.status.map(|s| s.state), picture) {
            Activity::Stop => self.display_power.release(),
            Activity::Waiting => {}
            Activity::Frame(stamp) => self.display_power.present(&self.desktop.runtime, stamp, Instant::now()),
        }
    }
}

#[cfg(test)]
mod tests;
