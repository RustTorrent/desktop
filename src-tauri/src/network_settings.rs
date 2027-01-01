use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Existing installations start in outgoing-only mode. Presence of the marker
/// records an explicit choice, shared by local builds and installed updates.
pub struct NetworkSettings {
    flag: PathBuf,
    pub incoming_active: bool,
}

impl NetworkSettings {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let flag = directory.join("incoming-enabled");
        let incoming_active = flag.try_exists()?;
        Ok(Self {
            flag,
            incoming_active,
        })
    }

    pub fn allow_incoming(&self) -> io::Result<bool> {
        self.flag.try_exists()
    }

    pub fn set_allow_incoming(&self, enable: bool) -> io::Result<()> {
        if enable {
            return match OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&self.flag)
            {
                Ok(_) => Ok(()),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
                Err(e) => Err(e),
            };
        }
        match fs::remove_file(&self.flag) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_is_opt_in_and_only_changes_after_restart() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let session = NetworkSettings::load(dir.path())?;
        assert!(!session.incoming_active);
        session.set_allow_incoming(true)?;
        session.set_allow_incoming(true)?;
        assert!(session.allow_incoming()?);
        assert!(!session.incoming_active);
        let reopened = NetworkSettings::load(dir.path())?;
        assert!(reopened.incoming_active);
        reopened.set_allow_incoming(false)?;
        reopened.set_allow_incoming(false)?;
        assert!(!NetworkSettings::load(dir.path())?.incoming_active);
        Ok(())
    }
}
