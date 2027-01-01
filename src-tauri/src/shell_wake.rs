use std::{path::Path, time::Duration};

pub(crate) struct InboxWake {
    #[cfg(windows)]
    directory: Option<native::Directory>,
}

impl InboxWake {
    pub(crate) fn new(_inbox: &Path) -> Self {
        Self {
            #[cfg(windows)]
            directory: native::Directory::open(_inbox).ok(),
        }
    }

    pub(crate) async fn wait(&mut self) {
        #[cfg(windows)]
        if let Some(directory) = &mut self.directory {
            // A previously locked request or a replaced profile directory might
            // become readable without signalling this particular handle.
            if matches!(tokio::time::timeout(Duration::from_secs(3), directory.changed()).await, Ok(Err(_))) {
                self.directory = None;
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(650)).await;
    }
}

#[cfg(windows)]
mod native {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr};
    use tokio::sync::Notify;
    use windows::{
        core::{PCWSTR, Result},
        Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{
                FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification,
                FindFirstChangeNotificationW, FindNextChangeNotification,
            },
            System::Threading::{
                CloseThreadpoolWait, CreateThreadpoolWait, PTP_CALLBACK_INSTANCE, PTP_WAIT,
                SetThreadpoolWait, WaitForThreadpoolWaitCallbacks,
            },
        },
    };

    pub(super) struct Directory {
        change: HANDLE,
        wait: PTP_WAIT,
        ready: Box<Notify>,
    }

    // The handles have no thread affinity. One inbox task owns both. The pool
    // callback only touches the heap-allocated Notify, which survives until Drop drains it.
    unsafe impl Send for Directory {}

    unsafe extern "system" fn notify(
        _: PTP_CALLBACK_INSTANCE, context: *mut c_void, _: PTP_WAIT, _: u32,
    ) {
        unsafe { &*context.cast::<Notify>() }.notify_one();
    }

    impl Directory {
        pub(super) fn open(path: &Path) -> Result<Self> {
            let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            let ready = Box::new(Notify::new());
            let context = ptr::from_ref(ready.as_ref()).cast_mut().cast();
            unsafe {
                let change = FindFirstChangeNotificationW(PCWSTR(path.as_ptr()), false, FILE_NOTIFY_CHANGE_FILE_NAME)?;
                let wait = match CreateThreadpoolWait(Some(notify), Some(context), None) {
                    Ok(wait) => wait,
                    Err(error) => {
                        let _ = FindCloseChangeNotification(change);
                        return Err(error);
                    }
                };
                SetThreadpoolWait(wait, Some(change), None);
                Ok(Self { change, wait, ready })
            }
        }

        pub(super) async fn changed(&mut self) -> Result<()> {
            self.ready.notified().await;
            unsafe {
                // Rearm before the caller scans. An arrival during the scan
                // leaves a permit for the next wait, even if many changes coalesce.
                FindNextChangeNotification(self.change)?;
                SetThreadpoolWait(self.wait, Some(self.change), None);
            }
            Ok(())
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            unsafe {
                SetThreadpoolWait(self.wait, None, None);
                WaitForThreadpoolWaitCallbacks(self.wait, true);
                CloseThreadpoolWait(self.wait);
                let _ = FindCloseChangeNotification(self.change);
            }
        }
    }

    #[cfg(test)]
    #[tokio::test]
    async fn atomic_deliveries_signal_the_native_wait_even_before_the_next_scan() -> anyhow::Result<()> {
        use std::{fs, time::Duration};
        use tokio::time::timeout;

        let root = tempfile::tempdir()?;
        let inbox = root.path().join("open-requests");
        fs::create_dir(&inbox)?;
        let mut watch = Directory::open(&inbox)?;
        let staged = root.path().join("staged");
        for name in ["first.json", "second.json"] {
            fs::write(&staged, b"[]")?;
            assert!(timeout(Duration::from_millis(50), watch.changed()).await.is_err());
            fs::rename(&staged, inbox.join(name))?;
            timeout(Duration::from_secs(5), watch.changed()).await??;
        }
        drop(watch);
        root.close()?;
        Ok(())
    }
}
