use super::*;
use crate::trackers::comparison_key;
use std::sync::Weak;
use std::time::Instant;

#[derive(Clone)]
pub(crate) struct DuplicateFiles {
    pub(crate) total: usize,
    selected: Arc<[(usize, u64)]>,
    pub(crate) bytes: u64,
    pub(crate) verified: Option<u64>,
}

impl DuplicateFiles {
    pub(crate) fn selected_count(&self) -> usize { self.selected.len() }

    fn from_handle(handle: &ManagedTorrent) -> Option<Self> {
        let wanted = handle.only_files().map(|files| files.into_iter().collect::<HashSet<_>>());
        handle.with_metadata(|meta| {
            let mut selected = Vec::new();
            let mut total = 0;
            let mut bytes = 0;
            for (index, file) in meta.file_infos.iter().enumerate().filter(|(_, file)| !file.attrs.padding) {
                total += 1;
                if wanted.as_ref().is_none_or(|indices| indices.contains(&index)) {
                    selected.push((index, file.len));
                    bytes += file.len;
                }
            }
            Self { total, selected: selected.into(), bytes, verified: None }
        }).ok()
    }
}

#[derive(Clone)]
pub(crate) struct DuplicateImport {
    pub(crate) id: usize,
    pub(crate) hash: String,
    pub(crate) name: String,
    pub(crate) private: bool,
    pub(crate) metadata_pending: bool,
    pub(crate) available_slots: usize,
    pub(crate) truncated: bool,
    pub(crate) location: Arc<FolderStatus>,
    pub(crate) files: Option<DuplicateFiles>,
    selection_revision: u64,
    progress_stamp: Option<(bool, u64)>,
    last_details: Option<Instant>,
    // A removal and reimport can reuse both the numeric ID and the info hash.
    handle: Weak<ManagedTorrent>,
    additions: Vec<Url>,
    tracker_changes: tokio::sync::watch::Receiver<Vec<Url>>,
    already_present: Vec<bool>,
}

impl DuplicateImport {
    pub(super) fn new<S: AsRef<str>>(
        engine: &Engine,
        handle: &Arc<ManagedTorrent>,
        incoming: impl Iterator<Item = S>,
    ) -> Self {
        let hash = handle.info_hash().as_string();
        let privacy = handle.with_metadata(|m| m.info.info().private).ok();
        let mut tracker_changes = handle.shared().subscribe_trackers();
        let (available_slots, mut additions) = if privacy != Some(false) {
            (0, Vec::new())
        } else {
            let (slots, mut seen) = {
                let current = tracker_changes.borrow_and_update();
                (crate::trackers::MAX_TRACKERS.saturating_sub(current.len()),
                    current.iter().map(|url| comparison_key(url.as_str()).into_owned()).collect::<HashSet<_>>())
            };
            let additions = incoming
                .filter_map(|value| crate::trackers::import_url(value.as_ref()))
                .filter(|url| seen.insert(comparison_key(url.as_str()).into_owned()))
                .take(crate::trackers::MAX_TRACKERS + 1)
                .collect();
            (slots, additions)
        };
        let truncated = additions.len() > crate::trackers::MAX_TRACKERS;
        additions.truncate(crate::trackers::MAX_TRACKERS);
        let location = Arc::new(engine.folders.status(&hash, handle.output_folder()));
        let mut review = Self {
            id: handle.id(),
            name: handle.name().unwrap_or_else(|| hash.clone()),
            hash,
            private: privacy == Some(true),
            metadata_pending: privacy.is_none(),
            location,
            files: None,
            selection_revision: engine.selection_revision(),
            progress_stamp: None,
            last_details: None,
            available_slots,
            truncated,
            handle: Arc::downgrade(handle),
            already_present: vec![false; additions.len()],
            additions,
            tracker_changes,
        };
        review.refresh_details(engine, handle);
        review
    }

    fn refresh_details(&mut self, engine: &Engine, handle: &ManagedTorrent) {
        let revision = engine.selection_revision();
        let changed = self.selection_revision != revision;
        if !changed && self.last_details.is_some_and(|last| last.elapsed() < Duration::from_secs(1)) { return; }
        if self.last_details.replace(Instant::now()).is_some() {
            self.location = Arc::new(engine.folders.status(&self.hash, handle.output_folder()));
        }
        if changed || self.files.is_none() {
            self.files = DuplicateFiles::from_handle(handle);
            self.progress_stamp = None;
            self.selection_revision = revision;
        }
        let Some(files) = &mut self.files else { return };
        // The library total measures whole pieces, including shared edges. Use it only
        // to detect change, and count verified bytes from the selected manifest files.
        let stats = handle.stats_without_file_progress();
        let has_progress = stats.progress_available && matches!(stats.state, TorrentStatsState::Live | TorrentStatsState::Paused);
        let stamp = (has_progress, stats.progress_bytes);
        if self.progress_stamp == Some(stamp) { return; }
        files.verified = if has_progress {
            handle.with_file_verified_bytes(|counts| files.selected.iter().try_fold(0u64, |sum, &(i, size)| {
                Some(sum + (*counts.get(i)?).min(size))
            })).flatten()
        } else { None };
        self.progress_stamp = (!has_progress || files.verified.is_some()).then_some(stamp);
    }

    #[cfg(test)]
    pub(crate) fn candidate_count(&self) -> usize {
        self.additions.len()
    }

    pub(crate) fn already_present(&self, index: usize) -> bool {
        self.already_present[index]
    }

    fn pending_urls(&self) -> impl Iterator<Item = &Url> {
        self.additions.iter().zip(&self.already_present)
            .filter_map(|(url, &present)| (!present).then_some(url))
    }

    pub(crate) fn same_offer(&self, other: &Self) -> bool {
        if !self.handle.ptr_eq(&other.handle) || self.truncated || other.truncated
            || self.private != other.private || self.metadata_pending != other.metadata_pending
        {
            return false;
        }
        // Windows can ask about another open editor before its next tracker refresh.
        // Only use filtered positions if both snapshots have caught up.
        if self.tracker_changes.has_changed().unwrap_or(true)
            || other.tracker_changes.has_changed().unwrap_or(true)
        {
            return self.additions.iter().map(|url| comparison_key(url.as_str()))
                .eq(other.additions.iter().map(|url| comparison_key(url.as_str())));
        }
        self.pending_urls().map(|url| comparison_key(url.as_str()))
            .eq(other.pending_urls().map(|url| comparison_key(url.as_str())))
    }

    pub(crate) fn endpoints(&self) -> impl Iterator<Item = String> + '_ {
        self.additions
            .iter()
            .map(|url| crate::trackers::safe_endpoint(url.as_str()))
    }
}

impl Engine {
    pub(crate) fn duplicate_torrent(&self, bytes: &[u8]) -> Result<Option<DuplicateImport>> {
        let torrent = crate::imports::parse_torrent(bytes).map_err(anyhow::Error::msg)?;
        Ok(self.duplicate_metadata(&torrent))
    }

    pub(crate) fn duplicate_metadata(
        &self,
        torrent: &librqbit::TorrentMetaV1<librqbit::ByteBuf<'_>>,
    ) -> Option<DuplicateImport> {
        self.session.get(torrent.info_hash.into()).map(|handle| {
            let urls = torrent.iter_announce().filter_map(|entry| std::str::from_utf8(entry.0).ok());
            DuplicateImport::new(self, &handle, urls)
        })
    }

    pub(crate) fn duplicate_magnet(&self, input: &str) -> Option<DuplicateImport> {
        let (magnet, hash) = crate::imports::parse_magnet(input).ok()?;
        let handle = self.session.get(hash.into())?;
        let urls = magnet.query_pairs().filter_map(|(key, value)| (key == "tr").then_some(value));
        Some(DuplicateImport::new(self, &handle, urls))
    }

    pub(crate) fn check_duplicate(&self, review: &DuplicateImport) -> Result<()> {
        self.duplicate_handle(review).map(|_| ())
    }

    pub(crate) fn refresh_duplicate(&self, review: &mut DuplicateImport) -> Result<bool> {
        let handle = self.duplicate_handle(review)?;
        review.refresh_details(self, &handle);
        if review.private || review.metadata_pending || !review.tracker_changes.has_changed()? {
            return Ok(false);
        }
        // Confirmed edits publish a new list only after persistence succeeds.
        // Candidate positions stay fixed even when another editor adds or removes a URL.
        let live = review.tracker_changes.borrow_and_update();
        let slots = crate::trackers::MAX_TRACKERS.saturating_sub(live.len());
        let mut changed = slots != review.available_slots;
        review.available_slots = slots;
        let urls: HashSet<_> = live.iter().map(|url| comparison_key(url.as_str())).collect();
        for (candidate, present) in review.additions.iter().zip(&mut review.already_present) {
            let now = urls.contains(&comparison_key(candidate.as_str()));
            changed |= *present != now;
            *present = now;
        }
        Ok(changed)
    }

    pub(crate) fn duplicate_handle(&self, review: &DuplicateImport) -> Result<Arc<ManagedTorrent>> {
        let handle = self.checked_handle(review.id, &review.hash)?;
        ensure!(
            review.handle.ptr_eq(&Arc::downgrade(&handle)),
            "La descarga seleccionada ha cambiado. Vuelve a abrir sus opciones."
        );
        Ok(handle)
    }

    pub(crate) async fn merge_duplicate_trackers(
        &self,
        review: &DuplicateImport,
        indices: &[usize],
    ) -> Result<usize> {
        let _lock = self.mutations.lock().await;
        let handle = self.duplicate_handle(review)?;
        ensure!(
            !review.private && !review.metadata_pending
                && handle.with_metadata(|m| !m.info.info().private).unwrap_or(false),
            "Los trackers de este torrent solo se pueden cambiar desde su editor."
        );
        ensure!(
            indices.iter().all(|&index| index < review.additions.len()),
            "La lista de trackers ha cambiado. Vuelve a abrirla para editarla."
        );
        let selected: HashSet<_> = indices.iter().copied().collect();
        // Start from the live list. Other edits can reorder or remove original
        // trackers while the review is open. Only the additions shown may be appended.
        let mut live = handle.shared().trackers();
        let previous_len = live.len();
        let mut seen: HashSet<_> = live.iter().map(|url| comparison_key(url.as_str()).into_owned()).collect();
        for (index, url) in review.additions.iter().enumerate() {
            if selected.contains(&index) && seen.insert(comparison_key(url.as_str()).into_owned()) {
                live.push(url.clone());
            }
        }
        let added = live.len() - previous_len;
        if added != 0 {
            ensure!(
                live.len() <= crate::trackers::MAX_TRACKERS,
                "Se admiten hasta 256 trackers por torrent."
            );
            self.session.replace_trackers(&handle, live)
                .await
                .context("No se pudieron guardar los trackers en la biblioteca.")?;
        }
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1w::{ISha1, Sha1};

    #[tokio::test]
    async fn duplicate_details_count_selected_data_without_padding_and_follow_the_managed_location() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::new(temp.path().join("default"), temp.path().join("session"), false).await?;
        let base = temp.path().join("surveys");
        let next = temp.path().join("archive");
        fs::create_dir_all(&next)?;
        let mut metadata = b"d4:infod5:filesld6:lengthi4e4:pathl5:a.txteed4:attr1:p6:lengthi8e4:pathl3:padeed6:lengthi5e4:pathl5:b.txteee4:name4:Data12:piece lengthi16384e6:pieces20:".to_vec();
        let mut digest = Sha1::new();
        digest.update(b"data\0\0\0\0\0\0\0\0notes");
        metadata.extend_from_slice(&digest.finish());
        metadata.extend_from_slice(b"ee");
        let hash = librqbit::torrent_from_bytes(&metadata)?.info_hash.as_string();
        let folder = base.join(&hash);
        fs::create_dir_all(&folder)?;
        let folder = dunce::canonicalize(folder)?;
        fs::write(folder.join("a.txt"), b"data")?;
        fs::write(folder.join("b.txt"), b"notes")?;
        let id = engine.import_with_priorities(metadata.clone(), Some(base), vec![], true, Some(vec![0]), BTreeMap::new()).await?.id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let mut offer = engine.duplicate_torrent(&metadata)?.unwrap();
        let summary = |review: &DuplicateImport| {
            let files = review.files.as_ref().unwrap();
            (files.selected_count(), files.total, files.verified, files.bytes)
        };
        assert_eq!(summary(&offer), (1, 2, Some(4), 4));
        assert_eq!(offer.location.path, folder);
        assert!(handle.stats_without_file_progress().total_bytes > 4);

        engine.set_files_wanted(id, &hash, vec![2], true).await?;
        assert!(!engine.refresh_duplicate(&mut offer)?);
        assert_eq!(summary(&offer), (2, 2, Some(9), 9));
        engine.schedule_move(id, &hash, next.clone()).await?;
        offer.last_details = Some(Instant::now() - Duration::from_secs(2));
        assert!(!engine.refresh_duplicate(&mut offer)?);
        assert_eq!(offer.location.path, folder);
        assert_eq!(offer.location.pending_path, Some(dunce::canonicalize(next)?.join(&hash)));
        let pending = engine.folder_status(id)?.pending_token.unwrap();
        engine.cancel_move(&TransferTarget::from_handle(&handle), pending).await?;
        offer.last_details = Some(Instant::now() - Duration::from_secs(2));
        assert!(!engine.refresh_duplicate(&mut offer)?);
        assert!(offer.location.pending_path.is_none());
        assert_eq!(offer.location.path, folder);
        engine.stop().await;
        Ok(())
    }
}
