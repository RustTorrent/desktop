use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Once, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LOG: &str = "debug.log";
const BACKUP: &str = "debug.1.log";
const MARKER: &str = "session.active";
const REVIEW: &str = "crash.pending";
// Equal-size headers let a panic update an existing marker even on a full disk.
const SESSION_OPEN: &[u8; 13] = b"session_open\n";
const PANIC_PENDING: &[u8; 13] = b"panic_report\n";
const LIMIT: u64 = 256 * 1024;
const INTERVAL: Duration = Duration::from_secs(60);

pub(crate) mod crash;

#[derive(Clone, Copy)]
enum Event {
    Started,
    Finished,
    Interrupted,
    NativeCrash,
    PreviousPanic,
    Panic,
    Transfer(IssueKind),
    Operation,
    Startup,
    MediaEngine,
    QueueUpdate,
    Playback,
    Move,
}

impl Event {
    fn code(self) -> &'static str {
        match self {
            Self::Started => "session_started",
            Self::Finished => "session_finished",
            Self::Interrupted => "previous_session_interrupted",
            Self::NativeCrash => "previous_native_exception",
            Self::PreviousPanic => "previous_rust_panic",
            Self::Panic => "panic",
            Self::Transfer(IssueKind::DiskFull) => "transfer_disk_full",
            Self::Transfer(IssueKind::DiskQuota) => "transfer_disk_quota",
            Self::Transfer(IssueKind::Permission) => "transfer_permission_denied",
            Self::Transfer(IssueKind::FileInUse) => "transfer_file_in_use",
            Self::Transfer(IssueKind::DriveUnavailable) => "transfer_drive_unavailable",
            Self::Transfer(IssueKind::Io) => "transfer_io",
            Self::Transfer(IssueKind::Other) => "transfer_other",
            Self::Operation => "operation_failed",
            Self::Startup => "startup_failed",
            Self::MediaEngine => "media_engine_load_failed",
            Self::QueueUpdate => "queue_update_failed",
            Self::Playback => "playback_failed",
            Self::Move => "storage_move_failed",
        }
    }

    fn bucket(self) -> Option<usize> {
        match self {
            Self::Transfer(IssueKind::DiskFull) => Some(0),
            Self::Transfer(IssueKind::Permission) => Some(1),
            Self::Transfer(IssueKind::Io) => Some(2),
            Self::Transfer(IssueKind::Other) => Some(3),
            Self::Operation => Some(4),
            Self::Playback => Some(5),
            Self::Panic => Some(6),
            Self::Move => Some(7),
            Self::MediaEngine => Some(8),
            Self::QueueUpdate => Some(9),
            Self::Transfer(IssueKind::FileInUse) => Some(10),
            Self::Transfer(IssueKind::DriveUnavailable) => Some(11),
            Self::Transfer(IssueKind::DiskQuota) => Some(12),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum IssueKind {
    DiskFull,
    DiskQuota,
    Permission,
    FileInUse,
    DriveUnavailable,
    Io,
    Other,
}

impl IssueKind {
    pub(crate) fn is_space_limit(self) -> bool {
        matches!(self, Self::DiskFull | Self::DiskQuota)
    }
}

pub(crate) fn saved_folder_unavailable(raw: &str) -> bool {
    // This context is attached only while opening a restored torrent's root.
    // A missing file inside a reachable root can still be downloaded normally.
    raw.lines().any(|line| {
        let line = line.trim();
        let context = line.split_once(": ").filter(|(n, _)| {
            !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())
        }).map_or(line, |(_, context)| context);
        context == crate::engine::SAVED_FOLDER_UNAVAILABLE
    })
}

pub(crate) fn classify(raw: &str) -> IssueKind {
    if saved_folder_unavailable(raw) {
        return IssueKind::DriveUnavailable;
    }
    let line = raw
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let cause = line.trim_end().to_ascii_lowercase();
    let os_error = cause.rsplit_once("(os error ")
        .and_then(|(_, tail)| tail.strip_suffix(')'))
        .and_then(|code| code.parse::<i32>().ok())
        .map(io::Error::from_raw_os_error);
    if os_error.as_ref().is_some_and(librqbit::storage::filesystem::disk_quota_exceeded)
        || cause == "disk quota exceeded"
    {
        IssueKind::DiskQuota
    } else if cause.contains("no space left on device")
        || cause.contains("espacio en disco insuficiente")
        || os_error.as_ref().is_some_and(librqbit::storage::filesystem::insufficient_disk_space)
    {
        IssueKind::DiskFull
    } else if cfg!(windows) && (cause.contains("(os error 32)") || cause.contains("(os error 33)")) {
        IssueKind::FileInUse
    } else if cfg!(windows) && raw.lines().next() == Some("torrent payload write failed")
        && matches!(cause.rsplit_once("(os error ").and_then(|(_, tail)| tail.strip_suffix(')')),
            Some("15" | "21" | "53" | "55" | "64" | "67" | "1112" | "1167")) {
        IssueKind::DriveUnavailable
    } else if cause.contains("permission denied")
        || (cfg!(windows) && cause.contains("(os error 5)"))
        || (cfg!(unix) && cause.contains("(os error 13)"))
    {
        IssueKind::Permission
    } else if cause.contains("i/o error") || cause.contains("os error") {
        IssueKind::Io
    } else {
        IssueKind::Other
    }
}

fn absent(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[derive(Clone, Copy)]
enum Open {
    Append,
    New,
    Existing,
    Rewrite,
}

struct Directory {
    path: PathBuf,
    #[cfg(windows)]
    _guards: Vec<File>,
    #[cfg(windows)]
    privacy: privacy::Privacy,
    #[cfg(target_os = "linux")]
    handle: rustix::fd::OwnedFd,
}

#[cfg(windows)]
pub(crate) mod privacy;

#[cfg(windows)]
impl Directory {
    fn prepare(profile: &Path) -> io::Result<Self> {
        let profile = dunce::canonicalize(profile)?;
        let path = profile.join("diagnostics");
        let parent = crate::folders::pin_directories(&profile, &profile)?;
        let privacy = privacy::Privacy::current()?;
        privacy.create_directory(
            parent.last().unwrap(),
            &fs::canonicalize(&profile)?.join("diagnostics"),
        )?;
        let guards = crate::folders::pin_directories(&profile, &path)?;
        use std::os::windows::fs::OpenOptionsExt;
        // The guard pins this directory but only requests list/attribute access.
        let secured = fs::OpenOptions::new()
            .access_mode(0x20081)
            .share_mode(1 | 2)
            .custom_flags(0x02000000 | 0x00200000)
            .open(&path)?;
        privacy.verify(&secured, true)?;
        Ok(Self {
            path,
            _guards: guards,
            privacy,
        })
    }

    fn file(&self, name: &str, mode: Open) -> io::Result<File> {
        use std::os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        };
        let file = fs::OpenOptions::new()
            .read(true)
            .append(!matches!(mode, Open::Rewrite))
            .write(matches!(mode, Open::Rewrite))
            .create(matches!(mode, Open::Append))
            .create_new(matches!(mode, Open::New))
            .share_mode(1 | 2)
            .custom_flags(0x00200000)
            .open(self.path.join(name))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other(
                "El archivo de diagnóstico no es un archivo normal.",
            ));
        }
        #[repr(C)]
        struct StandardInfo {
            allocation: i64,
            eof: i64,
            links: u32,
            deleted: u8,
            directory: u8,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandleEx(
                handle: *mut std::ffi::c_void,
                class: i32,
                info: *mut StandardInfo,
                size: u32,
            ) -> i32;
        }
        let mut info = std::mem::MaybeUninit::uninit();
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                1,
                info.as_mut_ptr(),
                size_of::<StandardInfo>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if unsafe { info.assume_init() }.links != 1 {
            return Err(io::Error::other(
                "El archivo de diagnóstico tiene enlaces adicionales.",
            ));
        }
        self.privacy.verify(&file, false)?;
        Ok(file)
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        absent(fs::remove_file(self.path.join(name)))
    }
    fn rotate(&self) -> io::Result<()> {
        fs::rename(self.path.join(LOG), self.path.join(BACKUP))
    }
}

#[cfg(target_os = "linux")]
impl Directory {
    fn prepare(profile: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, fchmod, mkdirat, open, openat};
        let profile = fs::canonicalize(profile)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let parent = open(&profile, flags, Mode::empty())?;
        let private = Mode::from_bits_truncate(0o700);
        match mkdirat(&parent, "diagnostics", private) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => (),
            Err(err) => return Err(err.into()),
        }
        let handle = openat(&parent, "diagnostics", flags, Mode::empty())?;
        fchmod(&handle, private)?;
        Ok(Self {
            path: profile.join("diagnostics"),
            handle,
        })
    }

    fn file(&self, name: &str, mode: Open) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, fchmod, openat};
        use std::os::unix::fs::MetadataExt;
        let mut flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        if !matches!(mode, Open::Rewrite) {
            flags |= OFlags::APPEND;
        }
        match mode {
            Open::Append => flags |= OFlags::CREATE,
            Open::New => flags |= OFlags::CREATE | OFlags::EXCL,
            Open::Existing | Open::Rewrite => (),
        }
        let private = Mode::from_bits_truncate(0o600);
        let file = File::from(openat(&self.handle, name, flags, private)?);
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(io::Error::other(
                "El archivo de diagnóstico no es un archivo normal.",
            ));
        }
        fchmod(&file, private)?;
        Ok(file)
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        absent(
            rustix::fs::unlinkat(&self.handle, name, rustix::fs::AtFlags::empty())
                .map_err(Into::into),
        )
    }
    fn rotate(&self) -> io::Result<()> {
        Ok(rustix::fs::renameat(
            &self.handle,
            LOG,
            &self.handle,
            BACKUP,
        )?)
    }
}

pub(crate) fn open_folder(profile: &Path) -> io::Result<()> {
    let dir = Directory::prepare(profile)?;
    open::that_detached(&dir.path)
}

struct Recorder {
    dir: Directory,
    recent: [Option<Instant>; 13],
    pending: Option<crash::Report>,
}

impl Recorder {
    fn clear_history(&mut self) -> io::Result<()> {
        self.pending = None;
        self.dir.remove(BACKUP)?;
        self.dir.remove(LOG)?;
        self.dir.file(LOG, Open::New)?;
        self.recent.fill(None);
        self.dir.remove(REVIEW)
    }

    fn consume_review(&mut self) -> io::Result<()> {
        let mut file = self.dir.file(REVIEW, Open::Rewrite)?;
        let mut bytes = Vec::new();
        let read = (&mut file).take(129).read_to_end(&mut bytes);
        // Invalidate the checked file before unlinking it. If another handle
        // blocks deletion, the next launch must not offer this review again.
        file.set_len(0)?;
        file.sync_data()?;
        drop(file);
        self.dir.remove(REVIEW)?;
        read?;
        if self.pending.is_none() {
            self.pending = crash::deferred(&bytes, SystemTime::now());
        }
        Ok(())
    }

    fn defer_unseen_review(&mut self) -> io::Result<()> {
        if let Some(report) = self.pending.take().filter(crash::Report::is_fresh) {
            let mut file = self.dir.file(REVIEW, Open::New)?;
            if let Err(error) = report.defer(&mut file) {
                drop(file);
                let _ = self.dir.remove(REVIEW);
                return Err(error);
            }
        }
        Ok(())
    }

    fn write(&mut self, event: Event) -> io::Result<()> {
        let now = Instant::now();
        if let Some(bucket) = event.bucket()
            && self.recent[bucket].is_some_and(|then| now.duration_since(then) < INTERVAL)
        {
            return Ok(());
        }
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .min(253_402_300_799);
        let time = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(seconds));
        let line = format!("{time} v{} {}\n", env!("CARGO_PKG_VERSION"), event.code());
        let mut file = self.dir.file(LOG, Open::Append)?;
        let len = file.metadata()?.len();
        if len.saturating_add(line.len() as u64) > LIMIT {
            drop(file);
            if len > LIMIT {
                self.dir.remove(LOG)?;
            } else {
                self.dir.remove(BACKUP)?;
                self.dir.rotate()?;
            }
            file = self.dir.file(LOG, Open::New)?;
        }
        file.write_all(line.as_bytes())?;
        file.sync_data()?;
        if let Some(bucket) = event.bucket() {
            self.recent[bucket] = Some(now);
        }
        Ok(())
    }

    fn begin(profile: &Path) -> io::Result<(Self, File)> {
        let dir = Directory::prepare(profile)?;
        match dir.file(BACKUP, Open::Existing) {
            Ok(file) if file.metadata()?.len() > LIMIT => {
                drop(file);
                dir.remove(BACKUP)?;
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut recorder = Self {
            dir,
            recent: [None; 13],
            pending: None,
        };
        let mut marker = match recorder.dir.file(MARKER, Open::New) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let mut bytes = Vec::new();
                let file = recorder.dir.file(MARKER, Open::Existing)?;
                let modified = file.metadata()?.modified().ok();
                file.take(129).read_to_end(&mut bytes)?;
                recorder.pending = modified.and_then(|when| crash::recover(&bytes, when, SystemTime::now()));
                recorder.write(
                    if bytes
                        .split(|&v| v == b'\n')
                        .any(|line| line == b"native_exception")
                    {
                        Event::NativeCrash
                    } else if bytes.starts_with(PANIC_PENDING) {
                        Event::PreviousPanic
                    } else {
                        Event::Interrupted
                    },
                )?;
                recorder.dir.remove(MARKER)?;
                recorder.dir.file(MARKER, Open::New)?
            }
            Err(e) => return Err(e),
        };
        let started = marker
            .write_all(SESSION_OPEN)
            .and_then(|()| marker.sync_data())
            .and_then(|()| recorder.write(Event::Started));
        if let Err(error) = started {
            drop(marker);
            let _ = recorder.dir.remove(MARKER);
            return Err(error);
        }
        // A newer exception from session.active always takes precedence.
        // Failure to read optional review data must not disable local logging.
        let _ = recorder.consume_review();
        Ok((recorder, marker))
    }
}

static ACTIVE: Mutex<Weak<Mutex<Recorder>>> = Mutex::new(Weak::new());
static HOOK: Once = Once::new();
static PANIC_MARKER: Mutex<Option<PanicMarker>> = Mutex::new(None);

struct PanicMarker {
    file: File,
    pending: bool,
    logged: bool,
    initial_len: u64,
}

impl PanicMarker {
    fn write_header(&mut self, header: &[u8; 13]) -> io::Result<()> {
        self.file.rewind()?;
        self.file.write_all(header)?;
        self.file.sync_data()
    }

    fn record(&mut self, info: &std::panic::PanicHookInfo<'_>, logged: bool) -> io::Result<()> {
        self.pending = true;
        self.logged = logged;
        self.write_header(PANIC_PENDING)?;
        self.file.seek(io::SeekFrom::End(0))?;
        crash::write_site(&mut self.file, info.location())?;
        self.file.sync_data()
    }
}

pub(crate) fn install_private_panic_hook() {
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let logged = ACTIVE.try_lock().ok()
                .and_then(|active| active.upgrade())
                .is_some_and(|store| store.try_lock().is_ok_and(|mut log| log.write(Event::Panic).is_ok()));
            // Record the exception even when the log succeeded. A caught
            // panic is cleared by normal shutdown. No log is read for reports.
            if let Ok(mut slot) = PANIC_MARKER.try_lock()
                && let Some(marker) = slot.as_mut()
                && !marker.pending
            {
                let _ = marker.record(info, logged);
            }
        }))
    });
}

fn event(kind: Event) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).upgrade();
    if let Some(active) = active {
        let _ = active.lock().unwrap_or_else(|e| e.into_inner()).write(kind);
    }
}

pub(crate) fn transfer_issue(kind: IssueKind) {
    event(Event::Transfer(kind));
}
pub(crate) fn operation_failed() {
    event(Event::Operation);
}
pub(crate) fn startup_failed() {
    event(Event::Startup);
}
pub(crate) fn media_engine_load_failed() {
    event(Event::MediaEngine);
}
pub(crate) fn queue_update_failed() {
    event(Event::QueueUpdate);
}
pub(crate) fn playback_failed() {
    event(Event::Playback);
}
pub(crate) fn move_failed() {
    event(Event::Move);
}

pub(crate) fn clear_history() -> io::Result<()> {
    let active = ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .upgrade()
        .ok_or_else(|| io::Error::other("El registro local no está disponible."))?;
    active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_history()?;
    let mut slot = PANIC_MARKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(marker) = slot.as_mut()
        && marker.pending
    {
        marker.file.set_len(marker.initial_len)?;
        marker.write_header(SESSION_OPEN)?;
        marker.pending = false;
    }
    Ok(())
}

pub(crate) fn session_active() -> bool {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    active.strong_count() > 0
}

pub(crate) struct Session {
    recorder: Option<Arc<Mutex<Recorder>>>,
}

impl Session {
    pub(crate) fn start(profile: &Path) -> io::Result<Self> {
        install_private_panic_hook();
        let (recorder, mut marker) = Recorder::begin(profile)?;
        // Preserve local logging even if no space is available for the small
        // version record. Legacy or incomplete markers never trigger consent.
        let _ = crash::arm(&mut marker);
        // Keep the exception filter's append handle independent of this
        // writer's seek position. Both refer to the same validated file.
        let fallback = recorder
            .dir
            .file(MARKER, Open::Rewrite)
            .map(|file| PanicMarker {
                initial_len: file.metadata().map_or(SESSION_OPEN.len() as u64, |m| m.len()),
                file,
                pending: false,
                logged: false,
            });
        *PANIC_MARKER.lock().unwrap_or_else(|e| e.into_inner()) = fallback.ok();
        let recorder = Arc::new(Mutex::new(recorder));
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&recorder);
        #[cfg(windows)]
        native::arm(marker);
        #[cfg(not(windows))]
        drop(marker);
        Ok(Self {
            recorder: Some(recorder),
        })
    }

    pub(crate) fn finish(&mut self) {
        let Some(store) = self.recorder.take() else {
            return;
        };
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Weak::new();
        #[cfg(windows)]
        native::disarm();
        let pending = PANIC_MARKER
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some_and(|marker| {
                // If deleting the marker fails, preserve the old local event
                // code but never present a clean exit as a reportable crash.
                if marker.pending {
                    let _ = marker.file.set_len(SESSION_OPEN.len() as u64);
                }
                marker.pending && !marker.logged
            });
        let mut recorder = store.lock().unwrap_or_else(|e| e.into_inner());
        let _ = recorder.defer_unseen_review();
        if pending && recorder.write(Event::Panic).is_err() {
            // Preserve the marker for the next launch if the log is still busy.
            return;
        }
        let _ = recorder.write(Event::Finished);
        let _ = recorder.dir.remove(MARKER);
    }
}

#[cfg(windows)]
mod native {
    use std::{
        ffi::c_void,
        fs::File,
        os::windows::io::{FromRawHandle, IntoRawHandle},
        ptr,
        sync::{
            Once,
            atomic::{AtomicPtr, Ordering},
        },
    };

    type Filter = unsafe extern "system" fn(*mut c_void) -> i32;
    static HANDLE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static INSTALL: Once = Once::new();
    static PREVIOUS: std::sync::OnceLock<Option<Filter>> = std::sync::OnceLock::new();
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>;
        fn WriteFile(
            file: *mut c_void,
            buf: *const u8,
            count: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn FlushFileBuffers(file: *mut c_void) -> i32;
        fn CloseHandle(file: *mut c_void) -> i32;
    }

    unsafe extern "system" fn exception(info: *mut c_void) -> i32 {
        let handle = HANDLE.swap(ptr::null_mut(), Ordering::AcqRel);
        if !handle.is_null() {
            const CODE: &[u8] = b"native_exception\n";
            let mut written = 0;
            unsafe {
                WriteFile(
                    handle,
                    CODE.as_ptr(),
                    CODE.len() as u32,
                    &mut written,
                    ptr::null_mut(),
                );
                FlushFileBuffers(handle);
                CloseHandle(handle);
            }
        }
        match PREVIOUS.get().copied().flatten() {
            Some(previous) => unsafe { previous(info) },
            None => 0, // EXCEPTION_CONTINUE_SEARCH
        }
    }
    pub(super) fn arm(marker: File) {
        disarm();
        HANDLE.store(marker.into_raw_handle(), Ordering::Release);
        INSTALL.call_once(|| unsafe {
            let _ = PREVIOUS.set(SetUnhandledExceptionFilter(Some(exception)));
        });
    }
    pub(super) fn disarm() {
        let handle = HANDLE.swap(ptr::null_mut(), Ordering::AcqRel);
        if !handle.is_null() {
            drop(unsafe { File::from_raw_handle(handle) });
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{io, path::Path};

        unsafe extern "system" fn prior(info: *mut c_void) -> i32 {
            if info.is_null() { 0 } else { -1 }
        }

        #[test]
        fn native_filter_process() {
            let Some(profile) = std::env::var_os("RUSTTORRENT_NATIVE_TEST_PROFILE") else {
                return;
            };
            // Exercise the callback directly, with no exception raised in the OS.
            unsafe {
                SetUnhandledExceptionFilter(Some(prior));
            }
            let _session = crate::diagnostics::Session::start(Path::new(&profile)).unwrap();
            let mut opaque: u8 = 0;
            assert_eq!(unsafe { exception((&raw mut opaque).cast()) }, -1);
        }

        #[test]
        fn filter_writes_the_marker_and_preserves_existing_handler() -> io::Result<()> {
            let profile = tempfile::tempdir()?;
            let result = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "diagnostics::native::tests::native_filter_process",
                ])
                .env("RUSTTORRENT_NATIVE_TEST_PROFILE", profile.path())
                .output()?;
            assert!(result.status.success());
            let path = profile.path().join("diagnostics").join(super::super::MARKER);
            let bytes = std::fs::read(&path)?;
            assert!(bytes.starts_with(b"session_open\nrt1 "));
            assert!(bytes.ends_with(b"\nnative_exception\n"));
            let recorded = path.metadata()?.modified()?;
            let report = super::super::crash::recover(&bytes, recorded, recorded).unwrap();
            assert_eq!(report.kind(), "native_exception");
            assert_eq!(report.site(), "unknown");
            assert_eq!(report.version(), env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_the_cause_across_ui_languages() {
        assert_eq!(
            classify("writing file\nNo space left on device"),
            IssueKind::DiskFull
        );
        assert_eq!(classify("Permission denied"), IssueKind::Permission);
        assert_eq!(classify("I/O error"), IssueKind::Io);
        assert_eq!(classify("metadata unavailable"), IssueKind::Other);
        #[cfg(windows)]
        assert_eq!(
            classify("Speicherplatz fehlt. (os error 112)"),
            IssueKind::DiskFull
        );
        #[cfg(unix)]
        assert_eq!(
            classify("Speicherplatz fehlt. (os error 28)"),
            IssueKind::DiskFull
        );
    }

    #[cfg(windows)]
    #[test]
    fn storage_quota_uses_the_last_os_cause_and_excludes_process_quota() {
        let error = |code| format!("torrent payload write failed\n\nCaused by:\n    1: {}", io::Error::from_raw_os_error(code));
        assert_eq!(classify(&error(1295)), IssueKind::DiskQuota);
        assert_eq!(classify(&error(1816)), IssueKind::Io);
        assert_eq!(classify("file named (os error 1295)\nPermission denied"), IssueKind::Permission);
        assert!(IssueKind::DiskQuota.is_space_limit());
    }

    #[cfg(windows)]
    #[test]
    fn lost_network_drives_are_reported_for_payload_writes_and_missing_roots_only() {
        let missing = std::io::Error::from_raw_os_error(3);
        assert_eq!(classify(&format!("open selected file\nCaused by:\n    {missing}")), IssueKind::Io);
        let root = crate::engine::SAVED_FOLDER_UNAVAILABLE;
        assert_eq!(classify(&format!("{root}\n\nCaused by:\n    {missing}")), IssueKind::DriveUnavailable);
        assert_eq!(classify(&format!("restore\nCaused by:\n    0: {root}\n    1: {missing}")), IssueKind::DriveUnavailable);
        for code in [15, 21, 53, 55, 64, 67, 1112, 1167] {
            let error = std::io::Error::from_raw_os_error(code);
            assert_eq!(classify(&format!("torrent payload write failed\n\nCaused by:\n    0: write failed\n    1: {error}")), IssueKind::DriveUnavailable);
            assert_eq!(classify(&format!("peer read failed\n\nCaused by:\n    {error}")), IssueKind::Io);
        }
    }

    #[test]
    fn errors_are_classified_deduplicated_and_rotated_without_private_data() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut recorder, marker) = Recorder::begin(profile.path())?;
        drop(marker);
        let message = "private-file.mkv · udp://secret.invalid/x · 192.0.2.4\npermission denied";
        for _ in 0..5 {
            recorder.write(Event::Transfer(classify(message)))?;
        }
        recorder.write(Event::Transfer(classify("unknown private-file.mkv")))?;
        recorder.write(Event::Playback)?;
        recorder.write(Event::Startup)?;
        recorder.write(Event::QueueUpdate)?;
        recorder.write(Event::QueueUpdate)?;
        recorder.write(Event::MediaEngine)?;
        recorder.write(Event::MediaEngine)?;
        recorder.write(Event::Move)?;
        recorder.write(Event::Move)?;
        let dir = profile.path().join("diagnostics");
        let content = fs::read_to_string(dir.join(LOG))?;
        assert!(content.lines().all(|line| {
            line.get(..29)
                .and_then(|date| httpdate::parse_http_date(date).ok())
                .is_some()
        }));
        assert_eq!(content.matches("transfer_permission_denied").count(), 1);
        assert!(content.contains("transfer_other") && content.contains("playback_failed"));
        assert_eq!(content.matches("storage_move_failed").count(), 1);
        assert_eq!(content.matches("startup_failed").count(), 1);
        assert_eq!(content.matches("queue_update_failed").count(), 1);
        assert_eq!(content.matches("media_engine_load_failed").count(), 1);
        for forbidden in [
            "private-file",
            "secret.invalid",
            "192.0.2.4",
            "permission denied",
        ] {
            assert!(!content.contains(forbidden));
        }
        recorder
            .dir
            .file(LOG, Open::Append)?
            .write_all(&vec![b'x'; LIMIT as usize - content.len()])?;
        recorder.write(Event::Operation)?;
        assert_eq!(fs::metadata(dir.join(BACKUP))?.len(), LIMIT);
        assert!(fs::metadata(dir.join(LOG))?.len() < LIMIT);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
            for name in [LOG, BACKUP, MARKER] {
                assert_eq!(
                    fs::metadata(dir.join(name))?.permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        Ok(())
    }

    #[test]
    fn clearing_history_preserves_crash_detection_and_records_future_incidents() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut recorder, marker) = Recorder::begin(profile.path())?;
        let dir = profile.path().join("diagnostics");
        recorder.write(Event::Operation)?;
        recorder
            .dir
            .file(BACKUP, Open::New)?
            .write_all(b"old history")?;
        recorder.clear_history()?;
        assert_eq!(fs::metadata(dir.join(LOG))?.len(), 0);
        assert!(!dir.join(BACKUP).exists());
        assert_eq!(fs::read(dir.join(MARKER))?, b"session_open\n");
        recorder.write(Event::Operation)?;
        drop((recorder, marker));
        drop(Recorder::begin(profile.path())?);
        let log = fs::read_to_string(dir.join(LOG))?;
        assert_eq!(log.matches("operation_failed").count(), 1);
        assert!(log.contains("previous_session_interrupted"));
        Ok(())
    }

    #[test]
    fn interrupted_native_and_clean_sessions_are_distinguishable() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path().join("diagnostics");
        drop(Recorder::begin(profile.path())?);
        let (recorder, mut marker) = Recorder::begin(profile.path())?;
        assert!(fs::read_to_string(dir.join(LOG))?.contains("previous_session_interrupted"));
        marker.write_all(b"native_exception\n")?;
        marker.sync_data()?;
        drop((recorder, marker));
        let (mut recorder, marker) = Recorder::begin(profile.path())?;
        assert!(fs::read_to_string(dir.join(LOG))?.contains("previous_native_exception"));
        drop(marker);
        recorder.write(Event::Finished)?;
        recorder.dir.remove(MARKER)?;
        drop(recorder);
        drop(Recorder::begin(profile.path())?);
        let log = fs::read_to_string(dir.join(LOG))?;
        assert_eq!(log.matches("previous_session_interrupted").count(), 1);
        assert_eq!(log.matches("previous_native_exception").count(), 1);
        assert!(log.contains("session_finished"));
        Ok(())
    }

    #[test]
    fn panic_test_process() {
        let Some(profile) = std::env::var_os("RUSTTORRENT_PANIC_TEST_PROFILE") else {
            return;
        };
        let mode = std::env::var("RUSTTORRENT_PANIC_TEST_MODE").unwrap_or_default();
        if mode == "early" {
            install_private_panic_hook();
            panic!("private-panic-payload.mkv");
        }
        if mode == "startup" {
            assert!(crate::start().is_err());
            return;
        }
        let mut session = Session::start(Path::new(&profile)).unwrap();
        if matches!(mode.as_str(), "tray" | "clear-tray") {
            assert!(session.recorder.as_ref().unwrap().lock().unwrap().pending.is_some());
            if mode == "clear-tray" {
                clear_history().unwrap();
            }
            session.finish();
            return;
        }
        if mode == "review" {
            let report = crash::take_pending().expect("previous exception available");
            assert_eq!(report.kind(), "panic");
            assert_eq!(report.version(), env!("CARGO_PKG_VERSION"));
            assert!(crash::take_pending().is_none());
            session.finish();
            return;
        }
        if mode == "dismissed" {
            assert!(crash::take_pending().is_none());
            session.finish();
            return;
        }
        if mode.is_empty() {
            panic!("private-panic-payload.mkv");
        }
        {
            let _busy = session.recorder.as_ref().unwrap().lock().unwrap();
            if mode == "busy" {
                panic!("private-panic-payload.mkv");
            }
            assert!(std::panic::catch_unwind(|| panic!("private-panic-payload.mkv")).is_err());
        }
        if mode == "erase" {
            clear_history().unwrap();
        }
        session.finish();
    }

    fn test_process(profile: &Path, mode: &str) -> io::Result<std::process::ExitStatus> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "diagnostics::tests::panic_test_process",
                "--nocapture",
            ])
            .env("RUSTTORRENT_PANIC_TEST_PROFILE", profile)
            .env("RUSTTORRENT_DATA_DIR", profile)
            .env("RUSTTORRENT_PANIC_TEST_MODE", mode)
            .output()?;
        assert!(!String::from_utf8_lossy(&output.stdout).contains("private-panic-payload"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-panic-payload"));
        Ok(output.status)
    }

    #[test]
    fn panic_with_a_busy_log_survives_restart_flushes_on_close_and_respects_erasure()
    -> io::Result<()> {
        for mode in ["busy", "caught", "erase", "early"] {
            let profile = tempfile::tempdir()?;
            let dir = profile.path().join("diagnostics");
            let status = test_process(profile.path(), mode)?;
            match mode {
                "busy" => {
                    assert!(!status.success());
                    let marker = fs::read(dir.join(MARKER))?;
                    assert!(marker.starts_with(PANIC_PENDING));
                    assert!(!String::from_utf8_lossy(&marker).contains("private-panic-payload"));
                    assert!(!fs::read_to_string(dir.join(LOG))?.contains("panic"));
                    let (recorder, active) = Recorder::begin(profile.path())?;
                    assert_eq!(recorder.pending.as_ref().unwrap().kind(), "panic");
                    drop((recorder, active));
                    drop(Recorder::begin(profile.path())?);
                    let log = fs::read_to_string(dir.join(LOG))?;
                    assert_eq!(log.matches("previous_rust_panic").count(), 1);
                    assert!(!log.contains("private-panic-payload"));
                }
                "caught" | "erase" => {
                    assert!(status.success());
                    let log = fs::read_to_string(dir.join(LOG))?;
                    assert_eq!(
                        log.lines().filter(|l| l.ends_with(" panic")).count(),
                        usize::from(mode == "caught")
                    );
                    assert!(log.lines().last().unwrap().ends_with(" session_finished"));
                    assert!(!dir.join(MARKER).exists());
                }
                _ => {
                    assert!(!status.success());
                    assert!(!dir.exists());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn first_instance_records_startup_failure_before_the_inbox_is_available() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        fs::write(profile.path().join("open-requests"), b"occupied")?;
        assert!(test_process(profile.path(), "startup")?.success());
        let dir = profile.path().join("diagnostics");
        let log = fs::read_to_string(dir.join(LOG))?;
        let events: Vec<_> = log
            .lines()
            .map(|line| line.split_whitespace().last().unwrap())
            .collect();
        assert_eq!(
            events,
            ["session_started", "startup_failed", "session_finished"]
        );
        assert!(!log.contains(&profile.path().display().to_string()));
        assert!(!dir.join(MARKER).exists());
        Ok(())
    }

    #[test]
    fn tray_only_exits_preserve_one_unseen_review_until_display_or_erasure() -> io::Result<()> {
        for erase in [false, true] {
            let profile = tempfile::tempdir()?;
            let dir = profile.path().join("diagnostics");
            assert!(!test_process(profile.path(), "")?.success());
            assert!(test_process(profile.path(), "tray")?.success());
            let first = fs::read(dir.join(REVIEW))?;
            assert!(!String::from_utf8_lossy(&first).contains("private-panic-payload"));
            assert!(test_process(profile.path(), "tray")?.success());
            assert_eq!(first, fs::read(dir.join(REVIEW))?);
            let next = if erase { "clear-tray" } else { "review" };
            assert!(test_process(profile.path(), next)?.success());
            assert!(!dir.join(REVIEW).exists());
            assert!(test_process(profile.path(), "dismissed")?.success());
            assert!(!dir.join(REVIEW).exists());
        }
        Ok(())
    }

    #[test]
    fn newer_exception_supersedes_a_deferred_review_and_failed_review_io_keeps_logging() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut recorder, mut marker) = Recorder::begin(profile.path())?;
        let dir = profile.path().join("diagnostics");
        recorder.pending = Some(crash::fixture());
        recorder.defer_unseen_review()?;
        crash::arm(&mut marker)?;
        marker.write_all(b"native_exception\n")?;
        marker.sync_data()?;
        drop((recorder, marker));
        let (recorder, marker) = Recorder::begin(profile.path())?;
        assert_eq!(recorder.pending.as_ref().unwrap().kind(), "native_exception");
        assert!(!dir.join(REVIEW).exists());
        drop((recorder, marker));

        fs::create_dir(dir.join(REVIEW))?;
        let (mut recorder, _marker) = Recorder::begin(profile.path())?;
        assert!(recorder.pending.is_none());
        recorder.pending = Some(crash::fixture());
        assert!(recorder.defer_unseen_review().is_err());
        recorder.write(Event::Finished)?;
        assert!(fs::read_to_string(dir.join(LOG))?.ends_with(" session_finished\n"));
        Ok(())
    }

    #[test]
    fn panic_hook_records_only_the_event_code() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        assert!(!test_process(profile.path(), "")?.success());
        let dir = profile.path().join("diagnostics");
        assert!(dir.join(MARKER).exists());
        let text = fs::read_to_string(dir.join(LOG))?;
        assert!(text.contains(" panic\n") && !text.contains("private-panic-payload"));
        assert!(test_process(profile.path(), "review")?.success());
        assert!(test_process(profile.path(), "dismissed")?.success());
        Ok(())
    }

    #[test]
    fn external_hard_link_is_refused_before_any_file_content_changes() -> io::Result<()> {
        let parent = tempfile::tempdir()?;
        let profile = parent.path().join("profile");
        let dir = profile.join("diagnostics");
        fs::create_dir(&profile)?;
        drop(Directory::prepare(&profile)?);
        let other = parent.path().join("user-file.txt");
        fs::write(&other, "private file")?;
        fs::hard_link(&other, dir.join(LOG))?;
        assert!(Recorder::begin(&profile).is_err());
        assert_eq!(fs::read(&other)?, b"private file");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_directory_and_files_are_private_at_creation_and_shared_folder_is_refused()
    -> io::Result<()> {
        let safe = tempfile::tempdir()?;
        let (recorder, marker) = Recorder::begin(safe.path())?;
        recorder.dir.privacy.verify(&marker, false)?;
        recorder
            .dir
            .privacy
            .verify(&recorder.dir.file(LOG, Open::Existing)?, false)?;
        let shared = tempfile::tempdir()?;
        let dir = shared.path().join("diagnostics");
        fs::create_dir(&dir)?;
        assert_eq!(
            Recorder::begin(shared.path()).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(fs::read_dir(dir)?.next().is_none());
        Ok(())
    }
}
