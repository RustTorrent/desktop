use std::num::NonZeroU32;

use anyhow::{Result, ensure};
use librqbit::limits::LimitsConfig;

use super::MAX_RATE_KIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LimitSource {
    Unlimited,
    Transfer,
    Profile,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EffectiveLimit {
    pub rate: Option<NonZeroU32>,
    pub source: LimitSource,
}

impl EffectiveLimit {
    pub(crate) fn new(transfer: Option<NonZeroU32>, profile: Option<NonZeroU32>) -> Self {
        let (rate, source) = match (transfer, profile) {
            (None, None) => (None, LimitSource::Unlimited),
            (Some(rate), None) => (Some(rate), LimitSource::Transfer),
            (None, Some(rate)) => (Some(rate), LimitSource::Profile),
            (Some(local), Some(shared)) => match local.cmp(&shared) {
                std::cmp::Ordering::Less => (Some(local), LimitSource::Transfer),
                std::cmp::Ordering::Greater => (Some(shared), LimitSource::Profile),
                std::cmp::Ordering::Equal => (Some(local), LimitSource::Both),
            },
        };
        Self { rate, source }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TransferLimits {
    pub download_kib: u32,
    pub upload_kib: u32,
}

impl From<LimitsConfig> for TransferLimits {
    fn from(config: LimitsConfig) -> Self {
        let kib = |bps: Option<NonZeroU32>| bps.map_or(0, |rate| rate.get().div_ceil(1024));
        Self { download_kib: kib(config.download_bps), upload_kib: kib(config.upload_bps) }
    }
}

impl TransferLimits {
    /// Takes a validated field, in KiB/s, and returns the byte rate saving it would apply.
    pub(crate) fn preview_direction(draft_kib: u32, previous_kib: u32, live: Option<NonZeroU32>) -> Option<NonZeroU32> {
        if draft_kib == previous_kib {
            // Preserve concurrent edits and exact byte rates in untouched directions.
            live
        } else {
            debug_assert!(draft_kib <= MAX_RATE_KIB);
            NonZeroU32::new(draft_kib * 1024)
        }
    }

    pub(crate) fn apply(self, previous: Self, live: LimitsConfig) -> Result<LimitsConfig> {
        ensure!(self.download_kib <= MAX_RATE_KIB && self.upload_kib <= MAX_RATE_KIB,
            "Introduce un límite entre 0 y 976562 KiB/s.");
        Ok(LimitsConfig {
            download_bps: Self::preview_direction(self.download_kib, previous.download_kib, live.download_bps),
            upload_bps: Self::preview_direction(self.upload_kib, previous.upload_kib, live.upload_bps),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;

    const TORRENT: &[u8] =
        b"d4:infod6:lengthi5e4:name9:sound.wav12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";

    #[test]
    fn the_effective_rate_keeps_the_binding_source_and_compares_exact_bytes() {
        let low = NonZeroU32::new(1023);
        let high = NonZeroU32::new(1024);
        for (transfer, profile, rate, source) in [
            (None, None, None, LimitSource::Unlimited),
            (low, None, low, LimitSource::Transfer),
            (None, high, high, LimitSource::Profile),
            (low, high, low, LimitSource::Transfer),
            (high, low, low, LimitSource::Profile),
            (high, high, high, LimitSource::Both),
        ] {
            assert_eq!(EffectiveLimit::new(transfer, profile), EffectiveLimit { rate, source });
        }
    }

    #[test]
    fn the_editor_preview_and_save_preserve_the_exact_live_rate_in_untouched_directions() -> Result<()> {
        let original = LimitsConfig { download_bps: NonZeroU32::new(300), upload_bps: NonZeroU32::new(1025) };
        let previous = TransferLimits::from(original);
        assert_eq!(previous, TransferLimits { download_kib: 1, upload_kib: 2 });
        let live = LimitsConfig { upload_bps: NonZeroU32::new(990), ..original };
        for (download_kib, expected_download) in [(1, original.download_bps), (0, None), (4, NonZeroU32::new(4096))] {
            let draft = TransferLimits { download_kib, ..previous };
            let preview = TransferLimits::preview_direction(draft.download_kib, previous.download_kib, live.download_bps);
            assert_eq!(preview, expected_download);
            assert_eq!(draft.apply(previous, live)?, LimitsConfig { download_bps: preview, ..live });
        }
        Ok(())
    }

    #[tokio::test]
    async fn local_rates_merge_editor_changes_and_survive_pause_restart_and_failed_saves() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("session");
        let downloads = temp.path().join("downloads");
        let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
        let id = engine.import_prepared(TORRENT.to_vec(), None, vec![], true, None).await?.id;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        let hash = handle.info_hash().as_string();
        let previous = engine.begin_transfer_limits(id, &hash)?;
        assert_eq!(previous.previous, TransferLimits::default());
        let global = engine.bandwidth();
        let down = TransferLimits { download_kib: 19, upload_kib: 0 };
        let up = TransferLimits { download_kib: 0, upload_kib: 7 };
        let both = TransferLimits { upload_kib: 7, ..down };
        engine.save_transfer_limits(&previous, down).await?;
        engine.save_transfer_limits(&previous, up).await?;
        assert_eq!(engine.transfer_limits(id, &hash)?, both);
        assert_eq!(engine.bandwidth(), global);
        assert!(handle.is_paused());
        assert!(engine.transfer_limits(id, "old hash").is_err());

        let adjusted = engine.begin_transfer_limits(id, &hash)?;
        assert!(engine.save_transfer_limits(&adjusted, TransferLimits {
            upload_kib: MAX_RATE_KIB + 1, ..both
        }).await.is_err());
        let broken = state.join("session.json.tmp");
        std::fs::create_dir(&broken)?;
        assert!(engine.save_transfer_limits(&adjusted, TransferLimits::default()).await.is_err());
        assert_eq!(engine.transfer_limits(id, &hash)?, both);
        std::fs::remove_dir(broken)?;
        engine.resume(id).await?;
        engine.pause(id).await?;
        assert_eq!(engine.transfer_limits(id, &hash)?, both);
        engine.stop().await;
        drop(handle);
        drop(engine);

        let engine = Engine::new(downloads, state.clone(), false).await?;
        assert_eq!(engine.transfer_limits(id, &hash)?, both);
        assert!(engine.handle(id)?.is_paused());
        let edit = engine.begin_transfer_limits(id, &hash)?;
        engine.save_transfer_limits(&edit, TransferLimits::default()).await?;
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(state.join("session.json"))?)?;
        assert!(json["torrents"][id.to_string()].get("ratelimits").is_none());
        engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn reused_hash_and_numeric_id_cannot_apply_a_previous_transfer_limit_edit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::new(temp.path().join("downloads"), temp.path().join("state"), false).await?;
        let id = engine.import_prepared(TORRENT.to_vec(), None, vec![], true, None).await?.id;
        let old = engine.handle(id)?;
        old.wait_until_initialized().await?;
        let hash = old.info_hash().as_string();
        let previous = engine.begin_transfer_limits(id, &hash)?;
        engine.remove(id).await?;
        let next = engine.import_prepared(TORRENT.to_vec(), None, vec![], true, None).await?.id;
        assert_eq!(next, id);
        assert!(!previous.same_transfer(&engine.begin_transfer_limits(next, &hash)?));
        assert!(engine.transfer_limit_edit_rates(&previous).is_err());
        assert!(engine.save_transfer_limits(&previous, TransferLimits { download_kib: 3, upload_kib: 4 }).await.is_err());
        assert_eq!(engine.transfer_limits(next, &hash)?, TransferLimits::default());
        engine.stop().await;
        Ok(())
    }
}
