//! Read access to the exact inventory reviewed in Create torrent.
//! Paths always come from the local plan, never from a peer or the output folder.
use super::{Entry, MAX_PIECE, MIN_PIECE, Plan, hidden, stamp};
use anyhow::{Context, Result, bail, ensure};
use buffers::ByteBufOwned;
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage, filesystem::OurFileExt},
};
use librqbit_core::torrent_metainfo::ValidatedTorrentMetaV1Info;
use sha1w::{ISha1, Sha1};
use std::{
    fs::File,
    path::Path,
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
};

const CHANGED: &str = "El contenido cambió. Vuelve a elegir el origen.";

pub(crate) fn seed_storage_monitored(plan: Arc<Plan>, fault: Arc<AtomicBool>) -> BoxStorageFactory {
    Factory { plan, fault }.boxed()
}

#[derive(Clone)]
struct Factory {
    plan: Arc<Plan>,
    fault: Arc<AtomicBool>,
}

impl StorageFactory for Factory {
    type Storage = Originals;

    fn create(&self, _: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<Originals> {
        self.bind(&meta.info)
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl Factory {
    fn bind(&self, info: &ValidatedTorrentMetaV1Info<ByteBufOwned>) -> Result<Originals> {
        ensure!(!self.fault.load(Ordering::Acquire), CHANGED);
        let reader = Reader::new(self.plan.clone(), info).inspect_err(|_| {
            self.fault.store(true, Ordering::Release);
        })?;
        Ok(Originals {
            reader: Mutex::new(Some(reader)),
            fault: self.fault.clone(),
        })
    }
}

struct Reader {
    plan: Arc<Plan>,
    offsets: Vec<u64>,
    hashes: ByteBufOwned,
    piece_length: u64,
    serving: bool,
    cached_index: Option<u64>,
    piece: Vec<u8>,
}

impl Reader {
    fn new(plan: Arc<Plan>, info: &ValidatedTorrentMetaV1Info<ByteBufOwned>) -> Result<Self> {
        let raw = info.info();
        ensure!(
            raw.name.as_ref().map(AsRef::as_ref) == Some(plan.name.as_bytes())
                && raw.files.is_some() == plan.directory
                && (MIN_PIECE..=MAX_PIECE).contains(&raw.piece_length)
                && raw.piece_length.is_power_of_two()
                && info.lengths().total_length() == plan.total
                && raw.pieces.0.len() == info.lengths().total_pieces() as usize * 20,
            CHANGED
        );
        let mut offsets = Vec::with_capacity(plan.entries.len());
        let mut files = info.iter_file_details_ext();
        for entry in &plan.entries {
            let file = files.next().context(CHANGED)?;
            let attrs = file.details.attrs();
            ensure!(
                !attrs.padding && !attrs.hidden && !attrs.symlink && file.details.symlink_path.is_none()
                    && file.details.len == entry.before.len()
                    && file.details.filename.iter_components_bytes().eq(entry.path.split('/').map(str::as_bytes)),
                CHANGED
            );
            offsets.push(file.offset);
        }
        ensure!(files.next().is_none(), CHANGED);
        Ok(Self {
            plan, offsets, hashes: raw.pieces.clone(), piece_length: u64::from(raw.piece_length),
            serving: false, cached_index: None, piece: Vec::new(),
        })
    }

    fn read(&mut self, id: usize, offset: u64, mut buf: &mut [u8]) -> Result<()> {
        let entry = self.plan.entries.get(id).context(CHANGED)?;
        ensure!(offset.checked_add(buf.len() as u64).is_some_and(|end| end <= entry.before.len()), CHANGED);
        if !self.serving {
            // librqbit already hashes a complete piece during the mandatory first check.
            return read_original(&self.plan, entry, offset, buf);
        }
        let mut pos = self.offsets[id] + offset;
        open(&self.plan, entry)?;
        while !buf.is_empty() {
            let index = pos / self.piece_length;
            if self.cached_index != Some(index) {
                self.load_piece(index)?;
            }
            let bytes = &self.piece[(pos % self.piece_length) as usize..];
            let n = buf.len().min(bytes.len());
            buf[..n].copy_from_slice(&bytes[..n]);
            buf = &mut buf[n..];
            pos += n as u64;
        }
        open(&self.plan, &self.plan.entries[id]).map(drop)
    }

    // An upload request usually asks for only 16 KiB. Verify the whole piece,
    // including neighbouring files, before returning any of it. Keep one
    // piece per source, independent of file sizes and number of peers.
    fn load_piece(&mut self, index: u64) -> Result<()> {
        let mut pos = index * self.piece_length;
        let len = self.piece_length.min(self.plan.total - pos) as usize;
        self.cached_index = None;
        self.piece.resize(len, 0);
        let mut rest = &mut self.piece[..];
        let first = self.offsets.partition_point(|&start| start <= pos) - 1;
        for i in first..self.offsets.len() {
            let entry = &self.plan.entries[i];
            let offset = pos - self.offsets[i];
            let n = (entry.before.len() - offset).min(rest.len() as u64) as usize;
            if n > 0 {
                read_original(&self.plan, entry, offset, &mut rest[..n])?;
                rest = &mut rest[n..];
                pos += n as u64;
            }
            if rest.is_empty() { break; }
        }
        ensure!(rest.is_empty(), CHANGED);
        let mut digest = Sha1::new();
        digest.update(&self.piece);
        let start = index as usize * 20;
        ensure!(self.hashes.0[start..start + 20] == digest.finish(), CHANGED);
        self.cached_index = Some(index);
        Ok(())
    }
}

fn open(plan: &Plan, entry: &Entry) -> Result<File> {
    let file = plan.root.read_manifest(Path::new(&entry.path))?.context(CHANGED)?;
    ensure!(!hidden(&file.metadata()?) && stamp(&file)? == entry.before, CHANGED);
    Ok(file)
}

fn read_original(plan: &Plan, entry: &Entry, offset: u64, buf: &mut [u8]) -> Result<()> {
    let file = open(plan, entry)?;
    file.pread_exact(offset, buf)?;
    ensure!(stamp(&file)? == entry.before, CHANGED);
    // Also catch a rename while the original descriptor remained readable.
    open(plan, entry).map(drop)
}

struct Originals {
    reader: Mutex<Option<Reader>>,
    fault: Arc<AtomicBool>,
}

impl Originals {
    fn checked(&self, operation: impl FnOnce(&mut Reader) -> Result<()>) -> Result<()> {
        let mut guard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let reader = guard.as_mut().context(CHANGED)?;
        ensure!(!self.fault.load(Ordering::Acquire), CHANGED);
        operation(reader).map_err(|_| {
            self.fault.store(true, Ordering::Release);
            anyhow::anyhow!(CHANGED)
        })
    }

    fn deny(&self) -> Result<()> {
        self.fault.store(true, Ordering::Release);
        bail!(CHANGED)
    }
}

impl TorrentStorage for Originals {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        // Called under the session membership lock. Individual files are
        // opened by the cancellable initial check after that lock is free.
        self.checked(|reader| reader.plan.root.ensure_current())
    }

    fn requires_full_piece_check(&self) -> bool { true }

    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.checked(|reader| reader.read(id, offset, buf)).inspect_err(|_| buf.fill(0))
    }

    fn ensure_file_length(&self, id: usize, length: u64) -> Result<()> {
        self.checked(|reader| {
            let entry = reader.plan.entries.get(id).context(CHANGED)?;
            ensure!(entry.before.len() == length, CHANGED);
            open(&reader.plan, entry).map(drop)
        })
    }

    fn pwrite_all(&self, _: usize, _: u64, _: &[u8]) -> Result<()> { self.deny() }
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> { self.deny() }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> { self.deny() }

    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        // Initializing -> paused hands the checked store to the peer path.
        // Every subsequent pause must invalidate the old handle as well.
        let mut reader = self.reader.lock().unwrap_or_else(|e| e.into_inner()).take().context(CHANGED)?;
        ensure!(!self.fault.load(Ordering::Acquire), CHANGED);
        reader.serving = true;
        Ok(Box::new(Self {
            reader: Mutex::new(Some(reader)),
            fault: self.fault.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{build, scan};
    use librqbit_core::torrent_metainfo::TorrentMetaV1Owned;
    use std::{fs, io::IoSlice};

    fn fixture(path: &Path) -> (Factory, TorrentMetaV1Owned) {
        let cancel = AtomicBool::new(false);
        let plan = Arc::new(scan(path, &cancel, |_| {}).unwrap());
        let bytes = build(&plan, Some(MIN_PIECE), false, &[], &cancel, |_| {}).unwrap();
        let meta = bencode::from_bytes(&bytes).unwrap();
        (Factory { plan, fault: Arc::default() }, meta)
    }

    fn bind(factory: &Factory, meta: TorrentMetaV1Owned) -> Originals {
        factory.bind(&meta.info.data.validate().unwrap()).unwrap()
    }

    #[test]
    fn handoff_checks_cross_file_pieces_and_rejects_replacement_even_on_cache_hit() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("Album");
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("c")).unwrap();
        fs::write(dir.join("a/song"), b"one").unwrap();
        fs::write(dir.join("b"), []).unwrap();
        let path = dir.join("c/song");
        let data: Vec<_> = (0..MIN_PIECE + 13).map(|n| n as u8).collect();
        fs::write(&path, &data).unwrap();
        let (factory, meta) = fixture(&dir);
        let initial = bind(&factory, meta);
        assert!(initial.requires_full_piece_check());
        let mut buf = vec![0; data.len()];
        initial.pread_exact(2, 0, &mut buf).unwrap();
        assert_eq!(buf, data);
        let live = initial.take().unwrap();
        assert!(initial.pread_exact(2, 0, &mut buf).is_err());
        assert!(!factory.fault.load(Ordering::Acquire));
        live.pread_exact(1, 0, &mut []).unwrap();
        live.pread_exact(2, 0, &mut buf).unwrap();
        assert_eq!(buf, data);
        let resumed = live.take().unwrap();
        let mut tail = [0; 13];
        resumed.pread_exact(2, MIN_PIECE.into(), &mut tail).unwrap();
        assert_eq!(tail, data[MIN_PIECE as usize..]);

        fs::rename(&path, temp.path().join("old")).unwrap();
        fs::write(&path, &data).unwrap();
        let error = resumed.pread_exact(2, MIN_PIECE.into(), &mut tail).unwrap_err();
        assert_eq!(error.to_string(), CHANGED);
        assert_eq!(tail, [0; 13]);
        assert!(factory.fault.load(Ordering::Acquire));
        assert!(resumed.pread_exact(0, 0, &mut [0; 3]).is_err());
    }

    #[test]
    fn initialization_checks_empty_files_even_though_they_have_no_pieces() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("Album");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("a"), b"one").unwrap();
        fs::write(dir.join("empty"), []).unwrap();
        let (factory, meta) = fixture(&dir);
        fs::remove_file(dir.join("empty")).unwrap();
        let initial = bind(&factory, meta);
        assert!(initial.pread_exact(1, 0, &mut []).is_err());
        assert!(factory.fault.load(Ordering::Acquire));
        assert!(initial.take().is_err());
    }

    #[test]
    fn metadata_must_describe_the_reviewed_inventory_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("Album");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("a"), b"one").unwrap();
        fs::write(dir.join("b"), b"two").unwrap();
        for change in 0..4 {
            let (factory, mut meta) = fixture(&dir);
            let info = &mut meta.info.data;
            let files = info.files.as_mut().unwrap();
            match change {
                0 => info.name = Some(ByteBufOwned(b"other".to_vec().into())),
                1 => files.swap(0, 1),
                2 => files[0].path[0] = ByteBufOwned(b"..".to_vec().into()),
                _ => {
                    files[0].length += 1;
                    files[1].length -= 1;
                }
            }
            if let Ok(validated) = meta.info.data.validate() {
                assert!(factory.bind(&validated).is_err());
                assert!(factory.fault.load(Ordering::Acquire));
            }
        }
    }

    #[test]
    fn a_bad_second_digest_erases_the_whole_upload_buffer() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clip");
        fs::write(&path, vec![42; MIN_PIECE as usize + 1]).unwrap();
        let (factory, mut meta) = fixture(&path);
        let mut hashes = meta.info.data.pieces.0.to_vec();
        hashes[20] ^= 1;
        meta.info.data.pieces.0 = hashes.into();
        let live = bind(&factory, meta).take().unwrap();
        let mut buf = [255; 2];
        assert!(live.pread_exact(0, (MIN_PIECE - 1).into(), &mut buf).is_err());
        assert_eq!(buf, [0, 0]);
        assert!(factory.fault.load(Ordering::Acquire));
    }

    #[test]
    fn storage_never_writes_resizes_or_deletes_originals() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clip");
        let empty = temp.path().join("empty");
        fs::write(&path, b"one").unwrap();
        fs::create_dir(&empty).unwrap();
        let (factory, meta) = fixture(&path);
        let initial = bind(&factory, meta);
        initial.ensure_file_length(0, 3).unwrap();
        assert!(initial.ensure_file_length(0, 0).is_err());
        assert!(initial.pwrite_all(0, 0, b"two").is_err());
        let slices = [IoSlice::new(b"t"), IoSlice::new(b"wo")];
        assert!(initial.pwrite_all_vectored(0, 0, slices).is_err());
        assert!(initial.remove_file(0, &path).is_err());
        assert!(initial.remove_directory_if_empty(&empty).is_err());
        assert_eq!(fs::read(path).unwrap(), b"one");
        assert!(empty.is_dir());
    }

    #[test]
    fn reads_cannot_cross_a_file_boundary_or_overflow() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clip");
        fs::write(&path, b"one").unwrap();
        for (id, offset) in [(0, 2), (0, u64::MAX), (usize::MAX, 0)] {
            let (factory, meta) = fixture(&path);
            let live = bind(&factory, meta).take().unwrap();
            let mut buf = [255; 2];
            assert!(live.pread_exact(id, offset, &mut buf).is_err());
            assert_eq!(buf, [0, 0]);
            assert!(factory.fault.load(Ordering::Acquire));
        }
    }
}
