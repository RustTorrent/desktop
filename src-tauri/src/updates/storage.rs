use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use futures_util::StreamExt;

// Read both counts from one instant. The upper word is the announced length plus
// one, so an empty response and an unknown length remain distinguishable.
const _: () = assert!(super::LIMIT < u32::MAX as u64);

#[derive(Default)]
pub(crate) struct Progress {
    counts: AtomicU64,
}

impl Progress {
    pub(crate) fn snapshot(&self) -> (u64, Option<u64>) {
        let counts = self.counts.load(Ordering::Relaxed);
        (counts & u64::from(u32::MAX), (counts >> 32).checked_sub(1))
    }

    pub(super) fn begin(&self, total: Option<u64>) -> Result<()> {
        ensure!(total.unwrap_or(0) <= super::LIMIT, "El paquete supera el tamaño permitido.");
        self.counts.store(total.map_or(0, |n| (n + 1) << 32), Ordering::Relaxed);
        Ok(())
    }
}

struct CountWrites<'a, W> {
    file: &'a mut W,
    progress: &'a Progress,
}

impl<W: Write> Write for CountWrites<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes)?;
        // The stream limit bounds the low word, including partial writes.
        self.progress.counts.fetch_add(written as u64, Ordering::Relaxed);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> { self.file.flush() }
}

#[cfg(windows)]
const FULL: &str = "Libera espacio en la unidad de la carpeta temporal de Windows para preparar la actualización.";
#[cfg(windows)]
const QUOTA: &str = "La carpeta temporal de Windows ha alcanzado su cuota de almacenamiento. Libera espacio o amplía la cuota y vuelve a intentarlo.";

#[derive(Debug)]
struct SpaceError(String);

impl std::fmt::Display for SpaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SpaceError {}

#[cfg(windows)]
pub(crate) fn space_message(error: &anyhow::Error) -> Option<&str> {
    // An outer context can mention a path. Only the typed reason belongs in a notification.
    error.downcast_ref::<SpaceError>().map(|cause| cause.0.as_str())
}

#[cfg(all(windows, test))]
pub(crate) fn is_space_error(error: &anyhow::Error) -> bool {
    space_message(error).is_some()
}

pub(crate) fn staging_error(error: impl Into<anyhow::Error>) -> anyhow::Error {
    let error = error.into();
    #[cfg(windows)]
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        use librqbit::storage::filesystem::{disk_quota_exceeded, insufficient_disk_space};
        if disk_quota_exceeded(io) { return error.context(SpaceError(QUOTA.into())); }
        if insufficient_disk_space(io) { return error.context(SpaceError(FULL.into())); }
    }
    error
}

// Both files live on the staging volume. Count only bytes that still need to be written.
pub(crate) fn check_space(available: Option<u64>, package_bytes: u64, helper_bytes: u64) -> Result<()> {
    let Some(free) = available else { return Ok(()) };
    let required = u128::from(package_bytes) + u128::from(helper_bytes);
    let missing = required.saturating_sub(u128::from(free));
    if missing != 0 {
        let missing = crate::library_ui::format_bytes(u64::try_from(missing).unwrap_or(u64::MAX));
        // Both Settings and notifications localize operation errors on display.
        // Translating here too would feed French text back into Spanish patterns.
        return Err(SpaceError(format!(
            "Faltan {missing} en la unidad de la carpeta temporal de Windows para preparar la actualización."
        )).into());
    }
    Ok(())
}

#[cfg(all(windows, test))]
async fn write_windows_body(
    response: reqwest::Response, file: &mut impl Write, available: impl FnMut() -> Option<u64>, helper_bytes: u64,
    progress: &Progress,
) -> Result<()> {
    progress.begin(response.content_length())?;
    write_stream(response, file, available, helper_bytes, |_| {}, progress, &mut StreamSpace::new()).await
}

#[cfg(any(target_os = "linux", test))]
pub(super) async fn write_body(
    response: reqwest::Response, file: &mut impl Write, mut available: Option<u64>, authenticate: impl FnMut(&[u8]),
    progress: &Progress,
) -> Result<()> {
    progress.begin(response.content_length())?;
    write_stream(response, file, || available.take(), 0, authenticate, progress, &mut StreamSpace::new()).await
}

// Other downloads can consume the staging volume while a response is in flight.
// Bound the interval even for a stalled connection or one very large HTTP chunk.
const SPACE_INTERVAL: Duration = Duration::from_secs(1);
const SPACE_BLOCK: usize = 1024 * 1024;

pub(super) struct StreamSpace {
    remaining: Option<u64>,
    checked: Instant,
    since_check: usize,
}

impl StreamSpace {
    pub(super) fn new() -> Self {
        Self { remaining: None, checked: Instant::now(), since_check: 0 }
    }

    fn before_write(&mut self, now: Instant, len: usize, read: impl FnOnce() -> Option<u64>) {
        if self.since_check + len > SPACE_BLOCK || now.duration_since(self.checked) >= SPACE_INTERVAL {
            // A failed query must not erase the last known limit. A fresh reading
            // already reflects writes to disk, so never subtract them twice.
            if let Some(free) = read() { self.remaining = Some(free); }
            self.checked = now;
            self.since_check = 0;
        }
        self.since_check += len;
    }
}

pub(super) async fn write_stream(
    response: reqwest::Response,
    file: &mut impl Write,
    mut available: impl FnMut() -> Option<u64>,
    helper_bytes: u64,
    mut authenticate: impl FnMut(&[u8]),
    progress: &Progress,
    space: &mut StreamSpace,
) -> Result<()> {
    // On a range response these counts still describe the whole package. The
    // volume already includes the prefix. Keep its last known budget on query failure.
    let (mut size, announced) = progress.snapshot();
    space.remaining = available().or(space.remaining);
    space.checked = Instant::now();
    space.since_check = 0;
    check_space(space.remaining, announced.unwrap_or(0).saturating_sub(size), helper_bytes)?;
    let mut output = CountWrites { file, progress };
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        ensure!(chunk.len() as u64 <= super::LIMIT - size, "El paquete supera el tamaño permitido.");
        ensure!(size + chunk.len() as u64 <= announced.unwrap_or(super::LIMIT), "Tamaño de instalador no válido.");
        for bytes in chunk.chunks(SPACE_BLOCK) {
            space.before_write(Instant::now(), bytes.len(), &mut available);
            let len = bytes.len() as u64;
            let pending = announced.unwrap_or(0).saturating_sub(size).max(len);
            check_space(space.remaining, pending, helper_bytes)?;
            authenticate(bytes);
            output.write_all(bytes).map_err(staging_error)?;
            size += len;
            space.remaining = space.remaining.map(|free| free.saturating_sub(len));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(body: reqwest::Body) -> reqwest::Response {
        axum::http::Response::new(body).into()
    }

    fn chunked() -> reqwest::Response {
        let parts = futures_util::stream::iter([Ok::<_, io::Error>(b"first".as_slice()), Ok(b"second".as_slice())]);
        let body = response(reqwest::Body::wrap_stream(parts));
        assert_eq!(body.content_length(), None);
        body
    }

    #[test]
    fn stalled_stream_rechecks_free_space_before_the_next_small_write() {
        let start = Instant::now();
        let mut space = StreamSpace { remaining: Some(80), checked: start, since_check: 0 };
        space.before_write(start, 20, || panic!("should reuse the first reading"));
        space.before_write(start + SPACE_INTERVAL, 1, || Some(45));
        assert_eq!(space.remaining, Some(45));
        space.before_write(start + SPACE_INTERVAL * 2, 1, || None);
        assert_eq!(space.remaining, Some(45));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn concurrent_disk_use_stops_before_writing_into_the_helper_reserve() -> Result<()> {
        let helper = 1024;
        let block = SPACE_BLOCK as u64;
        let progress = Progress::default();
        // One HTTP chunk also exercises the bound on uninterrupted writes.
        let body = || response(vec![7; SPACE_BLOCK * 2 + 5].into());
        let mut output = Vec::new();
        let available = || Some(helper + if progress.snapshot().0 == 0 { 3 * block } else { block });
        let error = write_windows_body(body(), &mut output, available, helper, &progress).await.unwrap_err();
        assert!(is_space_error(&error));
        assert!(error.to_string().contains(&crate::library_ui::format_bytes(5)));
        assert_eq!(progress.snapshot(), (block, Some(block * 2 + 5)));
        assert_eq!(output.len(), SPACE_BLOCK);

        // Free bytes already exclude the previous writes. An exact fit is valid.
        output.clear();
        let exact = || Some(helper + 2 * block + 5 - progress.snapshot().0);
        write_windows_body(body(), &mut output, exact, helper, &progress).await?;
        assert_eq!(progress.snapshot(), (block * 2 + 5, Some(block * 2 + 5)));
        assert_eq!(output, vec![7; SPACE_BLOCK * 2 + 5]);
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn chunked_transfer_preserves_the_last_budget_if_a_repeat_query_fails() -> Result<()> {
        let helper = 1024;
        let block = SPACE_BLOCK as u64;
        for refreshed in [None, Some(helper + 4)] {
            let progress = Progress::default();
            let mut output = Vec::new();
            let parts = futures_util::stream::iter([Ok::<_, io::Error>(vec![0; SPACE_BLOCK]), Ok(vec![1; 5])]);
            let body = response(reqwest::Body::wrap_stream(parts));
            let initial = if refreshed.is_none() { block + 4 } else { block + 100 };
            let available = || if progress.snapshot().0 == 0 { Some(helper + initial) } else { refreshed };
            let error = write_windows_body(body, &mut output, available, helper, &progress).await.unwrap_err();
            assert!(is_space_error(&error));
            assert!(error.to_string().contains(&crate::library_ui::format_bytes(1)));
            assert_eq!(progress.snapshot(), (block, None));
            assert_eq!(output.len(), SPACE_BLOCK);
        }
        Ok(())
    }

    #[tokio::test]
    async fn progress_reports_written_bytes_without_guessing_a_chunked_total() -> Result<()> {
        let progress = Progress::default();
        let mut output = Vec::new();
        let mut snapshots = Vec::new();
        assert_eq!(progress.snapshot(), (0, None));
        write_body(chunked(), &mut output, None, |_| snapshots.push(progress.snapshot()), &progress).await?;
        assert_eq!(snapshots, [(0, None), (5, None)]);
        assert_eq!(progress.snapshot(), (11, None));
        assert_eq!(output.as_slice(), b"firstsecond");

        output.clear();
        let known = response(b"abc".as_slice().into());
        write_body(known, &mut output, None, |_| assert_eq!(progress.snapshot(), (0, Some(3))), &progress).await?;
        assert_eq!(progress.snapshot(), (3, Some(3)));
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn room_for_the_installer_alone_does_not_cover_the_helper() -> Result<()> {
        let payload = b"update fixture";
        let helper = 32 * 1024 * 1024;
        let total = helper + payload.len() as u64;
        let mut output = Vec::new();
        let progress = Progress::default();
        let error = write_windows_body(response(payload.as_slice().into()), &mut output, || Some(total - 1), helper, &progress)
            .await.unwrap_err();
        assert!(is_space_error(&error));
        assert!(error.to_string().contains(&crate::library_ui::format_bytes(1)));
        assert!(output.is_empty());
        assert_eq!(progress.snapshot(), (0, Some(payload.len() as u64)));
        write_windows_body(response(payload.as_slice().into()), &mut output, || Some(total), helper, &progress).await?;
        assert_eq!(output.as_slice(), payload);
        assert_eq!(progress.snapshot(), (payload.len() as u64, Some(payload.len() as u64)));
        assert!(is_space_error(&check_space(Some(u64::MAX), u64::MAX, 1).unwrap_err()));
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn unknown_length_keeps_room_for_the_helper_before_each_chunk() -> Result<()> {
        let helper = 2048;
        let mut output = Vec::new();
        let progress = Progress::default();
        let error = write_windows_body(chunked(), &mut output, || Some(helper - 1), helper, &progress).await.unwrap_err();
        assert!(is_space_error(&error));
        assert!(output.is_empty());
        let error = write_windows_body(chunked(), &mut output, || Some(helper + 10), helper, &progress).await.unwrap_err();
        assert!(is_space_error(&error));
        assert!(error.to_string().contains(&crate::library_ui::format_bytes(1)));
        assert_eq!(output.as_slice(), b"first");
        assert_eq!(progress.snapshot(), (5, None));
        for mut free in [Some(helper + 11), None] {
            output.clear();
            write_windows_body(chunked(), &mut output, || free.take(), helper, &progress).await?;
            assert_eq!(output.as_slice(), b"firstsecond");
        }
        Ok(())
    }

    #[tokio::test]
    async fn package_space_uses_the_announced_length_before_reading_the_body() -> Result<()> {
        let payload = b"update fixture";
        let size = payload.len() as u64;
        let mut output = Vec::new();
        let progress = Progress::default();
        let error = write_body(response(payload.as_slice().into()), &mut output, Some(size - 1),
            |_| panic!("the body must not be read when the package cannot fit"), &progress).await.unwrap_err();
        assert!(error.to_string().contains(&crate::library_ui::format_bytes(1)));
        assert!(output.is_empty());
        for available in [Some(size), None] {
            output.clear();
            write_body(response(payload.as_slice().into()), &mut output, available, |_| {}, &progress).await?;
            assert_eq!(output.as_slice(), payload);
        }
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn package_space_reports_a_late_failure_and_discards_the_partial_msi() -> Result<()> {
        use crate::updates::guard::Stage;

        struct LimitedFile<'a> { file: &'a mut std::fs::File, remaining: usize, code: i32 }

        impl Write for LimitedFile<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.remaining == 0 { return Err(io::Error::from_raw_os_error(self.code)); }
                let n = self.file.write(&bytes[..bytes.len().min(self.remaining)])?;
                self.remaining -= n;
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> { self.file.flush() }
        }

        for (code, message) in [(112, FULL), (1295, QUOTA)] {
            let (mut file, stage) = Stage::create()?;
            let path = stage.package_path().to_owned();
            let progress = Progress::default();
            let mut writer = LimitedFile { file: &mut file, remaining: 7, code };
            let error = write_windows_body(chunked(), &mut writer, || Some(11 + 1024), 1024, &progress).await.unwrap_err();
            assert!(is_space_error(&error));
            assert_eq!(error.to_string(), message);
            assert_eq!(file.metadata()?.len(), 7);
            assert_eq!(progress.snapshot(), (7, None));
            drop(file);
            drop(stage);
            assert!(!path.try_exists()?);
        }
        let denied = staging_error(io::Error::from_raw_os_error(5));
        assert!(!is_space_error(&denied));
        assert_eq!(denied.downcast_ref::<io::Error>().unwrap().raw_os_error(), Some(5));
        Ok(())
    }
}
