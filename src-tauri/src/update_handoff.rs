//! Per-user Windows Installer handoff. The copied supervisor can stay alive while
//! the installer replaces the desktop executable and its media runtime.
use crate::updates::guard::{
    FileId, create_staged_file, open_package_reader as guarded_file, remove_if_same,
};
use crate::updates::storage;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, ERROR_LOCK_VIOLATION,
            ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE, HANDLE, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CREATE_NO_WINDOW, INFINITE, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
                WaitForSingleObject,
            },
        },
    },
    core::{HRESULT, PWSTR},
};

pub(crate) const STAGE_PREFIX: &str = "RustTorrent-update-";
pub(crate) const PACKAGE_NAME: &str = "package.msi";
pub(crate) const SUPERVISOR_NAME: &str = "supervisor.exe";
const FLAG: &str = "--apply-prepared-update";
const READY: &[u8; 5] = b"READY";
const MAX_REQUEST: usize = 32 * 1024;
const DEADLINE: Duration = Duration::from_secs(90);
const INVALID: &str = "No se pudo validar la carpeta de actualización.";
const UNREADY: &str = "El asistente de actualización no pudo preparar el instalador.";

fn open_profile_lock(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(create).create(create).truncate(false)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::other("No se pudo comprobar el estado de actualización de este perfil."));
    }
    Ok(file)
}

fn exclusively_locked(file: &File) -> io::Result<bool> {
    match fs2::FileExt::try_lock_shared(file) {
        Ok(()) => Ok(false), // The caller drops this read handle immediately.
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
        Err(error) => Err(error),
    }
}

pub(crate) fn installation_in_progress(profile: &Path) -> Result<bool> {
    match open_profile_lock(&profile.join("update.lock"), false) {
        Ok(file) => Ok(exclusively_locked(&file)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn guard_installation(profile: &Path) -> Result<File> {
    // The verified parent is still waiting for READY and still owns its session.
    ensure!(exclusively_locked(&open_profile_lock(&profile.join("session.lock"), false)?)?, UNREADY);
    let file = open_profile_lock(&profile.join("update.lock"), true)?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(file)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: String,
    signature: String,
    hidden: bool,
}

pub(crate) fn is_stage_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(STAGE_PREFIX))
        .is_some_and(|suffix| suffix.len() == 16 && suffix.bytes().all(|c| c.is_ascii_alphanumeric()))
}

pub(crate) fn pin_stage(path: &Path) -> Result<File> {
    ensure!(path.file_name().is_some_and(is_stage_name), INVALID);
    let parent = path.parent().context(INVALID)?;
    ensure!(path.is_absolute(), INVALID);
    ensure!(dunce::canonicalize(parent)? == dunce::canonicalize(std::env::temp_dir())?, INVALID);
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | FILE_LIST_DIRECTORY.0 | READ_CONTROL.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    let metadata = handle.metadata()?;
    ensure!(
        metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        INVALID
    );
    crate::diagnostics::privacy::verify_private_directory(&handle)?;
    Ok(handle)
}

fn same_image(mut original: File, mut copy: File) -> Result<()> {
    let mut remaining = original.metadata()?.len();
    ensure!(remaining > 0 && remaining == copy.metadata()?.len(), UNREADY);
    let mut a = vec![0; 128 * 1024];
    let mut b = vec![0; a.len()];
    while remaining != 0 {
        let n = remaining.min(a.len() as u64) as usize;
        original.read_exact(&mut a[..n])?;
        copy.read_exact(&mut b[..n])?;
        ensure!(a[..n] == b[..n], UNREADY);
        remaining -= n as u64;
    }
    Ok(())
}

fn closed_stdio(command: &mut Command) -> &mut Command {
    command
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

fn exchange(child: &mut Child, request: Vec<u8>) -> Result<()> {
    let mut input = child.stdin.take().context(UNREADY)?;
    let mut output = child.stdout.take().context(UNREADY)?;
    let (send, receive) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new().name("update-handshake".into());
    worker.spawn(move || {
        let result = (|| -> io::Result<bool> {
            input.write_all(&request)?;
            drop(input);
            let mut reply = [0; READY.len()];
            output.read_exact(&mut reply)?;
            Ok(&reply == READY)
        })();
        let _ = send.send(result);
    })?;
    ensure!(matches!(receive.recv_timeout(DEADLINE), Ok(Ok(true))), UNREADY);
    Ok(())
}

pub(crate) fn remove_supervisor(stage: &Path, identity: FileId) -> Result<()> {
    remove_staged_file_with_wait(&stage.join(SUPERVISOR_NAME), identity, std::thread::sleep)
}

// The caller pins the stage. A scanner or an image mapping can outlive the
// installer or supervisor. Check the original file identity on every attempt.
fn remove_staged_file_with_wait(
    path: &Path,
    identity: FileId,
    mut wait: impl FnMut(Duration),
) -> Result<()> {
    let mut delays = [25, 50, 100, 200, 400, 800, 1600].into_iter();
    loop {
        // Marking a file for deletion can succeed while a shared handle still keeps
        // its directory entry alive. Check that name without following reparse points.
        let entry = remove_if_same(path, identity)
            .and_then(|()| std::fs::symlink_metadata(path).map_err(anyhow::Error::from));
        if let Err(error) = entry {
            let os_error = error.downcast_ref::<io::Error>();
            if os_error.is_some_and(|e| e.kind() == io::ErrorKind::NotFound) {
                return Ok(());
            }
            let code = os_error
                .and_then(io::Error::raw_os_error)
                .map(|code| HRESULT::from_win32(code as u32))
                .or_else(|| error.downcast_ref::<windows::core::Error>().map(|e| e.code()));
            let transient = [
                ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION, ERROR_ACCESS_DENIED,
                ERROR_USER_MAPPED_FILE, ERROR_DELETE_PENDING,
            ]
            .iter()
            .any(|e| code == Some(HRESULT::from_win32(e.0)));
            if !transient || delays.len() == 0 {
                return Err(error);
            }
        }
        let delay = delays.next()
            .context("Windows aún mantiene abierto el archivo de actualización.")?;
        wait(Duration::from_millis(delay));
    }
}

pub(crate) fn launch(
    file: &File,
    path: &Path,
    version: &str,
    signature_text: &str,
    hidden: bool,
) -> Result<()> {
    let request = serde_json::to_vec(&Request {
        version: version.into(),
        signature: signature_text.into(),
        hidden,
    })?;
    ensure!(request.len() <= MAX_REQUEST, UNREADY);
    ensure!(path.file_name().is_some_and(|name| name == PACKAGE_NAME), INVALID);
    let stage = path.parent().context(INVALID)?;
    let _directory = pin_stage(stage)?;
    let package = guarded_file(path)?;
    ensure!(FileId::read(file)? == FileId::read(&package)?, INVALID);

    let original = guarded_file(&std::env::current_exe()?)?;
    let supervisor = stage.join(SUPERVISOR_NAME);
    let (target, identity) = create_supervisor(&original, &supervisor, fs2::available_space(stage).ok())?;
    if let Err(error) = start_copy(original, &supervisor, stage, target, identity, request) {
        return match remove_supervisor(stage, identity) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(error.context(format!(
                "No se pudo retirar la copia del asistente ({cleanup})."
            ))),
        };
    }
    Ok(())
}

fn create_supervisor(original: &File, supervisor: &Path, available: Option<u64>) -> Result<(File, FileId)> {
    // A verified MSI can wait hours for playback or transfers to finish. It is already
    // on disk, so this fresh reading only needs to cover the running executable.
    storage::check_space(available, 0, original.metadata()?.len())?;
    create_staged_file(supervisor, 0).map_err(storage::staging_error)
}

fn write_supervisor(source: &mut impl Read, target: &mut impl Write) -> Result<()> {
    io::copy(source, target).map_err(storage::staging_error)?;
    target.flush().map_err(storage::staging_error)?;
    Ok(())
}

fn start_copy(
    mut original: File,
    supervisor: &Path,
    stage: &Path,
    mut target: File,
    identity: FileId,
    request: Vec<u8>,
) -> Result<()> {
    write_supervisor(&mut original, &mut target)?;
    target.sync_all().map_err(storage::staging_error)?;
    drop(target);
    // A handle that permits execution but denies replacement spans verification and CreateProcess.
    let image = guarded_file(supervisor)?;
    ensure!(FileId::read(&image)? == identity, INVALID);
    original.rewind()?;
    same_image(original, image.try_clone()?)?;
    let mut child = Command::new(supervisor)
        .arg(FLAG)
        .current_dir(stage)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Err(error) = exchange(&mut child, request) {
        // TerminateProcess can lose a race with a child already exiting. Only a
        // signalled process handle confirms that either path actually finished.
        let _ = child.kill();
        if unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 3000) } != WAIT_OBJECT_0 {
            return Err(error.context("No se pudo confirmar el cierre del asistente de actualización."));
        }
        return Err(error);
    }
    Ok(())
}

fn parent_process() -> Result<(OwnedHandle, PathBuf)> {
    let snapshot = unsafe {
        OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?.0)
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let table = HANDLE(snapshot.as_raw_handle());
    unsafe { Process32FirstW(table, &mut entry)? };
    while entry.th32ProcessID != std::process::id() {
        unsafe { Process32NextW(table, &mut entry)? };
    }
    let process = unsafe {
        let handle = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            entry.th32ParentProcessID,
        )?;
        OwnedHandle::from_raw_handle(handle.0)
    };
    let mut name = vec![0u16; 32768];
    let mut len = name.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            HANDLE(process.as_raw_handle()), PROCESS_NAME_WIN32,
            PWSTR(name.as_mut_ptr()), &mut len,
        )?;
    }
    Ok((process, PathBuf::from(OsString::from_wide(&name[..len as usize]))))
}

fn system_installer() -> Result<PathBuf> {
    let mut system = vec![0u16; 32768];
    let size = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    ensure!(size > 0 && size < system.len(), UNREADY);
    Ok(PathBuf::from(OsString::from_wide(&system[..size])).join("msiexec.exe"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InstallResult {
    Installed,
    Busy,
    Failed,
    RestartNeeded,
    Restarting,
}

impl InstallResult {
    fn from_code(code: Option<i32>) -> Self {
        match code {
            Some(0) => Self::Installed,
            Some(1618) => Self::Busy,
            Some(3010) => Self::RestartNeeded,
            Some(1641) => Self::Restarting,
            _ => Self::Failed,
        }
    }
}

// A portable copy must not silently update another installation and then
// relaunch its own outdated image. Never use registry data to start a process.
fn is_install_target(original: &Path, directory: &Path) -> bool {
    use std::path::{Component, Prefix};
    if !directory.is_absolute() || !matches!(directory.components().next(),
        Some(Component::Prefix(drive)) if matches!(drive.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    ) { return false; }
    let installed = directory.join("rusttorrent.exe");
    match (original.canonicalize(), installed.canonicalize()) {
        (Ok(running), Ok(expected)) => running == expected,
        _ => false,
    }
}

fn registered_target(original: &Path) -> bool {
    use winreg::{RegKey, enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE}};
    let key = r"Software\RustTorrent\Desktop\UserInstall";
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(key, KEY_QUERY_VALUE)
        .and_then(|installation| installation.get_value::<OsString, _>("InstallDir"))
        .is_ok_and(|dir| is_install_target(original, Path::new(&dir)))
}

fn installer_display(hidden: bool) -> &'static str {
    if hidden { "/qn" } else { "/passive" }
}

fn install(package: &Path, hidden: bool) -> Result<InstallResult> {
    let installer = system_installer()?;
    let mut cmd = Command::new(&installer);
    crate::update_recovery::clear_environment(&mut cmd);
    let result = closed_stdio(&mut cmd)
        .current_dir(installer.parent().context(UNREADY)?)
        .arg("/i")
        .arg(package)
        .args([installer_display(hidden), "/norestart"])
        // Windows Installer expects both quote characters to clear this public property.
        .raw_arg(r#"ALLUSERS="""#)
        .status()?;
    Ok(InstallResult::from_code(result.code()))
}

fn relaunch_command(
    original: &Path,
    stage: &Path,
    request: &Request,
    result: InstallResult,
) -> Result<Option<Command>> {
    let feedback = match result {
        InstallResult::Installed => None,
        InstallResult::Failed => Some("failed"),
        InstallResult::Busy => Some("busy"),
        InstallResult::RestartNeeded => Some("restart"),
        InstallResult::Restarting => return Ok(None),
    };
    let mut cmd = Command::new(original);
    closed_stdio(&mut cmd)
        .current_dir(original.parent().context(UNREADY)?)
        .env("RUSTTORRENT_FINISHED_UPDATE", stage.file_name().context(INVALID)?)
        .env("RUSTTORRENT_ATTEMPTED_VERSION", &request.version)
        .env_remove("RUSTTORRENT_INSTALL_RESULT");
    if let Some(feedback) = feedback {
        cmd.env("RUSTTORRENT_INSTALL_RESULT", feedback);
    }
    if request.hidden {
        cmd.arg(crate::windows_startup::TRAY_FLAG);
    }
    Ok(Some(cmd))
}

fn finish_installation(
    parent: HANDLE,
    profile_guard: File,
    package: File,
    identity: FileId,
    path: &Path,
    install: impl FnOnce(&Path) -> Result<InstallResult>,
    wait: impl FnMut(Duration),
) -> Result<InstallResult> {
    ensure!(unsafe { WaitForSingleObject(parent, INFINITE) } == WAIT_OBJECT_0, UNREADY);
    let result = install(path).unwrap_or(InstallResult::Failed);
    drop(package);
    // Installation is over. Allow the library to reopen while the supervisor
    // retries a busy MSI, and always report the installer's original outcome.
    drop(profile_guard);
    let _ = remove_staged_file_with_wait(path, identity, wait);
    Ok(result)
}

pub(crate) fn run_helper() -> Result<()> {
    let this = std::env::current_exe()?;
    ensure!(this.file_name().is_some_and(|name| name == SUPERVISOR_NAME), INVALID);
    let stage = this.parent().context(INVALID)?;
    let _directory = pin_stage(stage)?;
    // Obtain the initiating process from the OS, never an executable supplied in arguments.
    let (parent, original) = parent_process()?;
    ensure!(
        original.file_name().is_some_and(|name| name.eq_ignore_ascii_case("rusttorrent.exe")),
        UNREADY
    );
    same_image(guarded_file(&original)?, guarded_file(&this)?)?;
    let mut bytes = Vec::new();
    io::stdin().lock().take(MAX_REQUEST as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_REQUEST, UNREADY);
    let request: Request = serde_json::from_slice(&bytes)?;
    ensure!(!request.hidden || registered_target(&original), UNREADY);
    let path = stage.join(PACKAGE_NAME);
    let mut package = guarded_file(&path)?;
    let identity = FileId::read(&package)?;
    crate::updates::verify_handoff(&mut package, &request.version, &request.signature)?;
    let data_override = std::env::var_os("RUSTTORRENT_DATA_DIR").map(PathBuf::from);
    let profile = crate::profile_directory(data_override.as_deref())?;
    let guard = guard_installation(&profile)?;
    let mut reply = io::stdout().lock();
    reply.write_all(READY)?;
    reply.flush()?;
    drop(reply);
    let result = finish_installation(
        HANDLE(parent.as_raw_handle()), guard, package, identity, &path,
        |package| {
            crate::update_recovery::record_handoff(&profile, &request.version);
            install(package, request.hidden)
        },
        std::thread::sleep,
    )?;
    if let Some(mut desktop) = relaunch_command(&original, stage, &request, result)? {
        desktop.spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_portable_copy_cannot_silently_update_a_different_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("Installed client");
        fs::create_dir(&folder)?;
        let registered = folder.join("rusttorrent.exe");
        let portable = root.path().join("rusttorrent.exe");
        fs::write(&registered, b"same image")?;
        fs::copy(&registered, &portable)?;
        assert!(is_install_target(&registered, &folder));
        assert!(!is_install_target(&portable, &folder));
        assert!(!is_install_target(&registered, Path::new("relative")));
        assert!(!is_install_target(&registered, &root.path().join("missing")));
        Ok(())
    }

    #[test]
    fn only_a_background_handoff_uses_a_quiet_install() {
        assert_eq!(installer_display(true), "/qn");
        assert_eq!(installer_display(false), "/passive");
    }

    struct TestStage(PathBuf);

    impl TestStage {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestStage {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn stage() -> Result<TestStage> {
        Ok(TestStage(crate::updates::guard::private_stage_directory()?))
    }

    #[test]
    fn a_space_change_while_idle_keeps_the_package_and_checks_only_the_helper() -> Result<()> {
        let stage = stage()?;
        let _pin = pin_stage(stage.path())?;
        let package = stage.path().join(PACKAGE_NAME);
        let path = stage.path().join(SUPERVISOR_NAME);
        let exe = stage.path().join("source.bin");
        fs::write(&package, b"verified bytes")?;
        fs::write(&exe, b"fixture")?;
        let original = guarded_file(&exe)?;
        let saved = guarded_file(&package)?;
        let package_id = FileId::read(&saved)?;
        let length = original.metadata()?.len();
        let error = create_supervisor(&original, &path, Some(length - 1)).unwrap_err();
        assert!(storage::is_space_error(&error));
        assert!(!path.try_exists()?);
        for available in [Some(length), None] {
            let (target, identity) = create_supervisor(&original, &path, available)?;
            drop(target);
            remove_supervisor(stage.path(), identity)?;
        }
        assert_eq!(FileId::read(&guarded_file(&package)?)?, package_id);
        assert_eq!(fs::read(&package)?, b"verified bytes");
        Ok(())
    }

    #[test]
    fn a_full_drive_or_quota_during_the_copy_is_retryable_before_launch() {
        struct Fault { on_flush: bool, code: i32 }
        impl Write for Fault {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.on_flush { Ok(bytes.len()) } else { Err(io::Error::from_raw_os_error(self.code)) }
            }
            fn flush(&mut self) -> io::Result<()> { Err(io::Error::from_raw_os_error(self.code)) }
        }

        for on_flush in [false, true] {
            for code in [112, 1295, 5] {
                let mut target = Fault { on_flush, code };
                let error = write_supervisor(&mut b"fixture".as_slice(), &mut target).unwrap_err();
                assert_eq!(storage::is_space_error(&error), code != 5);
                assert_eq!(error.downcast_ref::<io::Error>().unwrap().raw_os_error(), Some(code));
            }
        }
    }

    #[test]
    fn stage_must_be_a_direct_system_temp_child_with_the_generated_name() -> Result<()> {
        let temp = stage()?;
        let nested = temp.path().join("RustTorrent-update-0123456789abcdef");
        fs::create_dir(&nested)?;
        assert!(pin_stage(&nested).is_err());
        assert!(!is_stage_name(OsStr::new("RustTorrent-update-0123456789abcde.")));
        assert!(!is_stage_name(OsStr::new("RustTorrent-update-x")));
        let _pin = pin_stage(temp.path())?;
        assert!(fs::rename(temp.path(), temp.path().with_extension("moved")).is_err());
        Ok(())
    }

    #[test]
    fn parent_keeps_package_and_cleans_its_copy_on_rejected_pipe_handshake() -> Result<()> {
        // The Rust test executable rejects the private helper flag and exits. This exercises
        // copying, starting a real child, bounded negotiation and rollback without running MSI.
        let stage = stage()?;
        let path = stage.path().join(PACKAGE_NAME);
        fs::write(&path, b"unsigned fixture")?;
        let file = guarded_file(&path)?;
        let error = launch(&file, &path, "1.2.3", "unsigned", false).unwrap_err();
        assert!(!storage::is_space_error(&error));
        assert_eq!(error.to_string(), UNREADY, "{error:#}");
        assert!(!stage.path().join(SUPERVISOR_NAME).exists());
        assert_eq!(fs::read(&path)?, b"unsigned fixture");
        assert!(fs::remove_file(&path).is_err());
        Ok(())
    }

    #[test]
    fn supervisor_rollback_retries_a_locked_file_and_confirms_its_removal() -> Result<()> {
        let stage = stage()?;
        let _pin = pin_stage(stage.path())?;
        let image = stage.path().join(SUPERVISOR_NAME);
        let package = stage.path().join(PACKAGE_NAME);
        let neighbor = stage.path().join("keep.txt");
        fs::write(&image, b"temporary supervisor")?;
        fs::write(&package, b"retained installer")?;
        fs::write(&neighbor, b"other data")?;
        let lock = guarded_file(&image)?;
        let identity = FileId::read(&lock)?;

        // Keep the deny-delete handle for the full retry budget, with no wall-clock sleeps.
        let mut delays = Vec::new();
        assert!(remove_staged_file_with_wait(&image, identity, |d| delays.push(d)).is_err());
        assert!((1..=8).contains(&delays.len()));
        assert!(delays.iter().sum::<Duration>() <= Duration::from_secs(4));
        assert_eq!(fs::read(&image)?, b"temporary supervisor");

        // Release it only after an actual failing removal, then let rollback finish.
        let mut lock = Some(lock);
        remove_staged_file_with_wait(&image, identity, |_| drop(lock.take()))?;
        assert!(lock.is_none());
        assert!(!image.try_exists()?);
        remove_supervisor(stage.path(), identity)?;
        assert_eq!(fs::read(&package)?, b"retained installer");
        assert_eq!(fs::read(&neighbor)?, b"other data");
        Ok(())
    }

    #[test]
    fn supervisor_rollback_keeps_a_file_replaced_between_attempts() -> Result<()> {
        let stage = stage()?;
        let image = stage.path().join(SUPERVISOR_NAME);
        let original = stage.path().join("original.bin");
        fs::write(&image, b"known original")?;
        // Keep the original file ID alive. Windows denies renaming within a stage
        // pinned with FILE_SHARE_READ, but allows removing and recreating a file.
        fs::hard_link(&image, &original)?;
        let _pin = pin_stage(stage.path())?;
        let lock = guarded_file(&image)?;
        let identity = FileId::read(&lock)?;
        let mut lock = Some(lock);
        let mut replacement = None;
        let rollback = remove_staged_file_with_wait(&image, identity, |_| {
            if let Some(held) = lock.take() {
                drop(held);
                replacement = Some(fs::remove_file(&image)
                    .and_then(|()| fs::write(&image, b"replacement")));
            }
        });
        replacement.context("rollback did not retry the locked image")?
            .context("could not replace the fixture in the pinned stage")?;
        let error = rollback.unwrap_err();
        assert!(error.to_string().contains("ha cambiado"), "{error:#}");
        assert_eq!(FileId::read(&guarded_file(&original)?)?, identity);
        assert_ne!(FileId::read(&guarded_file(&image)?)?, identity);
        assert_eq!(fs::read(&image)?, b"replacement");
        assert_eq!(fs::read(&original)?, b"known original");
        Ok(())
    }

    #[test]
    fn bounded_pipe_exchange_recognizes_an_explicit_ready_reply() -> Result<()> {
        let shell = system_installer()?.with_file_name("cmd.exe");
        let mut child = Command::new(shell)
            .raw_arg(r#"/d /q /c "set /p value=>nul & echo READY""#)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        exchange(&mut child, b"request\n".to_vec())?;
        child.wait()?;
        Ok(())
    }

    #[test]
    fn installer_waits_for_original_process_and_holds_guard_through_failure() -> Result<()> {
        let temp = stage()?;
        let _pin = pin_stage(temp.path())?;
        let profile = tempfile::tempdir()?;
        let profile = profile.path();
        assert!(!installation_in_progress(profile)?);
        let session = open_profile_lock(&profile.join("session.lock"), true)?;
        assert!(guard_installation(profile).is_err());
        assert!(crate::shell_open::try_session_lock(&session)?);
        let guard = guard_installation(profile)?;
        assert!(installation_in_progress(profile)?);
        let path = temp.path().join(PACKAGE_NAME);
        fs::write(&path, b"local fixture")?;
        let package = guarded_file(&path)?;
        let identity = FileId::read(&package)?;
        let shell = system_installer()?.with_file_name("cmd.exe");
        let mut original = Command::new(&shell).args(["/d", "/q", "/c", "set /p value="])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        let input = original.stdin.take().unwrap();
        let (entered, received) = mpsc::channel();
        std::thread::scope(|scope| -> Result<()> {
            let path = &path;
            let worker = scope.spawn(move || {
                let mut reader = Some(guarded_file(path)?);
                let outcome = finish_installation(HANDLE(original.as_raw_handle()), guard, package, identity, path, |p| {
                    assert!(installation_in_progress(profile)?);
                    assert_eq!(fs::read(p)?, b"local fixture");
                    assert!(fs::write(p, b"overwrite").is_err());
                    assert!(fs::remove_file(p).is_err());
                    entered.send(())?;
                    anyhow::bail!("simulated installer could not start")
                }, |_| {
                    assert!(!installation_in_progress(profile).unwrap());
                    drop(reader.take());
                });
                assert!(reader.is_none(), "expected a retry after the locked MSI");
                outcome
            });
            let was_waiting = matches!(received.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout));
            drop(session); // A shell sender can now acquire the old session lock.
            let sender = open_profile_lock(&profile.join("session.lock"), false)?;
            assert!(crate::shell_open::try_session_lock(&sender)?);
            assert!(installation_in_progress(profile)?);
            drop(sender);
            drop(input); // EOF lets the original process terminate.
            assert_eq!(worker.join().unwrap()?, InstallResult::Failed);
            assert!(!installation_in_progress(profile)?);
            assert!(was_waiting);
            received.try_recv()?;
            assert!(!path.exists());
            Ok(())
        })
    }

    #[test]
    fn msi_cleanup_preserves_the_result_and_never_follows_a_replacement() -> Result<()> {
        let shell = system_installer()?.with_file_name("cmd.exe");
        let mut parent = Command::new(shell).args(["/d", "/q", "/c", "exit 0"])
            .creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        parent.wait()?;
        for (outcome, replace) in [(InstallResult::Busy, false), (InstallResult::Installed, true)] {
            let temp = stage()?;
            let path = temp.path().join(PACKAGE_NAME);
            let original = temp.path().join("original.bin");
            fs::write(&path, b"installer")?;
            fs::hard_link(&path, &original)?; // Keep the original file ID alive.
            let _pin = pin_stage(temp.path())?;
            let package = guarded_file(&path)?;
            let identity = FileId::read(&package)?;
            let mut reader = Some(guarded_file(&path)?);
            let profile = tempfile::tempdir()?;
            let session = open_profile_lock(&profile.path().join("session.lock"), true)?;
            assert!(crate::shell_open::try_session_lock(&session)?);
            let guard = guard_installation(profile.path())?;
            drop(session);
            let mut waits = Vec::new();
            let result = finish_installation(
                HANDLE(parent.as_raw_handle()), guard, package, identity, &path, |_| Ok(outcome),
                |delay| {
                    assert!(!installation_in_progress(profile.path()).unwrap());
                    waits.push(delay);
                    if replace && reader.is_some() {
                        drop(reader.take());
                        fs::remove_file(&path).unwrap();
                        fs::write(&path, b"new bytes").unwrap();
                    }
                },
            )?;
            assert_eq!(result, outcome);
            assert_eq!(fs::read(&original)?, b"installer");
            if replace {
                assert_eq!(waits.len(), 1);
                assert_ne!(FileId::read(&guarded_file(&path)?)?, identity);
                assert_eq!(fs::read(&path)?, b"new bytes");
            } else {
                assert!((1..=8).contains(&waits.len()));
                assert!(waits.iter().sum::<Duration>() <= Duration::from_secs(4));
                assert_eq!(fs::read(&path)?, b"installer");
            }
        }
        Ok(())
    }

    #[test]
    fn relaunch_preserves_visibility_and_carries_only_the_current_attempt() -> Result<()> {
        let original = Path::new(r"C:\RustTorrent\rusttorrent.exe");
        let stage = Path::new(r"C:\Temp\RustTorrent-update-0123456789abcdef");
        for (code, feedback) in [(0, None), (1618, Some("busy")), (1603, Some("failed")), (3010, Some("restart"))] {
            for hidden in [false, true] {
                let request = Request { version: "1.2.3".into(), signature: String::new(), hidden };
                let cmd = relaunch_command(original, stage, &request, InstallResult::from_code(Some(code)))?.unwrap();
                assert_eq!(cmd.get_program(), original.as_os_str());
                assert_eq!(cmd.get_current_dir(), original.parent());
                assert_eq!(cmd.get_args().collect::<Vec<_>>(),
                    if hidden { vec![OsStr::new(crate::windows_startup::TRAY_FLAG)] } else { vec![] });
                let env = cmd.get_envs().collect::<std::collections::HashMap<_, _>>();
                assert_eq!(env[OsStr::new("RUSTTORRENT_INSTALL_RESULT")], feedback.map(OsStr::new));
                assert_eq!(env[OsStr::new("RUSTTORRENT_ATTEMPTED_VERSION")], Some(OsStr::new("1.2.3")));
                assert_eq!(env[OsStr::new("RUSTTORRENT_FINISHED_UPDATE")], stage.file_name());
            }
        }
        let request = Request { version: "1.2.3".into(), signature: String::new(), hidden: false };
        assert!(relaunch_command(original, stage, &request, InstallResult::from_code(Some(1641)))?.is_none());
        Ok(())
    }
}
