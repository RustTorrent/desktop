use std::{
    ffi::{OsString, c_void},
    fs, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};

use anyhow::{Result, ensure};
use windows::{
    Win32::UI::{
        Shell::{SEE_MASK_CLASSNAME, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
    core::w,
};

use super::{Apartment, Item};

// SHELLEXECUTEINFOW, with the anonymous icon/monitor union as a single handle.
#[repr(C)]
#[cfg_attr(target_arch = "x86", repr(packed))]
pub(super) struct Request {
    size: u32,
    pub(super) flags: u32,
    window: *mut c_void,
    pub(super) verb: *const u16,
    pub(super) file: *const u16,
    pub(super) parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: *mut c_void,
    pub(super) item: *mut c_void,
    class: *const u16,
    key: *mut c_void,
    hotkey: u32,
    icon: *mut c_void,
    process: *mut c_void,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteExW(request: *mut Request) -> i32;
    fn SHGetPathFromIDListEx(item: *const c_void, path: *mut u16, length: u32, options: u32) -> i32;
}

pub(super) fn failure(path: &Path) -> &'static str {
    if path.as_os_str().encode_wide().count() >= 260 {
        "El Explorador no pudo abrir esta ruta larga. Prueba con una carpeta de descarga más cercana a la raíz de la unidad."
    } else {
        "No se pudo abrir la carpeta en el Explorador. Comprueba la ubicación y los permisos."
    }
}

// Some Shell versions parse a long DOS path but reject the verbatim prefix.
// Offer only the complete name, and check the resulting PIDL before delivery.
fn parse_folder(path: &Path) -> Result<Item> {
    const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
    const SFGAO_FOLDER: u32 = 0x2000_0000;
    let parse = |name: &Path| Item::parse(name, SFGAO_FILESYSTEM | SFGAO_FOLDER);
    let path = dunce::simplified(path);
    parse(path).or_else(|error| {
        let (Some(Component::Prefix(prefix)), Some(name)) = (path.components().next(), path.to_str())
            else { return Err(error) };
        match prefix.kind() {
            Prefix::VerbatimDisk(_) => parse(Path::new(&name[4..])),
            Prefix::VerbatimUNC(..) => parse(Path::new(&format!(r"\\{}", &name[8..]))),
            _ => Err(error),
        }
    })
}

impl Request {
    pub(super) fn target(&self) -> Result<PathBuf> {
        // SHGetPathFromIDListW is limited to MAX_PATH. Allow the full wide
        // path here so a shortened or differently resolved PIDL fails closed.
        let mut wide = vec![0u16; 32768];
        let ok = unsafe { SHGetPathFromIDListEx(self.item, wide.as_mut_ptr(), wide.len() as u32, 0) };
        ensure!(ok != 0, "La carpeta de descarga ya no está disponible.");
        let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        ensure!(end > 0 && end < wide.len(), "La carpeta de descarga ya no está disponible.");
        Ok(OsString::from_wide(&wide[..end]).into())
    }
}

pub(super) fn explore(request: &mut Request) -> Result<()> {
    // The owning PIDL, pinned directory handles and COM apartment remain live
    // through this call. No command line or default file action is involved.
    if unsafe { ShellExecuteExW(request) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(super) fn open(path: &Path, send: impl FnOnce(&mut Request) -> Result<()>) -> Result<()> {
    let _directory = crate::folders::pin_directories(path, path)?;
    let _apartment = Apartment::enter()?;
    let item = parse_folder(path)?;
    let mut request = Request {
        size: size_of::<Request>() as u32,
        flags: SEE_MASK_IDLIST | SEE_MASK_CLASSNAME | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        window: ptr::null_mut(),
        verb: w!("explore").as_ptr(),
        file: ptr::null(),
        parameters: ptr::null(),
        directory: ptr::null(),
        show: SW_SHOWNORMAL.0,
        instance: ptr::null_mut(),
        item: item.0,
        class: w!("Folder").as_ptr(),
        key: ptr::null_mut(),
        hotkey: 0,
        icon: ptr::null_mut(),
        process: ptr::null_mut(),
    };
    let target = request.target()?;
    ensure!(target.is_absolute() && fs::canonicalize(target)? == fs::canonicalize(path)?,
        "La carpeta de descarga ya no está disponible.");
    send(&mut request)
}
