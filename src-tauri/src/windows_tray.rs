mod activity;
pub(crate) use activity::Activity;

use crate::{
    bandwidth::{BandwidthStatus, ProfileChoice, ProfileDuration, next_change_label},
    i18n::{tf, tr},
    library_ui::byte_limit_label,
    notices::DesktopAlert,
};
use anyhow::{Context as _, Result, ensure};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
        UI::{
            Shell::{
                DefSubclassProc, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
                NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS,
                NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICON_VERSION_4,
                NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, RemoveWindowSubclass, SetWindowSubclass,
                Shell_NotifyIconGetRect, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CheckMenuRadioItem, CreatePopupMenu, GetCursorPos, GetSystemMetrics,
                GetWindowRect, GetWindowThreadProcessId, HICON, HMENU, IDI_APPLICATION, IMAGE_ICON,
                IsIconic, IsWindowVisible, KillTimer, LR_SHARED, LoadImageW, MF_BYCOMMAND, MF_POPUP,
                MF_SEPARATOR, MF_STRING, PostMessageW, RegisterWindowMessageW, SM_CXSMICON,
                HWND_TOP, SM_CYSMICON, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
                SetForegroundWindow, SetMenuDefaultItem, SetTimer, SetWindowPos,
                ShowWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN,
                TPM_RIGHTBUTTON, TPM_WORKAREA, TRACK_POPUP_MENU_FLAGS, TrackPopupMenu, WM_CLOSE,
                WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_NCDESTROY, WM_NULL, WM_PAINT, WM_RBUTTONUP,
                WM_TIMER,
            },
        },
    },
    core::{HSTRING, Owned, w},
};

const ICON_ID: u32 = 1;
const KEY_SELECT: u32 = NIN_SELECT | 1;
const SHOW: usize = 1;
const EXIT: usize = 2;
const NORMAL: usize = 3;
const ALTERNATIVE: usize = 4;
const SCHEDULE: usize = 5;
const NOTIFICATIONS: usize = 6;
const SET_LIMITS: usize = 7;
const FINISH_TEMPORARY: usize = 8;
const DURATION_BASE: usize = 9;

pub(crate) trait TrayBandwidth: Send + Sync {
    fn status(&self) -> BandwidthStatus;
    fn select(&self, mode: ProfileChoice);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayDestination {
    Notifications,
    Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayAction {
    Show,
    Open(TrayDestination),
    Exit,
}

pub(crate) struct NativeTray {
    hook: Rc<Hook>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct TrayPreferences {
    pub close_to_tray: bool,
    pub notify: bool,
    pub transfer_names: bool,
}

enum Request {
    Restore,
    Notify(DesktopAlert),
    Summary(Summary),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Summary {
    pub activity: Activity,
    // None means there is no history. Some(0) keeps read notices accessible.
    pub unread: Option<usize>,
    pub language: crate::i18n::Preference,
}

struct Mailbox {
    hwnd: isize,
    message: u32,
    sender: Sender<Request>,
    alive: AtomicBool,
    installed: AtomicBool,
    notifications_enabled: AtomicBool,
    bandwidth: OnceLock<Arc<dyn TrayBandwidth>>,
}

#[derive(Clone)]
pub(crate) struct TrayHandle(Arc<Mailbox>);

impl TrayHandle {
    pub(crate) fn set_bandwidth(&self, bandwidth: Arc<dyn TrayBandwidth>) {
        let _ = self.0.bandwidth.set(bandwidth);
    }

    pub(crate) fn restore(&self) {
        self.post(Request::Restore);
    }

    pub(crate) fn summary(&self, summary: Summary) {
        self.post(Request::Summary(summary));
    }

    pub(crate) fn notify(&self, alert: DesktopAlert) {
        if self.0.installed.load(Ordering::Acquire) && self.0.notifications_enabled.load(Ordering::Acquire) {
            self.post(Request::Notify(alert));
        }
    }

    // A hidden window may not get an ordinary invalidation from the compositor.
    // Deliver one frame on the UI thread when background initialization completes.
    pub(crate) fn redraw(&self) {
        self.wake(WM_PAINT);
    }

    fn post(&self, request: Request) {
        if self.0.sender.send(request).is_ok() {
            self.wake(self.0.message);
        }
    }

    fn wake(&self, message: u32) {
        let hwnd = HWND(self.0.hwnd as _);
        if self.0.alive.load(Ordering::Acquire) {
            let mut owner = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut owner));
            }
            if owner == std::process::id() {
                // A posted window message is delivered even with all viewports hidden.
                let _ = unsafe { PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0)) };
            }
        }
    }
}

// All calls, including the subclass procedure, execute on the window's UI thread.
struct Hook {
    hwnd: HWND,
    icon: HICON,
    callback: u32,
    taskbar_created: u32,
    ctx: egui::Context,
    action: Cell<Option<TrayAction>>,
    preferences: Cell<TrayPreferences>,
    handle: TrayHandle,
    inbox: Receiver<Request>,
    tip: Cell<[u16; 128]>,
    unread: Cell<Option<usize>>,
    version_four: Cell<bool>,
    closed: Cell<bool>,
    retries: Cell<u8>,
}

impl NativeTray {
    pub(crate) fn new(frame: &impl HasWindowHandle, ctx: &egui::Context) -> Result<Self> {
        let RawWindowHandle::Win32(window) = frame.window_handle()?.as_raw() else {
            anyhow::bail!("Windows no ha creado la ventana de la biblioteca.")
        };
        let hwnd = HWND(window.hwnd.get() as _);
        let instance = HINSTANCE(
            window
                .hinstance
                .context("Falta la instancia de la ventana.")?
                .get() as _,
        );
        // build.rs embeds the application's multi-resolution icon as resource 32512.
        // LR_SHARED keeps this handle valid for the lifetime of the executable.
        let icon = unsafe {
            LoadImageW(
                Some(instance),
                IDI_APPLICATION,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            )?
        };
        let callback = unsafe { RegisterWindowMessageW(w!("RustTorrent.TrayCallback")) };
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let dispatch = unsafe { RegisterWindowMessageW(w!("RustTorrent.TrayDispatch")) };
        ensure!(
            callback != 0 && taskbar_created != 0 && dispatch != 0,
            "Windows no pudo registrar los mensajes del área de notificación."
        );
        let (sender, inbox) = mpsc::channel();
        let handle = TrayHandle(Arc::new(Mailbox {
            hwnd: window.hwnd.get(),
            message: dispatch,
            sender,
            alive: AtomicBool::new(true),
            installed: AtomicBool::new(false),
            notifications_enabled: AtomicBool::new(false),
            bandwidth: OnceLock::new(),
        }));
        let hook = Rc::new(Hook {
            hwnd,
            icon: HICON(icon.0),
            callback,
            taskbar_created,
            ctx: ctx.clone(),
            action: Cell::new(None),
            preferences: Cell::new(TrayPreferences::default()),
            handle,
            inbox,
            tip: Cell::new(shell_text("RustTorrent")),
            unread: Cell::new(None),
            version_four: Cell::new(false),
            closed: Cell::new(false),
            retries: Cell::new(0),
        });
        // This reference belongs to the subclass until removal or WM_NCDESTROY.
        let id = Rc::into_raw(hook.clone()) as usize;
        if !unsafe { SetWindowSubclass(hwnd, Some(window_proc), id, id) }.as_bool() {
            unsafe {
                drop(Rc::from_raw(id as *const Hook));
            }
            anyhow::bail!("Windows no pudo conectar el icono con la biblioteca.")
        }
        hook.install(id);
        Ok(Self { hook })
    }

    pub(crate) fn available(&self) -> bool {
        self.hook.handle.0.installed.load(Ordering::Acquire)
    }

    pub(crate) fn handle(&self) -> TrayHandle {
        self.hook.handle.clone()
    }

    pub(crate) fn action(&self) -> Option<TrayAction> {
        self.hook.action.take()
    }

    pub(crate) fn raise_manager(&self) {
        // A focused manager can still sit below a newly created player. Order it once
        // without making it topmost, moving it, or activating a different application.
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        unsafe {
            let _ = SetWindowPos(self.hook.hwnd, Some(HWND_TOP), 0, 0, 0, 0, flags);
        }
    }

    pub(crate) fn set_preferences(&self, preferences: TrayPreferences) {
        self.hook.preferences.set(preferences);
        self.hook.handle.0.notifications_enabled.store(preferences.notify, Ordering::Release);
    }
}

fn shell_text<const N: usize>(text: &str) -> [u16; N] {
    let mut buffer = [0; N];
    let mut written = 0;
    for ch in text.chars() {
        let end = written + ch.len_utf16();
        if ch == '\0' || end >= N {
            break;
        }
        ch.encode_utf16(&mut buffer[written..end]);
        written = end;
    }
    buffer
}

// A point inside the taskbar can make Windows fit the popup to the entire
// screen. Put its near corner in the work area first, then open towards the
// larger half of each axis. Windows still measures the translated menu.
fn menu_placement(mut at: POINT, work: RECT, gap: i32) -> (POINT, TRACK_POPUP_MENU_FLAGS) {
    let mut flags = TPM_WORKAREA;
    if work.right - work.left <= 2 * gap || work.bottom - work.top <= 2 * gap {
        return (at, flags);
    }
    if at.x >= work.left.midpoint(work.right) {
        flags |= TPM_RIGHTALIGN;
    }
    at.x = at.x.clamp(work.left + gap, work.right - gap);
    if at.y >= work.top.midpoint(work.bottom) {
        flags |= TPM_BOTTOMALIGN;
        at.y = at.y.min(work.bottom) - gap;
    } else {
        at.y = at.y.max(work.top) + gap;
    }
    (at, flags)
}

fn notification_caption(unread: usize) -> String {
    let label = tr("Notificaciones");
    match unread {
        0 => label.to_owned(),
        1 => format!("{label}\t{}", tr("1 sin leer")),
        n => format!("{label}\t{}", tf("{0} sin leer", &[&n])),
    }
}

fn tray_menu(profile: Option<BandwidthStatus>, unread: Option<usize>) -> windows::core::Result<Owned<HMENU>> {
    unsafe {
        let menu = Owned::new(CreatePopupMenu()?);
        let show = HSTRING::from(tr("Mostrar RustTorrent"));
        AppendMenuW(*menu, MF_STRING, SHOW, &show)?;
        let _ = SetMenuDefaultItem(*menu, SHOW as u32, 0);
        if let Some(unread) = unread {
            let caption = HSTRING::from(notification_caption(unread));
            AppendMenuW(*menu, MF_STRING, NOTIFICATIONS, &caption)?;
        }
        if let Some(profile) = profile
            && append_profile_menu(*menu, profile).is_ok()
        {
            let _ = AppendMenuW(*menu, MF_SEPARATOR, 0, None);
        }
        AppendMenuW(*menu, MF_STRING, EXIT, &HSTRING::from(tr("Salir")))?;
        Ok(menu)
    }
}

fn profile_detail(profile: BandwidthStatus) -> String {
    if profile.settings.schedule.enabled && let Some(next) = profile.next {
        return next_change_label(&next);
    }
    let rates = profile.rates();
    format!(
        "{} {} · {} {}",
        tr("Bajada"),
        byte_limit_label(rates.download_bps),
        tr("Subida"),
        byte_limit_label(rates.upload_bps),
    )
}

fn profile_choice(profile: BandwidthStatus, id: usize) -> Option<ProfileChoice> {
    match id {
        NORMAL => Some(ProfileChoice::Saved(Some(false))),
        ALTERNATIVE => Some(ProfileChoice::Saved(Some(true))),
        SCHEDULE => Some(ProfileChoice::Saved(None)),
        FINISH_TEMPORARY => profile.temporary.map(ProfileChoice::Finish),
        _ if profile.temporary.is_none() => {
            let duration = *ProfileDuration::ALL.get(id.checked_sub(DURATION_BASE)?)?;
            // Use the profile named when the menu opened, even if a schedule
            // boundary passes while Windows runs its modal menu loop.
            Some(ProfileChoice::For { alternative: !profile.alternative, duration })
        }
        _ => None,
    }
}

fn append_temporary_menu(menu: HMENU, profile: BandwidthStatus) -> windows::core::Result<()> {
    unsafe {
        let caption = HSTRING::from(profile.temporary_command());
        if profile.temporary.is_some() {
            return AppendMenuW(menu, MF_STRING, FINISH_TEMPORARY, &caption);
        }
        let durations = Owned::new(CreatePopupMenu()?);
        for (index, duration) in ProfileDuration::ALL.into_iter().enumerate() {
            AppendMenuW(*durations, MF_STRING, DURATION_BASE + index, &HSTRING::from(duration.label()))?;
        }
        AppendMenuW(menu, MF_POPUP, (*durations).0 as usize, &caption)?;
        std::mem::forget(durations); // The parent menu now owns the submenu.
        Ok(())
    }
}

fn append_profile_menu(menu: HMENU, profile: BandwidthStatus) -> windows::core::Result<()> {
    unsafe {
        // Both submenus must have enough space below their anchor row.
        // Keep this one above the existing permanent choices and Quit.
        let _ = append_temporary_menu(menu, profile);
        let profiles = Owned::new(CreatePopupMenu()?);
        for (id, label) in [
            (NORMAL, "Normal"),
            (ALTERNATIVE, "Alternativo"),
            (SCHEDULE, "Seguir horario"),
        ] {
            AppendMenuW(*profiles, MF_STRING, id, &HSTRING::from(tr(label)))?;
        }
        let scheduled = profile.settings.schedule.enabled;
        let checked = if scheduled {
            SCHEDULE
        } else if profile.settings.alternative {
            ALTERNATIVE
        } else {
            NORMAL
        };
        CheckMenuRadioItem(
            *profiles,
            NORMAL as u32,
            SCHEDULE as u32,
            checked as u32,
            MF_BYCOMMAND.0,
        )?;
        let current = tr(match (scheduled, profile.alternative) {
            (true, false) => "Horario · Normal",
            (true, true) => "Horario · Alternativo",
            (false, false) => "Normal",
            (false, true) => "Alternativo",
        });
        let current = profile.temporary.map(|p| p.label()).unwrap_or_else(|| current.to_owned());
        let caption = HSTRING::from(format!("{}\t{current}", tr("Perfil de velocidad")));
        AppendMenuW(menu, MF_POPUP, (*profiles).0 as usize, &caption)?;
        // DestroyMenu on the parent now also destroys the attached submenu.
        std::mem::forget(profiles);
        // Windows can extend a submenu behind the taskbar even with TPM_WORKAREA.
        // Keep the status visible here so the three choices fit alongside it.
        let detail = HSTRING::from(format!("{}\t{}", tr("Configurar límites…"), profile_detail(profile)));
        AppendMenuW(menu, MF_STRING, SET_LIMITS, &detail)
    }
}

impl Hook {
    fn dispatch(&self, id: usize) {
        for request in self.inbox.try_iter() {
            match request {
                Request::Restore => self.publish(TrayAction::Show),
                Request::Summary(summary) => {
                    self.unread.set(summary.unread);
                    let tip = summary.activity.tip();
                    // Changes to the unread count and rounding of a speed can
                    // leave the visible text identical. Keep an open tooltip steady.
                    if self.tip.replace(tip) != tip && self.handle.0.installed.load(Ordering::Acquire) {
                        let mut item = self.item();
                        item.uFlags = NIF_TIP | NIF_SHOWTIP;
                        item.szTip = tip;
                        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &item) }.as_bool() {
                            // Explorer can lose the icon without sending TaskbarCreated.
                            self.restore_icon(id);
                        }
                    }
                }
                Request::Notify(alert) => {
                    // A notification may have been queued before the user saved new preferences.
                    let prefs = self.preferences.get();
                    if prefs.notify && self.handle.0.installed.load(Ordering::Acquire) {
                        let (title, body) = alert.into_text(prefs.transfer_names);
                        let mut item = self.item();
                        item.uFlags = NIF_INFO;
                        item.dwInfoFlags = NIIF_USER | NIIF_RESPECT_QUIET_TIME;
                        item.szInfoTitle = shell_text(&title);
                        item.szInfo = shell_text(&body);
                        item.hBalloonIcon = self.icon;
                        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &item) };
                    }
                }
            }
        }
    }

    fn item(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn restore_icon(&self, id: usize) {
        self.retries.set(0);
        self.install(id);
        if !self.handle.0.installed.load(Ordering::Acquire)
            && !unsafe { IsWindowVisible(self.hwnd) }.as_bool()
        {
            self.publish(TrayAction::Show);
        }
    }

    fn install(&self, id: usize) {
        let mut item = self.item();
        item.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        item.uCallbackMessage = self.callback;
        item.hIcon = self.icon;
        item.szTip = self.tip.get();
        let installed = unsafe {
            Shell_NotifyIconW(NIM_ADD, &item).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &item).as_bool()
        };
        self.handle.0.installed.store(installed, Ordering::Release);
        if installed {
            item.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            self.version_four
                .set(unsafe { Shell_NotifyIconW(NIM_SETVERSION, &item) }.as_bool());
            unsafe {
                let _ = KillTimer(Some(self.hwnd), id);
            }
        } else if self.retries.get() < 3 {
            self.retries.set(self.retries.get() + 1);
            unsafe {
                SetTimer(Some(self.hwnd), id, 2500, None);
            }
        } else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), id);
            }
        }
    }

    fn publish(&self, action: TrayAction) {
        if self.action.get() == Some(TrayAction::Exit)
            || (matches!(self.action.get(), Some(TrayAction::Open(_))) && action == TrayAction::Show)
        {
            return;
        }
        self.action.set(Some(action));
        if action == TrayAction::Exit {
            // Let eframe see both close_requested and the explicit Exit in an actual
            // root frame, even if Windows will never invalidate this hidden window.
            self.handle.wake(WM_CLOSE);
            self.handle.redraw();
        } else {
            unsafe {
                let how = if IsIconic(self.hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                let _ = ShowWindow(self.hwnd, how);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    fn menu(&self, mut at: POINT) {
        unsafe {
            if at.x == -1 && at.y == -1 {
                let icon = NOTIFYICONIDENTIFIER {
                    cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                    hWnd: self.hwnd,
                    uID: ICON_ID,
                    ..Default::default()
                };
                if let Ok(rect) = Shell_NotifyIconGetRect(&icon)
                    && rect.left < rect.right
                    && rect.top < rect.bottom
                {
                    // The exclusive bottom edge can belong to another monitor.
                    at = POINT {
                        x: rect.left + (rect.right - rect.left) / 2,
                        y: rect.top + (rect.bottom - rect.top) / 2,
                    };
                } else if GetCursorPos(&mut at).is_err() {
                    let mut rect = Default::default();
                    if GetWindowRect(self.hwnd, &mut rect).is_err() {
                        return;
                    }
                    at = POINT { x: rect.left, y: rect.top };
                }
            }
            let bandwidth = self.handle.0.bandwidth.get();
            let profile = bandwidth.map(|control| control.status());
            let Ok(menu) = tray_menu(profile, self.unread.get()) else { return };
            // The manager may be hidden or on a different monitor.
            let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let (at, alignment) = if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let gap = (GetSystemMetrics(SM_CYSMICON) / 4).max(1);
                menu_placement(at, info.rcWork, gap)
            } else {
                (at, TPM_WORKAREA)
            };
            let _ = SetForegroundWindow(self.hwnd);
            let selected = TrackPopupMenu(
                *menu,
                alignment | TPM_NONOTIFY | TPM_RETURNCMD | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                None,
                self.hwnd,
                None,
            )
            .0 as usize;
            drop(menu);
            if self.closed.get() {
                return;
            }
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match selected {
                SHOW => self.publish(TrayAction::Show),
                NOTIFICATIONS => self.publish(TrayAction::Open(TrayDestination::Notifications)),
                SET_LIMITS => self.publish(TrayAction::Open(TrayDestination::Limits)),
                EXIT => self.publish(TrayAction::Exit),
                _ => {
                    if let (Some(control), Some(shown)) = (bandwidth, profile)
                        && let Some(choice) = profile_choice(shown, selected)
                    {
                        control.select(choice);
                    }
                    let _ = Shell_NotifyIconW(NIM_SETFOCUS, &self.item());
                }
            }
        }
    }

    fn close(&self, id: usize) {
        self.closed.set(true);
        self.handle.0.alive.store(false, Ordering::Release);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
            if self.handle.0.installed.swap(false, Ordering::AcqRel) {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.item());
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // TrackPopupMenu dispatches nested messages, including destruction.
    let ptr = data as *const Hook;
    unsafe {
        Rc::increment_strong_count(ptr);
    }
    let hook = unsafe { Rc::from_raw(ptr) };
    if msg == WM_NCDESTROY {
        hook.close(id);
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
            drop(Rc::from_raw(ptr));
        }
    } else if !hook.closed.get() {
        if msg == hook.handle.0.message {
            hook.dispatch(id);
            return LRESULT(0);
        } else if msg == hook.taskbar_created {
            hook.restore_icon(id);
        } else if msg == WM_TIMER && w.0 == id {
            if !hook.handle.0.installed.load(Ordering::Acquire) {
                hook.install(id);
            }
            return LRESULT(0);
        } else if msg == hook.callback {
            let packed = l.0 as u32;
            let modern = hook.version_four.get();
            let icon = if modern { packed >> 16 } else { w.0 as u32 };
            if icon == ICON_ID {
                match packed & 0xffff {
                    NIN_BALLOONUSERCLICK => hook.publish(TrayAction::Open(TrayDestination::Notifications)),
                    NIN_SELECT | KEY_SELECT | WM_LBUTTONDBLCLK => {
                        hook.publish(TrayAction::Show);
                    }
                    WM_CONTEXTMENU | WM_RBUTTONUP => {
                        let at = if modern {
                            POINT {
                                x: w.0 as i16 as i32,
                                y: (w.0 >> 16) as i16 as i32,
                            }
                        } else {
                            POINT { x: -1, y: -1 }
                        };
                        hook.menu(at);
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

impl Drop for NativeTray {
    fn drop(&mut self) {
        if !self.hook.closed.get() {
            let ptr = Rc::as_ptr(&self.hook);
            let id = ptr as usize;
            self.hook.close(id);
            if unsafe { RemoveWindowSubclass(self.hook.hwnd, Some(window_proc), id) }.as_bool() {
                unsafe {
                    drop(Rc::from_raw(ptr));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuItemID, GetMenuState, GetSubMenu, MF_BYPOSITION, MF_CHECKED, MF_GRAYED,
    };

    #[test]
    fn exit_opens_above_the_taskbar_even_at_the_last_screen_pixel() {
        let work = RECT { left: 0, top: 0, right: 2558, bottom: 1307 };
        for gap in [4, 5, 6, 8] {
            for (x, y) in [(2534, 1326), (2557, 1346), (2534, 1307)] {
                let (at, flags) = menu_placement(POINT { x, y }, work, gap);
                assert_eq!(flags, TPM_WORKAREA | TPM_RIGHTALIGN | TPM_BOTTOMALIGN);
                assert_eq!(at.x, x.min(work.right - gap));
                assert_eq!(at.y, work.bottom - gap);
            }
        }
    }

    #[test]
    fn menu_opens_inward_on_monitors_above_and_left_of_the_manager() {
        let work = RECT { left: -1872, top: -1040, right: -48, bottom: 0 };
        for (x, y, expected_x, expected_y, alignment) in [
            (-1900, -1060, -1866, -1034, TPM_WORKAREA),
            (-20, -860, -54, -854, TPM_WORKAREA | TPM_RIGHTALIGN),
            (-1900, -22, -1866, -28, TPM_WORKAREA | TPM_BOTTOMALIGN),
            // A click in the overflow panel should stay near that icon.
            (-202, -192, -202, -198, TPM_WORKAREA | TPM_RIGHTALIGN | TPM_BOTTOMALIGN),
        ] {
            let (at, flags) = menu_placement(POINT { x, y }, work, 6);
            assert_eq!((at.x, at.y, flags), (expected_x, expected_y, alignment));
        }
    }

    #[test]
    fn menu_before_engine_start_still_offers_show_and_exit() {
        let menu = tray_menu(None, None).unwrap();
        unsafe {
            assert_eq!(GetMenuItemCount(Some(*menu)), 2);
            assert_eq!(GetMenuItemID(*menu, 0), SHOW as u32);
            assert_eq!(GetMenuItemID(*menu, 1), EXIT as u32);
        }
    }

    #[test]
    fn notification_history_stays_available_after_reading_and_quit_is_last() {
        let profile = BandwidthStatus {
            settings: Default::default(), alternative: false, next: None, temporary: None,
        };
        for unread in [0, 1, 16] {
            let caption = notification_caption(unread);
            let label = tr("Notificaciones");
            assert_eq!(caption.split('\t').next(), Some(label));
            assert_eq!(caption.contains('\t'), unread > 0);
            if unread > 0 { assert!(caption.contains(&unread.to_string())); }
            let menu = tray_menu(Some(profile), Some(unread)).unwrap();
            unsafe {
                assert_eq!(GetMenuItemCount(Some(*menu)), 7);
                assert_eq!(GetMenuItemID(*menu, 0), SHOW as u32);
                assert_eq!(GetMenuItemID(*menu, 1), NOTIFICATIONS as u32);
                assert_eq!(GetMenuItemCount(Some(GetSubMenu(*menu, 2))), 3);
                assert_eq!(GetMenuItemCount(Some(GetSubMenu(*menu, 3))), 3);
                assert_eq!(GetMenuItemID(*menu, 4), SET_LIMITS as u32);
                assert_eq!(GetMenuItemID(*menu, 6), EXIT as u32);
            }
        }
    }

    #[test]
    fn tray_detail_uses_active_limits_if_there_is_no_upcoming_change() {
        let mut settings = crate::bandwidth::Bandwidth::default();
        settings.schedule.enabled = true;
        settings.alternative_download_kib = crate::bandwidth::MAX_RATE_KIB;
        settings.alternative_upload_kib = 0;
        let detail = profile_detail(BandwidthStatus { settings, alternative: true, next: None, temporary: None });
        assert_eq!(
            detail,
            format!(
                "{} 976562{} · {} {}",
                tr("Bajada"), tr(" KiB/s"), tr("Subida"), tr("Sin límite"),
            )
        );
    }

    #[test]
    fn speed_menu_checks_the_selected_policy_across_schedule_boundaries() {
        for (mode, effective, checked) in [
            (Some(false), false, NORMAL),
            (Some(true), true, ALTERNATIVE),
            (None, false, SCHEDULE),
            (None, true, SCHEDULE),
        ] {
            let mut settings = crate::bandwidth::Bandwidth::default();
            settings.alternative = mode.unwrap_or(false);
            settings.schedule.enabled = mode.is_none();
            let next = mode.is_none().then(|| crate::bandwidth::ScheduledChange {
                at: chrono::Local::now() + chrono::TimeDelta::hours(1),
                alternative: !effective,
            });
            let shown = BandwidthStatus { settings, alternative: effective, next, temporary: None };
            let menu = tray_menu(Some(shown), None).unwrap();
            unsafe {
                assert_eq!(GetMenuItemID(*menu, 5), EXIT as u32);
                assert_eq!(GetMenuItemID(*menu, 3), SET_LIMITS as u32);
                assert_eq!(GetMenuState(*menu, 3, MF_BYPOSITION) & MF_GRAYED.0, 0);
                assert_ne!(GetMenuState(*menu, 4, MF_BYPOSITION) & MF_SEPARATOR.0, 0);
                let intervals = GetSubMenu(*menu, 1);
                for (i, duration) in ProfileDuration::ALL.into_iter().enumerate() {
                    let id = GetMenuItemID(intervals, i as i32) as usize;
                    assert_eq!(profile_choice(shown, id), Some(ProfileChoice::For {
                        alternative: !effective, duration,
                    }));
                }
                let submenu = GetSubMenu(*menu, 2);
                assert_eq!(GetMenuItemCount(Some(submenu)), 3);
                for id in [NORMAL, ALTERNATIVE, SCHEDULE] {
                    let state = GetMenuState(submenu, id as u32, MF_BYCOMMAND);
                    assert_ne!(state, u32::MAX);
                    assert_eq!(state & MF_CHECKED.0 != 0, id == checked);
                }
            }
        }
    }

    #[test]
    fn finishing_a_temporary_profile_keeps_the_saved_policy_checked_and_exit_last() {
        let current = crate::bandwidth::TemporaryProfile {
            alternative: true, until: chrono::Utc::now() + chrono::TimeDelta::minutes(15),
        };
        let shown = BandwidthStatus {
            settings: Default::default(), alternative: true, next: None, temporary: Some(current),
        };
        let menu = tray_menu(Some(shown), None).unwrap();
        unsafe {
            let finish = GetMenuItemID(*menu, 1) as usize;
            assert_eq!(profile_choice(shown, finish), Some(ProfileChoice::Finish(current)));
            assert_eq!(profile_choice(shown, DURATION_BASE), None);
            let profiles = GetSubMenu(*menu, 2);
            assert_ne!(GetMenuState(profiles, NORMAL as u32, MF_BYCOMMAND) & MF_CHECKED.0, 0);
            assert_eq!(GetMenuState(profiles, ALTERNATIVE as u32, MF_BYCOMMAND) & MF_CHECKED.0, 0);
            assert_eq!(GetMenuItemID(*menu, 5), EXIT as u32);
        }
    }

    #[test]
    fn notifications_fit_the_shell_buffer_without_splitting_a_character() {
        assert_eq!(shell_text::<1>("x"), [0]);
        assert_eq!(shell_text::<4>("ñ🦀!"), [0x00f1, 0xd83e, 0xdd80, 0]);
        assert_eq!(shell_text::<3>("a🦀"), [b'a' as u16, 0, 0]);
        assert_eq!(shell_text::<4>("a\0b"), [b'a' as u16, 0, 0, 0]);
    }
}
