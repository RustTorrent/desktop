//! File identity and disposition shared by the installer and transfer removal.
use std::{fs::File, os::windows::io::AsRawHandle};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FILE_ID_INFO, FileDispositionInfo, FileIdInfo,
        GetFileInformationByHandleEx, SetFileInformationByHandle,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileId(u64, [u8; 16]);

impl FileId {
    pub(crate) fn read(file: &File) -> Result<Self> {
        let mut info = FILE_ID_INFO::default();
        // The output is an initialized FILE_ID_INFO with the size the API expects.
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileIdInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )?;
        }
        Ok(Self(info.VolumeSerialNumber, info.FileId.Identifier))
    }
}

pub(crate) fn mark_for_deletion(file: &File) -> Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // Delete the open object we checked, even if another name appears at this path later.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )?;
    }
    Ok(())
}
