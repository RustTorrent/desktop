use super::*;
use librqbit::file_info::FileInfo;
use sha1w::{ISha1, Sha1};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Component;

pub(crate) const MAX_SUBTITLE_BYTES: u64 = 16 * 1024 * 1024;
const CHANGED: &str = "El subtítulo del disco ya no coincide con el torrent.";
const INCOMPLETE: &str = "El subtítulo aún no está completamente verificado.";

pub(crate) fn subtitle_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["srt", "ass", "ssa", "vtt"]
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

fn candidate(file: &FileInfo) -> bool {
    file.len > 0
        && !file.attrs.padding
        && !file.attrs.symlink
        && subtitle_path(&file.relative_filename)
}

pub(crate) struct SubtitleSnapshot {
    pub(crate) index: usize,
    pub(crate) path: PathBuf,
    _directory: tempfile::TempDir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SubtitleProgress {
    pub wanted: bool,
    pub verified_bytes: Option<u64>,
    pub total_bytes: u64,
}

impl SubtitleProgress {
    pub(crate) fn ready(&self) -> bool {
        self.verified_bytes == Some(self.total_bytes)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SubtitleDownloadState {
    #[default]
    Checking,
    Downloading,
    Queued(usize),
    Paused,
    PausedForSpace,
    Failed,
}

#[derive(Default)]
pub(crate) struct SubtitleAvailability {
    pub files: HashMap<usize, SubtitleProgress>,
    pub state: SubtitleDownloadState,
}

impl Engine {
    pub(crate) fn subtitle_availability(
        &self,
        target: &TransferTarget,
    ) -> Result<SubtitleAvailability> {
        let handle = target.resolve(self)?;
        let meta = handle.with_metadata(Arc::clone)?;
        let wanted = handle
            .only_files()
            .map(|files| files.into_iter().collect::<HashSet<_>>());
        let mut files: HashMap<_, _> = meta.file_infos.iter().enumerate()
            .filter(|(_, file)| candidate(file) && file.len <= MAX_SUBTITLE_BYTES)
            .map(|(index, file)| (index, SubtitleProgress {
                wanted: wanted.as_ref().is_none_or(|w| w.contains(&index)),
                total_bytes: file.len,
                verified_bytes: None,
            })).collect();
        // Shared pieces count even when a file is omitted. An unavailable
        // tracker during a disk check has no measurement to report yet.
        handle.with_file_verified_bytes(|counts| {
            for (&index, progress) in &mut files {
                progress.verified_bytes = counts.get(index).copied();
            }
        });
        let state = match handle.scheduling_state().0 {
            TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true } => {
                match self.queue.view().slots.get(&target.hash).filter(|slot| slot.waiting) {
                    Some(slot) => SubtitleDownloadState::Queued(slot.position),
                    None if handle.needs_space_review() => SubtitleDownloadState::PausedForSpace,
                    None => SubtitleDownloadState::Paused,
                }
            }
            TorrentStatsState::Initializing { paused: false } => SubtitleDownloadState::Checking,
            TorrentStatsState::Live => SubtitleDownloadState::Downloading,
            TorrentStatsState::Error => SubtitleDownloadState::Failed,
        };
        Ok(SubtitleAvailability { files, state })
    }

    /// Runs on a blocking worker. Never creates a torrent stream, requests a
    /// piece, resumes a transfer or changes selection.
    pub(crate) fn subtitle_snapshot(
        &self,
        target: &TransferTarget,
        index: usize,
        cancelled: impl Fn() -> bool,
    ) -> Result<SubtitleSnapshot> {
        let handle = target.resolve(self)?;
        ensure!(!cancelled(), "La reproducción ha cambiado.");
        let meta = handle.with_metadata(Arc::clone)?;
        let file = meta
            .file_infos
            .get(index)
            .filter(|f| candidate(f))
            .context("El archivo seleccionado no es un subtítulo compatible.")?;
        ensure!(
            file.len <= MAX_SUBTITLE_BYTES,
            "El subtítulo supera el límite de 16 MiB."
        );
        ensure!(
            handle.with_file_verified_bytes(|counts| counts.get(index) == Some(&file.len))
                == Some(true),
            INCOMPLETE
        );
        let snapshot = verified_snapshot(handle.output_folder(), &meta, index, &cancelled)?;
        target.resolve(self)?;
        ensure!(!cancelled(), "La reproducción ha cambiado.");
        Ok(snapshot)
    }
}

fn open_input(root: &Path, relative: &Path) -> Result<fs::File> {
    for component in relative.components() {
        let Component::Normal(name) = component else {
            bail!("Ruta incompleta");
        };
        check_component(name.to_str().context("Ruta incompleta")?)?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
        };
        let file = VerifiedFile::open_input(root, relative)?.file;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
        ensure!(
            info.nNumberOfLinks == 1,
            "El archivo tiene enlaces adicionales."
        );
        Ok(file)
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let file = crate::folders::open_manifest_input(root, relative)?;
        ensure!(
            file.metadata()?.nlink() == 1,
            "El archivo tiene enlaces adicionales."
        );
        Ok(file)
    }
}

fn verified_snapshot(
    root: &Path,
    meta: &TorrentMetadata,
    index: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<SubtitleSnapshot> {
    let target = &meta.file_infos[index];
    let mut builder = tempfile::Builder::new();
    builder.prefix("rusttorrent-sub-");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir()?;
    let name = target
        .relative_filename
        .file_name()
        .and_then(|name| name.to_str())
        .context("Ruta incompleta")?;
    check_component(name)?;
    let path = directory.path().join(name);
    let mut out = fs::File::create_new(&path)?;
    let piece_size = u64::from(meta.lengths().default_piece_length());
    let total = meta.lengths().total_length();
    let mut piece = target.piece_range.start;
    let mut offset = u64::from(piece) * piece_size;
    let end = (u64::from(target.piece_range.end) * piece_size).min(total);
    let mut digest = Sha1::new();
    let mut buffer = vec![0u8; 64 * 1024];

    // Hash exactly the same bytes we copy. Replacing or changing a regular
    // file after librqbit's verification cannot substitute different subtitles.
    let first = meta
        .file_infos
        .partition_point(|f| f.offset_in_torrent + f.len <= offset);
    for (i, file) in meta.file_infos.iter().enumerate().skip(first) {
        if offset == end {
            break;
        }
        let file_end = (file.offset_in_torrent + file.len).min(end);
        if offset >= file_end {
            continue;
        }
        ensure!(!file.attrs.symlink, CHANGED);
        let mut input = if file.attrs.padding {
            None
        } else {
            let mut input = open_input(root, &file.relative_filename)?;
            if i == index {
                ensure!(input.metadata()?.len() == file.len, CHANGED);
            }
            input.seek(SeekFrom::Start(offset - file.offset_in_torrent))?;
            Some(input)
        };
        while offset < file_end {
            ensure!(!cancelled(), "La reproducción ha cambiado.");
            let boundary = ((u64::from(piece) + 1) * piece_size).min(total);
            let len = (boundary.min(file_end) - offset).min(buffer.len() as u64) as usize;
            let bytes = &mut buffer[..len];
            if let Some(reader) = &mut input {
                reader.read_exact(bytes)?;
            } else {
                bytes.fill(0);
            }
            digest.update(bytes);
            if i == index {
                out.write_all(bytes)?;
            }
            offset += len as u64;
            if offset == boundary {
                let actual = std::mem::replace(&mut digest, Sha1::new()).finish();
                ensure!(
                    meta.info.info().compare_hash(piece, actual) == Some(true),
                    CHANGED
                );
                piece += 1;
            }
        }
    }
    out.flush()?;
    ensure!(
        piece == target.piece_range.end && out.metadata()?.len() == target.len,
        CHANGED
    );
    Ok(SubtitleSnapshot {
        index,
        path,
        _directory: directory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sidecar_uses_verified_manifest_bytes_without_changing_the_download() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let downloads = temp.path().join("downloads");
        const PIECE: usize = 16_384;
        let files = [
            ("episode.mkv", 27, 1),
            ("a/ep.SRT", 1000, 2),
            ("pad.srt", 3000, 0),
            ("b/ep.SRT", 20000, 3),
            ("other.bin", 8741, 4),
            ("missing.ssa", PIECE, 5),
            ("empty.vtt", 0, 6),
        ];
        let mut info = b"d5:filesl".to_vec();
        let mut contents = Vec::new();
        for (name, len, byte) in &files {
            info.extend_from_slice(b"d");
            if *byte == 0 {
                info.extend_from_slice(b"4:attr1:p");
            }
            info.extend_from_slice(format!("6:lengthi{len}e4:pathl").as_bytes());
            for part in name.split('/') {
                info.extend_from_slice(format!("{}:{part}", part.len()).as_bytes());
            }
            info.extend_from_slice(b"ee");
            contents.resize(contents.len() + len, *byte);
        }
        info.extend_from_slice(b"e4:name6:Series12:piece lengthi16384e6:pieces60:");
        for chunk in contents.chunks(PIECE) {
            let mut digest = Sha1::new();
            digest.update(chunk);
            info.extend_from_slice(&digest.finish());
        }
        info.push(b'e');
        let mut digest = Sha1::new();
        digest.update(&info);
        let hash = digest
            .finish()
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect::<String>();
        let root = downloads.join(&hash);
        for (name, len, byte) in files.iter().filter(|(_, _, b)| *b != 0 && *b != 5) {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, vec![*byte; *len])?;
        }
        let engine = Engine::new(downloads, temp.path().join("state"), false).await?;
        let torrent = [b"d4:info".as_slice(), &info, b"e"].concat();
        let id = engine
            .import_with_priorities(torrent, None, vec![], true, None, BTreeMap::new())
            .await?
            .id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        engine.set_files_wanted(id, &hash, vec![1], false).await?;
        let revision = engine.selection_revision();
        let availability = engine.subtitle_availability(&TransferTarget::from_handle(&handle))?;
        assert_eq!(availability.state, SubtitleDownloadState::Paused);
        assert_eq!(availability.files, [
            (1, SubtitleProgress { wanted: false, verified_bytes: Some(1000), total_bytes: 1000 }),
            (3, SubtitleProgress { wanted: true, verified_bytes: Some(20000), total_bytes: 20000 }),
            (5, SubtitleProgress { wanted: true, verified_bytes: Some(0), total_bytes: PIECE as u64 }),
        ].into());
        let target = TransferTarget::from_handle(&handle);
        let open = |index| engine.subtitle_snapshot(&target, index, || false);
        for index in [0, 2, 4, 5, 6, 99] {
            assert!(open(index).is_err());
        }
        let stale = engine.transfer_target(id, "old");
        assert!(engine.subtitle_snapshot(&stale, 1, || false).is_err());
        assert!(engine.subtitle_snapshot(&target, 1, || true).is_err());
        for index in [1, 3] {
            let snapshot = open(index)?;
            assert_eq!(
                fs::read(&snapshot.path)?,
                vec![files[index].2; files[index].1]
            );
            assert_eq!(
                snapshot.path.file_name(),
                Some(std::ffi::OsStr::new("ep.SRT"))
            );
        }
        let snapshot = open(1)?;
        let source = root.join("a/ep.SRT");
        let linked = temp.path().join("outside.txt");
        fs::hard_link(&source, &linked)?;
        assert!(open(1).is_err());
        fs::remove_file(linked)?;
        fs::write(&source, vec![9; files[1].1])?;
        assert!(open(1).is_err());
        // The shared first piece also protects B from its altered neighbour.
        assert!(open(3).is_err());
        assert_eq!(fs::read(&snapshot.path)?, vec![2; files[1].1]);
        let snapshot_path = snapshot.path.clone();
        drop(snapshot);
        assert!(!snapshot_path.exists());
        assert!(open_input(&root, Path::new("../outside.srt")).is_err());
        assert_eq!(engine.selection_revision(), revision);
        assert!(handle.is_paused());
        engine.stop().await;
        Ok(())
    }
}
