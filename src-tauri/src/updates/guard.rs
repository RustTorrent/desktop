use std::{
    fs::{self, File, Metadata, OpenOptions},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use crate::update_handoff::{PACKAGE_NAME, STAGE_PREFIX, pin_stage};
use anyhow::{Context, Result, ensure};
pub(crate) use crate::windows_file::FileId;
use crate::windows_file::mark_for_deletion;
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
};

pub(super) fn regular_metadata(file: &File) -> Result<Metadata> {
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "Se esperaba un archivo de actualización normal."
    );
    Ok(metadata)
}

pub(crate) fn open_package_reader(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    regular_metadata(&file)?;
    Ok(file)
}

pub(crate) fn remove_if_same(path: &Path, expected: FileId) -> Result<()> {
    let file = OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    regular_metadata(&file)?;
    ensure!(FileId::read(&file)? == expected, "El archivo de actualización ha cambiado.");
    mark_for_deletion(&file)
}

pub(super) struct Stage {
    directory: PathBuf,
    package: PathBuf,
    pin: Option<File>,
    identity: Option<FileId>,
    cleanup: bool,
}

pub(crate) fn private_stage_directory() -> Result<PathBuf> {
    let temporary = dunce::canonicalize(std::env::temp_dir())?;
    let parents = crate::folders::pin_directories(&temporary, &temporary)?;
    let parent = parents.last().context("Falta la carpeta temporal.")?;
    // The builder retries collisions; CreateDirectoryW installs the protected DACL at creation.
    let directory = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .rand_bytes(16)
        .disable_cleanup(true)
        .make_in(&temporary, |path| crate::diagnostics::privacy::create_new_private_directory(parent, path))?;
    Ok(directory.path().to_path_buf())
}

pub(crate) fn create_staged_file(path: &Path, share_mode: u32) -> Result<(File, FileId)> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0)
        .share_mode(share_mode)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    match FileId::read(&file) {
        Ok(identity) => Ok((file, identity)),
        Err(error) => match mark_for_deletion(&file) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(error.context(format!(
                "No se pudo retirar el archivo recién creado ({cleanup})."
            ))),
        },
    }
}

impl Stage {
    pub(super) fn create() -> Result<(File, Self)> {
        let directory = private_stage_directory()?;
        let mut stage = Self {
            package: directory.join(PACKAGE_NAME),
            directory,
            pin: None,
            identity: None,
            cleanup: true,
        };
        stage.pin = Some(pin_stage(&stage.directory)?);
        let (file, identity) = create_staged_file(&stage.package, FILE_SHARE_READ.0)?;
        stage.identity = Some(identity);
        Ok((file, stage))
    }

    pub(super) fn package_path(&self) -> &Path {
        &self.package
    }

    pub(super) fn check_identity(&self, file: &File) -> Result<()> {
        ensure!(
            self.identity.context("Falta el instalador.")? == FileId::read(file)?,
            "El archivo de actualización ha cambiado."
        );
        Ok(())
    }

    pub(super) fn handed_off(&mut self) {
        self.cleanup = false;
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.cleanup {
            if let Some(identity) = self.identity {
                let _ = remove_if_same(&self.package, identity);
            }
            drop(self.pin.take());
            let _ = fs::remove_dir(&self.directory);
        }
    }
}
