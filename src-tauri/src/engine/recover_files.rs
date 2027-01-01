use super::{
    recheck_storage::{self, Root, Stamp},
    *,
};
use librqbit::storage::filesystem::OurFileExt;
use sha1w::{ISha1, Sha1};
use std::io::{Read, Seek, Write};

pub(super) struct Donor {
    root: Root,
    file: Option<ChosenFile>,
}

struct ChosenFile {
    index: usize,
    name: PathBuf,
    handle: fs::File,
    before: Stamp,
}

impl Donor {
    pub(super) fn folder(root: Root) -> Self {
        Self { root, file: None }
    }

    pub(super) fn file(path: &Path, index: usize, destination: &Root, target: &Path) -> Result<Self> {
        let name = PathBuf::from(path.file_name().context("Ruta incompleta")?);
        let parent = path.parent().context("Ruta incompleta")?;
        let root = Root::at(parent).context("No se pudo abrir el archivo de origen.")?;
        let handle = root.read_chosen_file(&name).context("No se pudo abrir el archivo de origen.")?;
        let before = recheck_storage::stamp(&handle)?;
        if let Some(local) = destination.read_manifest(target)? {
            ensure!(recheck_storage::stamp(&local)?.identity() != before.identity(),
                "Elige una copia distinta del archivo de destino.");
        }
        Ok(Self { root, file: Some(ChosenFile { index, name, handle, before }) })
    }

    pub(super) fn index(&self) -> Option<usize> {
        self.file.as_ref().map(|file| file.index)
    }
}

struct Span<'a> {
    index: usize,
    name: &'a Path,
    offset: u64,
    len: u64,
    selected: bool,
    padding: bool,
    original: Option<Stamp>,
}

// Files in the manifest are contiguous. One cached descriptor per input
// avoids reopening a large file for every piece and bounds descriptor use.
struct Inputs<'a> {
    root: &'a Root,
    chosen: Option<&'a ChosenFile>,
    last: Option<(usize, Option<fs::File>)>,
}

impl<'a> Inputs<'a> {
    fn new(root: &'a Root) -> Self {
        Self { root, chosen: None, last: None }
    }

    fn get(&mut self, span: &Span<'_>) -> Result<Option<&fs::File>> {
        if let Some(chosen) = self.chosen {
            return Ok((span.index == chosen.index).then_some(&chosen.handle));
        }
        if self.last.as_ref().is_none_or(|(i, _)| *i != span.index) {
            let input = self.root.read_manifest(span.name)?;
            self.last = Some((span.index, input));
        }
        Ok(self.last.as_ref().and_then(|(_, f)| f.as_ref()))
    }

    fn ensure_current(&self) -> Result<()> {
        if let Some(chosen) = self.chosen {
            let entry = self.root.read_chosen_file(&chosen.name).context("El archivo de origen ha cambiado.")?;
            ensure!(recheck_storage::stamp(&entry)? == chosen.before, "El archivo de origen ha cambiado.");
            Ok(())
        } else {
            self.root.ensure_current()
        }
    }
}

// Missing or short input makes only its piece unavailable. Permission errors,
// links and other I/O failures abort the copy and trigger a fresh local check.
async fn hash_span(
    span: &Span<'_>,
    file: Option<&fs::File>,
    buffer: &mut [u8],
    hash: &mut Sha1,
    mut keep: Option<&mut tempfile::SpooledTempFile>,
    control: &LocalCheckControl,
) -> Result<bool> {
    if !span.padding && file.is_none() {
        return Ok(false);
    }
    let mut consumed = 0;
    while consumed < span.len {
        control.checkpoint().await?;
        let len = (span.len - consumed).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..len];
        if let Some(fd) = file {
            if let Err(e) = fd.pread_exact(span.offset + consumed, chunk) {
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == ErrorKind::UnexpectedEof)
                {
                    return Ok(false);
                }
                return Err(e);
            }
        } else {
            chunk.fill(0);
        }
        hash.update(chunk);
        if let Some(out) = keep.as_mut() {
            out.write_all(chunk)?;
        }
        consumed += len as u64;
    }
    Ok(true)
}

pub(super) async fn copy(
    meta: &TorrentMetadata,
    destination: &Root,
    source: &Donor,
    selection: Option<&[usize]>,
    job: &librqbit::ManualRecheck,
) -> Result<u64> {
    let control = job.control();
    let selected = selection.map(|s| s.iter().copied().collect::<HashSet<_>>());
    let mut local = Inputs::new(destination);
    let mut donor = Inputs { root: &source.root, chosen: source.file.as_ref(), last: None };
    let mut buffer = vec![0u8; 64 * 1024];
    let mut spans = Vec::new();
    let mut copied = 0;
    let lengths = meta.lengths();
    let range = match source.index() {
        Some(index) => meta.file_infos[index].piece_range.clone(),
        None => 0..lengths.total_pieces(),
    };
    let mut offset = u64::from(range.start) * u64::from(lengths.default_piece_length());
    let mut first_file = meta.file_infos.partition_point(|file| file.offset_in_torrent + file.len <= offset);
    for piece_index in range {
        control.checkpoint().await?;
        let piece = lengths.try_validate_piece_index(piece_index)?;
        let end = offset + u64::from(lengths.piece_length(piece));
        spans.clear();
        while first_file < meta.file_infos.len() {
            let f = &meta.file_infos[first_file];
            if f.offset_in_torrent + f.len > offset {
                break;
            }
            first_file += 1;
        }
        for (index, file) in meta.file_infos.iter().enumerate().skip(first_file) {
            if file.offset_in_torrent >= end {
                break;
            }
            let start = offset.max(file.offset_in_torrent);
            let stop = end.min(file.offset_in_torrent + file.len);
            if start == stop {
                continue;
            }
            ensure!(
                !file.attrs.symlink,
                "El torrent contiene enlaces simbólicos"
            );
            spans.push(Span {
                index,
                name: &file.relative_filename,
                offset: start - file.offset_in_torrent,
                len: stop - start,
                padding: file.attrs.padding,
                selected: !file.attrs.padding
                    && selected.as_ref().is_none_or(|s| s.contains(&index)),
                original: None,
            });
        }
        if spans.iter().any(|span| span.selected) {
            let matches = |digest: Sha1| {
                meta.info
                    .info()
                    .compare_hash(piece_index, digest.finish())
                    == Some(true)
            };
            let mut digest = Sha1::new();
            let mut complete = true;
            for span in &mut spans {
                let fd = if span.padding { None } else { local.get(span)? };
                span.original = fd.map(recheck_storage::stamp).transpose()?;
                if complete {
                    complete =
                        hash_span(span, fd, &mut buffer, &mut digest, None, control).await?;
                }
            }
            if !complete || !matches(digest) {
                copied += repair_piece(
                    &spans,
                    &mut local,
                    &mut donor,
                    &mut buffer,
                    matches,
                    control,
                )
                .await?;
            }
        }
        job.set_recovery_progress(end);
        offset = end;
    }
    control.checkpoint().await?;
    donor.ensure_current()?;
    Ok(copied)
}

async fn repair_piece(
    spans: &[Span<'_>],
    local: &mut Inputs<'_>,
    donor: &mut Inputs<'_>,
    buffer: &mut [u8],
    matches: impl FnOnce(Sha1) -> bool,
    control: &LocalCheckControl,
) -> Result<u64> {
    let mut digest = Sha1::new();
    // Hash the very bytes that will be written. Large pieces spill to a
    // private temporary file, never into the donor or the torrent directory.
    let mut held = tempfile::spooled_tempfile(1024 * 1024);
    let mut contributors = Vec::new();
    let single = donor.chosen.is_some();
    let originals: HashSet<_> = spans
        .iter()
        .filter(|s| !single || s.selected)
        .filter_map(|s| s.original.as_ref().map(Stamp::identity))
        .collect();
    for span in spans {
        let external = if span.selected {
            match donor.get(span)? {
                Some(file) if file.metadata()?.len() >= span.offset + span.len => Some(file),
                _ => None,
            }
        } else {
            None
        };
        let fd = if let Some(file) = external {
            ensure!(
                !originals.contains(&recheck_storage::stamp(file)?.identity()),
                if single { "Elige una copia distinta del archivo de destino." }
                else { "Elige una carpeta de origen separada de la carpeta de esta transferencia." }
            );
            contributors.push(span);
            Some(file)
        } else if span.padding {
            None
        } else {
            local.get(span)?
        };
        if !hash_span(
            span,
            fd,
            buffer,
            &mut digest,
            external.is_some().then_some(&mut held),
            control,
        )
        .await?
        {
            return Ok(0);
        }
    }
    if contributors.is_empty() || !matches(digest) {
        return Ok(0);
    }
    held.rewind()?;
    let mut written = 0;
    for span in contributors {
        control.checkpoint().await?;
        donor.ensure_current()?;
        let output = local
            .root
            .write_manifest(span.name, span.original.as_ref())?;
        let mut pos = 0;
        while pos < span.len {
            if let Some(before) = control
                .checkpoint_with(|| recheck_storage::stamp(&output))
                .await?
            {
                // The directory or its entry could have been replaced while
                // the verified bytes and the output descriptor were parked.
                donor.ensure_current()?;
                let current = local
                    .root
                    .read_manifest(span.name)?
                    .context("El archivo del disco ha cambiado.")?;
                ensure!(
                    recheck_storage::stamp(&current)? == before,
                    "El archivo del disco ha cambiado."
                );
            }
            let n = (span.len - pos).min(buffer.len() as u64) as usize;
            held.read_exact(&mut buffer[..n])?;
            output.pwrite_all(span.offset + pos, &buffer[..n])?;
            pos += n as u64;
        }
        written += pos;
    }
    local.last = None;
    Ok(written)
}
