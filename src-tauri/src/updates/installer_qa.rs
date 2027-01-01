use super::open_package_reader;
use anyhow::{Context, Result, ensure};
use sha1w::{ISha256, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
};

fn sha256(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(digest.finish());
        }
        digest.update(&buffer[..count]);
    }
}

#[test]
#[ignore = "requires a built Windows MSI in RUSTTORRENT_TEST_MSI"]
fn windows_installer_reads_the_guarded_package() -> Result<()> {
    let source = PathBuf::from(env::var_os("RUSTTORRENT_TEST_MSI").context("Missing test MSI")?);
    let original_digest = sha256(&source)?;
    let directory = tempfile::tempdir()?;
    let staged = directory.path().join("package.msi");
    let neighbor = directory.path().join("another-download.msi");
    fs::write(&neighbor, b"Retain this unrelated download.")?;
    let neighbor_digest = sha256(&neighbor)?;
    io::copy(&mut File::open(&source)?, &mut File::create(&staged)?)?;

    let guard = open_package_reader(&staged)?;
    let write_error = File::options().write(true).open(&staged).unwrap_err();
    const SHARING_VIOLATION: i32 = 32;
    assert_eq!(write_error.raw_os_error(), Some(SHARING_VIOLATION));
    let delete_error = fs::remove_file(&staged).unwrap_err();
    assert_eq!(delete_error.raw_os_error(), Some(SHARING_VIOLATION));

    // The consumer is a separate process. It opens both databases read-only
    // and exits without starting an installation or taking any MSI action.
    let powershell = PathBuf::from(env::var_os("SystemRoot").context("Missing Windows directory")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let reader = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", r#"
            $ErrorActionPreference = 'Stop'
            $installer = New-Object -ComObject WindowsInstaller.Installer
            function Read-Version($path) {
                $db = $installer.OpenDatabase($path, 0)
                $view = $db.OpenView('SELECT `Value` FROM `Property` WHERE `Property` = ''ProductVersion''')
                [void]$view.Execute()
                $row = $view.Fetch()
                return [version]::Parse($row.StringData(1))
            }
            $expected = Read-Version $env:RUSTTORRENT_TEST_MSI
            $actual = Read-Version $env:RUSTTORRENT_TEST_STAGED_MSI
            if ($expected -ne $actual) { throw ('Staged version {0} differs from {1}' -f $actual, $expected) }
            Write-Output $actual.ToString()
        "#])
        .env("RUSTTORRENT_TEST_STAGED_MSI", &staged)
        .output()?;
    ensure!(
        reader.status.success(),
        "Windows Installer: {}",
        String::from_utf8_lossy(&reader.stderr)
    );
    println!(
        "Windows Installer read ProductVersion {}",
        String::from_utf8_lossy(&reader.stdout).trim()
    );
    assert_eq!(sha256(&staged)?, original_digest);
    drop(guard);
    fs::remove_file(&staged)?;
    assert!(!staged.try_exists()?);
    assert_eq!(sha256(&source)?, original_digest);
    assert_eq!(sha256(&neighbor)?, neighbor_digest);
    directory.close()?;
    Ok(())
}
