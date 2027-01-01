use super::*;
use crate::folders::{Folders, MovePreview, Preferences, apply_move, write_json};
use std::{
    io::{SeekFrom, Write},
    panic::{AssertUnwindSafe, catch_unwind},
};

const SIZE: usize = 6 * 1024 * 1024 + 128;
const PATH: &str = "Disco/pista.bin";

struct TestMove {
    _root: tempfile::TempDir,
    _target: tempfile::TempDir,
    request: PendingMove,
    session: PathBuf,
    hash: String,
}

impl TestMove {
    fn new(second: Option<&Path>) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let target = match second {
            Some(path) => tempfile::tempdir_in(path)?,
            None => tempfile::tempdir()?,
        };
        let session = root.path().join("sesion");
        fs::create_dir(&session)?;
        let mut bytes = format!("d4:infod5:filesld6:lengthi{SIZE}e4:pathl5:Disco9:pista.bineed6:lengthi7e4:pathl7:sin.txteee4:name5:Album12:piece lengthi262144e6:pieces{}:", (SIZE+7).div_ceil(262144)*20).into_bytes();
        bytes.extend(std::iter::repeat_n(0, (SIZE + 7).div_ceil(262144) * 20));
        bytes.extend(b"ee");
        let hash = librqbit::torrent_from_bytes(&bytes)?.info_hash.as_string();
        let source = dunce::canonicalize(root.path())?.join(&hash);
        let destination = dunce::canonicalize(target.path())?.join(&hash);
        fs::create_dir_all(source.join("Disco"))?;
        let mut f = fs::File::create(source.join(PATH))?;
        enable_sparse(&f);
        f.write_all(b"cabecera")?;
        f.seek(SeekFrom::Start((SIZE - 4) as u64))?;
        f.write_all(b"cola")?;
        let request = PendingMove {
            source,
            destination,
            locations: None,
            token: uuid::Uuid::new_v4(),
            cross_volume: true,
            error: None,
        };
        fs::write(session.join(format!("{hash}.torrent")), bytes)?;
        let rows = serde_json::json!({"torrents":{"17":{"info_hash":hash,"output_folder":request.source,"only_files":[0],"is_paused":true,"future_field":{"x":23}}},"other":"unchanged"});
        write_json(&session.join("session.json"), &rows)?;
        Ok(Self {
            _root: root,
            _target: target,
            session,
            request,
            hash,
        })
    }

    fn save_request(&self) -> Result<()> {
        let mut prefs = Preferences::default();
        prefs.moves.insert(self.hash.clone(), self.request.clone());
        write_json(&self.session.join("folders.json"), &prefs)
    }

    fn current(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_reader(fs::File::open(
            self.session.join("session.json"),
        )?)?)
    }

    fn check(&self, before: serde_json::Value) -> Result<()> {
        let mut expected = before;
        expected["torrents"]["17"]["output_folder"] =
            serde_json::to_value(&self.request.destination)?;
        assert_eq!(self.current()?, expected);
        let bytes = fs::read(self.request.destination.join(PATH))?;
        assert_eq!(bytes.len(), SIZE);
        assert_eq!(&bytes[..8], b"cabecera");
        assert_eq!(&bytes[SIZE - 4..], b"cola");
        assert!(bytes[8..SIZE - 4].iter().all(|n| *n == 0));
        assert!(!self.request.destination.join("sin.txt").exists());
        assert!(!self.request.source.exists());
        assert!(
            !self
                .request
                .source
                .with_file_name(backup_name(&self.request))
                .exists()
        );
        assert!(
            !self
                .request
                .destination
                .join(self.request.marker())
                .exists()
        );
        Ok(())
    }
}

#[test]
fn copy_partial_sparse_torrent_keeps_sparse_allocation_and_session_metadata() -> Result<()> {
    let m = TestMove::new(None)?;
    let before = m.current()?;
    let original = allocation(&m.request.source.join(PATH))?;
    m.save_request()?;
    let restored = Folders::load(m._root.path().into(), &m.session)?;
    let status = restored.status(&m.hash, &m.request.destination);
    assert!(status.pending_path.is_none(), "{:?}", status.move_error);
    m.check(before)?;
    if original < SIZE as u64 / 2 {
        assert!(allocation(&m.request.destination.join(PATH))? < SIZE as u64 / 2);
    }
    Ok(())
}

#[cfg(windows)]
fn allocation(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCompressedFileSizeW(name: *const u16, high: *mut u32) -> u32;
    }
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0;
    let low = unsafe { GetCompressedFileSizeW(name.as_ptr(), &mut high) };
    if low == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(high) << 32) | u64::from(low))
}
#[cfg(target_os = "linux")]
fn allocation(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(fs::metadata(path)?.blocks() * 512)
}

#[test]
fn failed_session_commit_restores_source_and_discards_only_its_staging() -> Result<()> {
    let m = TestMove::new(None)?;
    let before = m.current()?;
    let fail = || bail!("fallo de persistencia inducido");
    let result = copy_and_commit(&m.session, &m.hash, &m.request, &Default::default(), fail);
    assert!(format!("{:#}", result.unwrap_err()).contains("persistencia inducido"));
    assert!(m.request.source.join(PATH).exists());
    assert!(fs::read_dir(m._target.path())?.next().is_none());
    assert_eq!(m.current()?, before);
    let unrelated = m.request.destination.join("ajeno.txt");
    fs::create_dir(&m.request.destination)?;
    fs::write(&unrelated, b"ajeno")?;
    assert!(apply_move(&m.session, &m.hash, &m.request, &Default::default()).is_err());
    assert_eq!(fs::read(unrelated)?, b"ajeno");
    assert!(m.request.source.join(PATH).exists());
    Ok(())
}

#[test]
fn a_crash_on_either_side_of_commit_recovers_and_never_deletes_changed_source_data() -> Result<()> {
    for (committed, edited) in [(false, false), (true, false), (true, true)] {
        let m = TestMove::new(None)?;
        m.save_request()?;
        let before = m.current()?;
        let boundary = || -> Result<()> {
            if committed {
                let mut new = before.clone();
                new["torrents"]["17"]["output_folder"] =
                    serde_json::to_value(&m.request.destination)?;
                write_json(&m.session.join("session.json"), &new)?;
            }
            panic!("simular interrupción");
        };
        assert!(
            catch_unwind(AssertUnwindSafe(|| copy_and_commit(
                &m.session,
                &m.hash,
                &m.request,
                &Default::default(),
                boundary
            )))
            .is_err()
        );
        assert!(!m.request.source.exists());
        let backup = m.request.source.with_file_name(backup_name(&m.request));
        if !committed {
            // An external writer may recreate the old path after the crash.
            // Never reopen those different files with the original bitfield.
            fs::create_dir(&m.request.source)?;
            fs::write(m.request.source.join("notas.txt"), b"keep")?;
            assert!(Folders::load(m._root.path().into(), &m.session).is_err());
            assert_eq!(fs::read(m.request.source.join("notas.txt"))?, b"keep");
            assert!(backup.join(PATH).exists());
            fs::rename(&m.request.source, m._root.path().join("notas"))?;
        }
        if edited {
            fs::write(backup.join(PATH), b"added by user")?;
        }
        let folders = Folders::load(m._root.path().into(), &m.session)?;
        if edited {
            assert!(
                folders
                    .status(&m.hash, &m.request.destination)
                    .move_error
                    .is_some()
            );
            assert_eq!(fs::read(backup.join(PATH))?, b"added by user");
            assert_eq!(
                fs::metadata(m.request.destination.join(PATH))?.len(),
                SIZE as u64
            );
        } else {
            assert!(
                folders
                    .status(&m.hash, &m.request.destination)
                    .pending_path
                    .is_none()
            );
            m.check(before)?;
        }
    }
    Ok(())
}

#[test]
fn cancellation_leaves_both_the_original_and_the_pending_request() -> Result<()> {
    let m = TestMove::new(None)?;
    m.save_request()?;
    let progress = MoveProgress::default();
    progress.cancel();
    assert!(Folders::load_with_progress(m._root.path().into(), &m.session, &progress).is_err());
    assert!(m.request.source.join(PATH).exists());
    assert!(fs::read_dir(m._target.path())?.next().is_none());
    let saved: Preferences =
        serde_json::from_reader(fs::File::open(m.session.join("folders.json"))?)?;
    assert!(saved.moves.contains_key(&m.hash));
    Ok(())
}

fn interrupted_stage(m: &TestMove) -> Result<PathBuf> {
    let manifest = Manifest::load(&m.session, &m.hash)?;
    let receipt = receipt_path(&m.session, m.request.token);
    fs::create_dir_all(receipt.parent().unwrap())?;
    write_json(&receipt, &(&m.hash, &m.request, &manifest))?;
    let stage = m.request.destination.with_file_name(format!(".rusttorrent-copy-{}", m.request.token));
    fs::create_dir_all(stage.join("Disco"))?;
    fs::write(stage.join(m.request.marker()), m.request.token.to_string())?;
    Ok(stage)
}

#[test]
fn interrupted_copy_reuses_matching_bytes_and_corrects_a_changed_suffix() -> Result<()> {
    for damaged in [false, true] {
        let m = TestMove::new(None)?;
        m.save_request()?;
        let stage = interrupted_stage(&m)?;
        let source = fs::read(m.request.source.join(PATH))?;
        let prefix = BUFFER + 301;
        let mut partial = source[..prefix].to_vec();
        if damaged {
            partial.extend_from_slice(&[37; 8192]);
        }
        fs::write(stage.join(PATH), partial)?;
        fs::write(m.request.source.join("sin.txt"), b"checked")?;
        let completed = stage.join("sin.txt");
        fs::write(&completed, b"checked")?;
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        fs::File::options().write(true).open(&completed)?.set_modified(stamp)?;
        let stamp = fs::metadata(&completed)?.modified()?;

        let progress = MoveProgress::default();
        let mut session = m.current()?;
        session["torrents"]["17"]["output_folder"] = serde_json::to_value(&m.request.destination)?;
        copy_and_commit(&m.session, &m.hash, &m.request, &progress, || {
            assert_eq!(progress.reused_bytes(), (prefix + 7) as u64);
            write_json(&m.session.join("session.json"), &session)
        })?;
        assert_eq!(fs::read(m.request.destination.join(PATH))?, source);
        assert_eq!(fs::metadata(m.request.destination.join("sin.txt"))?.modified()?, stamp);
        assert!(!m.request.source.exists());
        assert!(!receipt_path(&m.session, m.request.token).exists());
    }
    Ok(())
}

#[test]
fn resuming_rejects_a_hardlinked_stage_file_and_preserves_its_other_name() -> Result<()> {
    let m = TestMove::new(None)?;
    let stage = interrupted_stage(&m)?;
    let elsewhere = m._target.path().join("elsewhere.bin");
    fs::write(&elsewhere, b"not part of this download")?;
    fs::hard_link(&elsewhere, stage.join(PATH))?;
    let before = m.current()?;
    let error = apply_move(&m.session, &m.hash, &m.request, &MoveProgress::default()).unwrap_err();
    assert!(format!("{error:#}").contains("otro enlace"));
    assert_eq!(m.current()?, before);
    assert_eq!(fs::read(&elsewhere)?, b"not part of this download");
    assert!(stage.join(PATH).exists() && m.request.source.join(PATH).exists());
    assert!(!m.request.destination.exists());
    Ok(())
}

#[test]
fn provisional_payload_requires_both_the_receipt_and_the_matching_marker() -> Result<()> {
    for missing_receipt in [false, true] {
        let m = TestMove::new(None)?;
        let stage = interrupted_stage(&m)?;
        fs::write(stage.join(PATH), b"leave intact")?;
        if missing_receipt {
            fs::remove_file(receipt_path(&m.session, m.request.token))?;
        } else {
            fs::write(stage.join(m.request.marker()), "incomplete")?;
        }
        let before = m.current()?;
        assert!(apply_move(&m.session, &m.hash, &m.request, &MoveProgress::default()).is_err());
        assert_eq!(m.current()?, before);
        assert_eq!(fs::read(stage.join(PATH))?, b"leave intact");
        assert!(m.request.source.join(PATH).exists());
    }
    Ok(())
}

#[test]
fn missing_original_keeps_the_staged_copy_through_restart_and_cancellation() -> Result<()> {
    let m = TestMove::new(None)?;
    m.save_request()?;
    let before = m.current()?;
    let stage = interrupted_stage(&m)?;
    fs::write(stage.join("sin.txt"), b"last remaining content")?;
    fs::write(stage.join(PATH), b"other staged file")?;
    let error = apply_move(&m.session, &m.hash, &m.request, &MoveProgress::default()).unwrap_err();
    let recovered = error.downcast_ref::<RecoveryCopy>().unwrap().path.clone();
    assert_eq!(recovered, m.request.destination.with_file_name(recovered_name(m.request.token)));
    assert_eq!(fs::read(recovered.join("sin.txt"))?, b"last remaining content");
    assert_eq!(checked_recovery_folder(&m.session, &m.hash, &recovered)?, recovered);

    // A later engine launch can preallocate the lost file without recovering its bytes.
    fs::write(m.request.source.join("sin.txt"), vec![0u8; 7])?;
    let folders = Folders::load(m._root.path().into(), &m.session)?;
    let status = folders.status(&m.hash, &m.request.source);
    assert!(status.move_error.is_some());
    assert_eq!(status.recovery_folder.as_ref(), Some(&recovered));
    assert_eq!(folders.recovery_folder(&m.hash, &recovered)?, recovered);
    folders.cancel(&m.hash)?;
    let status = folders.status(&m.hash, &m.request.source);
    assert!(status.pending_path.is_none());
    assert_eq!(status.recovery_folder.as_ref(), Some(&recovered));
    assert_eq!(m.current()?, before);
    assert_eq!(collect_cancelled(&m.session, &BTreeMap::new()).get(&m.hash), Some(&recovered));
    assert_eq!(fs::read(recovered.join(PATH))?, b"other staged file");
    let elsewhere = m._target.path().join("saved by user");
    fs::rename(&recovered, &elsewhere)?;
    assert!(collect_cancelled(&m.session, &BTreeMap::new()).is_empty());
    assert!(!receipt_path(&m.session, m.request.token).exists());
    assert_eq!(fs::read(elsewhere.join("sin.txt"))?, b"last remaining content");
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_locked_marker_or_stage_keeps_the_only_copy_through_preallocation_and_cancel() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    for block_marker in [true, false] {
        let m = TestMove::new(None)?;
        m.save_request()?;
        let stage = interrupted_stage(&m)?;
        fs::write(stage.join("sin.txt"), b"survivor")?;
        let held = if block_marker {
            fs::File::options().read(true).share_mode(3).open(stage.join(m.request.marker()))?
        } else {
            fs::File::options().access_mode(0x81).share_mode(3)
                .custom_flags(0x0220_0000).open(&stage)?
        };
        let error = apply_move(&m.session, &m.hash, &m.request, &MoveProgress::default()).unwrap_err();
        assert_eq!(error.downcast_ref::<RecoveryCopy>().unwrap().path, stage);
        assert_eq!(fs::read_to_string(stage.join(recovery_marker(m.request.token)))?, m.request.token.to_string());
        assert_eq!(fs::read(stage.join("sin.txt"))?, b"survivor");
        drop(held);

        // A resumed torrent can preallocate the missing file. Its presence
        // must no longer make either the copy or its receipt disposable.
        fs::write(m.request.source.join("sin.txt"), [0; 7])?;
        let load = || Folders::load(m._root.path().into(), &m.session);
        let folders = load()?;
        assert_eq!(folders.recovery_folder(&m.hash, &stage)?, stage);
        folders.cancel(&m.hash)?;
        drop(folders);
        let reopened = load()?;
        assert_eq!(reopened.recovery_folder(&m.hash, &stage)?, stage);
        assert_eq!(fs::read(stage.join("sin.txt"))?, b"survivor");
        assert_eq!(fs::read(m.request.source.join("sin.txt"))?, [0; 7]);
        assert!(receipt_path(&m.session, m.request.token).is_file());
    }
    Ok(())
}

#[test]
fn recovery_rejects_a_different_root_even_with_a_matching_marker() -> Result<()> {
    let mut m = TestMove::new(None)?;
    let root = m._target.path().join("archive");
    let original = m._target.path().join("saved");
    fs::create_dir(&root)?;
    m.request.destination = root.join(&m.hash);
    m.request.locations = Some(crate::folders::MoveLocations::read(&m.request.source, &root)?);
    let stage = interrupted_stage(&m)?;
    fs::write(stage.join("sin.txt"), b"only copy")?;
    let (_, recovered) = collect_one_cancelled(&m.session, m.request.token).unwrap();
    fs::rename(&root, &original)?;
    fs::create_dir_all(&recovered)?;
    fs::write(recovered.join(recovery_marker(m.request.token)), m.request.token.to_string())?;
    fs::write(recovered.join("personal"), b"unrelated")?;
    assert!(checked_recovery_folder(&m.session, &m.hash, &recovered).is_err());
    assert!(collect_one_cancelled(&m.session, m.request.token).is_none());
    assert_eq!(fs::read(recovered.join("personal"))?, b"unrelated");
    assert!(receipt_path(&m.session, m.request.token).is_file());
    assert_eq!(fs::read(original.join(recovered.file_name().unwrap()).join("sin.txt"))?, b"only copy");
    Ok(())
}

#[test]
fn receipt_sweep_protects_an_orphan_without_overwriting_an_occupied_recovery_name() -> Result<()> {
    let m = TestMove::new(None)?;
    let stage = interrupted_stage(&m)?;
    fs::write(stage.join("sin.txt"), b"only copy")?;
    let occupied = m.request.destination.with_file_name(recovered_name(m.request.token));
    fs::create_dir(&occupied)?;
    fs::write(occupied.join("personal.txt"), b"untouched")?;

    assert_eq!(collect_one_cancelled(&m.session, m.request.token), Some((m.hash.clone(), stage.clone())));
    assert!(checked_recovery_folder(&m.session, &m.hash, &occupied).is_err());
    assert_eq!(checked_recovery_folder(&m.session, &m.hash, &stage)?, stage);
    assert_eq!(fs::read(occupied.join("personal.txt"))?, b"untouched");
    fs::rename(&occupied, m._target.path().join("unrelated folder"))?;
    fs::write(m.request.source.join("sin.txt"), vec![0u8; 7])?;
    assert_eq!(collect_one_cancelled(&m.session, m.request.token), Some((m.hash.clone(), stage.clone())));
    assert_eq!(fs::read(stage.join("sin.txt"))?, b"only copy");
    assert!(receipt_path(&m.session, m.request.token).exists());
    Ok(())
}

#[test]
fn committed_copy_with_offline_destination_waits_before_reopening_its_files() -> Result<()> {
    let m = TestMove::new(None)?;
    let before = m.current()?;
    m.save_request()?;
    let progress = MoveProgress::default();
    let interrupt_cleanup = || -> Result<()> {
        let mut new = before.clone();
        new["torrents"]["17"]["output_folder"] = serde_json::to_value(&m.request.destination)?;
        write_json(&m.session.join("session.json"), &new)?;
        progress.cancel();
        Ok(())
    };
    let interrupted = copy_and_commit(
        &m.session,
        &m.hash,
        &m.request,
        &progress,
        interrupt_cleanup,
    );
    assert!(
        interrupted
            .unwrap_err()
            .is::<crate::startup::MoveCancelled>()
    );
    let offline = m._root.path().join("desconectado");
    super::super::rename_directory(m._target.path(), &offline)?;
    let result = Folders::load(m._root.path().into(), &m.session);
    let error = result
        .err()
        .expect("cannot restore an absent committed destination");
    assert!(format!("{error:#}").contains("Conecta la unidad de destino"));
    let backup = m.request.source.with_file_name(backup_name(&m.request));
    assert_eq!(fs::metadata(backup.join(PATH))?.len(), SIZE as u64);
    super::super::rename_directory(&offline, m._target.path())?;
    let app = Folders::load(m._root.path().into(), &m.session)?;
    assert!(
        app.status(&m.hash, &m.request.destination)
            .pending_path
            .is_none()
    );
    m.check(before)
}

#[test]
fn unplugged_target_can_be_cancelled_and_only_its_spool_is_removed_on_reconnection() -> Result<()> {
    for partially_copied in [false, true] {
        let m = TestMove::new(None)?;
        m.save_request()?;
        if partially_copied {
            let manifest = Manifest::load(&m.session, &m.hash)?;
            let receipt = receipt_path(&m.session, m.request.token);
            fs::create_dir_all(receipt.parent().unwrap())?;
            write_json(&receipt, &(&m.hash, &m.request, &manifest))?;
            let loc = Location::open(&m.hash, &m.request)?;
            loc.target.mkdir(&loc.stage)?;
            let stage = m._target.path().join(&loc.stage);
            fs::write(stage.join(&loc.marker), loc.token.as_bytes())?;
            fs::create_dir(stage.join("Disco"))?;
            fs::write(stage.join(PATH), b"parcial")?;
        }
        fs::write(m._target.path().join("notas.txt"), b"ajeno")?;
        let offline = m._root.path().join("unidad desconectada");
        super::super::rename_directory(m._target.path(), &offline)?;
        let app = Folders::load(m._root.path().into(), &m.session)?;
        assert!(app.status(&m.hash, &m.request.source).move_error.is_some());
        app.cancel(&m.hash)?;
        assert!(
            app.status(&m.hash, &m.request.source)
                .pending_path
                .is_none()
        );
        assert!(m.request.source.join(PATH).exists());
        super::super::rename_directory(&offline, m._target.path())?;
        let _ = Folders::load(m._root.path().into(), &m.session)?;
        assert_eq!(fs::read(m._target.path().join("notas.txt"))?, b"ajeno");
        assert_eq!(fs::read_dir(m._target.path())?.count(), 1);
        assert!(!receipt_path(&m.session, m.request.token).exists());
    }
    Ok(())
}

#[test]
fn a_directory_link_in_the_original_cannot_select_external_data() -> Result<()> {
    let m = TestMove::new(None)?;
    let outer = m._root.path().join("externo");
    fs::create_dir(&outer)?;
    fs::write(outer.join("pista.bin"), b"ajeno")?;
    let dir = m.request.source.join("Disco");
    fs::rename(&dir, m._root.path().join("contenido"))?;
    #[cfg(target_os = "linux")]
    std::os::unix::fs::symlink(&outer, &dir)?;
    #[cfg(windows)]
    {
        let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let status=std::process::Command::new(shell).args(["-NonInteractive","-NoProfile","-Command","$ErrorActionPreference='Stop'; $null=New-Item -ItemType Junction -Path $env:RT_MOVE_TEST_LINK -Target $env:RT_MOVE_TEST_TARGET"])
            .env("RT_MOVE_TEST_LINK",&dir).env("RT_MOVE_TEST_TARGET",&outer).status()?;
        ensure!(status.success(), "No se pudo crear la unión temporal.");
    }
    let result = apply_move(&m.session, &m.hash, &m.request, &MoveProgress::default());
    assert!(result.is_err());
    assert_eq!(fs::read(outer.join("pista.bin"))?, b"ajeno");
    assert!(!m.request.destination.exists());
    #[cfg(windows)]
    fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn reviewing_a_partial_move_is_read_only_and_confirmation_rechecks_the_tree() -> Result<()> {
    let m = TestMove::new(None)?;
    let files = [PathBuf::from(PATH), "sin.txt".into()];
    let folders = Folders::load(m._root.path().into(), &m.session)?;
    let source = &m.request.source;
    let target = m._target.path();
    let actual = source.join(PATH);
    fs::write(&actual, b"active")?;
    let preview = || MovePreview::inspect(&m.hash, source, target, &files);
    let seen = preview()?;
    assert!(!seen.cross_volume);
    assert_eq!(seen.files.as_ref(), &[(PathBuf::from(PATH), 6)]);
    assert_eq!(seen.bytes, 6);
    assert_eq!(seen.source, *source);
    assert_eq!(seen.destination, m.request.destination);
    assert!(seen.available.is_some());
    assert!(fs::read_dir(target)?.next().is_none());
    assert!(!m.session.join("folders.json").exists());
    let confirm = |review: &MovePreview| folders.schedule_reviewed(
        &m.hash, source, target, &files, Some((review, true)),
    );
    let other = source.join("sin.txt");
    fs::rename(&actual, &other)?;
    assert!(confirm(&seen).is_err(), "another file now occupies the same number of bytes");
    assert!(folders.status(&m.hash, source).pending_path.is_none());
    fs::rename(other, &actual)?;
    fs::write(&actual, b"active transfer")?;
    assert!(confirm(&seen).is_err());
    assert!(folders.status(&m.hash, source).pending_path.is_none());
    let updated = preview()?;
    fs::write(source.join("notes.txt"), b"personal")?;
    assert!(preview().is_err() && confirm(&updated).is_err());
    assert_eq!(fs::read(source.join("notes.txt"))?, b"personal");
    fs::remove_file(source.join("notes.txt"))?;
    fs::create_dir(&m.request.destination)?;
    assert!(preview().is_err() && confirm(&updated).is_err());
    fs::remove_dir(&m.request.destination)?;
    confirm(&updated)?;
    assert!(confirm(&updated).is_err());
    assert_eq!(folders.status(&m.hash, source).pending_path.as_ref(), Some(&updated.destination));
    assert!(!m.request.destination.exists());
    assert_eq!(fs::read(actual)?, b"active transfer");
    Ok(())
}

#[test]
fn replacing_the_reviewed_directory_is_rejected_at_confirmation_and_restart() -> Result<()> {
    let m = TestMove::new(None)?;
    let source = &m.request.source;
    let root = m._target.path().join("Archive");
    let old_source = source.with_file_name("original");
    let old_root = root.with_file_name("chosen-archive");
    let destination = root.join(&m.hash);
    fs::create_dir(&root)?;
    fs::write(source.join(PATH), b"first")?;
    let load = || Folders::load(m._root.path().into(), &m.session);
    let folders = load()?;
    let files = [PathBuf::from(PATH), PathBuf::from("sin.txt")];
    let seen = MovePreview::inspect(&m.hash, source, &root, &files)?;
    let confirm = || folders.schedule_reviewed(&m.hash, source, &root, &files, Some((&seen, false)));
    let replace_source = || -> Result<()> {
        fs::rename(source, &old_source)?;
        fs::create_dir_all(source.join("Disco"))?;
        fs::write(source.join(PATH), b"other")?;
        Ok(())
    };
    let restore_source = || -> Result<()> {
        assert_eq!(fs::read(source.join(PATH))?, b"other");
        fs::remove_file(source.join(PATH))?;
        fs::remove_dir(source.join("Disco"))?;
        fs::remove_dir(source)?;
        fs::rename(&old_source, source)?;
        Ok(())
    };
    let replace_root = || -> Result<()> {
        fs::rename(&root, &old_root)?;
        fs::create_dir(&root)?;
        fs::write(root.join("private.txt"), b"keep")?;
        Ok(())
    };
    let restore_root = || -> Result<()> {
        assert!(!destination.exists());
        assert_eq!(fs::read(root.join("private.txt"))?, b"keep");
        fs::remove_file(root.join("private.txt"))?;
        fs::remove_dir(&root)?;
        fs::rename(&old_root, &root)?;
        Ok(())
    };

    replace_source()?;
    assert!(confirm().is_err());
    restore_source()?;
    replace_root()?;
    assert!(confirm().is_err());
    assert!(folders.status(&m.hash, source).pending_path.is_none());
    restore_root()?;
    confirm()?;

    replace_source()?;
    assert!(load()?.status(&m.hash, source).move_error.is_some());
    assert!(!destination.exists());
    restore_source()?;
    replace_root()?;
    assert!(load()?.status(&m.hash, source).move_error.is_some());
    restore_root()?;
    assert!(load()?.status(&m.hash, source).pending_path.is_none());
    assert!(!source.exists());
    assert_eq!(fs::read(destination.join(PATH))?, b"first");
    Ok(())
}

#[test]
fn a_full_size_space_warning_only_applies_to_a_copy_and_must_be_acknowledged() {
    let mut snapshot = MovePreview {
        locations: Default::default(),
        source: "from".into(), destination: "to".into(), files: [(PathBuf::from("a"), 100)].into(), bytes: 100,
        cross_volume: true, available: Some(100),
    };
    let mut current = snapshot.clone();
    current.available = Some(40);
    assert_eq!(snapshot.shortfall(), None);
    assert_eq!(current.shortfall(), Some(60));
    // An acknowledgement from a previous drive or an unshown estimate is invalid.
    assert!(current.validate_review(&snapshot, true).is_err());
    assert!(current.validate_review(&current, false).is_err());
    assert!(current.validate_review(&current, true).is_ok());
    snapshot.available = None;
    assert!(snapshot.validate_review(&snapshot, false).is_ok());
    assert!(current.validate_review(&snapshot, true).is_err());
    current.cross_volume = false;
    assert!(current.shortfall().is_none());
    assert!(current.validate_review(&current, false).is_ok());
}

#[test]
fn scheduled_copy_across_two_real_filesystems_when_configured() -> Result<()> {
    let Some(second) = std::env::var_os("RUSTTORRENT_TEST_SECOND_VOLUME") else {
        return Ok(());
    };
    let m = TestMove::new(Some(second.as_ref()))?;
    let probe = m._root.path().join("volume-probe");
    fs::create_dir(&probe)?;
    let attempt = super::super::rename_directory(&probe, &m._target.path().join("volume-probe"));
    ensure!(
        attempt.is_err(),
        "RUSTTORRENT_TEST_SECOND_VOLUME debe designar un sistema de archivos distinto."
    );
    ensure!(
        attempt.unwrap_err().kind() == io::ErrorKind::CrossesDevices
            || different_volume(m._root.path(), m._target.path())?,
        "No se pudo verificar que las unidades de prueba sean diferentes."
    );
    let before = m.current()?;
    let folders = Folders::load(m._root.path().into(), &m.session)?;
    let files = [PATH.into(), "sin.txt".into()];
    let preview = MovePreview::inspect(&m.hash, &m.request.source, m._target.path(), &files)?;
    assert!(preview.cross_volume && preview.shortfall().is_none());
    assert_eq!((preview.files.len(), preview.bytes), (1, SIZE as u64));
    folders.schedule_reviewed(&m.hash, &m.request.source, m._target.path(), &files, Some((&preview, false)))?;
    assert!(folders.preferences.lock().unwrap().moves[&m.hash].cross_volume);
    let restored = Folders::load(m._root.path().into(), &m.session)?;
    assert!(
        restored
            .status(&m.hash, &m.request.destination)
            .pending_path
            .is_none()
    );
    m.check(before)
}
