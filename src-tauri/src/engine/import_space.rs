use std::{io::ErrorKind, path::{Path, PathBuf}, sync::Arc};

use super::{Engine, Session, recheck_storage::{Root, available_at_root, pin_root_identity}, resume_space::ActiveDownloads};
use crate::imports::{DownloadLayout, StorageDemand};

mod allocation;
pub(super) use allocation::{reusable_bytes, sparse_files};

pub(crate) fn volume_space(path: &Path) -> Option<(u64, u64)> {
    for ancestor in path.ancestors() {
        match fs2::statvfs(ancestor) {
            Ok(stats) if stats.total_space() > 0 => {
                return Some((stats.available_space(), stats.total_space()));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            _ => break,
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Destination {
    Folder { free: u64, active: u64, possible: u64, sparse: bool },
    Pending,
    Unavailable,
}

/// The editor and the final admission check use the same calculation. Keep the
/// measured capacity separate from the outstanding work on this volume.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ImportSpace {
    Ready,
    Fits { free: u64, active: u64 },
    Checking,
    Pending,
    Unavailable,
    Short { free: u64, active: u64, missing: u64, partial: bool },
    MayReuse { free: u64, active: u64 },
}

impl ImportSpace {
    pub(crate) fn assess(destination: Option<Destination>, selected: u64, checking: bool) -> Self {
        let (free, active, possible) = match destination {
            Some(Destination::Unavailable) => return Self::Unavailable,
            Some(Destination::Pending) => return Self::Pending,
            Some(Destination::Folder { free, active, possible, .. }) => (free, active, possible),
            None if checking => return Self::Checking,
            None => return Self::Ready,
        };
        let available = free.saturating_sub(active);
        if selected <= available {
            return Self::Fits { free, active };
        }
        let deficit = selected - available;
        if possible >= deficit && active <= free {
            return Self::MayReuse { free, active };
        }
        // A drive may already be short before this selection. Subtract the
        // existing files only from the import, never from its siblings.
        Self::Short {
            free, active, partial: possible > 0,
            missing: deficit.saturating_sub(possible).saturating_add(active.saturating_sub(free)),
        }
    }
}

impl Engine {
    /// Called from the file chooser's blocking worker. A discarded editor
    /// cancels both the sibling scan and the optional reuse check.
    pub(crate) fn inspect_import_space(
        &self, path: &Path, factory: Option<&Path>, layout: &DownloadLayout,
        demand: &StorageDemand, cancelled: &dyn Fn() -> bool,
    ) -> Option<Destination> {
        Destination::measure(&self.session, path, factory, layout, demand, cancelled)
    }
}

impl Destination {
    // The hash directory may be created on import. An object already at that
    // path must be an ordinary directory, even when adding a paused transfer.
    fn directory_exists(path: &Path, factory: Option<&Path>) -> Result<bool, Self> {
        let parent = path.parent().ok_or(Self::Unavailable)?;
        match std::fs::metadata(parent) {
            Ok(meta) if meta.is_dir() => {}
            Err(error) if error.kind() == ErrorKind::NotFound && Some(parent) == factory => {}
            _ => return Err(Self::Unavailable),
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && super::reject_existing_link(path).is_ok() => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            _ => Err(Self::Unavailable),
        }
    }

    #[cfg(test)]
    pub(crate) fn inspect(
        path: &Path, factory: Option<&Path>, layout: &DownloadLayout,
        demand: &StorageDemand, cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        Self::probe(path, factory, layout, demand, &cancelled, |_| Some(0))
    }

    fn measure(
        session: &Arc<Session>, path: &Path, factory: Option<&Path>, layout: &DownloadLayout,
        demand: &StorageDemand, cancelled: &dyn Fn() -> bool,
    ) -> Option<Self> {
        Self::probe(path, factory, layout, demand, cancelled, |volume| {
            ActiveDownloads::running(session).measure_now(session, volume, cancelled)
        })
    }

    fn probe(
        path: &Path, factory: Option<&Path>, layout: &DownloadLayout, demand: &StorageDemand,
        cancelled: &dyn Fn() -> bool, outstanding: impl FnOnce(u64) -> Option<u64>,
    ) -> Option<Self> {
        if cancelled() { return None; }
        let exists = match Self::directory_exists(path, factory) {
            Ok(exists) => exists,
            Err(unavailable) => return Some(unavailable),
        };
        // Only the built-in Downloads directory may itself be absent. Never
        // substitute the system drive for an offline user-selected volume.
        let storage_path = || {
            if exists { return Some(path.to_owned()); }
            let parent = path.parent()?;
            let mut root = parent;
            if Some(parent) == factory {
                while std::fs::metadata(root).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
                    root = root.parent()?;
                }
            }
            // Match root_for_add for redirected user folders without following
            // a link at the hash directory itself.
            crate::folders::existing_root(root).ok()
        };
        let Some(anchor) = storage_path() else { return Some(Self::Unavailable) };
        let Some((id, _guard)) = pin_root_identity(&anchor) else { return Some(Self::Unavailable) };
        let sparse = sparse_files(&anchor);
        let required = demand.required(sparse);
        // Measure remaining writes before free space. A piece written between
        // these reads may postpone admission, never give it extra capacity.
        let active = outstanding(id.0);
        if cancelled() { return None; }
        let Some(active) = active else { return Some(Self::Pending) };
        let Some((observed, free)) = available_at_root(&anchor) else { return Some(Self::Unavailable) };
        if observed != id { return Some(Self::Unavailable); }
        let shortage = required.saturating_sub(free.saturating_sub(active));
        let possible = if exists && shortage > 0 {
            let Ok(root) = Root::at(path) else {
                return Some(Self::Unavailable);
            };
            if root.identity() != id { return Some(Self::Unavailable); }
            possible_bytes(&root, layout, demand, shortage, sparse, cancelled)?
        } else {
            0
        };
        if cancelled() { return None; }
        if Self::directory_exists(path, factory) != Ok(exists)
            || storage_path().as_deref() != Some(anchor.as_path())
            || super::recheck_storage::directory_identity(&anchor).ok() != Some(id)
        {
            return Some(Self::Unavailable);
        }
        Some(Self::Folder { free, active, possible, sparse })
    }
}

fn possible_bytes(
    root: &Root,
    layout: &DownloadLayout,
    demand: &StorageDemand,
    needed: u64,
    sparse: bool,
    cancelled: impl Fn() -> bool,
) -> Option<u64> {
    let mut bytes = 0u64;
    for file in layout.covered_files(demand) {
        if cancelled() {
            return None;
        }
        // Allocated storage may still contain unrelated data. Only the engine verifies pieces.
        if let Ok(Some(handle)) = root.read_manifest(&file.path)
            && let Ok(reusable) = reusable_bytes(&handle, &file, sparse, needed - bytes, &cancelled)
        {
            bytes += reusable;
            if bytes >= needed {
                break;
            }
        }
    }
    (!cancelled()).then_some(bytes)
}

pub(crate) struct ImportApproval {
    pub layout: Arc<DownloadLayout>,
    pub demand: Arc<StorageDemand>,
    pub allow_reuse: bool,
    pub paused_for_space: bool,
}

impl ImportApproval {
    pub(super) async fn recheck(
        self, session: Arc<Session>, path: PathBuf, paused: bool,
    ) -> anyhow::Result<Option<Destination>> {
        Ok(tokio::task::spawn_blocking(move || {
            if paused {
                return Destination::directory_exists(&path, None).err();
            }
            let measurement = Destination::measure(&session, &path, None, &self.layout, &self.demand, &|| false)
                .unwrap_or(Destination::Unavailable);
            (!self.accepts(measurement)).then_some(measurement)
        }).await?)
    }

    fn accepts(&self, measurement: Destination) -> bool {
        let Destination::Folder { sparse, .. } = measurement else { return false };
        match ImportSpace::assess(Some(measurement), self.demand.required(sparse), false) {
            ImportSpace::Fits { .. } => true,
            ImportSpace::MayReuse { .. } => self.allow_reuse,
            _ => false,
        }
    }
}

/// A successful review may be followed by a long wait in a full queue. Give
/// the scheduler the identity of the actual hash directory, never the parent.
/// This runs only on confirmation and only after the full budget check.
pub(super) async fn pin_queued_import(path: PathBuf) -> anyhow::Result<Option<((u64, u64), std::fs::File)>> {
    Ok(tokio::task::spawn_blocking(move || {
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
        pin_root_identity(&path)
    }).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, ImportAttempt};
    use std::{collections::BTreeMap, fs};

    const METADATA: &[u8] = b"d4:infod6:lengthi9e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";

    fn approval() -> ImportApproval {
        let preview = crate::imports::preview(METADATA).unwrap();
        let demand = Arc::new(preview.layout.demand(&[0].into()));
        ImportApproval { layout: Arc::new(preview.layout), demand, allow_reuse: false, paused_for_space: false }
    }

    #[test]
    fn a_shared_drive_charges_the_unwritten_bytes_once_in_both_reviews() {
        let mut review = approval();
        let sample = |free, active, possible| Destination::Folder { free, active, possible, sparse: true };
        let estimate = |free, active, possible| ImportSpace::assess(Some(sample(free, active, possible)), 9, false);
        assert!(review.accepts(sample(18, 9, 0)));
        assert!(!review.accepts(sample(17, 9, 0)));
        assert_eq!(estimate(12, 9, 0), ImportSpace::Short { free: 12, active: 9, missing: 6, partial: false });
        assert_eq!(estimate(12, 9, 2), ImportSpace::Short { free: 12, active: 9, missing: 4, partial: true });
        assert_eq!(estimate(2, 9, 4), ImportSpace::Short { free: 2, active: 9, missing: 12, partial: true });
        assert_eq!(estimate(2, 9, 9), ImportSpace::Short { free: 2, active: 9, missing: 7, partial: true });
        assert_eq!(estimate(u64::MAX, u64::MAX, 0), ImportSpace::Short {
            free: u64::MAX, active: u64::MAX, missing: 9, partial: false,
        });
        assert_eq!(estimate(12, 9, 6), ImportSpace::MayReuse { free: 12, active: 9 });
        assert!(!review.accepts(sample(12, 9, 6)));
        review.allow_reuse = true;
        assert!(review.accepts(sample(12, 9, 6)));
        assert!(!review.accepts(sample(12, 10, 6)));
        assert!(!review.accepts(Destination::Pending));
        assert!(!review.accepts(Destination::Unavailable));
    }

    #[test]
    fn preview_uses_the_real_volume_and_ignores_stale_or_unfinished_reads() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (volume, _) = super::super::recheck_storage::directory_identity(dir.path())?;
        let factory = dir.path().join("missing").join("downloads");
        let target = factory.join("new");
        let review = approval();
        let probe = |read: &dyn Fn(u64) -> Option<u64>| {
            Destination::probe(&target, Some(&factory), &review.layout, &review.demand, &|| false, read)
        };
        assert_eq!(probe(&|v| { assert_eq!(v, volume); None }), Some(Destination::Pending));
        assert!(matches!(probe(&|_| Some(19)), Some(Destination::Folder { active: 19, .. })));
        assert!(!factory.exists(), "preview must not materialize the destination");
        assert_eq!(Destination::probe(&target, Some(&factory), &review.layout, &review.demand,
            &|| true, |_| panic!("cancelled scan")), None);
        fs::create_dir_all(&factory)?;
        // A different object arrived during the sibling scan. Do not approve
        // it using the parent's free space, or overwrite the new content.
        assert_eq!(probe(&|_| {
            fs::write(&target, b"someone else's data").unwrap();
            Some(0)
        }), Some(Destination::Unavailable));
        assert_eq!(fs::read(&target)?, b"someone else's data");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn import_preview_tracks_a_live_download_in_another_folder_and_drops_it_on_pause() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let engine = Engine::with_options(root.join("downloads"), root.join("session"),
            crate::engine::tests::offline_options(), &Default::default()).await?;
        let folder = root.join("other");
        fs::create_dir(&folder)?;
        let target = folder.join("new");
        let review = approval();
        let sample = || engine.inspect_import_space(&target, None, &review.layout, &review.demand, &|| false);
        assert!(matches!(sample(), Some(Destination::Folder { active: 0, .. })));
        let mut data = METADATA.to_vec();
        data.truncate(data.len() - 2);
        data.extend_from_slice(b"7:privatei1eee");
        let ImportAttempt::Added(torrent) = engine.import_reviewed(data, None, vec![], false, None,
            BTreeMap::new(), Some(approval())).await? else { panic!("first import") };
        let handle = engine.handle(torrent.id)?;
        handle.wait_until_initialized().await?;
        assert!(handle.live().is_some());
        let allocated = if sparse_files(handle.output_folder()) { 0 } else {
            fs::metadata(handle.output_folder().join("clip.mkv")).map_or(0, |m| m.len())
        };
        assert!(matches!(sample(), Some(Destination::Folder { active, .. }) if active == 9 - allocated));
        engine.pause_confirmed(torrent.id, &handle.info_hash().as_string()).await?;
        assert!(matches!(sample(), Some(Destination::Folder { active: 0, .. })));
        assert!(!target.exists());
        engine.stop().await;
        Ok(())
    }

    #[test]
    fn only_matching_regular_files_can_cover_a_shortfall() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = Root::at(temp.path())?;
        let mut review = approval();
        let clip = temp.path().join("clip.mkv");
        let possible = || possible_bytes(&root, &review.layout, &review.demand, 9, true, || false).unwrap();
        fs::write(temp.path().join("notes.txt"), b"unrelated existing files")?;
        assert_eq!(possible(), 0);
        fs::create_dir(&clip)?;
        assert_eq!(possible(), 0);
        fs::remove_dir(&clip)?;
        fs::write(&clip, b"123")?;
        assert_eq!(possible(), 3);
        fs::write(&clip, b"123456789 and spare bytes")?;
        assert_eq!(possible(), 9);
        let alias = temp.path().join("unrelated-alias.txt");
        fs::hard_link(&clip, &alias)?;
        assert_eq!(possible(), 0);
        assert_eq!(possible_bytes(&root, &review.layout, &review.demand, 9, true, || true), None);

        let fit = Destination::Folder { free: 9, active: 0, possible: 0, sparse: true };
        let matching = Destination::Folder { free: 2, active: 0, possible: 7, sparse: true };
        let incomplete = Destination::Folder { free: 2, active: 0, possible: 6, sparse: true };
        assert!(review.accepts(fit));
        assert!(!review.accepts(matching));
        review.allow_reuse = true;
        assert!(review.accepts(matching));
        assert!(!review.accepts(incomplete));
        assert!(!review.accepts(Destination::Unavailable));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn changed_destination_returns_to_review_before_the_transfer_starts() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("downloads");
        fs::create_dir(&base)?;
        let engine = Engine::new(base.clone(), temp.path().join("session"), false).await?;
        let hash = crate::imports::preview(METADATA).unwrap().hash;
        let target = base.join(&hash);
        let review = approval();
        let measured = Destination::inspect(&target, Some(&base), &review.layout, &review.demand, || false).unwrap();
        assert!(review.accepts(measured));
        let disconnected = temp.path().join("missing-volume");
        assert!(matches!(
            engine.import_reviewed(METADATA.to_vec(), Some(disconnected.clone()), vec![],
                false, None, BTreeMap::new(), Some(approval())).await?,
            ImportAttempt::ReviewSpace(Destination::Unavailable)
        ));
        assert!(!disconnected.exists());
        fs::write(&target, b"unrelated file")?;
        let submit = |paused, review| engine.import_reviewed(METADATA.to_vec(), Some(base.clone()), vec![],
            paused, None, BTreeMap::new(), Some(review));
        for (paused, held) in [(false, false), (true, false), (true, true)] {
            let review = ImportApproval { paused_for_space: held, ..approval() };
            assert!(matches!(submit(paused, review).await?, ImportAttempt::ReviewSpace(Destination::Unavailable)));
            assert!(engine.list().is_empty());
            assert_eq!(fs::read(&target)?, b"unrelated file");
        }
        fs::remove_file(target)?;
        assert!(matches!(submit(false, review).await?, ImportAttempt::Added(result) if result.created));
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_paused_review_accepts_an_oversized_selection_without_creating_the_output() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("session"), false).await?;
        let target = temp.path().join("new-download");
        let length = fs2::total_space(temp.path())? + 1;
        let piece = 1u64 << 30;
        let table = 20 * length.div_ceil(piece) as usize;
        let mut metadata = format!("d4:infod6:lengthi{length}e4:name8:clip.mkv12:piece lengthi{piece}e6:pieces{table}:").into_bytes();
        metadata.resize(metadata.len() + table, 0);
        metadata.extend_from_slice(b"ee");
        let layout = Arc::new(crate::imports::preview(&metadata).map_err(anyhow::Error::msg)?.layout);
        let demand = Arc::new(layout.demand(&[0].into()));
        let review = |held| ImportApproval {
            layout: layout.clone(), demand: demand.clone(), allow_reuse: false, paused_for_space: held,
        };
        assert!(matches!(review(false).recheck(engine.session.clone(), target.clone(), false).await?,
            Some(Destination::Folder { free, .. }) if free < length));
        for held in [false, true] {
            assert_eq!(review(held).recheck(engine.session.clone(), target.clone(), true).await?, None);
        }
        assert!(!target.exists());
        engine.stop().await;
        Ok(())
    }

    #[test]
    fn volume_allocation_changes_both_the_space_decision_and_reuse_estimate() -> anyhow::Result<()> {
        let mut bytes = b"d4:infod5:filesld6:lengthi63e4:pathl5:a.bineed6:lengthi1e4:pathl5:b.bineee4:name5:Atlas12:piece lengthi16e6:pieces80:".to_vec();
        bytes.extend([0; 80]);
        bytes.extend_from_slice(b"ee");
        let preview = crate::imports::preview(&bytes).unwrap();
        let demand = Arc::new(preview.layout.demand(&[1].into()));
        let mut review = ImportApproval { layout: Arc::new(preview.layout), demand, allow_reuse: false, paused_for_space: false };
        let temp = tempfile::tempdir()?;
        fs::write(temp.path().join("a.bin"), [0; 32])?;
        let root = Root::at(temp.path())?;

        let measure = |sparse| {
            let possible = possible_bytes(&root, &review.layout, &review.demand, 32, sparse, || false).unwrap();
            Destination::Folder { free: 32, active: 0, possible, sparse }
        };
        let sparse = measure(true);
        let dense = measure(false);
        assert!(review.accepts(sparse));
        assert!(!review.accepts(dense));
        review.allow_reuse = true;
        assert!(review.accepts(dense));
        Ok(())
    }
}
