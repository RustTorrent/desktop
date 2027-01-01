use super::*;
use crate::space_wait::{DirectoryId, DiskRetry, IDENTIFY_TIMEOUT, Probe, threshold};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiskFullIncident {
    pub id: usize,
    pub hash: String,
    pub folder: PathBuf,
    pub original_directory: Option<DirectoryId>,
    pub piece_bytes: u64,
    pub generation: u64,
    pub remaining: Option<u64>,
}

impl DiskFullIncident {
    pub(crate) fn same_failure(&self, other: &Self) -> bool {
        self.id == other.id
            && self.hash == other.hash
            && self.generation == other.generation
            && self.folder == other.folder
            && self.original_directory == other.original_directory
            && self.piece_bytes == other.piece_bytes
    }
}

impl Engine {
    pub(crate) fn disk_full_incident(&self, id: usize, hash: &str) -> Option<DiskFullIncident> {
        let handle = self.checked_handle(id, hash).ok()?;
        let (generation, remaining) = handle.disk_full_write_incident()?;
        if self
            .queue
            .policy()
            .is_some_and(|policy| policy.transfer_state(hash, false) == "paused")
        {
            return None;
        }
        let folder = handle.output_folder();
        if self.folders.status(hash, folder).pending_path.is_some() {
            return None;
        }
        let piece_bytes = handle
            .with_metadata(|m| u64::from(m.lengths().default_piece_length()))
            .ok()?;
        Some(DiskFullIncident {
            id,
            hash: hash.to_owned(),
            folder: folder.into(),
            original_directory: handle.shared().storage_folder_id(),
            piece_bytes,
            generation,
            remaining,
        })
    }

    pub(crate) async fn retry_disk_full(
        &self,
        expected: &DiskFullIncident,
        cancel: &CancellationToken,
        directory: DirectoryId,
        probe: Arc<Probe>,
    ) -> Result<DiskRetry> {
        let mutation = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(DiskRetry::Retired),
            lock = self.mutations.lock() => lock,
        };
        let Some(current) = self.disk_full_incident(expected.id, &expected.hash) else {
            return Ok(DiskRetry::Retired);
        };
        if !current.same_failure(expected) || cancel.is_cancelled() {
            return Ok(DiskRetry::Retired);
        }
        // Other transfers can consume the observed space while we wait for the
        // mutation lock. Hold the original directory open through the restart.
        let path = expected.folder.clone();
        let mut reading = tokio::task::spawn_blocking(move || {
            let (id, pin) = recheck_storage::pin_root_identity(&path)?;
            if id != directory {
                return Some((id, 0, pin));
            }
            let (id, free) = probe(&path)?;
            Some((id, free, pin))
        });
        let sample = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(DiskRetry::Retired),
            sample = tokio::time::timeout(IDENTIFY_TIMEOUT, &mut reading) => sample,
        };
        let Ok(sample) = sample else {
            // A slow drive must yield the engine to other commands. Drain the
            // probe before polling again so one wait cannot pile up disk jobs.
            drop(mutation);
            return tokio::select! {
                _ = cancel.cancelled() => Ok(DiskRetry::Retired),
                result = reading => { result?; Ok(DiskRetry::Waiting) }
            };
        };
        let Some((id, free, _pin)) = sample? else { return Ok(DiskRetry::Waiting) };
        if id != directory {
            return Ok(DiskRetry::Retired);
        }
        // File choices can change while the worker waits for admission.
        if free < threshold(current.piece_bytes, current.remaining) {
            return Ok(DiskRetry::Waiting);
        }
        let handle = self.checked_handle(expected.id, &expected.hash)?;
        Ok(if self.retry_failed_handle(&handle, &expected.hash, Some(cancel)).await? {
            DiskRetry::Restarted
        } else {
            DiskRetry::Retired
        })
    }
}
