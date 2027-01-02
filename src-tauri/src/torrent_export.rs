use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{ErrorKind, Write},
    sync::atomic::{AtomicBool, Ordering},
    path::{Path, PathBuf},
};

const EXTENSION_ERROR: &str = "Elige un archivo con extensión .torrent.";
const PROTECTED: &str = "Elige una carpeta fuera de los datos de la biblioteca.";
const UNAVAILABLE: &str = "No se puede guardar el .torrent en esa ubicación.";
const CHANGED: &str = "El destino cambió mientras se guardaba el archivo. Vuelve a elegirlo.";

fn reserved_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(crate) fn suggested_name(title: &str, hash: &str) -> String {
    let title = title.trim().trim_end_matches([' ', '.']);
    let title = title
        .get(title.len().saturating_sub(8)..)
        .filter(|ending| ending.eq_ignore_ascii_case(".torrent"))
        .map_or(title, |_| &title[..title.len() - 8]);
    let mut stem = String::new();
    for ch in title.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            '_'
        } else {
            ch
        };
        // Leave room for the extension and for a suffix chosen in the native dialog.
        if stem.len() + ch.len_utf8() > 180 {
            break;
        }
        stem.push(ch);
    }
    let stem = stem.trim_matches([' ', '.']);
    if stem.is_empty() {
        let fallback = if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            hash
        } else {
            "RustTorrent"
        };
        return format!("{fallback}.torrent");
    }
    if reserved_device(stem) {
        format!("_{stem}.torrent")
    } else {
        format!("{stem}.torrent")
    }
}

// Check the chosen directory, including a destination opened through a junction.
// Only resolve a stored root when its name occurs among the chosen ancestors, so
// exporting one file does not wake unrelated offline or removable drives.
fn inside_root(parent: &Path, root: &Path) -> bool {
    parent.starts_with(root)
        || parent.ancestors().any(|part| {
            let same_leaf = part
                .file_name()
                .zip(root.file_name())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
            same_leaf && dunce::canonicalize(root).is_ok_and(|resolved| resolved == part)
        })
}

fn existing_file(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).context(UNAVAILABLE),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, UNAVAILABLE);
    }
    ensure!(meta.is_file(), UNAVAILABLE);
    Ok(Some(meta))
}

/// The native save dialog handles overwrite confirmation. Stage the complete
/// file next to its destination so an I/O failure cannot truncate an old copy.
pub(crate) fn write(
    path: &Path,
    profile: &Path,
    managed_roots: &[PathBuf],
    make_bytes: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<()> {
    save(path, profile, managed_roots, None, make_bytes).map(drop)
}

/// A creation can hash for minutes. Never replace an existing file, including
/// an alias of the source or a file another process added during the read.
pub(crate) fn create(
    path: &Path,
    profile: &Path,
    managed_roots: &[PathBuf],
    stopped: &AtomicBool,
    make_bytes: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    save(path, profile, managed_roots, Some(stopped), make_bytes)
}

fn save(
    path: &Path,
    profile: &Path,
    managed_roots: &[PathBuf],
    creation: Option<&AtomicBool>,
    make_bytes: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("torrent")),
        EXTENSION_ERROR
    );
    let name = path.file_name().context(EXTENSION_ERROR)?;
    #[cfg(windows)]
    {
        let name = name.to_string_lossy();
        ensure!(
            !name.contains(':') && !reserved_device(&name),
            EXTENSION_ERROR
        );
    }
    let parent = dunce::canonicalize(path.parent().context(UNAVAILABLE)?).context(UNAVAILABLE)?;
    let path = parent.join(name);
    ensure!(
        !inside_root(&parent, &profile.join("session"))
            && !inside_root(&parent, &profile.join("open-requests"))
            && !managed_roots.iter().any(|root| inside_root(&parent, root)),
        PROTECTED
    );
    #[cfg(windows)]
    let _pin = crate::folders::pin_directories(&parent, &parent).context(UNAVAILABLE)?;
    let prior = existing_file(&path)?;
    if let Some(stopped) = creation {
        ensure!(!stopped.load(Ordering::Relaxed), "Creación cancelada.");
        ensure!(prior.is_none(), "El archivo ya existe. Elige otro nombre.");
    }
    let bytes = make_bytes()?;
    let mut staging = tempfile::NamedTempFile::new_in(&parent).context(UNAVAILABLE)?;
    staging.write_all(&bytes).context(UNAVAILABLE)?;
    staging.as_file().sync_all().context(UNAVAILABLE)?;
    if let Some(stopped) = creation {
        ensure!(!stopped.load(Ordering::Relaxed), "Creación cancelada.");
    }
    if let Some(old) = prior {
        let current = existing_file(&path)?.context(CHANGED)?;
        ensure!(
            current.len() == old.len()
                && current.modified().context(UNAVAILABLE)?
                    == old.modified().context(UNAVAILABLE)?,
            CHANGED
        );
        staging
            .persist(&path)
            .map_err(|e| e.error)
            .context(UNAVAILABLE)?;
    } else {
        staging
            .persist_noclobber(&path)
            .map_err(|e| e.error)
            .map_err(|e| {
                if e.kind() == ErrorKind::AlreadyExists {
                    anyhow::anyhow!(CHANGED)
                } else {
                    anyhow::Error::new(e).context(UNAVAILABLE)
                }
            })?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_names_are_portable_single_components_with_one_extension() {
        let hash = "abcde01234abcde01234abcde01234abcde01234";
        assert_eq!(suggested_name(" Costa.TORRENT ", hash), "Costa.torrent");
        assert_eq!(suggested_name("... ", hash), format!("{hash}.torrent"));
        assert_eq!(suggested_name("LPT².report", hash), "_LPT².report.torrent");
        assert_eq!(suggested_name("CONCERT", hash), "CONCERT.torrent");
        let bad = suggested_name("../Carpeta\\hoja:aux\n", hash);
        assert_eq!(Path::new(&bad).components().count(), 1);
        assert!(!bad.contains([':', '/', '\\', '\n']));
        let unicode = suggested_name(&"波🌊".repeat(150), hash);
        assert!(unicode.ends_with(".torrent") && unicode.len() <= 188);
    }

    #[test]
    fn saving_preserves_library_metadata_and_files_in_a_transfer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("Profile");
        let root = tmp.path().join("Downloads").join("0123456789abcdef");
        let nested = root.join("Extras");
        let session = profile.join("session");
        fs::create_dir_all(&nested)?;
        fs::create_dir_all(&session)?;
        let managed = [root];
        for dir in [&session, &nested] {
            let protected = dir.join("Existing.torrent");
            fs::write(&protected, b"keep")?;
            assert!(
                write(&protected, &profile, &managed, || panic!(
                    "protected target"
                ))
                .is_err()
            );
            assert_eq!(fs::read(&protected)?, b"keep");
            assert!(!dir.join("Copy.torrent").exists());
            assert!(
                write(&dir.join("Copy.torrent"), &profile, &managed, || panic!(
                    "protected folder"
                ))
                .is_err()
            );
            assert!(!dir.join("Copy.torrent").exists());
        }
        let dest = tmp.path().join("Downloads").join("Costa.torrent");
        write(&dest, &profile, &managed, || Ok(b"first export".to_vec()))?;
        write(&dest, &profile, &managed, || Ok(b"replacement".to_vec()))?;
        assert_eq!(fs::read(&dest)?, b"replacement");
        assert!(
            write(&dest.with_extension("txt"), &profile, &managed, || panic!(
                "bad extension"
            ))
            .is_err()
        );
        let new_file = dest.with_file_name("New.torrent");
        let export = write(&new_file, &profile, &managed, || {
            fs::write(&new_file, b"another process")?;
            Ok(b"export".to_vec())
        });
        assert!(export.is_err());
        assert_eq!(fs::read(new_file)?, b"another process");
        Ok(())
    }
}
