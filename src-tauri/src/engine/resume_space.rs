use super::{
    Engine, ManagedTorrent, Session, available_at_root, import_space::{reusable_bytes, sparse_files},
    recheck_storage::Root,
};
use crate::{
    i18n::{tf, tr},
    imports::{CoveredFile, DownloadLayout, StorageDemand},
};
use anyhow::Result;
use librqbit::{Api, api::TorrentIdOrHash};
use std::{fmt, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

pub(super) mod active;
mod admission;
mod claims;
mod wait;
pub(super) use admission::AdmissionReads;
pub(super) use claims::ActiveDownloads;
pub(super) use wait::{GuardedSpace, guarded_space};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResumeSpace {
    Checking,
    Unavailable,
    Fits { free: u64 },
    MayReuse { free: u64 },
    Short { free: u64, missing: u64 },
    /// Fits on its own, but would consume space needed by other transfers.
    Shared { free: u64, active: u64, missing: u64 },
}

impl ResumeSpace {
    pub(super) fn shared(free: u64, required: u64, active: Option<u64>) -> Option<Self> {
        if required == 0 { return None; }
        let Some(active) = active else { return Some(Self::Checking) };
        let missing = active.saturating_sub(free.saturating_sub(required));
        (missing > 0).then_some(Self::Shared { free, active, missing })
    }
}

#[derive(Debug)]
pub(crate) struct ResumeSpaceBlocked(pub ResumeSpace);

impl fmt::Display for ResumeSpaceBlocked {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ResumeSpace::Short { missing, .. } => out.write_str(&tf(
                "Faltan al menos {0} en la unidad de destino.",
                &[&crate::library_ui::format_bytes(missing)],
            )),
            ResumeSpace::Shared { .. } => out.write_str(tr("Otra descarga necesita el espacio disponible en esta unidad.")),
            ResumeSpace::Checking => out.write_str(tr("Espera a que termine la verificación de los archivos y vuelve a intentarlo.")),
            ResumeSpace::Unavailable => out.write_str(tr("No se puede usar esta carpeta. Comprueba la unidad o elige otro destino.")),
            ResumeSpace::Fits { free } | ResumeSpace::MayReuse { free } => out.write_str(&tf(
                "{0} libres en el destino", &[&crate::library_ui::format_bytes(free)],
            )),
        }
    }
}

impl std::error::Error for ResumeSpaceBlocked {}

impl Engine {
    /// Run on the inspector worker. The disk and bitfield are sampled at this instant.
    pub(crate) fn resume_space_status(
        &self, handle: &Arc<ManagedTorrent>, cancelled: &dyn Fn() -> bool,
    ) -> Result<ResumeSpace> {
        status(&self.session, handle, cancelled)
    }

    pub(super) async fn check_resume_space(&self, handle: &Arc<ManagedTorrent>) -> Result<()> {
        check_resume_space(&self.session, handle).await
    }

    /// Estimate the unsaved checkboxes of a space-held transfer on a blocking
    /// worker. Reading this view must not change the queue, peers or retry intent.
    pub(crate) fn preview_selection_space(
        &self, id: usize, hash: &str, folder: &Path, include: &[usize], skip: &[usize],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ResumeSpace> {
        self.preview_selection_space_at(id, hash, folder, include, skip, cancelled, available_at_root)
    }

    pub(super) fn preview_selection_space_at(
        &self, id: usize, hash: &str, folder: &Path, include: &[usize], skip: &[usize],
        cancelled: &dyn Fn() -> bool, read_free: impl FnOnce(&Path) -> Option<((u64, u64), u64)>,
    ) -> Result<ResumeSpace> {
        if cancelled() { return Ok(ResumeSpace::Checking); }
        let handle = self.checked_handle(id, hash)?;
        let revision = self.selection_revision();
        let generation = || handle.disk_full_write_incident().map(|(generation, _)| generation);
        let error_generation = generation();
        let held_import = handle.needs_space_review();
        if (!held_import && error_generation.is_none()) || handle.output_folder() != folder
            || self.folders.status(hash, folder).pending_path.is_some()
        {
            return Ok(ResumeSpace::Unavailable);
        }
        if matches!(handle.scheduling_state().0, librqbit::TorrentStatsState::Initializing { .. }) {
            return Ok(ResumeSpace::Checking);
        }
        let Ok(root) = Root::open(&handle) else { return Ok(ResumeSpace::Unavailable) };
        let directory = root.identity();
        if handle.shared().storage_folder_id().is_some_and(|original| original != directory) {
            return Ok(ResumeSpace::Unavailable);
        }
        let wanted = match super::edited_file_selection(&handle, include, skip)? {
            Some(files) => Some(files.into_iter().collect()),
            None => handle.only_files(),
        };
        let draft = Draft { wanted, error_generation };
        let claims = || if held_import { self.selection_claims(id, hash) } else { Some(Default::default()) };
        let Some(before) = claims() else { return Ok(ResumeSpace::Checking) };
        let automatic = before.approval.is_some();
        let active = before.running.measure_now(&self.session, directory.0, cancelled);
        let (sample, required) = measure(&self.session, &handle, cancelled, automatic, Some(draft), |path| {
            read_free(path).filter(|(observed, _)| *observed == directory).map(|(_, free)| free)
        })?;
        if cancelled() || self.selection_revision() != revision {
            return Ok(ResumeSpace::Checking);
        }
        if generation() != error_generation || handle.needs_space_review() != held_import
            || !self.checked_handle(id, hash).is_ok_and(|current| Arc::ptr_eq(&handle, &current))
            || self.folders.status(hash, folder).pending_path.is_some() || root.ensure_current().is_err()
        {
            return Ok(ResumeSpace::Unavailable);
        }
        // A detached picker can stay open while the queue changes. Discard
        // the reading if this approval or its prospective siblings changed.
        if !claims().is_some_and(|now| now.approval == before.approval && now.running.same_slots(&before.running)) {
            return Ok(ResumeSpace::Checking);
        }
        if let ResumeSpace::Fits { free } = sample {
            return Ok(ResumeSpace::shared(free, required, active).unwrap_or(sample));
        }
        Ok(sample)
    }
}

struct Draft {
    wanted: Option<Vec<usize>>,
    error_generation: Option<u64>,
}

pub(super) async fn check_resume_space(
    session: &Arc<Session>,
    handle: &Arc<ManagedTorrent>,
) -> Result<()> {
    let session = Arc::clone(session);
    let handle = Arc::clone(handle);
    match tokio::task::spawn_blocking(move || status(&session, &handle, &|| false)).await?? {
        ResumeSpace::Fits { .. } | ResumeSpace::MayReuse { .. } => Ok(()),
        blocked => Err(ResumeSpaceBlocked(blocked).into()),
    }
}

/// A manual first start may use existing sparse extents at the user's request.
/// In that case the write cost is unknown, so no sibling may rely on this volume.
pub(super) struct ManualSpace {
    pub pin: std::fs::File,
    pub volume: u64,
    pub free: u64,
    pub required: Option<u64>,
}

pub(super) async fn manual_space(
    session: &Arc<Session>, handle: &Arc<ManagedTorrent>, cancel: CancellationToken,
    probe: Arc<crate::space_wait::Probe>,
) -> Result<ManualSpace> {
    let (session, handle) = (session.clone(), handle.clone());
    tokio::task::spawn_blocking(move || -> Result<ManualSpace> {
        if cancel.is_cancelled() {
            return Err(ResumeSpaceBlocked(ResumeSpace::Checking).into());
        }
        let path = handle.output_folder();
        let (directory, pin) = super::recheck_storage::pin_root_identity(path)
            .ok_or(ResumeSpaceBlocked(ResumeSpace::Unavailable))?;
        if handle.shared().storage_folder_id().is_some_and(|original| original != directory) {
            return Err(ResumeSpaceBlocked(ResumeSpace::Unavailable).into());
        }
        let (sample, cost) = status_with_space(&session, &handle, &|| cancel.is_cancelled(), true, |path| {
            probe(path).filter(|(observed, _)| *observed == directory).map(|(_, free)| free)
        })?;
        if cancel.is_cancelled() {
            return Err(ResumeSpaceBlocked(ResumeSpace::Checking).into());
        }
        // Unlike Windows, an open directory on Linux does not prevent a rename.
        #[cfg(not(windows))]
        if super::recheck_storage::directory_identity(path).ok() != Some(directory) {
            return Err(ResumeSpaceBlocked(ResumeSpace::Unavailable).into());
        }
        let (free, required) = match sample {
            ResumeSpace::Fits { free } => (free, Some(cost)),
            ResumeSpace::MayReuse { free } => (free, None),
            blocked => return Err(ResumeSpaceBlocked(blocked).into()),
        };
        Ok(ManualSpace { pin, volume: directory.0, free, required })
    }).await?
}

fn status(
    session: &Arc<Session>, handle: &Arc<ManagedTorrent>, cancelled: &dyn Fn() -> bool,
) -> Result<ResumeSpace> {
    status_with_space(session, handle, cancelled, false, |path| available_at_root(path).map(|(_, free)| free))
        .map(|(status, _)| status)
}

fn status_with_space(
    session: &Arc<Session>, handle: &Arc<ManagedTorrent>, cancelled: &dyn Fn() -> bool,
    measure_cost: bool, read_free: impl FnOnce(&std::path::Path) -> Option<u64>,
) -> Result<(ResumeSpace, u64)> {
    measure(session, handle, cancelled, measure_cost, None, read_free)
}

fn measure(
    session: &Arc<Session>, handle: &Arc<ManagedTorrent>, cancelled: &dyn Fn() -> bool,
    measure_cost: bool, draft: Option<Draft>, read_free: impl FnOnce(&Path) -> Option<u64>,
) -> Result<(ResumeSpace, u64)> {
    // A cancelled sample belongs to an inspector that has dropped its receiver.
    if cancelled() {
        return Ok((ResumeSpace::Checking, 0));
    }
    let (have, count) = if let Some(generation) = draft.as_ref().and_then(|draft| draft.error_generation) {
        let Some((current, have)) = handle.disk_full_verified_pieces() else { return Ok((ResumeSpace::Unavailable, 0)) };
        if current != generation { return Ok((ResumeSpace::Unavailable, 0)); }
        (have, handle.with_metadata(|meta| meta.lengths().total_pieces())?)
    } else {
        let api = Api::new(Arc::clone(session), None);
        let Ok(state) = api.api_dump_haves(TorrentIdOrHash::Hash(handle.info_hash())) else {
            // Initial verification owns the files and has not published its bitfield yet.
            return Ok((ResumeSpace::Checking, 0));
        };
        state
    };
    let meta = handle.with_metadata(Arc::clone)?;
    if cancelled() || count != meta.lengths().total_pieces() || have.len() < count as usize {
        return Ok((ResumeSpace::Checking, 0));
    }
    let path = handle.output_folder();
    let Ok(root) = Root::open(handle) else { return Ok((ResumeSpace::Unavailable, 0)) };
    if cancelled() {
        return Ok((ResumeSpace::Checking, 0));
    }
    let Some(free) = read_free(path) else { return Ok((ResumeSpace::Unavailable, 0)) };
    if !measure_cost && free >= meta.lengths().total_length() {
        return Ok((ResumeSpace::Fits { free }, meta.lengths().total_length()));
    }
    if cancelled() {
        return Ok((ResumeSpace::Checking, 0));
    }
    let piece_size = u64::from(meta.lengths().default_piece_length());
    let unverified = have[..count as usize].count_zeros() as u64;
    let sparse = sparse_files(path);
    // The full manifest bounds allocation even on a dense volume. On a sparse
    // volume missing payload cannot exceed the length of all unverified pieces.
    if unverified == 0 || (!measure_cost && sparse && unverified * piece_size <= free) {
        return Ok((ResumeSpace::Fits { free }, unverified * piece_size));
    }
    if cancelled() {
        return Ok((ResumeSpace::Checking, 0));
    }
    let layout = DownloadLayout::from_metadata(&meta);
    let wanted = draft.map_or_else(|| handle.only_files(), |draft| draft.wanted);
    let demand = layout.remaining(wanted, piece_size, |piece| have[piece]);
    let mut required = demand.required(sparse);
    // For a dense destination, a file's existing length reduces the cost of
    // growing it. Count every extent when sharing capacity across a batch,
    // even if this one torrent could fit without any reuse.
    if measure_cost && !sparse {
        for file in layout.covered_files(&demand) {
            if cancelled() { return Ok((ResumeSpace::Checking, 0)); }
            match root.read_manifest(&file.path) {
                Ok(Some(fd)) => {
                    let Ok(meta) = fd.metadata() else { return Ok((ResumeSpace::Unavailable, 0)); };
                    required = required.saturating_sub(file.existing_bytes(meta.len(), false));
                }
                Ok(None) => {}
                Err(_) => return Ok((ResumeSpace::Unavailable, 0)),
            }
        }
        if root.ensure_current().is_err() { return Ok((ResumeSpace::Unavailable, 0)); }
        let sample = if required <= free { ResumeSpace::Fits { free } }
            else { ResumeSpace::Short { free, missing: required - free } };
        return Ok((sample, required));
    }
    let assessment = assess(&layout, &demand, free, sparse, cancelled, |file, missing| {
        Ok(match root.read_manifest(&file.path)? {
            Some(fd) => reusable_bytes(&fd, file, sparse, missing, cancelled)?,
            None => 0,
        })
    });
    if cancelled() {
        return Ok((ResumeSpace::Checking, 0));
    }
    match assessment {
        Ok(sample) if root.ensure_current().is_ok() => Ok((sample, required)),
        _ => Ok((ResumeSpace::Unavailable, 0)),
    }
}

fn assess(
    layout: &DownloadLayout,
    demand: &StorageDemand,
    free: u64,
    sparse: bool,
    cancelled: &dyn Fn() -> bool,
    mut existing: impl FnMut(&CoveredFile, u64) -> Result<u64>,
) -> Result<ResumeSpace> {
    let required = demand.required(sparse);
    if free >= required {
        return Ok(ResumeSpace::Fits { free });
    }
    let mut missing = required - free;
    for file in layout.covered_files(demand) {
        if cancelled() {
            return Ok(ResumeSpace::Checking);
        }
        let reusable = existing(&file, missing)?;
        if reusable >= missing {
            // Sparse extents may still need verification or copy-on-write space.
            return Ok(if sparse { ResumeSpace::MayReuse { free } } else { ResumeSpace::Fits { free } });
        }
        missing -= reusable;
    }
    Ok(ResumeSpace::Short { free, missing })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn file_editor_previews_unsaved_deltas_against_verified_pieces_in_the_original_folder() -> Result<()> {
        use crate::engine::{ImportAttempt, import_space::ImportApproval, tests::offline_options};
        use sha1w::{ISha1, Sha1};
        use std::fs;

        const PIECE: u64 = 16 * 1024;
        // The second file shares its final piece with three bytes of an unselected file.
        let mut bytes = format!(
            "d4:infod5:filesld6:lengthi{PIECE}e4:pathl5:a.bineed6:lengthi{}e4:pathl5:b.binee\
             d6:lengthi3e4:pathl5:c.bineed6:lengthi{PIECE}e4:pathl5:d.bineee\
             4:name5:Atlas12:piece lengthi{PIECE}e6:pieces60:", PIECE - 3
        ).into_bytes();
        for value in [19, 23, 31] {
            let mut digest = Sha1::new();
            digest.update(&vec![value; PIECE as usize]);
            bytes.extend_from_slice(&digest.finish());
        }
        bytes.extend_from_slice(b"7:privatei1eee");
        let temp = tempfile::tempdir()?;
        let engine = Engine::with_options(temp.path().join("downloads"), temp.path().join("state"),
            offline_options(), &Default::default()).await?;
        let preview = crate::imports::preview(&bytes).map_err(anyhow::Error::msg)?;
        let hash = preview.hash;
        let folder = engine.folders.root_for_add(None)?.join(&hash);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("a.bin"), vec![19; PIECE as usize])?;
        let approval = ImportApproval {
            demand: Arc::new(preview.layout.demand(&[0, 1].into())), layout: Arc::new(preview.layout),
            allow_reuse: false, paused_for_space: true,
        };
        let ImportAttempt::Added(result) = engine.import_reviewed(bytes, None, vec![], true, Some(vec![0, 1]),
            Default::default(), Some(approval)).await? else { anyhow::bail!("unexpected import review") };
        let id = result.id;
        let handle = engine.checked_handle(id, &hash)?;
        handle.wait_until_initialized().await?;
        assert_eq!(handle.output_folder(), folder.as_path());
        let directory = handle.shared().storage_folder_id().expect("initialized storage");
        let sample = |include: &[usize], skip: &[usize], free| {
            engine.preview_selection_space_at(id, &hash, &folder, include, skip, &|| false, |path| {
                assert_eq!(path, folder);
                Some((directory, free))
            })
        };
        let saved = handle.file_choices();
        let revision = engine.selection_revision();
        // Even on a spacious drive charge precisely the missing shared piece,
        // not the entire manifest, the verified first file or just b.bin's size.
        let budget = manual_space(&engine.session, &handle, CancellationToken::new(),
            Arc::new(move |_| Some((directory, u64::MAX)))).await?;
        assert_eq!(budget.volume, directory.0);
        assert_eq!(budget.required, Some(PIECE));
        drop(budget);
        assert_eq!(sample(&[], &[], PIECE - 1)?, ResumeSpace::Short { free: PIECE - 1, missing: 1 });
        assert_eq!(sample(&[], &[1], 0)?, ResumeSpace::Fits { free: 0 });
        assert_eq!(sample(&[3], &[], 0)?, ResumeSpace::Short { free: 0, missing: 2 * PIECE });
        assert_eq!(sample(&[3], &[], 2 * PIECE)?, ResumeSpace::Fits { free: 2 * PIECE });
        assert!(sample(&[], &[0, 1], 0).is_err());
        assert_eq!(engine.preview_selection_space_at(id, &hash, temp.path(), &[], &[], &|| false, |_| {
            panic!("must not query a different destination")
        })?, ResumeSpace::Unavailable);
        assert_eq!(engine.preview_selection_space_at(id, &hash, &folder, &[], &[], &|| false, |_| {
            Some(((directory.0, directory.1.wrapping_add(1)), u64::MAX))
        })?, ResumeSpace::Unavailable);
        assert_eq!(handle.file_choices(), saved);
        assert_eq!(engine.selection_revision(), revision);
        assert!(handle.is_paused() && handle.live().is_none() && handle.needs_space_review());
        assert_eq!(fs::read(folder.join("a.bin"))?, vec![19; PIECE as usize]);
        assert_eq!(fs::metadata(folder.join("b.bin"))?.len(), 0);
        // A second editor adds the fourth file. The original editor's unchecked
        // second file now leaves one pending piece in its draft instead of none.
        engine.set_files_wanted(id, &hash, vec![3], true).await?;
        assert_eq!(sample(&[], &[1], 0)?, ResumeSpace::Short { free: 0, missing: PIECE });
        assert!(engine.preview_selection_space(id, "stale", &folder, &[], &[], &|| false).is_err());
        engine.stop().await;
        Ok(())
    }

    fn metainfo() -> Vec<u8> {
        let mut raw = b"d4:infod5:filesl\
            d6:lengthi63e4:pathl5:a.binee\
            d6:lengthi1e4:pathl5:b.binee\
            d4:attr1:p6:lengthi8e4:pathl3:padee\
            d6:lengthi8e4:pathl5:c.bineee\
            4:name5:Atlas12:piece lengthi16e6:pieces100:".to_vec();
        raw.extend([0; 100]);
        raw.extend_from_slice(b"ee");
        raw
    }

    #[test]
    fn shared_piece_at_the_end_of_a_partial_file_has_volume_specific_cost() {
        let layout = crate::imports::preview(&metainfo()).unwrap().layout;
        let pending = layout.remaining(Some(vec![1]), 16, |_| false);
        assert_eq!(pending.required(true), 16);
        assert_eq!(pending.required(false), 64);
        let sample = |sparse, first_len| {
            assess(&layout, &pending, 8, sparse, &|| false, |file, _| {
                Ok(file.existing_bytes(if file.path.as_ref() == std::path::Path::new("a.bin") { first_len } else { 0 }, sparse))
            }).unwrap()
        };
        assert_eq!(sample(true, 40), ResumeSpace::Short { free: 8, missing: 8 });
        assert_eq!(sample(false, 40), ResumeSpace::Short { free: 8, missing: 16 });
        assert_eq!(sample(true, 56), ResumeSpace::MayReuse { free: 8 });
        assert_eq!(sample(false, 56), ResumeSpace::Fits { free: 8 });
    }

    #[test]
    fn discarded_inspector_stops_before_opening_another_file() {
        let layout = crate::imports::preview(&metainfo()).unwrap().layout;
        let pending = layout.remaining(None, 16, |_| false);
        let opened = std::cell::Cell::new(0);
        let result = assess(&layout, &pending, 0, true, &|| opened.get() > 0, |_, _| {
            opened.set(opened.get() + 1);
            Ok(0)
        });
        assert_eq!(result.unwrap(), ResumeSpace::Checking);
        assert_eq!(opened.get(), 1);
    }

    #[test]
    fn current_selection_and_verified_pieces_exclude_padding_and_finished_files() {
        let layout = crate::imports::preview(&metainfo()).unwrap().layout;
        let have = |piece| piece == 3;
        let done = layout.remaining(Some(vec![1]), 16, have);
        assert_eq!(assess(&layout, &done, 0, false, &|| false, |_, _| panic!("already verified")).unwrap(),
            ResumeSpace::Fits { free: 0 });
        let changed = layout.remaining(Some(vec![3, 1]), 16, have);
        assert_eq!(changed.required(true), 8);
        assert_eq!(changed.required(false), 8);
        let all = layout.remaining(None, 16, have);
        assert_eq!(all.required(true), 56);
        assert_eq!(all.required(false), 56);
    }
}
