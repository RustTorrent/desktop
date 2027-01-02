use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
    mpsc,
};

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton as Button,
        SystemMediaTransportControlsButtonPressedEventArgs,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RPC_E_CHANGED_MODE, WPARAM},
        System::WinRT::{
            ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED,
            RoInitialize, RoUninitialize,
        },
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{GetForegroundWindow, IsIconic, IsWindowVisible, WM_APPCOMMAND, WM_NCDESTROY},
        },
    },
    core::{HSTRING, Result, factory},
};

use crate::{WatchFile, player::PlayState, watch::TransportAction};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Press {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

struct Mailbox {
    send: mpsc::Sender<Press>,
    ctx: egui::Context,
    fallback_buttons: AtomicU8,
}

impl Mailbox {
    fn post(&self, button: Press) {
        if self.send.send(button).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

pub(crate) struct MediaControls {
    hwnd: HWND,
    mailbox: Arc<Mailbox>,
    inbox: mpsc::Receiver<Press>,
    system: Option<SystemSession>,
    keys: Option<FocusedKeys>,
}

impl MediaControls {
    pub(crate) fn attach(frame: &eframe::Frame, ctx: &egui::Context) -> Option<Self> {
        let RawWindowHandle::Win32(window) = frame.window_handle().ok()?.as_raw() else {
            return None;
        };
        let hwnd = HWND(window.hwnd.get() as _);
        let (send, inbox) = mpsc::channel();
        let mailbox = Arc::new(Mailbox {
            send,
            ctx: ctx.clone(),
            fallback_buttons: AtomicU8::new(0),
        });
        let system = SystemSession::new(hwnd, mailbox.clone()).ok();
        let keys = if system.is_none() {
            FocusedKeys::attach(hwnd, mailbox.clone())
        } else {
            None
        };
        Some(Self {
            hwnd,
            mailbox,
            inbox,
            system,
            keys,
        })
    }

    pub(crate) fn library_visible(&self) -> bool {
        // Only the attached player uses the library HWND. Detached playback
        // has its own viewport and can continue if only the manager is minimized.
        unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() }
    }

    pub(crate) fn next_press(&self) -> Option<Press> {
        self.inbox.try_recv().ok()
    }

    pub(crate) fn publish(
        &mut self,
        file: &WatchFile,
        state: Option<PlayState>,
        local: bool,
        previous: bool,
        next: bool,
    ) {
        let snapshot = Snapshot {
            index: file.index,
            state,
            local,
            previous,
            next,
        };
        if let Some(session) = self.system.as_mut() {
            if session.last == Some(snapshot) || session.update(file, snapshot).is_ok() {
                return;
            }
            self.system.take();
            self.keys = FocusedKeys::attach(self.hwnd, self.mailbox.clone());
        }
        let (_, play, pause) = transport_state(state, local);
        let flags = u8::from(play)
            | (u8::from(pause) << 1)
            | (u8::from(previous) << 2)
            | (u8::from(next) << 3);
        self.mailbox
            .fallback_buttons
            .store(flags, Ordering::Relaxed);
    }
}

#[derive(PartialEq, Clone, Copy)]
struct Snapshot {
    index: usize,
    state: Option<PlayState>,
    local: bool,
    previous: bool,
    next: bool,
}

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self> {
        // The winit event thread can already belong to a COM apartment.
        unsafe {
            match RoInitialize(RO_INIT_SINGLETHREADED) {
                Err(e) if e.code() == RPC_E_CHANGED_MODE => RoInitialize(RO_INIT_MULTITHREADED)?,
                result => result?,
            }
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

struct SystemSession {
    controls: SystemMediaTransportControls,
    token: i64,
    last: Option<Snapshot>,
    _apartment: Apartment,
}

impl SystemSession {
    fn new(hwnd: HWND, mailbox: Arc<Mailbox>) -> Result<Self> {
        let apartment = Apartment::enter()?;
        let factory =
            factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        let controls: SystemMediaTransportControls = unsafe { factory.GetForWindow(hwnd)? };
        let token = controls.ButtonPressed(&TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, args| {
            if let Some(args) = args.as_ref() {
                let press = match args.Button()? {
                    Button::Play => Press::Play,
                    Button::Pause => Press::Pause,
                    Button::Next => Press::Next,
                    Button::Previous => Press::Previous,
                    _ => return Ok(()),
                };
                mailbox.post(press);
            }
            Ok(())
        }))?;
        Ok(Self {
            controls,
            token,
            last: None,
            _apartment: apartment,
        })
    }

    fn update(&mut self, file: &WatchFile, next: Snapshot) -> Result<()> {
        if self.last.is_none_or(|old| old.index != next.index) {
            let display = self.controls.DisplayUpdater()?;
            display.ClearAll()?;
            let title = HSTRING::from(file.name.rsplit(['/', '\\']).next().unwrap_or(&file.name));
            display.SetAppMediaId(&HSTRING::from(format!("{}/{}", file.hash, file.index)))?;
            if file.audio_only {
                display.SetType(MediaPlaybackType::Music)?;
                display.MusicProperties()?.SetTitle(&title)?;
            } else {
                display.SetType(MediaPlaybackType::Video)?;
                display.VideoProperties()?.SetTitle(&title)?;
            }
            display.Update()?;
        }
        let (status, can_play, can_pause) = transport_state(next.state, next.local);
        self.controls.SetIsPlayEnabled(can_play)?;
        self.controls.SetIsPauseEnabled(can_pause)?;
        self.controls.SetIsPreviousEnabled(next.previous)?;
        self.controls.SetIsNextEnabled(next.next)?;
        self.controls.SetPlaybackStatus(status)?;
        if self.last.is_none() {
            self.controls.SetIsEnabled(true)?;
        }
        self.last = Some(next);
        Ok(())
    }
}

fn transport_state(state: Option<PlayState>, local: bool) -> (MediaPlaybackStatus, bool, bool) {
    let status = match state {
        None | Some(PlayState::Opening | PlayState::Buffering) => MediaPlaybackStatus::Changing,
        Some(PlayState::Playing) => MediaPlaybackStatus::Playing,
        Some(PlayState::Paused) => MediaPlaybackStatus::Paused,
        Some(PlayState::Ended | PlayState::Stopped | PlayState::Error) => MediaPlaybackStatus::Stopped,
    };
    let action = TransportAction::for_state(state, local);
    (status, matches!(action, Some(TransportAction::Play | TransportAction::Replay)), action == Some(TransportAction::Pause))
}

impl Drop for SystemSession {
    fn drop(&mut self) {
        let _ = self.controls.RemoveButtonPressed(self.token);
        let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = self.controls.SetIsEnabled(false);
        if let Ok(display) = self.controls.DisplayUpdater() {
            let _ = display.ClearAll();
            let _ = display.Update();
        }
    }
}

struct FocusedKeys {
    hwnd: HWND,
    id: usize,
}

impl FocusedKeys {
    fn attach(hwnd: HWND, mailbox: Arc<Mailbox>) -> Option<Self> {
        // This reference belongs to the window subclass until removal or WM_NCDESTROY.
        let id = Arc::into_raw(mailbox) as usize;
        if unsafe { SetWindowSubclass(hwnd, Some(app_command), id, id) }.as_bool() {
            Some(Self { hwnd, id })
        } else {
            unsafe { drop(Arc::from_raw(id as *const Mailbox)) };
            None
        }
    }
    fn detach(hwnd: HWND, id: usize) {
        if unsafe { RemoveWindowSubclass(hwnd, Some(app_command), id) }.as_bool() {
            unsafe { drop(Arc::from_raw(id as *const Mailbox)) };
        }
    }
}
impl Drop for FocusedKeys {
    fn drop(&mut self) {
        Self::detach(self.hwnd, self.id);
    }
}

unsafe extern "system" fn app_command(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        FocusedKeys::detach(hwnd, id);
    } else if msg == WM_APPCOMMAND && unsafe { GetForegroundWindow() } == hwnd {
        let mailbox = unsafe { &*(data as *const Mailbox) };
        if let Some(button) = focused_command(lp)
            && mailbox.fallback_buttons.load(Ordering::Relaxed) & button.mask() != 0
        {
            mailbox.post(button);
            return LRESULT(1);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

impl Press {
    fn mask(self) -> u8 {
        match self {
            Self::Play => 1,
            Self::Pause => 2,
            Self::Toggle => 3,
            Self::Previous => 4,
            Self::Next => 8,
        }
    }
}

fn focused_command(lp: LPARAM) -> Option<Press> {
    // GET_APPCOMMAND_LPARAM strips the mouse/keyboard device bits from the high word.
    match (lp.0 as usize >> 16) & 0x0fff {
        11 => Some(Press::Next),
        12 => Some(Press::Previous),
        14 => Some(Press::Toggle),
        46 => Some(Press::Play),
        47 => Some(Press::Pause),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_fallback_handles_transport_and_leaves_volume_to_windows() {
        for (command, expected) in [
            (11, Press::Next),
            (12, Press::Previous),
            (14, Press::Toggle),
            (46, Press::Play),
            (47, Press::Pause),
        ] {
            assert_eq!(
                focused_command(LPARAM((0x8000 | command) << 16)),
                Some(expected)
            );
        }
        for command in [8, 9, 10, 13] {
            assert_eq!(focused_command(LPARAM(command << 16)), None);
        }
        assert_eq!(
            transport_state(Some(PlayState::Paused), true),
            (MediaPlaybackStatus::Paused, true, false)
        );
        assert_eq!(
            transport_state(Some(PlayState::Playing), true),
            (MediaPlaybackStatus::Playing, false, true)
        );
        assert_eq!(transport_state(None, true), (MediaPlaybackStatus::Changing, false, false));
        assert_eq!(transport_state(Some(PlayState::Opening), true), (MediaPlaybackStatus::Changing, false, true));
        assert_eq!(transport_state(Some(PlayState::Opening), false), (MediaPlaybackStatus::Changing, false, false));
    }
}
