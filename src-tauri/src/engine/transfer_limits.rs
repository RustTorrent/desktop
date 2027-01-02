use super::*;
use crate::bandwidth::{MAX_RATE_KIB, TransferLimits};
use librqbit::limits::LimitsConfig;
use std::sync::Weak;

#[derive(Clone)]
pub(crate) struct TransferLimitEdit {
    id: usize,
    hash: String,
    handle: Weak<ManagedTorrent>,
    pub(crate) previous: TransferLimits,
}

impl TransferLimitEdit {
    pub(crate) fn same_transfer(&self, other: &Self) -> bool {
        self.handle.ptr_eq(&other.handle)
    }
}

impl Engine {
    pub(crate) fn transfer_rates(&self, id: usize, hash: &str) -> Result<LimitsConfig> {
        Ok(self.checked_handle(id, hash)?.rate_limits())
    }

    #[cfg(test)]
    pub(crate) fn transfer_limits(&self, id: usize, hash: &str) -> Result<TransferLimits> {
        Ok(self.transfer_rates(id, hash)?.into())
    }

    pub(crate) fn begin_transfer_limits(&self, id: usize, hash: &str) -> Result<TransferLimitEdit> {
        let handle = self.checked_handle(id, hash)?;
        Ok(TransferLimitEdit {
            id,
            hash: hash.to_owned(),
            handle: Arc::downgrade(&handle),
            previous: handle.rate_limits().into(),
        })
    }

    fn transfer_limit_handle(&self, edit: &TransferLimitEdit) -> Result<Arc<ManagedTorrent>> {
        let handle = self.checked_handle(edit.id, &edit.hash)?;
        ensure!(edit.handle.ptr_eq(&Arc::downgrade(&handle)),
            "La descarga seleccionada ha cambiado. Vuelve a abrir sus opciones.");
        Ok(handle)
    }

    #[cfg(test)]
    pub(crate) fn transfer_limit_edit_rates(&self, edit: &TransferLimitEdit) -> Result<LimitsConfig> {
        Ok(self.transfer_limit_handle(edit)?.rate_limits())
    }

    pub(crate) fn transfer_limit_sample(&self, edit: &TransferLimitEdit)
        -> Result<(LimitsConfig, u16, (u64, u64))>
    {
        let handle = self.transfer_limit_handle(edit)?;
        Ok((handle.rate_limits(), handle.share_target(), handle.payload_totals()))
    }

    pub(crate) async fn save_transfer_limits(&self, edit: &TransferLimitEdit, draft: TransferLimits) -> Result<()> {
        let _mutation = self.mutations.lock().await;
        let handle = self.transfer_limit_handle(edit)?;
        let limits = draft.apply(edit.previous, handle.rate_limits())?;
        self.session.replace_rate_limits(&handle, limits).await
            .context("No se pudieron guardar los límites")
    }

    /// None preserves the live byte rate. An explicit value replaces it even
    /// when it equals the rounded KiB/s shown when the editor opened.
    #[cfg(test)]
    pub(crate) async fn save_transfer_group_limits(
        &self,
        edits: &[TransferLimitEdit],
        download_kib: Option<u32>,
        upload_kib: Option<u32>,
    ) -> Result<()> {
        self.save_transfer_policies(edits, download_kib, upload_kib, None).await
    }

    /// The editor only sends changed directions. Preserve sub-KiB/s values,
    /// and never rearm a completed target when saving a rate-only draft.
    pub(crate) async fn save_transfer_policies(
        &self, edits: &[TransferLimitEdit], download_kib: Option<u32>,
        upload_kib: Option<u32>, target: Option<u16>,
    ) -> Result<()> {
        const CHANGED: &str = "La selección ha cambiado. Vuelve a elegir las transferencias.";
        ensure!(download_kib.into_iter().chain(upload_kib).all(|rate| rate <= MAX_RATE_KIB),
            "Introduce un límite entre 0 y 976562 KiB/s.");
        ensure!(!edits.is_empty(), CHANGED);
        let _mutation = self.mutations.lock().await;
        let mut seen = HashSet::with_capacity(edits.len());
        let mut handles = Vec::with_capacity(edits.len());
        for edit in edits {
            ensure!(seen.insert(edit.id), CHANGED);
            handles.push(self.transfer_limit_handle(edit).context(CHANGED)?);
        }
        if target.is_some() {
            self.queue.settle_share_stops(&self.session, edits.iter().map(|e| (e.id, e.hash.as_str()))).await?;
        }
        self.session.replace_transfer_limits_batch(
            &handles,
            download_kib.map(|rate| rate * 1024),
            upload_kib.map(|rate| rate * 1024),
            target,
        ).await.context("No se pudieron guardar los límites")
    }
}

#[cfg(test)]
mod tests;
