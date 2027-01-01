use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use tokio::sync::SemaphorePermit;

use super::DECODER;
use crate::stream::ReadActivity;
use crate::watch::decoder::matroska::{
    PREFIX_LIMIT,
    preview::{CUES_LIMIT, PreviewGop, PreviewTrack, WINDOW_LIMIT},
};

pub(super) enum Header {
    Known(Arc<PreviewTrack>),
    Growing { next: u64, parsed: OnceLock<Option<Arc<PreviewTrack>>> },
}

impl Header {
    pub(super) fn new(track: Option<PreviewTrack>, prefix: Option<(&[u8], u64)>) -> Option<Self> {
        if let Some(track) = track {
            return Some(Self::Known(Arc::new(track)));
        }
        let (bytes, size) = prefix?;
        let next = bytes.len() as u64;
        let magic = [0x1a, 0x45, 0xdf, 0xa3];
        let matched = bytes.len().min(magic.len());
        (matched > 0 && bytes[..matched] == magic[..matched] && next < size.min(PREFIX_LIMIT as u64))
            .then(|| Self::Growing { next, parsed: OnceLock::new() })
    }

    pub(super) async fn resolve(&self, source: &ReadActivity) -> Option<Arc<PreviewTrack>> {
        let (mut next, parsed) = match self {
            Self::Known(track) => return Some(track.clone()),
            Self::Growing { next, parsed } => (*next, parsed),
        };
        if let Some(result) = parsed.get() {
            return result.clone();
        }
        let size = source.file_bytes();
        while source.wait_for_verified_offsets(&[next]).await {
            let bytes = source.verified_window(0, PREFIX_LIMIT).await?;
            let track = PreviewTrack::from_prefix(&bytes, size).map(Arc::new);
            if track.is_some() || bytes.len() as u64 >= size.min(PREFIX_LIMIT as u64) {
                return parsed.get_or_init(|| track).clone();
            }
            if bytes.len() as u64 <= next {
                return None;
            }
            next = bytes.len() as u64;
        }
        None
    }
}

struct Window {
    start: u64,
    limit: usize,
    bytes: Vec<u8>,
}

impl Window {
    fn new(start: u64, file_size: u64, limit: usize) -> Self {
        let limit = file_size.saturating_sub(start).min(limit as u64) as usize;
        Self { start, limit, bytes: Vec::new() }
    }

    fn next_offset(&self) -> Option<u64> {
        (self.bytes.len() < self.limit).then(|| self.start + self.bytes.len() as u64)
    }

    async fn extend(&mut self, source: &ReadActivity) -> Option<()> {
        if let Some(offset) = self.next_offset() {
            let tail = source.verified_window(offset, self.limit - self.bytes.len()).await?;
            if self.bytes.is_empty() {
                self.bytes = tail;
            } else {
                self.bytes.extend_from_slice(&tail);
            }
        }
        Some(())
    }
}

pub(super) async fn prepare(
    source: &ReadActivity, track: &Arc<PreviewTrack>, at: i64,
) -> Option<(SemaphorePermit<'static>, PreviewGop)> {
    let size = source.file_bytes();
    let mut index = track.cues_offset().map(|start| Window::new(start, size, CUES_LIMIT));
    let mut video = Window::new(track.first_cluster(), size, WINDOW_LIMIT);
    loop {
        let slot = DECODER.acquire().await.ok()?;
        if let Some(cues) = &mut index {
            cues.extend(source).await?;
            if let Some(start) = track.cluster_from_cues(&cues.bytes, at) {
                if start != video.start {
                    video = Window::new(start, size, WINDOW_LIMIT);
                }
                index = None;
            }
        }
        video.extend(source).await?;
        let gaps = [video.next_offset(), index.as_ref().and_then(Window::next_offset)];
        let parser = track.clone();
        let (slot, retained, result) = tokio::task::spawn_blocking(move || {
            let result = parser.preview(&video.bytes, video.start, at);
            (slot, video, result)
        }).await.ok()?;
        if let Some(gop) = result {
            return Some((slot, gop));
        }
        drop(slot);
        video = retained;
        let gaps: Vec<_> = gaps.into_iter().flatten().collect();
        if gaps.is_empty() || !source.wait_for_verified_offsets(&gaps).await {
            return None;
        }
        // A fast peer can fill multiple adjacent pieces together. Append new
        // bytes to the retained window once this burst has had time to land.
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn next_offset_follows_the_verified_prefix_within_the_file_and_budget() {
        let mut tail = Window::new(12, 15, 8);
        assert_eq!(tail.next_offset(), Some(12));
        tail.bytes.resize(2, 0);
        assert_eq!(tail.next_offset(), Some(14));
        tail.bytes.push(0);
        assert_eq!(tail.next_offset(), None);
        let mut capped = Window::new(12, 200, 3);
        capped.bytes.resize(3, 0);
        assert_eq!(capped.next_offset(), None);
        assert_eq!(Window::new(u64::MAX, u64::MAX, 64).next_offset(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn a_pending_scene_becomes_available_after_a_peer_supplies_its_pieces() -> anyhow::Result<()> {
        check_pending_scene(None).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "requires packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
    async fn one_paused_seek_displays_its_frame_after_the_missing_pieces_arrive() -> anyhow::Result<()> {
        let resources = std::env::var_os("RUSTTORRENT_TEST_MEDIA_DIR").context("packaged media directory")?;
        check_pending_scene(Some(std::path::Path::new(&resources))).await
    }

    async fn check_pending_scene(resources: Option<&std::path::Path>) -> anyhow::Result<()> {
        use crate::engine::Engine;
        use librqbit::{CreateTorrentOptions, ListenerOptions, Session, SessionOptions};
        use std::fs;
        use tokio::time::timeout;

        const MOVIE: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/fixtures/vfr-avc-aac.mkv"));
        const PIECE: usize = 16 * 1024;
        // Increase the EBML header with legal Void padding. The segment and all
        // its relative offsets are unchanged, but Tracks is now in piece two.
        assert_eq!(&MOVIE[..5], &[0x1a, 0x45, 0xdf, 0xa3, 0xa3]);
        let vint = |n: usize| (0x20_0000 | n as u32).to_be_bytes();
        let mut payload = MOVIE[..4].to_vec();
        payload.extend_from_slice(&vint(35 + 4 + PIECE)[1..]);
        payload.extend_from_slice(&MOVIE[5..40]);
        payload.push(0xec);
        payload.extend_from_slice(&vint(PIECE)[1..]);
        payload.resize(payload.len() + PIECE, 0);
        payload.extend_from_slice(&MOVIE[40..]);
        let dir = tempfile::tempdir()?;
        let seed = dir.path().join("seed");
        fs::create_dir(&seed)?;
        let movie = seed.join("movie.mkv");
        fs::write(&movie, &payload)?;
        let peer = Session::new_with_opts(seed, SessionOptions {
            listen: Some(ListenerOptions { listen_addr: ([127, 0, 0, 1], 0).into(), ..Default::default() }),
            dht: None, disable_trackers: true, disable_local_service_discovery: true, ipv4_only: true,
            ..Default::default()
        }).await?;
        let (metadata, handle) = peer.create_and_serve_torrent(&movie, CreateTorrentOptions {
            piece_length: Some(PIECE as u32), ..Default::default()
        }).await?;
        handle.wait_until_completed().await?;
        let hash = metadata.info_hash().as_string();
        let downloads = dir.path().join("downloads");
        let folder = downloads.join(&hash);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("movie.mkv"), &payload[..PIECE])?;
        let engine = Engine::new(downloads, dir.path().join("session"), false).await?;
        let id = engine.import_prepared(metadata.as_bytes()?.to_vec(), None,
            vec![peer.listen_addr().unwrap()], true, None).await?.id;
        engine.handle(id)?.wait_until_initialized().await?;
        let (_, source) = engine.observed_media_url(id, 0, &hash).await?;
        let size = payload.len() as u64;
        assert!(PreviewTrack::from_prefix(&payload[..PIECE], size).is_none());
        if let Some(resources) = resources {
            let mut still = super::super::Still::new(None, Some((&payload[..PIECE], size)));
            let stop = tokio_util::sync::CancellationToken::new();
            still.request(3290, &source, &stop, &tokio::runtime::Handle::current(), resources, [160, 96]);
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(still.take().is_none());
            assert_eq!(engine.files(id)?[0].progress_bytes, Some(PIECE as u64));
            engine.resume(id).await?;
            let (at, image) = timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(ready) = still.take() { break ready; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await?;
            assert_eq!((at, image.media_pts_us), (3290, Some(3_250_000)));
            assert_eq!((image.width, image.height), (160, 96));
            for (x, y, rgb) in [(99, 10, [255u8, 128, 22]), (58, 38, [39, 89, 255]), (35, 66, [0, 255, 0])] {
                let i = (y * image.width + x) * 4;
                assert!(image.rgba[i..i + 3].iter().zip(rgb).all(|(&actual, expected)| actual.abs_diff(expected) <= 6));
            }
            assert!(source.first_request().is_none());
            return Ok(());
        }
        let header = Header::new(None, Some((&payload[..PIECE], size))).context("incomplete EBML header")?;
        let pending = async {
            let track = header.resolve(&source).await?;
            let (_slot, gop) = prepare(&source, &track, 3290).await?;
            Some(gop.timestamps_us[gop.selected])
        };
        // Also start a seek with already identified Tracks but missing video.
        let known = Arc::new(PreviewTrack::from_prefix(&payload, size).context("complete EBML header")?);
        let identified = async {
            let (_slot, gop) = prepare(&source, &known, 3290).await?;
            Some(gop.timestamps_us[gop.selected])
        };
        tokio::pin!(pending);
        tokio::pin!(identified);
        assert!(timeout(Duration::from_millis(200), &mut pending).await.is_err());
        assert!(timeout(Duration::from_millis(200), &mut identified).await.is_err());
        assert_eq!(engine.files(id)?[0].progress_bytes, Some(PIECE as u64));
        engine.resume(id).await?;
        let results = timeout(Duration::from_secs(15), async { tokio::join!(pending, identified) }).await?;
        assert_eq!(results, (Some(3_250_000), Some(3_250_000)));
        assert!(source.first_request().is_none());
        Ok(())
    }
}
