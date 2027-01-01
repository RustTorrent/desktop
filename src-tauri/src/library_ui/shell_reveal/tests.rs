use super::folder;
use anyhow::Result;
use std::{fs, os::windows::ffi::OsStrExt};
use windows::{
    Win32::UI::Shell::{SEE_MASK_IDLIST, SEE_MASK_NOASYNC},
    core::PCWSTR,
};

#[test]
fn explorer_receives_only_the_pinned_folder_item() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = dunce::canonicalize(temp.path())?;
    let path = root.join("Café [2] & 100% (日本語) #7");
    let moved = root.join("moved");
    fs::create_dir(&path)?;
    let mut received = false;
    folder::open(&path, |request| {
        received = true;
        assert!(request.file.is_null() && request.parameters.is_null());
        assert!(!request.item.is_null());
        assert_ne!(request.flags & SEE_MASK_IDLIST, 0);
        assert_ne!(request.flags & SEE_MASK_NOASYNC, 0);
        // The request points to a static, NUL-terminated verb.
        assert_eq!(unsafe { PCWSTR(request.verb).to_string()? }, "explore");
        assert_eq!(fs::canonicalize(request.target()?)?, fs::canonicalize(&path)?);
        assert!(fs::rename(&path, &moved).is_err());
        Ok(())
    })?;
    assert!(received);
    fs::rename(&path, &moved)?;
    fs::write(&path, b"regular file")?;
    for invalid in [&path, &root.join("missing")] {
        assert!(folder::open(invalid, |_| panic!("unexpected Shell request")).is_err());
    }
    assert_eq!(fs::read(path)?, b"regular file");
    Ok(())
}

#[test]
fn a_long_path_never_opens_a_shorter_parent() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut path = dunce::canonicalize(temp.path())?;
    while path.as_os_str().encode_wide().count() < 300 {
        path.push("Subcarpeta de una descarga con un nombre largo");
    }
    path.push("Último nivel");
    fs::create_dir_all(&path)?;
    let path = dunce::canonicalize(&path)?;
    let mut received = false;
    let result = folder::open(&path, |request| {
        received = true;
        assert_eq!(fs::canonicalize(request.target()?)?, fs::canonicalize(&path)?);
        Ok(())
    });
    // Shell namespace providers differ in long path support. A refusal must
    // reach the same error path as a declined request and never open a parent.
    if result.is_err() {
        assert!(!received);
        assert!(folder::failure(&path).contains("ruta larga"));
    } else {
        assert!(received);
    }
    Ok(())
}
