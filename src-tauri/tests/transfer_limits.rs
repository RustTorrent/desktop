//! Check the public limiter used by both sessions and individual transfers.
use librqbit::limits::{Limits, LimitsConfig};
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

#[tokio::test]
async fn sustained_uploads_and_downloads_cannot_spend_the_next_blocks_early() {
    let rate = NonZeroU32::new(500 * 1024 * 1024).unwrap();
    let block = NonZeroU32::new(16 * 1024).unwrap();
    let blocks = rate.get() / block.get();
    let limits = Limits::new(LimitsConfig {
        upload_bps: Some(rate),
        download_bps: Some(rate),
    });

    for upload in [false, true] {
        // Drain the initial one-second burst and request a quarter second
        // more in normal peer blocks. Only the lower bound matters. A busy
        // runner may take longer, but the limiter must never finish early.
        let start = Instant::now();
        for _ in 0..blocks + blocks / 4 {
            if upload {
                limits.prepare_for_upload(block).await.unwrap();
            } else {
                limits.prepare_for_download(block).await.unwrap();
            }
        }
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(250), "upload={upload}, elapsed={elapsed:?}");
    }
}
