//! Remaining writes for one sibling already selected by the scheduler.
//! The caller owns the volume's free-space sample and the set of active slots.

use super::{ManagedTorrent, ResumeSpace, Session, sparse_files, status_with_space};
use crate::engine::recheck_storage::directory_identity;
use librqbit::{TorrentStatsState, api::TorrentIdOrHash};
use std::sync::Arc;

/// Run on a blocking worker, after releasing the session's torrent-list lock.
/// Unknown demand must defer automatic admission, never count as zero.
pub(in crate::engine) fn pending_bytes(
    session: &Arc<Session>,
    handle: &Arc<ManagedTorrent>,
    volume: u64,
    cancelled: &dyn Fn() -> bool,
) -> Option<u64> {
    if cancelled() {
        return None;
    }
    // Initial verification can precede publication of the storage identity.
    // Use the exact root, never a parent that might sit on another mount.
    let path = handle.output_folder();
    let directory = handle.shared().storage_folder_id().or_else(|| directory_identity(path).ok())?;
    if cancelled() {
        return None;
    }
    if directory.0 != volume {
        return Some(0);
    }
    let current = session.get(TorrentIdOrHash::Id(handle.id()))?;
    if !Arc::ptr_eq(handle, &current) {
        return None;
    }

    // The piece counter includes shared edges, but also counts virtual padding.
    // An initializing torrent reports bytes checked, not bytes verified.
    let needed = if let Some(live) = handle.live() {
        live.get_hns()?.needed_bytes
    } else {
        let stats = handle.stats_without_file_progress();
        if !matches!(stats.state, TorrentStatsState::Paused) || !stats.progress_available {
            return None;
        }
        stats.total_bytes.checked_sub(stats.progress_bytes)?
    };
    if needed == 0 {
        return (!cancelled()).then_some(0);
    }
    let metadata = handle.with_metadata(Arc::clone).ok()?;
    let mut padded = false;
    for files in metadata.file_infos.chunks(256) {
        if cancelled() {
            return None;
        }
        if files.iter().any(|file| file.attrs.padding) {
            padded = true;
            break;
        }
    }
    if !padded && sparse_files(path) {
        return (!cancelled()).then_some(needed);
    }

    // Request only the cost. Unlimited headroom disables the speculative
    // sparse-reuse branch, while dense files still get credit for their length.
    // Check the root again before inspecting any existing files.
    let (sample, bytes) = status_with_space(session, handle, cancelled, true, |path| {
        (directory_identity(path).ok()? == directory).then_some(u64::MAX)
    }).ok()?;
    (!cancelled() && matches!(sample, ResumeSpace::Fits { .. })).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, ImportAttempt, import_space::ImportApproval, tests::offline_options};
    use anyhow::{Result, bail};
    use sha1w::{ISha1, Sha1};
    use std::{fs, path::Path};

    const PIECE: usize = 16 * 1024;

    async fn open(root: &Path) -> Result<Engine> {
        Engine::with_options(
            root.join("downloads"), root.join("session"), offline_options(), &Default::default(),
        ).await
    }

    fn append_digest(bytes: &mut Vec<u8>, piece: &[u8]) {
        let mut hash = Sha1::new();
        hash.update(piece);
        bytes.extend_from_slice(&hash.finish());
    }

    async fn add(
        engine: &Engine, bytes: Vec<u8>, selection: Vec<usize>, file: &str, existing: &[u8],
    ) -> Result<Arc<ManagedTorrent>> {
        let preview = crate::imports::preview(&bytes).map_err(anyhow::Error::msg)?;
        let folder = engine.default_folder().join(&preview.hash);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(file), existing)?;
        let approval = ImportApproval {
            demand: Arc::new(preview.layout.demand(&selection.iter().copied().collect())),
            layout: Arc::new(preview.layout),
            allow_reuse: false,
            paused_for_space: true,
        };
        let ImportAttempt::Added(result) = engine.import_reviewed(
            bytes, None, vec![], true, Some(selection), Default::default(), Some(approval),
        ).await? else { bail!("unexpected destination review") };
        let handle = engine.handle(result.id)?;
        handle.wait_until_initialized().await?;
        Ok(handle)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_and_paused_slots_charge_only_the_unverified_tail_on_the_same_volume() -> Result<()> {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        let mut bytes = format!(
            "d4:infod6:lengthi{}e4:name8:clip.mkv12:piece lengthi{PIECE}e6:pieces40:", PIECE + 5,
        ).into_bytes();
        let mut original = vec![19; PIECE];
        append_digest(&mut bytes, &original);
        append_digest(&mut bytes, b"12345");
        bytes.extend_from_slice(b"7:privatei1eee");
        // The tail is allocated but fails verification. Sparse storage may
        // need to allocate it again, while a dense file need not grow.
        original.extend_from_slice(b"wrong");
        let handle = add(&engine, bytes, vec![0], "clip.mkv", &original).await?;
        let volume = directory_identity(handle.output_folder())?.0;
        let expected = if sparse_files(handle.output_folder()) { 5 } else { 0 };
        let sample = || pending_bytes(&engine.session, &handle, volume, &|| false);
        assert_eq!(sample(), Some(expected));
        assert_eq!(pending_bytes(&engine.session, &handle, volume.wrapping_add(1), &|| false), Some(0));
        assert_eq!(pending_bytes(&engine.session, &handle, volume, &|| true), None);
        engine.resume_confirmed(handle.id(), &handle.info_hash().as_string()).await?;
        assert_eq!(handle.live().unwrap().get_hns().unwrap().needed_bytes, 5);
        assert_eq!(sample(), Some(expected));
        engine.pause_confirmed(handle.id(), &handle.info_hash().as_string()).await?;
        assert!(handle.is_paused() && !handle.needs_space_review());
        assert_eq!(sample(), Some(expected));
        engine.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn selected_missing_piece_includes_shared_bytes_but_excludes_padding_and_verified_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let engine = open(root.path()).await?;
        // Piece 2 spans b.bin, three bytes of the excluded c.bin and eight
        // virtual padding bytes. Piece 1 is verified and piece 3 is unwanted.
        let mut bytes = format!(
            "d4:infod5:filesld6:lengthi{PIECE}e4:pathl5:a.bineed6:lengthi{}e4:pathl5:b.binee\
             d6:lengthi3e4:pathl5:c.bineed4:attr1:p6:lengthi8e4:pathl3:padee\
             d6:lengthi{PIECE}e4:pathl5:d.bineee4:name5:Atlas12:piece lengthi{PIECE}e6:pieces60:",
            PIECE - 11,
        ).into_bytes();
        let original = vec![19; PIECE];
        append_digest(&mut bytes, &original);
        let mut shared = vec![23; PIECE - 8];
        shared.extend_from_slice(&[0; 8]);
        append_digest(&mut bytes, &shared);
        append_digest(&mut bytes, &vec![31; PIECE]);
        bytes.extend_from_slice(b"7:privatei1eee");
        let handle = add(&engine, bytes, vec![0, 1], "a.bin", &original).await?;
        let volume = directory_identity(handle.output_folder())?.0;
        let sample = || pending_bytes(&engine.session, &handle, volume, &|| false);
        assert_eq!(sample(), Some((PIECE - 8) as u64));
        engine.resume_confirmed(handle.id(), &handle.info_hash().as_string()).await?;
        assert_eq!(handle.live().unwrap().get_hns().unwrap().needed_bytes, PIECE as u64);
        let allocated = if sparse_files(handle.output_folder()) { 0 } else {
            ["b.bin", "c.bin"].iter().map(|file| {
                fs::metadata(handle.output_folder().join(file)).map_or(0, |m| m.len())
            }).sum::<u64>()
        };
        assert_eq!(sample(), Some((PIECE - 8) as u64 - allocated));
        engine.stop().await;
        Ok(())
    }
}
