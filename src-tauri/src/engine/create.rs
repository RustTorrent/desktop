//! Read-only creation of v1 torrent metadata. Scanning and hashing run on a
//! blocking worker. Neither operation adds a transfer or contacts a tracker.
use super::{
    MAX_TORRENT_BYTES, check_component,
    recheck_storage::{Root, Stamp, stamp},
};
use serde::Serialize;
use sha1w::{ISha1, Sha1};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use url::Url;

mod seed_storage;
pub(crate) use seed_storage::seed_storage_monitored;
#[cfg(test)]
pub(crate) fn seed_storage(plan: std::sync::Arc<Plan>) -> librqbit::storage::BoxStorageFactory {
    seed_storage_monitored(plan, std::sync::Arc::default())
}
mod walk;
#[cfg(test)]
mod tests;

const MIN_PIECE: u32 = 16 * 1024;
const MAX_PIECE: u32 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Cancelled,
    Read,
    Changed,
    UnsafePath,
    Empty,
    TooLarge,
    InvalidPieceLength,
    InvalidTrackers,
    MissingTracker,
    Encode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub files: usize,
    pub bytes: u64,
}

#[derive(PartialEq)]
struct Entry {
    path: String,
    before: Stamp,
}

pub(crate) struct Plan {
    pub source: PathBuf,
    pub name: String,
    pub total: u64,
    pub skipped: usize,
    pub directory: bool,
    root: Root,
    entries: Vec<Entry>,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("files", &self.entries.len())
            .field("bytes", &self.total)
            .finish_non_exhaustive()
    }
}

impl Plan {
    pub fn file(&self, index: usize) -> (&str, u64) {
        let entry = &self.entries[index];
        (&entry.path, entry.before.len())
    }

    pub fn files(&self) -> impl ExactSizeIterator<Item = (&str, u64)> {
        self.entries.iter().map(|e| (e.path.as_str(), e.before.len()))
    }

    pub fn piece_length(&self) -> u32 {
        // Keep a typical torrent near 2,048 pieces while leaving small files
        // responsive to seeks and capping the cost of one piece check.
        let mut size = MIN_PIECE;
        while size < MAX_PIECE && self.total > 2048 * u64::from(size) {
            size *= 2;
        }
        size
    }
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
}

fn safe_name(name: &std::ffi::OsStr) -> Result<&str, Error> {
    let s = name.to_str().ok_or(Error::UnsafePath)?;
    if s.starts_with('.') || s.chars().any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')) {
        return Err(Error::UnsafePath);
    }
    check_component(s).map_err(|_| Error::UnsafePath)?;
    Ok(s)
}

fn hidden(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (0x2 | 0x4) != 0 // HIDDEN or SYSTEM
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

pub(crate) fn scan(
    source: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Plan, Error> {
    checkpoint(cancel)?;
    if !source.is_absolute() || source.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Error::UnsafePath);
    }
    let name = safe_name(source.file_name().ok_or(Error::UnsafePath)?)?.to_owned();
    for part in source.ancestors().collect::<Vec<_>>().into_iter().rev() {
        super::reject_existing_link(part).map_err(|_| Error::UnsafePath)?;
    }
    let meta = fs::symlink_metadata(source).map_err(|_| Error::Read)?;
    if hidden(&meta) || !(meta.is_file() || meta.is_dir()) {
        return Err(Error::UnsafePath);
    }
    let directory = meta.is_dir();
    let anchor = if directory { source } else { source.parent().ok_or(Error::UnsafePath)? };
    let root = Root::at(anchor).map_err(|_| Error::Read)?;
    let mut entries = Vec::new();
    let mut state = Progress::default();
    let mut budget = MAX_TORRENT_BYTES;
    let mut add = |relative: &str| {
        checkpoint(cancel)?;
        // Bound memory during the walk, before building the bencoded file list.
        budget = budget.checked_sub(relative.len() + 20).ok_or(Error::TooLarge)?;
        let file = root.read_manifest(Path::new(relative))
            .map_err(|_| Error::Read)?.ok_or(Error::Changed)?;
        if hidden(&file.metadata().map_err(|_| Error::Read)?) {
            return Err(Error::Changed);
        }
        let before = stamp(&file).map_err(|_| Error::UnsafePath)?;
        state.bytes = state.bytes.checked_add(before.len()).ok_or(Error::TooLarge)?;
        state.files += 1;
        entries.push(Entry { path: relative.to_owned(), before });
        progress(state);
        checkpoint(cancel)
    };
    let skipped = if directory {
        walk::visit(source, cancel, &mut add)?
    } else {
        add(&name)?;
        0
    };
    if state.bytes == 0 {
        return Err(Error::Empty);
    }
    root.ensure_current().map_err(|_| Error::Changed)?;
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    checkpoint(cancel)?;
    Ok(Plan { source: source.to_owned(), name, total: state.bytes, skipped, directory, root, entries })
}

#[derive(Serialize)]
struct Metadata<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    announce: Option<&'a str>,
    #[serde(rename = "announce-list", skip_serializing_if = "Vec::is_empty")]
    tiers: Vec<&'a [Url]>,
    info: Info<'a>,
}

#[derive(Serialize)]
struct Info<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<FileInfo<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<u64>,
    name: &'a str,
    #[serde(rename = "piece length")]
    piece_length: u32,
    pieces: bencode::ByteBuf<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    private: Option<u8>,
}

#[derive(Serialize)]
struct FileInfo<'a> {
    length: u64,
    path: Vec<&'a str>,
}

pub(crate) fn build(
    plan: &Plan,
    piece_length: Option<u32>,
    private: bool,
    trackers: &[Url],
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Vec<u8>, Error> {
    checkpoint(cancel)?;
    let piece_length = piece_length.unwrap_or_else(|| plan.piece_length());
    if !(MIN_PIECE..=MAX_PIECE).contains(&piece_length) || !piece_length.is_power_of_two() {
        return Err(Error::InvalidPieceLength);
    }
    if private && trackers.is_empty() {
        return Err(Error::MissingTracker);
    }
    if trackers.len() > crate::trackers::MAX_TRACKERS
        || trackers.iter().any(|url| crate::trackers::import_url(url.as_str()).is_none())
    {
        return Err(Error::InvalidTrackers);
    }
    let count = plan.total.div_ceil(u64::from(piece_length));
    if count == 0 {
        return Err(Error::Empty);
    }
    if count > (MAX_TORRENT_BYTES / 20) as u64 {
        return Err(Error::TooLarge);
    }
    let table_size = count as usize * 20;
    let mut meta = Metadata {
        announce: trackers.first().map(Url::as_str),
        tiers: if trackers.len() > 1 { trackers.chunks(1).collect() } else { Vec::new() },
        info: Info {
            files: plan.directory.then(|| plan.files().map(|(path, length)| FileInfo {
                length, path: path.split('/').collect(),
            }).collect()),
            length: (!plan.directory).then_some(plan.total),
            name: &plan.name,
            piece_length,
            pieces: bencode::ByteBuf(&[]),
            private: private.then_some(1),
        },
    };
    // Measure the exact encoded headers before any potentially lengthy reads.
    let mut output = Vec::new();
    bencode::bencode_serialize_to_writer(&meta, &mut output).map_err(|_| Error::Encode)?;
    if output.len() + table_size + table_size.ilog10() as usize > MAX_TORRENT_BYTES {
        return Err(Error::TooLarge);
    }
    let mut pieces = Vec::with_capacity(table_size);
    let mut buffer = vec![0; 256 * 1024];
    let mut digest = Sha1::new();
    let mut room = piece_length as usize;
    let mut state = Progress::default();
    for entry in &plan.entries {
        checkpoint(cancel)?;
        let mut file = plan.root.read_manifest(Path::new(&entry.path))
            .map_err(|_| Error::Changed)?.ok_or(Error::Changed)?;
        if stamp(&file).map_err(|_| Error::Changed)? != entry.before {
            return Err(Error::Changed);
        }
        let mut left = entry.before.len();
        while left > 0 {
            checkpoint(cancel)?;
            let n = left.min(buffer.len().min(room) as u64) as usize;
            file.read_exact(&mut buffer[..n]).map_err(|e| {
                if e.kind() == std::io::ErrorKind::UnexpectedEof { Error::Changed } else { Error::Read }
            })?;
            digest.update(&buffer[..n]);
            room -= n;
            if room == 0 {
                pieces.extend_from_slice(&digest.finish());
                digest = Sha1::new();
                room = piece_length as usize;
            }
            left -= n as u64;
            state.bytes += n as u64;
            if left > 0 { progress(state); }
        }
        if stamp(&file).map_err(|_| Error::Changed)? != entry.before {
            return Err(Error::Changed);
        }
        state.files += 1;
        progress(state);
    }
    if room != piece_length as usize {
        pieces.extend_from_slice(&digest.finish());
    }
    // Re-enumerate after the last byte. Also catch additions, removed leaves
    // and replacements of files that were closed earlier in the same run.
    let now = scan(&plan.source, cancel, |_| {}).map_err(|e| match e {
        Error::Cancelled => e,
        _ => Error::Changed,
    })?;
    if !plan.root.same_root(&now.root) || plan.entries != now.entries
        || plan.name != now.name || plan.directory != now.directory || plan.total != now.total
    {
        return Err(Error::Changed);
    }
    meta.info.pieces = bencode::ByteBuf(&pieces);
    output.clear();
    bencode::bencode_serialize_to_writer(&meta, &mut output).map_err(|_| Error::Encode)?;
    if output.len() > MAX_TORRENT_BYTES || pieces.len() != table_size {
        return Err(Error::Encode);
    }
    checkpoint(cancel)?;
    Ok(output)
}

#[cfg(test)]
mod seed_tests;
