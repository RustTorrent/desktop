use super::*;
use crate::{engine::Engine, network_settings::NetworkSettings};

#[test]
#[ignore = "requires packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
fn paused_images_match_the_source_frames_at_variable_rate_boundaries() -> Result<()> {
    use super::matroska::preview::{PreviewTrack, marker_gap_ms};
    use anyhow::Context;

    let resources = PathBuf::from(std::env::var("RUSTTORRENT_TEST_MEDIA_DIR")?);
    let file = include_bytes!("../../../../scripts/fixtures/color-bars-hevc.mkv");
    let track = PreviewTrack::from_prefix(file, file.len() as u64).unwrap();
    let first = track.first_cluster();
    // Red channel at four points across the middle row, measured on an
    // independent FFmpeg decode of the source. The preceding pictures differ.
    for (at, reference) in [
        (166, [118u8, 189, 249, 55]),
        (1_000, [166, 231, 36, 101]),
        (4_000, [30, 95, 160, 225]),
    ] {
        let gop = track.preview(&file[first as usize..], first, at).unwrap();
        let frame = crate::player::paused_frame::decode(
            &resources,
            &gop.bytes,
            marker_gap_ms(gop.timestamps_us.len()),
            (gop.selected, gop.timestamps_us.len()),
            track.dimensions(),
            [1920, 1080],
            || false,
        )
        .with_context(|| format!("no marked video frame for {at} ms"))?.frame;
        ensure!([frame.width, frame.height] == [160, 96]);
        for (x, expected) in [6, 46, 86, 126].into_iter().zip(reference) {
            let red = frame.rgba[(48 * frame.width + x) * 4];
            ensure!(
                red.abs_diff(expected) <= 5,
                "wrong picture at {at} ms: x={x}, red={red}, expected {expected}"
            );
        }
    }
    Ok(())
}

async fn check_ordered_edition(player: &Decoder, start: Option<i64>) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(15);
    let mut duration = 0;
    let mut chapters = None;
    let mut named_tracks = false;
    let mut expected_picture = false;
    let mut target_time = start.is_none();
    while Instant::now() < until {
        for event in player.events() {
            match event {
                Event::Status(status) => {
                    duration = status.length_ms;
                    if let Some(start) = start {
                        target_time |= (start - 200..=start + 1_000).contains(&status.time_ms);
                    }
                }
                Event::Chapters(value) => {
                    let names: Vec<_> = value
                        .entries
                        .iter()
                        .map(|chapter| (chapter.name.clone(), chapter.start_ms))
                        .collect();
                    chapters = Some((value.title, names));
                }
                Event::Tracks(value) => {
                    named_tracks = ["Harbour voices", "Voces del puerto"]
                        .iter()
                        .all(|name| value.audio.iter().any(|track| track.name.contains(*name)))
                        && ["Harbour captions", "Cartelas del puerto"]
                            .iter()
                            .all(|name| {
                                value
                                    .subtitles
                                    .iter()
                                    .any(|track| track.name.contains(*name))
                            });
                }
                Event::Failed(message)
                | Event::Notice(message)
                | Event::SeekRejected(_, message) => {
                    anyhow::bail!("edition playback from {start:?}: {message}")
                }
                _ => (),
            }
        }
        if !expected_picture && let Some(frame) = player.next_frame(start) {
            let offset = (frame.height / 4 * frame.width + frame.width / 2) * 4;
            let [red, green, blue, _]: [u8; 4] = frame.rgba[offset..offset + 4].try_into().unwrap();
            // Linear playback at both times is red. The ordered cut opens blue
            // and reaches a green frame at the saved scene's offset.
            ensure!(
                red <= blue.max(green).saturating_add(80),
                "presented a red frame before the expected picture from {start:?}"
            );
            expected_picture = if start.is_some() {
                green > blue.saturating_add(80)
            } else {
                blue > green.saturating_add(80)
            };
        }
        if expected_picture
            && target_time
            && named_tracks
            && duration == 8_000
            && let Some((1, entries)) = &chapters
            && matches!(&entries[..], [(first, 0), (second, 4_000)] if first == "First blue" && second == "Then red")
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    anyhow::bail!(
        "ordered edition from {start:?}: duration {duration}, chapters {chapters:?}, \
         named tracks {named_tracks}, expected picture {expected_picture}, reached target time {target_time}"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires Python 3 and the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn plays_the_default_edition_and_its_saved_scene() -> Result<()> {
    let _session = TEST_PLAYBACK.lock().await;
    let resources = PathBuf::from(std::env::var("RUSTTORRENT_TEST_MEDIA_DIR")?);
    ensure!(
        resources.is_absolute(),
        "Specify the absolute installation directory"
    );
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let source = dir.join("edition.mkv");
    let generator =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scripts/make_matroska_editions.py");
    let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .args([generator.as_path(), source.as_path()])
        .output()?;
    ensure!(
        output.status.success(),
        "Matroska fixture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (desktop, file) = open_movie(dir, &source, resources).await?;
    let ctx = egui::Context::default();
    for start in [None, Some(1_200)] {
        let player = Decoder::spawn(
            file.clone(),
            desktop.clone(),
            &ctx,
            None,
            start.map(InputStart::scene),
        );
        check_ordered_edition(&player, start).await?;
    }
    desktop.engine.stop().await;
    Ok(())
}

async fn open_movie(
    dir: &Path,
    source: &Path,
    resources: PathBuf,
) -> Result<(Arc<Desktop>, Arc<WatchFile>)> {
    open_movie_with_bytes(dir, source, resources, None).await
}

async fn open_movie_with_bytes(
    dir: &Path,
    source: &Path,
    resources: PathBuf,
    verified: Option<&[u8]>,
) -> Result<(Arc<Desktop>, Arc<WatchFile>)> {
    let filename = source.file_name().unwrap().to_str().unwrap();
    let torrent = librqbit::create_torrent(
        source,
        librqbit::CreateTorrentOptions {
            piece_length: verified.map(|_| 16 * 1024),
            ..Default::default()
        },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    let downloads = dir.join("downloads");
    let hash = torrent.info_hash().as_string();
    let folder = downloads.join(&hash);
    fs::create_dir_all(&folder)?;
    if let Some(bytes) = verified {
        fs::write(folder.join(filename), bytes)?;
    } else {
        fs::copy(source, folder.join(filename))?;
    }
    let engine = Engine::new(downloads.clone(), dir.join("session"), false).await?;
    let id = engine.add_bytes(torrent.as_bytes()?.to_vec()).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    let desktop = Arc::new(Desktop {
        engine,
        downloads,
        network: NetworkSettings::load(dir)?,
        runtime: tokio::runtime::Handle::current(),
        resources,
        state_dir: dir.into(),
        restart: false.into(),
    });
    let file = Arc::new(WatchFile {
        id,
        hash,
        index: 0,
        name: filename.into(),
        audio_only: false,
    });
    Ok((desktop, file))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires Python 3 and the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn active_movie_starts_without_peers_when_the_seek_index_is_missing_or_split() -> Result<()> {
    use super::packaged_test::wait_for;
    use anyhow::Context;

    let _session = TEST_PLAYBACK.lock().await;
    let resources = PathBuf::from(std::env::var("RUSTTORRENT_TEST_MEDIA_DIR")?);
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("opening.mkv");
    let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts"))
        .args(["-B", "-m", "fixtures.partial_matroska"])
        .arg(&source)
        .output()?;
    ensure!(output.status.success(), "HEVC fixture: {}", String::from_utf8_lossy(&output.stderr));
    let movie = fs::read(&source)?;
    const PIECE: usize = 16 * 1024;
    let prefix = 32 * PIECE;
    let cues = matroska::inspect_header(&movie[..prefix], movie.len() as u64)
        .and_then(|header| header.cues_offset).context("missing Cues pointer")? as usize;
    let index_piece = cues / PIECE * PIECE;
    assert!(prefix < index_piece && index_piece + PIECE < movie.len());
    for split in [false, true] {
        let dir = temp.path().join(if split { "split" } else { "absent" });
        let mut bytes = vec![0; movie.len()];
        bytes[..prefix].copy_from_slice(&movie[..prefix]);
        if split {
            bytes[index_piece..index_piece + PIECE].copy_from_slice(&movie[index_piece..index_piece + PIECE]);
        }
        let (desktop, file) = open_movie_with_bytes(&dir, &source, resources.clone(), Some(&bytes)).await?;
        let torrent = desktop.engine.handle(file.id)?;
        assert!(!torrent.is_paused());
        assert_eq!(torrent.file_byte_verified(0, cues as u64), split);
        assert!(!torrent.file_byte_verified(0, movie.len() as u64 - 1));
        let verified = torrent.stats_without_file_progress().progress_bytes;
        assert_eq!(verified, (prefix + usize::from(split) * PIECE) as u64);

        // A native demuxer may play the first cluster without fetching Cues.
        // Exercise that lookup explicitly on an independent reader, then let
        // the real player choose its own sequence of requests.
        let (url, probe) = desktop.engine.observed_media_url(file.id, file.index, &file.hash).await?;
        probe.set_optional_index(cues as u64, true);
        let response = reqwest::Client::builder().no_proxy().build()?
            .get(url).header("Range", format!("bytes={cues}-"))
            .timeout(Duration::from_secs(2)).send().await?;
        assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.bytes().await?.is_empty());
        assert!(probe.skipped_local_index());
        assert!(!probe.retry_index_on_seek().await);
        drop(probe);

        let player = Decoder::spawn(file.clone(), desktop.clone(), &egui::Context::default(), None, None);
        let mut picture = false;
        wait_for(&player, "playing verified clusters without waiting for Cues", |event| {
            if matches!(event, Event::FirstPicture(_)) { picture = true; }
            picture && matches!(event, Event::Status(s) if s.state == PlayState::Playing && s.time_ms >= 500)
        }).await?;
        let reader = player.read_activity().context("missing local reader")?;
        assert!(!reader.retry_index_on_seek().await);
        assert!(player.next_frame(None).is_some());
        assert_eq!(torrent.stats_without_file_progress().progress_bytes, verified);
        assert_eq!(fs::read(desktop.downloads.join(&file.hash).join(&file.name))?, bytes);
        drop(reader);
        drop(player);
        desktop.engine.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn seeks_in_a_paused_movie_with_audio_and_returns_to_live_pictures() -> Result<()> {
    use super::packaged_test::wait_for;
    use anyhow::Context;

    let _session = TEST_PLAYBACK.lock().await;
    let resources = PathBuf::from(std::env::var("RUSTTORRENT_TEST_MEDIA_DIR")?);
    let temp = tempfile::tempdir()?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/fixtures/vfr-avc-aac.mkv");
    let (desktop, file) = open_movie(temp.path(), &source, resources).await?;
    let player = Decoder::spawn(file, desktop.clone(), &egui::Context::default(), None, None);
    let (mut audio_selected, mut playing) = (false, false);
    wait_for(&player, "AVC movie with selected AAC audio", |event| {
        match event {
            Event::Tracks(t) => {
                audio_selected =
                    t.audio_id >= 0 && t.audio.iter().any(|track| track.id == t.audio_id)
            }
            Event::Status(s) => playing = s.state == PlayState::Playing && s.time_ms > 0,
            _ => (),
        }
        audio_selected && playing
    })
    .await?;
    player.send(Command::Pause(true)).unwrap();
    wait_for(
        &player,
        "pause before seeking",
        |event| matches!(event, Event::Status(s) if s.state == PlayState::Paused),
    )
    .await?;

    // Source PTS and RGB pixels come from a separate FFmpeg decode. Audio
    // begins first and the first visible video sample starts at 250 ms.
    let mut paused_picture = Vec::new();
    for (at, pts, samples) in [
        (
            1_290,
            1_250_000,
            [
                (99, 11, [249u8, 115, 14]),
                (43, 66, [0, 255, 1]),
                (134, 78, [0, 255, 230]),
            ],
        ),
        (
            3_290,
            3_250_000,
            [
                (99, 10, [255, 128, 22]),
                (58, 38, [39, 89, 255]),
                (35, 66, [0, 255, 0]),
            ],
        ),
        (
            310,
            250_000,
            [
                (117, 12, [248, 0, 249]),
                (135, 42, [251, 0, 241]),
                (156, 65, [0, 255, 255]),
            ],
        ),
    ] {
        player
            .send(Command::Seek {
                at,
                stalled_origin: None,
            })
            .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(9), async {
            loop {
                if let Some(frame) = player.next_frame(Some(at))
                    && frame.media_pts_us.is_some()
                {
                    break frame;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .with_context(|| format!("no verified paused picture at {at} ms"))?;
        ensure!(
            frame.media_pts_us == Some(pts),
            "frame at {at} ms had PTS {:?}",
            frame.media_pts_us
        );
        ensure!([frame.width, frame.height] == [160, 96]);
        for (x, y, want) in samples {
            let index = (frame.width * y + x) * 4;
            ensure!(
                frame.rgba[index..index + 3]
                    .iter()
                    .zip(want)
                    .all(|(actual, reference)| actual.abs_diff(reference) <= 6),
                "wrong pixels at ({x},{y}) in frame with PTS {pts}"
            );
        }
        paused_picture = frame.rgba;
    }
    player.send(Command::Pause(false)).unwrap();
    let mut moving = false;
    let mut changes = 0;
    wait_for(
        &player,
        "native clock and pictures after resuming",
        |event| {
            if let Event::Status(status) = event {
                moving |= status.state == PlayState::Playing && status.time_ms > 650;
            }
            if let Some(frame) = player.next_frame(None)
                && frame.media_pts_us.is_none()
                && frame.rgba != paused_picture
            {
                paused_picture = frame.rgba;
                changes += 1;
            }
            moving && changes >= 2
        },
    )
    .await?;
    drop(player);
    desktop.engine.stop().await;
    Ok(())
}

// Four registration stripes, then eight binary digits and their complements.
// The visible ID is unique across the entire movie and independent of VLC's clock.
fn visible_frame_number(frame: &VideoFrame) -> Result<u8> {
    ensure!(frame.width == 160 && frame.height == 96, "unexpected chart dimensions");
    let levels: [u8; 20] = std::array::from_fn(|i| frame.rgba[(40 * frame.width + i * 8 + 4) * 4]);
    ensure!(
        levels[..4].windows(2).all(|p| (11..75).contains(&p[1].saturating_sub(p[0]))),
        "missing frame chart registration"
    );
    let mut id = 0u8;
    for pair in levels[4..].chunks_exact(2) {
        ensure!(pair[0].min(pair[1]) <= 60 && pair[0].max(pair[1]) >= 190, "invalid ID stripes: {pair:?}");
        id = (id << 1) | u8::from(pair[0] > pair[1]);
    }
    ensure!(id < 192 && id % 5 != 1, "ID {id} is not present in the chart");
    Ok(id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn resuming_never_presents_an_earlier_visible_frame_id() -> Result<()> {
    use super::packaged_test::wait_for;
    use anyhow::Context;

    let _session = TEST_PLAYBACK.lock().await;
    let resources = PathBuf::from(std::env::var("RUSTTORRENT_TEST_MEDIA_DIR")?);
    let temp = tempfile::tempdir()?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/fixtures/frame-counter-hevc.mkv");
    let (desktop, file) = open_movie(temp.path(), &source, resources).await?;
    let player = Decoder::spawn(file, desktop.clone(), &egui::Context::default(), None, None);
    wait_for(&player, "playing the frame ID chart", |event| {
        matches!(event, Event::Status(s) if s.state == PlayState::Playing && s.time_ms > 0)
    }).await?;

    for pair in [[(2090, 25), (2300, 27)], [(6300, 75), (4650, 55)], [(4000, 48), (1110, 13)]] {
        player.send(Command::Pause(true)).unwrap();
        wait_for(&player, "paused before seeking", |e| {
            matches!(e, Event::Status(s) if s.state == PlayState::Paused)
        }).await?;
        for (at, id) in pair {
            player.send(Command::Seek { at, stalled_origin: None }).unwrap();
            let frame = tokio::time::timeout(Duration::from_secs(9), async {
                loop {
                    if let Some(frame) = player.next_frame(Some(at)) && frame.media_pts_us.is_some() {
                        break frame;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }).await.with_context(|| format!("missing accurate still at {at} ms"))?;
            let visible = visible_frame_number(&frame)?;
            ensure!(visible == id, "seek to {at} ms displayed frame {visible}, expected {id}");
        }
        let (at, floor) = pair[1];
        let mut previous = floor;
        let mut changes = 0;
        player.send(Command::Pause(false)).unwrap();
        let until = Instant::now() + Duration::from_secs(9);
        // Poll the same mailbox as the UI, independently of (much slower)
        // status events. Include the very first native frame after the held still.
        while Instant::now() < until && previous < floor + 12 {
            if let Some(frame) = player.next_frame(None) {
                let id = visible_frame_number(&frame)?;
                ensure!(id >= previous, "resume at {at} ms displayed frame {id} after {previous}");
                changes += usize::from(id != previous);
                previous = id;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        ensure!(previous >= floor + 12 && changes >= 3, "resume at {at} ms stopped at frame {previous}");
    }
    drop(player);
    desktop.engine.stop().await;
    Ok(())
}
