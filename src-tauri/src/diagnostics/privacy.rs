use std::{
    ffi::c_void,
    fs::File,
    io,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
    ptr,
};

type Pointer = *mut c_void;

const OWNER: u32 = 1;
const DACL: u32 = 4;
const PRIVATE_ERROR: &str = "La carpeta no admite permisos privados para esta cuenta.";

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: Pointer,
    inherit_handle: i32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn GetTokenInformation(
        token: Pointer,
        class: u32,
        buffer: Pointer,
        len: u32,
        needed: *mut u32,
    ) -> i32;
    fn EqualSid(left: Pointer, right: Pointer) -> i32;
    fn IsWellKnownSid(sid: Pointer, kind: u32) -> i32;
    fn ConvertSidToStringSidW(sid: Pointer, text: *mut Pointer) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut Pointer,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityInfo(
        object: Pointer,
        kind: u32,
        info: u32,
        owner: *mut Pointer,
        group: *mut Pointer,
        dacl: *mut Pointer,
        sacl: *mut Pointer,
        descriptor: *mut Pointer,
    ) -> u32;
    fn GetSecurityDescriptorControl(
        descriptor: Pointer,
        control: *mut u16,
        revision: *mut u32,
    ) -> i32;
    fn GetAce(acl: Pointer, index: u32, ace: *mut Pointer) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateDirectoryW(path: *const u16, security: *const SecurityAttributes) -> i32;
    fn LocalFree(pointer: Pointer) -> Pointer;
    fn GetVolumeInformationByHandleW(
        handle: Pointer,
        volume: *mut u16,
        volume_size: u32,
        serial: *mut u32,
        component: *mut u32,
        flags: *mut u32,
        system: *mut u16,
        system_size: u32,
    ) -> i32;
}

#[derive(Default)]
struct Local(Pointer);

impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn checked(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn require(condition: bool) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            PRIVATE_ERROR,
        ))
    }
}

pub(super) struct Privacy {
    // TOKEN_USER points inside its caller-owned buffer. Keep SID storage aligned.
    token_user: Vec<usize>,
}

/// Create an exclusive directory granting inheritable access to the current user and SYSTEM.
pub(crate) fn create_new_private_directory(parent: &File, path: &Path) -> io::Result<()> {
    Privacy::current()?.create_new_directory(parent, path)
}

pub(crate) fn verify_private_directory(file: &File) -> io::Result<()> {
    Privacy::current()?.verify(file, true)
}

impl Privacy {
    pub(super) fn current() -> io::Result<Self> {
        let token = (-4isize) as Pointer; // GetCurrentProcessToken pseudo-handle
        let mut bytes = 0;
        unsafe {
            GetTokenInformation(token, 1, ptr::null_mut(), 0, &mut bytes);
        }
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut token_user = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        checked(unsafe {
            GetTokenInformation(token, 1, token_user.as_mut_ptr().cast(), bytes, &mut bytes)
        })?;
        Ok(Self { token_user })
    }

    fn sid(&self) -> Pointer {
        // TOKEN_USER starts with SID_AND_ATTRIBUTES.Sid.
        self.token_user[0] as Pointer
    }

    pub(super) fn create_directory(&self, parent: &File, path: &Path) -> io::Result<()> {
        match self.create_new_directory(parent, path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            result => result,
        }
    }

    fn create_new_directory(&self, parent: &File, path: &Path) -> io::Result<()> {
        let mut features = 0;
        checked(unsafe {
            GetVolumeInformationByHandleW(
                parent.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut features,
                ptr::null_mut(),
                0,
            )
        })?;
        require(features & 0x8 != 0)?; // FILE_PERSISTENT_ACLS
        let mut user = Local::default();
        checked(unsafe { ConvertSidToStringSidW(self.sid(), &mut user.0) })?;
        let user = unsafe { windows::core::PCWSTR(user.0.cast()).to_string() }
            .map_err(io::Error::other)?;
        let sddl: Vec<_> = format!("O:{user}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})\0")
            .encode_utf16()
            .collect();
        let mut descriptor = Local::default();
        checked(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor.0,
                ptr::null_mut(),
            )
        })?;
        let attributes = SecurityAttributes {
            length: size_of::<SecurityAttributes>() as u32,
            descriptor: descriptor.0,
            inherit_handle: 0,
        };
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        checked(unsafe { CreateDirectoryW(name.as_ptr(), &attributes) })
    }

    pub(super) fn verify(&self, file: &File, directory: bool) -> io::Result<()> {
        let mut descriptor = Local::default();
        let mut owner = ptr::null_mut();
        let mut acl = ptr::null_mut();
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                1,
                OWNER | DACL,
                &mut owner,
                ptr::null_mut(),
                &mut acl,
                ptr::null_mut(),
                &mut descriptor.0,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        require(!owner.is_null() && !acl.is_null())?;
        // Local administrators may own files created by an elevated process.
        require(unsafe {
            EqualSid(owner, self.sid()) != 0
                || IsWellKnownSid(owner, 22) != 0
                || IsWellKnownSid(owner, 26) != 0
        })?;
        if directory {
            let mut control = 0;
            let mut revision = 0;
            checked(unsafe {
                GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision)
            })?;
            require(control & 0x1000 != 0)?; // SE_DACL_PROTECTED
        }
        // These are Windows-produced ACL and ACE records from GetSecurityInfo.
        // The ACL's AceCount is at offset 4; ACCESS_ALLOWED_ACE.SidStart at 8.
        let count = unsafe { acl.cast::<u16>().add(2).read() };
        let mut has_user = false;
        let mut has_system = false;
        for index in 0..u32::from(count) {
            let mut ace = ptr::null_mut();
            checked(unsafe { GetAce(acl, index, &mut ace) })?;
            let bytes = ace.cast::<u8>();
            require(unsafe {
                *bytes == 0 && *bytes.add(1) & 0x08 == 0 && (!directory || *bytes.add(1) & 3 == 3)
            })?;
            let mask = unsafe { ace.cast::<u32>().add(1).read() };
            require(mask & 0x1f01ff == 0x1f01ff)?;
            let sid = unsafe { bytes.add(8).cast() };
            let user = unsafe { EqualSid(sid, self.sid()) } != 0;
            let system = unsafe { IsWellKnownSid(sid, 22) } != 0; // WinLocalSystemSid
            require(user || system)?;
            has_user |= user;
            has_system |= system;
        }
        require(has_user && has_system)
    }
}
