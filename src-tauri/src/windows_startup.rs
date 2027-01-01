use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
};

use anyhow::{Result, ensure};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ},
    types::FromRegValue,
};

const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "RustTorrent";
pub(crate) const TRAY_FLAG: &str = "--startup-tray";

fn quoted(exe: &Path) -> OsString {
    let mut command = OsString::from("\"");
    command.push(dunce::simplified(exe));
    command.push("\"");
    command
}

fn tray_command(exe: &Path) -> OsString {
    let mut command = quoted(exe);
    command.push(" ");
    command.push(TRAY_FLAG);
    command
}

fn same_command(a: &OsStr, b: &OsStr) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CompareStringOrdinal(
            a: *const u16,
            count_a: i32,
            b: *const u16,
            count_b: i32,
            ignore_case: i32,
        ) -> i32;
    }
    let a: Vec<_> = a.encode_wide().collect();
    let b: Vec<_> = b.encode_wide().collect();
    // Both strings come from an executable path or an already sized registry value.
    unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) == 2 }
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(item) => Ok(Some(item)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn owned(run: &RegKey, exe: &Path) -> io::Result<bool> {
    let Some(value) = optional(run.get_raw_value(NAME))? else {
        return Ok(false);
    };
    if value.vtype != REG_SZ {
        return Ok(false);
    }
    let command = OsString::from_reg_value(&value)?;
    Ok(same_command(&command, &tray_command(exe)) || same_command(&command, &quoted(exe)))
}

pub(crate) fn enabled() -> Result<bool> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let Some(run) = optional(user.open_subkey_with_flags(KEY, KEY_QUERY_VALUE))? else {
        return Ok(false);
    };
    Ok(owned(&run, &std::env::current_exe()?)?)
}

#[derive(Clone, Copy)]
enum Change<'a> {
    Enable,
    Disable,
    RestoreMissing,
    RestoreLegacy,
    Migrate(&'a Path),
}

fn update(user: &RegKey, exe: &Path, change: Change<'_>) -> Result<()> {
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
    if matches!(change, Change::Disable) {
        if let Some(run) = optional(user.open_subkey_with_flags(KEY, access))?
            && owned(&run, exe)?
        {
            optional(run.delete_value(NAME))?;
        }
    } else {
        let (run, _) = user.create_subkey_with_flags(KEY, access)?;
        let write = match change {
            Change::Enable => true,
            Change::RestoreMissing | Change::RestoreLegacy => {
                optional(run.get_raw_value(NAME))?.is_none()
            }
            Change::Migrate(previous) => owned(&run, previous)?,
            Change::Disable => unreachable!(),
        };
        if write {
            let command = if matches!(change, Change::RestoreLegacy) {
                quoted(exe)
            } else {
                tray_command(exe)
            };
            ensure!(
                command.encode_wide().count() <= 260,
                "La ruta es demasiado larga para el inicio con Windows."
            );
            run.set_value(NAME, &command)?;
        }
    }
    Ok(())
}

pub(crate) fn set(enabled: bool) -> Result<()> {
    let change = if enabled {
        Change::Enable
    } else {
        Change::Disable
    };
    update(
        &RegKey::predef(HKEY_CURRENT_USER),
        &std::env::current_exe()?,
        change,
    )
}

pub(crate) fn restore_if_missing(legacy: bool) -> Result<()> {
    update(
        &RegKey::predef(HKEY_CURRENT_USER),
        &std::env::current_exe()?,
        if legacy {
            Change::RestoreLegacy
        } else {
            Change::RestoreMissing
        },
    )
}

pub(crate) fn migrate(previous: &Path) -> Result<()> {
    update(
        &RegKey::predef(HKEY_CURRENT_USER),
        &std::env::current_exe()?,
        Change::Migrate(previous),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_ownership_and_uninstall_rollback_in_a_private_hive() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let hive = RegKey::load_app_key(directory.path().join("startup-test.hiv"), true)?;
        let path = Path::new(r"C:\Programas personales\Música\RustTorrent.exe");
        update(&hive, path, Change::Disable)?;
        assert!(optional(hive.open_subkey(KEY))?.is_none());
        update(&hive, path, Change::Enable)?;
        let run = hive.open_subkey(KEY)?;
        let command = run.get_value::<OsString, _>(NAME)?;
        assert_eq!(
            command,
            OsStr::new(r#""C:\Programas personales\Música\RustTorrent.exe" --startup-tray"#)
        );
        assert!(owned(
            &run,
            Path::new(r"c:\PROGRAMAS PERSONALES\MÚSICA\rusttorrent.exe")
        )?);
        update(
            &hive,
            Path::new(r"D:\Otra copia\RustTorrent.exe"),
            Change::Disable,
        )?;
        assert!(owned(&run, path)?);
        update(&hive, path, Change::Disable)?;
        assert!(!owned(&run, path)?);
        update(&hive, path, Change::RestoreMissing)?;
        assert!(owned(&run, path)?);
        let other = Path::new(r"D:\Otra copia\RustTorrent.exe");
        update(&hive, other, Change::Enable)?;
        update(&hive, path, Change::RestoreMissing)?;
        assert!(owned(&run, other)?);
        update(&hive, path, Change::Migrate(path))?;
        assert!(owned(&run, other)?);
        update(&hive, other, Change::Disable)?;
        update(&hive, path, Change::Migrate(other))?;
        assert!(optional(run.get_raw_value(NAME))?.is_none());
        update(&hive, other, Change::RestoreLegacy)?;
        assert_eq!(run.get_value::<OsString, _>(NAME)?, quoted(other));
        update(&hive, path, Change::Migrate(other))?;
        assert_eq!(run.get_value::<OsString, _>(NAME)?, tray_command(path));
        Ok(())
    }
}
