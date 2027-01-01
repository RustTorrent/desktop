use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr};

use crate::engine::VerifiedFile;
use anyhow::{Context, Result, ensure};

#[path = "shell_reveal/folder.rs"]
mod folder;
#[cfg(test)]
#[path = "shell_reveal/tests.rs"]
mod tests;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoTaskMemFree(memory: *mut c_void);
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHParseDisplayName(
        name: *const u16,
        bind: *mut c_void,
        item: *mut *mut c_void,
        attributes: u32,
        result: *mut u32,
    ) -> i32;
    fn SHOpenFolderAndSelectItems(
        item: *const c_void,
        count: u32,
        children: *const *const c_void,
        flags: u32,
    ) -> i32;
}

fn check(result: i32) -> Result<()> {
    ensure!(
        result >= 0,
        "Windows no pudo seleccionar el archivo en el Explorador. (0x{result:08X})"
    );
    Ok(())
}

struct Apartment(bool);
impl Apartment {
    fn enter() -> Result<Self> {
        // These operations run on a blocking worker. RPC_E_CHANGED_MODE
        // means the worker already owns a different initialized apartment.
        let init = unsafe { CoInitializeEx(ptr::null_mut(), 2 | 4) }; // STA | DISABLE_OLE1DDE
        if init != 0x80010106u32 as i32 {
            check(init)?;
        }
        Ok(Self(init >= 0))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

struct Item(*mut c_void);
impl Drop for Item {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(self.0) }
    }
}

impl Item {
    fn parse(path: &Path, attributes: u32) -> Result<Self> {
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut item = ptr::null_mut();
        let mut found = 0;
        // The Shell returns an absolute PIDL allocated with the COM allocator.
        check(unsafe {
            SHParseDisplayName(wide.as_ptr(), ptr::null_mut(), &mut item, attributes, &mut found)
        })?;
        ensure!(!item.is_null(), "El archivo ya no está disponible");
        let item = Self(item);
        ensure!(found & attributes == attributes, "La carpeta de descarga ya no está disponible.");
        Ok(item)
    }
}

pub(super) fn show(file: VerifiedFile) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let item = Item::parse(dunce::simplified(&file.path), 0)?;
    // cidl = 0 instructs the Shell to select this absolute PIDL in its parent.
    check(unsafe { SHOpenFolderAndSelectItems(item.0, 0, ptr::null(), 0) })
}

pub(super) fn open_folder(path: &Path) -> Result<()> {
    folder::open(path, folder::explore).context(folder::failure(path))
}
