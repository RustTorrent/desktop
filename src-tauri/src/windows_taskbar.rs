use crate::engine::TorrentRow;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::{
            Shell::{
                DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass,
                TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
                TaskbarList,
            },
            WindowsAndMessaging::{GetWindowThreadProcessId, RegisterWindowMessageW, WM_NCDESTROY},
        },
    },
    core::w,
};

const STEPS: u64 = 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Progress {
    #[default]
    Hidden,
    Checking,
    Downloading(u16),
    Paused(u16),
    Error(u16),
}

#[derive(Default)]
struct Bytes {
    done: u128,
    total: u128,
}

impl Bytes {
    fn add(&mut self, done: u64, total: u64) {
        self.done += u128::from(done.min(total));
        self.total += u128::from(total);
    }

    fn value(&self) -> u16 {
        (self.done * u128::from(STEPS))
            .checked_div(self.total)
            .unwrap_or(0) as u16
    }
}

impl Progress {
    pub(crate) fn from_rows(rows: &[TorrentRow]) -> Self {
        Self::aggregate(
            rows.iter()
                .map(|r| (r.state, r.progress_bytes, r.total_bytes)),
        )
    }

    fn aggregate<'a>(rows: impl Iterator<Item = (&'a str, u64, u64)>) -> Self {
        let (mut downloading, mut paused, mut failed) =
            (Bytes::default(), Bytes::default(), Bytes::default());
        let mut checking = false;
        let mut error = false;
        for (state, done, total) in rows {
            match state {
                "downloading" if total == 0 => checking = true,
                "downloading" if done < total => downloading.add(done, total),
                "checking" => checking = true,
                "paused" if done < total => paused.add(done, total),
                "error" => {
                    error = true;
                    failed.add(done, total);
                }
                _ => {}
            }
        }
        if downloading.total != 0 {
            Self::Downloading(downloading.value())
        } else if checking {
            Self::Checking
        } else if error {
            Self::Error(failed.value())
        } else if paused.total != 0 {
            Self::Paused(paused.value())
        } else {
            Self::Hidden
        }
    }

    fn apply(
        self,
        taskbar: &ITaskbarList3,
        hwnd: HWND,
        previous: Option<Self>,
    ) -> windows::core::Result<()> {
        let (state, value) = match self {
            Self::Hidden => (TBPF_NOPROGRESS, None),
            Self::Checking => (TBPF_INDETERMINATE, None),
            Self::Downloading(v) => (TBPF_NORMAL, Some(v)),
            Self::Paused(v) => (TBPF_PAUSED, Some(v)),
            Self::Error(v) => (TBPF_ERROR, Some(v)),
        };
        // A paused or failed task must explicitly leave that state before updating its value.
        unsafe {
            if previous
                .is_none_or(|old| std::mem::discriminant(&old) != std::mem::discriminant(&self))
            {
                taskbar.SetProgressState(hwnd, state)?;
            }
            if let Some(value) = value {
                taskbar.SetProgressValue(hwnd, u64::from(value), STEPS)?;
            }
        }
        Ok(())
    }
}

enum Notice {
    ButtonCreated,
    Progress(Progress),
    Closed,
}

struct Hook {
    message: u32,
    sender: Sender<Notice>,
    closed: Arc<AtomicBool>,
}

pub(crate) struct Taskbar {
    hwnd: HWND,
    hook: Arc<Hook>,
    previous: Progress,
}

impl Taskbar {
    pub(crate) fn attach(window: &impl HasWindowHandle) -> Option<Self> {
        let RawWindowHandle::Win32(raw) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        let number = raw.hwnd.get();
        let hwnd = HWND(number as *mut _);
        let message = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
        if message == 0 {
            return None;
        }
        let (sender, receiver) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let hook = Arc::new(Hook {
            message,
            sender,
            closed: closed.clone(),
        });
        std::thread::Builder::new()
            .name("RustTorrent taskbar".into())
            .spawn(move || worker(number, receiver, closed))
            .ok()?;
        // One strong reference belongs to the window procedure until removal or WM_NCDESTROY.
        let token = Arc::into_raw(hook.clone()) as usize;
        if !unsafe { SetWindowSubclass(hwnd, Some(window_proc), token, token) }.as_bool() {
            unsafe {
                drop(Arc::from_raw(token as *const Hook));
            }
            return None;
        }
        Some(Self {
            hwnd,
            hook,
            previous: Progress::Hidden,
        })
    }

    pub(crate) fn update(&mut self, progress: Progress) {
        if self.previous != progress {
            self.previous = progress;
            let _ = self.hook.sender.send(Notice::Progress(progress));
        }
    }
}

impl Drop for Taskbar {
    fn drop(&mut self) {
        let token = Arc::as_ptr(&self.hook) as usize;
        if !self.hook.closed.swap(true, Ordering::AcqRel) {
            let _ = self.hook.sender.send(Notice::Closed);
            if unsafe { RemoveWindowSubclass(self.hwnd, Some(window_proc), token) }.as_bool() {
                unsafe {
                    drop(Arc::from_raw(token as *const Hook));
                }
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
    let hook = unsafe { &*(data as *const Hook) };
    if msg == hook.message {
        let _ = hook.sender.send(Notice::ButtonCreated);
    } else if msg == WM_NCDESTROY {
        hook.closed.store(true, Ordering::Release);
        let _ = hook.sender.send(Notice::Closed);
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
            let result = DefSubclassProc(hwnd, msg, w, l);
            drop(Arc::from_raw(data as *const Hook));
            return result;
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn worker(number: isize, receiver: Receiver<Notice>, closed: Arc<AtomicBool>) {
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }
    let hwnd = HWND(number as *mut _);
    let mut desired = Progress::Hidden;
    let mut previous = Some(Progress::Hidden);
    let mut shell = None;
    let mut ready = false;
    'run: while let Ok(first) = receiver.recv() {
        for event in std::iter::once(first).chain(receiver.try_iter()) {
            match event {
                Notice::ButtonCreated => {
                    ready = true;
                    shell = None;
                    previous = Some(Progress::Hidden);
                }
                Notice::Progress(next) => desired = next,
                Notice::Closed => break 'run,
            }
        }
        if closed.load(Ordering::Acquire) {
            break;
        }
        if !ready || previous == Some(desired) {
            continue;
        }
        if shell.is_none() {
            shell = unsafe {
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            }
            .ok()
            .filter(|api| unsafe { api.HrInit() }.is_ok());
        }
        if let Some(api) = &shell {
            let mut owner = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut owner));
            }
            if closed.load(Ordering::Acquire) || owner != std::process::id() {
                break;
            }
            if desired.apply(api, hwnd, previous).is_ok() {
                previous = Some(desired);
            } else {
                shell = None;
                previous = None;
            }
        }
    }
    drop(shell);
    unsafe {
        CoUninitialize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_wanted_bytes_and_excludes_completed_and_paused_from_active_downloads() {
        assert_eq!(
            Progress::aggregate(
                [
                    ("downloading", 2, 4),
                    ("downloading", 8, 16),
                    ("paused", 1, 200),
                    ("complete", 9, 9),
                    ("checking", 3, 5),
                ]
                .into_iter()
            ),
            Progress::Downloading(500)
        );
        assert_eq!(
            Progress::aggregate([("downloading", 2, 4), ("downloading", 0, 16)].into_iter()),
            Progress::Downloading(100)
        );
        assert_eq!(
            Progress::aggregate([("paused", 3, 12), ("paused", 10, 10)].into_iter()),
            Progress::Paused(250)
        );
    }

    #[test]
    fn handles_large_totals_unknown_sizes_and_completed_libraries() {
        assert_eq!(
            Progress::aggregate([("downloading", u64::MAX - 1, u64::MAX); 3].into_iter()),
            Progress::Downloading(999)
        );
        assert_eq!(
            Progress::aggregate([("complete", 2, 2), ("paused", 2, 2)].into_iter()),
            Progress::Hidden
        );
        assert_eq!(Progress::aggregate(std::iter::empty()), Progress::Hidden);
        assert_eq!(
            Progress::aggregate([("checking", 0, 40), ("paused", 3, 12)].into_iter()),
            Progress::Checking
        );
        assert_eq!(
            Progress::aggregate([("downloading", 0, 0)].into_iter()),
            Progress::Checking
        );
        assert_eq!(
            Progress::aggregate([("error", 0, 0)].into_iter()),
            Progress::Error(0)
        );
    }
}
