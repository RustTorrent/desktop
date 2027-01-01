use std::{fs, io::ErrorKind, num::NonZeroU32, path::Path};

use anyhow::{Context, Result, ensure};
use librqbit::limits::LimitsConfig;
use serde::{Deserialize, Serialize};

mod schedule;
pub(crate) use schedule::{
    BandwidthControl, BandwidthStatus, ProfileChoice, ProfileDuration, Schedule, ScheduledChange,
    TemporaryProfile,
};
mod presentation;
pub(crate) use presentation::next_change_label;
mod transfer;
pub(crate) use transfer::{EffectiveLimit, LimitSource, TransferLimits};

// Shared by saved profiles, per-transfer limits and their numeric editors.
pub(crate) const MAX_RATE_KIB: u32 = 976_562;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Bandwidth {
    pub download_kib: u32,
    pub upload_kib: u32,
    pub alternative_download_kib: u32,
    pub alternative_upload_kib: u32,
    pub alternative: bool,
    pub schedule: Schedule,
}

impl Default for Bandwidth {
    fn default() -> Self {
        Self {
            download_kib: 0,
            upload_kib: 0,
            alternative_download_kib: 1024,
            alternative_upload_kib: 128,
            alternative: false,
            schedule: Schedule::default(),
        }
    }
}

impl Bandwidth {
    pub fn load(dir: &Path) -> Result<Self> {
        match fs::File::open(dir.join("bandwidth.json")) {
            Ok(file) => Ok(serde_json::from_reader(file)
                .context("No se pudieron leer los límites de velocidad")?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn validate(self) -> Result<()> {
        ensure!([self.download_kib, self.upload_kib, self.alternative_download_kib, self.alternative_upload_kib]
            .into_iter().all(|kib| kib <= MAX_RATE_KIB), "Introduce un límite entre 0 y 976562 KiB/s.");
        self.schedule.validate()
    }

    fn profile(self, alternative: bool) -> LimitsConfig {
        let (down, up) = if alternative {
            (self.alternative_download_kib, self.alternative_upload_kib)
        } else {
            (self.download_kib, self.upload_kib)
        };
        LimitsConfig { download_bps: NonZeroU32::new(down * 1024), upload_bps: NonZeroU32::new(up * 1024) }
    }

    #[cfg(test)]
    pub(crate) fn config(self) -> Result<LimitsConfig> {
        self.validate()?;
        Ok(self.profile(self.alternative))
    }

    /// Merge only the controls the editor changed; a detached settings window can outlive a mode switch.
    pub(crate) fn edited(mut self, previous: Self, draft: Self) -> Self {
        fn merge<T: Copy + Eq>(current: &mut T, previous: T, draft: T) {
            if previous != draft { *current = draft; }
        }
        merge(&mut self.download_kib, previous.download_kib, draft.download_kib);
        merge(&mut self.upload_kib, previous.upload_kib, draft.upload_kib);
        merge(&mut self.alternative_download_kib, previous.alternative_download_kib, draft.alternative_download_kib);
        merge(&mut self.alternative_upload_kib, previous.alternative_upload_kib, draft.alternative_upload_kib);
        merge(&mut self.alternative, previous.alternative, draft.alternative);
        merge(&mut self.schedule.enabled, previous.schedule.enabled, draft.schedule.enabled);
        merge(&mut self.schedule.days, previous.schedule.days, draft.schedule.days);
        merge(&mut self.schedule.start_minute, previous.schedule.start_minute, draft.schedule.start_minute);
        merge(&mut self.schedule.end_minute, previous.schedule.end_minute, draft.schedule.end_minute);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn legacy_limits_and_alternative_profile_keep_their_own_values_after_restart()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("session");
        fs::create_dir(&state)?;
        fs::write(
            state.join("bandwidth.json"),
            br#"{"downloadKib":750,"uploadKib":90}"#,
        )?;
        let downloads = temp.path().join("downloads");
        let engine = crate::Engine::new(downloads.clone(), state.clone(), false).await?;
        let standard = engine.bandwidth();
        assert_eq!(
            (
                standard.download_kib,
                standard.upload_kib,
                standard.alternative
            ),
            (750, 90, false)
        );
        let alternate = Bandwidth {
            alternative: true,
            alternative_download_kib: 150,
            alternative_upload_kib: 30,
            ..standard
        };
        engine.set_bandwidth(alternate).await?;
        assert_eq!(alternate.config()?.download_bps.unwrap().get(), 150 * 1024);
        engine.stop().await;
        drop(engine);
        let restored = crate::Engine::new(downloads, state, false).await?;
        assert_eq!(restored.bandwidth(), alternate);
        let back = Bandwidth {
            alternative: false,
            ..restored.bandwidth()
        };
        restored.set_bandwidth(back).await?;
        assert_eq!(back.config()?.upload_bps.unwrap().get(), 90 * 1024);
        assert_eq!(restored.bandwidth().alternative_upload_kib, 30);
        restored.stop().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn low_limit_accepts_a_full_block_and_is_restored() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("session");
        let root = temp.path().join("downloads");
        let engine = crate::Engine::new(root.clone(), state.clone(), false).await?;
        let low = Bandwidth {
            download_kib: 1,
            upload_kib: 0,
            ..Default::default()
        };
        assert_eq!(engine.set_bandwidth(low).await?, low);
        let limits = librqbit::limits::Limits::new(low.config()?);
        let block = NonZeroU32::new(16 * 1024).unwrap();
        limits.prepare_for_download(block).await?;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                limits.prepare_for_download(block)
            )
            .await
            .is_err()
        );
        assert!(
            engine
                .set_bandwidth(Bandwidth {
                    upload_kib: u32::MAX,
                    ..low
                })
                .await
                .is_err()
        );
        assert_eq!(engine.bandwidth(), low);
        engine.stop().await;
        drop(engine);
        let restored = crate::Engine::new(root, state, false).await?;
        assert_eq!(restored.bandwidth(), low);
        restored.stop().await;
        Ok(())
    }
}
