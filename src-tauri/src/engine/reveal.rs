use super::*;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Component;

pub(crate) struct VerifiedFile {
    pub(crate) path: PathBuf,
    _directories: Vec<fs::File>,
    pub(super) file: fs::File,
}

impl VerifiedFile {
    pub(crate) fn open(
        root: &Path,
        relative: &Path,
        size: u64,
        received: Option<u64>,
    ) -> Result<Self> {
        ensure!(
            received == Some(size),
            "El archivo aún no está completamente descargado."
        );
        let opened = Self::open_input(root, relative)?;
        ensure!(
            opened.file.metadata()?.len() == size,
            "El archivo del disco no coincide con el tamaño del torrent."
        );
        Ok(opened)
    }

    pub(super) fn open_input(root: &Path, relative: &Path) -> Result<Self> {
        ensure!(
            root.is_absolute() && relative.file_name().is_some(),
            "Ruta incompleta"
        );
        for component in relative.components() {
            let Component::Normal(name) = component else {
                bail!("Ruta incompleta");
            };
            check_component(name.to_str().context("Ruta incompleta")?)?;
        }
        let path = root.join(relative);
        let parent = path.parent().context("Ruta incompleta")?;
        // The user may only have traverse permission on an ancestor of their
        // downloads. Check those ancestors, then pin the torrent root, every
        // nested directory and the leaf until the Shell accepts the selection.
        for ancestor in root.ancestors().skip(1) {
            reject_existing_link(ancestor)?;
        }
        let directories = crate::folders::pin_directories(root, parent)?;
        let file = fs::OpenOptions::new()
            .access_mode(0x81) // FILE_READ_DATA | FILE_READ_ATTRIBUTES prevents rename with this share mode
            .share_mode(1 | 2)
            .custom_flags(0x00200000) // OPEN_REPARSE_POINT
            .open(&path)
            .context("El archivo ya no está disponible")?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.file_attributes() & 0x400 == 0,
            "Se esperaba un archivo normal."
        );
        Ok(Self {
            path,
            _directories: directories,
            file,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_missing_changed_or_external_items_are_unavailable() -> Result<()> {
        let root = tempfile::tempdir()?;
        let relative = Path::new("Disco").join("Película 2.mkv");
        fs::create_dir(root.path().join("Disco"))?;
        assert!(VerifiedFile::open(root.path(), &relative, 4, Some(4)).is_err());
        fs::write(root.path().join(&relative), b"abcd")?;
        for progress in [None, Some(0), Some(3)] {
            assert!(VerifiedFile::open(root.path(), &relative, 4, progress).is_err());
        }
        assert!(VerifiedFile::open(root.path(), &relative, 5, Some(5)).is_err());
        assert!(VerifiedFile::open(root.path(), Path::new("../archivo"), 0, Some(0)).is_err());
        assert!(VerifiedFile::open(root.path(), Path::new("Disco"), 0, Some(0)).is_err());
        let selected = VerifiedFile::open(root.path(), &relative, 4, Some(4))?;
        assert_eq!(selected.path, root.path().join(relative));
        assert!(fs::rename(&selected.path, root.path().join("otro")).is_err());
        Ok(())
    }
}
