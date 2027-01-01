use super::*;
use crate::{engine::Engine, network_settings::NetworkSettings};

pub(super) async fn wait_for(
    decoder: &Decoder,
    what: &str,
    mut accept: impl FnMut(Event) -> bool,
) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(8);
    let mut last_status = None;
    while Instant::now() < until {
        for event in decoder.events() {
            if let Event::Status(status) = &event {
                last_status = Some((status.state, status.time_ms));
            }
            if let Event::Failed(s) | Event::Notice(s) | Event::TorrentSubtitleFailed(_, s) = &event {
                anyhow::bail!("{what}: {s}");
            }
            if accept(event) {
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(12)).await;
    }
    let frame_available = decoder.latest.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    anyhow::bail!("{what}: timed out; last playback state and position {last_status:?}, decoded frame available {frame_available}")
}

async fn selected_sidecar(player: &Decoder, index: usize) -> Result<(i32, usize)> {
    let mut confirmed = false;
    let mut selected = None;
    wait_for(player, "torrent subtitle", |event| {
        match event {
            Event::TorrentSubtitleAdded(i) if i == index => confirmed = true,
            Event::Tracks(t) if t.subtitle_id >= 0 => selected = Some((t.subtitle_id, t.subtitles.len())),
            _ => (),
        }
        confirmed && selected.is_some()
    }).await?;
    Ok(selected.unwrap())
}

struct SubtitleClip {
    desktop: Arc<Desktop>,
    file: Arc<WatchFile>,
    es: usize,
    en: usize,
    temp: tempfile::TempDir,
}

async fn subtitle_clip() -> Result<SubtitleClip> {
    let resources = PathBuf::from(std::env::var("RUSTTORRENT_TEST_MEDIA_DIR")?);
    ensure!(
        resources.is_absolute(),
        "Specify the absolute installation directory"
    );
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let source = dir.join("source");
    fs::create_dir(&source)?;
    let clip = source.join("sample.mkv");
    fs::write(
        &clip,
        include_bytes!("../../../../scripts/fixtures/color-bars-hevc.mkv"),
    )?;
    for language in ["es", "en"] {
        fs::create_dir(source.join(language))?;
        fs::write(source.join(language).join("sample.srt"), format!("1\n00:00:00,000 --> 00:00:05,900\n{language}\n"))?;
    }
    let torrent = librqbit::create_torrent(
        &source,
        Default::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await?;
    let downloads = dir.join("downloads");
    let hash = torrent.info_hash().as_string();
    let folder = downloads.join(&hash);
    fs::create_dir_all(&folder)?;
    fs::copy(&clip, folder.join("sample.mkv"))?;
    for language in ["es", "en"] {
        fs::create_dir(folder.join(language))?;
        fs::copy(source.join(language).join("sample.srt"), folder.join(language).join("sample.srt"))?;
    }
    let engine = Engine::new(downloads.clone(), dir.join("session"), false).await?;
    let id = engine.add_bytes(torrent.as_bytes()?.to_vec()).await?;
    engine.handle(id)?.wait_until_initialized().await?;
    let rows = engine.files(id)?;
    let index = |path: &str| rows.iter().find(|f| f.path == path).unwrap().index;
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
        index: index("sample.mkv"),
        name: "sample.mkv".into(),
        audio_only: false,
    });
    Ok(SubtitleClip {
        desktop, file, es: index("es/sample.srt"), en: index("en/sample.srt"), temp,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn replay_restores_a_torrent_subtitle_before_applying_its_offset() -> Result<()> {
    let _session = TEST_PLAYBACK.lock().await;
    let clip = subtitle_clip().await?;
    let ctx = egui::Context::default();
    let open = |start| Decoder::spawn(clip.file.clone(), clip.desktop.clone(), &ctx, None, start);
    let input = open(None);
    wait_for(&input, "first playback", |e| {
        matches!(e, Event::Status(s) if s.state == PlayState::Playing && s.time_ms > 0)
    }).await?;
    input.commands.send(Command::TorrentSubtitle(clip.es)).unwrap();
    selected_sidecar(&input, clip.es).await?;
    input.commands.send(Command::Delay(DelayTrack::Subtitles, DelayChange::Set(-150))).unwrap();
    wait_for(&input, "subtitle advance", |e| {
        matches!(e, Event::Tracks(t) if t.subtitle_delay_ms == -150)
    }).await?;
    wait_for(&input, "natural end", |e| matches!(e, Event::LocalFileEnded)).await?;
    let start = input.replay();
    assert!(start.point().is_none());
    drop(input);

    let replay = open(Some(start));
    let (mut restored, mut offset, mut playing) = (false, false, false);
    wait_for(&replay, "subtitle and offset during the replay", |event| {
        match event {
            Event::ResumeAvailable(_) | Event::SeekSettled(_) => panic!("replay opened as a seek"),
            Event::TorrentSubtitleAdded(index) => {
                assert_eq!(index, clip.es);
                assert!(!restored);
                restored = true;
            }
            Event::Tracks(t) => {
                offset = t.subtitle_id >= 0 && t.subtitle_delay_ms == -150
                    && t.subtitles.iter().filter(|track| track.id >= 0).count() == 1;
            }
            Event::Status(s) if s.state == PlayState::Playing => {
                assert!(s.time_ms < 4_000, "waiting for a track delayed its own attachment");
                playing = s.time_ms > 400;
            }
            Event::LocalFileEnded => panic!("clip ended before its subtitle was restored"),
            _ => {}
        }
        restored && offset && playing && replay.next_frame(None).is_some()
    }).await?;
    wait_for(&replay, "end of replay", |e| matches!(e, Event::LocalFileEnded)).await?;
    drop(replay);
    clip.desktop.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn replay_leaves_a_disabled_external_subtitle_available_but_off() -> Result<()> {
    let _session = TEST_PLAYBACK.lock().await;
    let clip = subtitle_clip().await?;
    let ctx = egui::Context::default();
    let open = |start| Decoder::spawn(clip.file.clone(), clip.desktop.clone(), &ctx, None, start);
    let input = open(None);
    wait_for(&input, "first picture", |e| matches!(e, Event::FirstPicture(_))).await?;
    let path = clip.temp.path().join("private-local-captions.srt");
    fs::write(&path, "1\n00:00:00,000 --> 00:00:05,900\nTest\n")?;
    input.commands.send(Command::OpenSubtitle(path)).unwrap();
    selected_external(&input).await?;
    input.commands.send(Command::Subtitle(-1)).unwrap();
    wait_for(&input, "subtitles off", |e| matches!(e, Event::Tracks(t) if t.subtitle_id == -1)).await?;
    let start = input.replay();
    drop(input);
    let replay = open(Some(start));
    let mut disabled = false;
    wait_for(&replay, "local file remains available and off", |e| {
        match e {
            Event::Tracks(t) => disabled = t.subtitle_id == -1 && t.subtitles.iter().any(|track| track.id >= 0),
            Event::Status(s) if s.state == PlayState::Playing && s.time_ms >= 2_500 => return disabled,
            _ => {}
        }
        false
    }).await?;
    drop(replay);
    let _released = tokio::time::timeout(Duration::from_secs(5), DECODER.lock()).await?;
    let history = fs::read_to_string(clip.desktop.state_dir.join("reproductor.json"))?;
    assert!(!history.contains("private-local-captions"));
    clip.desktop.engine.stop().await;
    Ok(())
}

async fn selected_external(input: &Decoder) -> Result<i32> {
    let mut selected = None;
    wait_for(input, "external subtitle", |event| {
        if let Event::Tracks(t) = event && t.subtitle_id >= 0 {
            selected = Some(t.subtitle_id);
            return true;
        }
        false
    }).await?;
    Ok(selected.unwrap())
}

#[derive(Clone, Copy)]
enum ExternalChoice {
    LastAdded,
    Off,
    SelectFirst,
    AddFirstAgain,
}

async fn external_change(input: &Decoder, command: Command, count: usize, previous: i32) -> Result<i32> {
    let off = matches!(command, Command::Subtitle(-1));
    input.commands.send(command).unwrap();
    let mut selected = None;
    wait_for(input, "native external subtitle change", |event| {
        if let Event::Tracks(t) = event {
            let available = t.subtitles.iter().filter(|track| track.id >= 0).count();
            assert!(available <= count, "the same subtitle was attached twice");
            let active = t.subtitle_id >= 0 && t.subtitles.iter().any(|track| track.id == t.subtitle_id);
            let selected_as_requested = if off { t.subtitle_id == -1 } else { active };
            if available == count && t.subtitle_id != previous && selected_as_requested {
                selected = Some(t.subtitle_id);
            }
        }
        selected.is_some()
    }).await?;
    Ok(selected.unwrap())
}

async fn external_after_removal(choice: ExternalChoice, replay: bool) -> Result<()> {
    let _session = TEST_PLAYBACK.lock().await;
    let clip = subtitle_clip().await?;
    let ctx = egui::Context::default();
    let open = |start| Decoder::spawn(clip.file.clone(), clip.desktop.clone(), &ctx, None, start);
    let input = open(None);
    wait_for(&input, "first picture", |e| matches!(e, Event::FirstPicture(_))).await?;
    input.commands.send(Command::Pause(true)).unwrap();
    wait_for(&input, "pause", |e| matches!(e, Event::Status(s) if s.state == PlayState::Paused)).await?;

    // Equal basenames in different folders must remain distinct. Removing an
    // earlier attachment also forces libVLC to assign A a different ID.
    let caption = |label: &str| -> Result<PathBuf> {
        let dir = clip.temp.path().join(label);
        fs::create_dir(&dir)?;
        let path = dir.join("private-captions.srt");
        fs::write(&path, format!("1\n00:00:00,000 --> 00:00:05,900\n{label}\n"))?;
        Ok(path)
    };
    let manual = matches!(choice, ExternalChoice::SelectFirst);
    let earlier = manual.then(|| caption("earlier")).transpose()?;
    let mut previous = -1;
    if let Some(path) = &earlier {
        previous = external_change(&input, Command::OpenSubtitle(path.clone()), 1, previous).await?;
    }
    let a = caption("first")?;
    let b = caption("second")?;
    let count = if manual { 3 } else { 2 };
    let first = external_change(&input, Command::OpenSubtitle(a.clone()), count - 1, previous).await?;
    let second = external_change(&input, Command::OpenSubtitle(b.clone()), count, first).await?;
    assert!(first >= 0 && second >= 0);
    if matches!(choice, ExternalChoice::SelectFirst | ExternalChoice::AddFirstAgain) {
        let select = if manual { Command::Subtitle(first) } else { Command::OpenSubtitle(a.clone()) };
        assert_eq!(external_change(&input, select, count, second).await?, first);
    }
    input.commands.send(Command::Delay(DelayTrack::Subtitles, DelayChange::Set(-150))).unwrap();
    wait_for(&input, "offset on the chosen track", |e| {
        matches!(e, Event::Tracks(t) if t.subtitle_delay_ms == -150)
    }).await?;
    if matches!(choice, ExternalChoice::Off) {
        assert_eq!(external_change(&input, Command::Subtitle(-1), count, second).await?, -1);
    }

    let start = if replay {
        input.replay()
    } else {
        input.restore(RecoveryPoint { time_ms: 1_000, paused: false })
    };
    drop(input);
    // Wait for libVLC to release the files on Windows before removing them.
    drop(tokio::time::timeout(Duration::from_secs(5), DECODER.lock()).await?);
    if let Some(path) = earlier { fs::remove_file(path)?; }
    fs::remove_file(if matches!(choice, ExternalChoice::AddFirstAgain) { a } else { b })?;
    let reopened = open(Some(start));
    let mut notices = 0;
    let mut tracks = None;
    // Observe beyond the next full native catalogue poll. A momentary Off
    // before the surviving file auto-selects is not a successful restore.
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            for event in reopened.events() {
                match event {
                    Event::Notice(message) => {
                        assert!(message == crate::i18n::tr("El archivo de subtítulos ya no está disponible."),
                            "unexpected or non-private subtitle notice");
                        notices += 1;
                    }
                    Event::Failed(_) | Event::TorrentSubtitleFailed(..) => panic!("playback failed"),
                    Event::Tracks(t) => {
                        if !manual { assert_eq!(t.subtitle_delay_ms, 0, "offset leaked to another file"); }
                        tracks = Some(t);
                    }
                    Event::Status(s) if s.state == PlayState::Playing && s.time_ms >= 4_000 => return,
                    Event::LocalFileEnded => panic!("no playback after restoring subtitles"),
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
    }).await?;
    let missing = matches!(choice, ExternalChoice::LastAdded | ExternalChoice::AddFirstAgain);
    assert_eq!(notices, usize::from(missing));
    let tracks = tracks.expect("restored native catalogue");
    let available: Vec<_> = tracks.subtitles.iter().filter(|t| t.id >= 0).map(|t| t.id).collect();
    assert_eq!(available.len(), 1);
    if manual {
        assert_ne!(available[0], first, "the fixture did not change A's native ID");
        assert_eq!(tracks.subtitle_id, available[0]);
        assert_eq!(tracks.subtitle_delay_ms, -150);
    } else {
        assert_eq!(tracks.subtitle_id, -1, "the surviving file took over");
    }
    drop(reopened);
    drop(tokio::time::timeout(Duration::from_secs(5), DECODER.lock()).await?);
    let history = fs::read_to_string(clip.desktop.state_dir.join("reproductor.json"))?;
    assert!(!history.contains("private-captions"));
    clip.desktop.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn external_subtitle_missing_on_reopen_and_replay() -> Result<()> {
    external_after_removal(ExternalChoice::LastAdded, false).await?;
    external_after_removal(ExternalChoice::LastAdded, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn external_subtitle_off_stays_silent_when_a_file_disappears() -> Result<()> {
    external_after_removal(ExternalChoice::Off, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn external_subtitle_manual_selection_follows_the_file_across_id_changes() -> Result<()> {
    external_after_removal(ExternalChoice::SelectFirst, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn external_subtitle_added_again_selects_the_original_without_duplication() -> Result<()> {
    external_after_removal(ExternalChoice::AddFirstAgain, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires the packaged media libraries (RUSTTORRENT_TEST_MEDIA_DIR)"]
async fn restores_subtitle_delay_and_paused_position_after_reopen() -> Result<()> {
    let _session = TEST_PLAYBACK.lock().await;
    let SubtitleClip { desktop, file, es, en, temp } = subtitle_clip().await?;
    let dir = temp.path();
    let source = dir.join("source");
    let ctx = egui::Context::default();
    let player = Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, None);
    wait_for(
        &player,
        "opening sample",
        |e| matches!(e, Event::Status(s) if s.state == PlayState::Playing && (200..4_000).contains(&s.time_ms)),
    )
    .await?;
    player.commands.send(Command::Pause(true)).unwrap();
    wait_for(
        &player,
        "pause",
        |e| matches!(e, Event::Status(s) if s.state == PlayState::Paused),
    )
    .await?;
    let sub = dir.join("Rodaje.srt");
    fs::write(
        &sub,
        "1\n00:00:00,000 --> 00:00:04,900\nPrueba de sincronización\n",
    )?;
    player.commands.send(Command::OpenSubtitle(sub)).unwrap();
    let selected = selected_external(&player).await?;
    player
        .commands
        .send(Command::Subtitle(selected))
        .unwrap();
    player
        .commands
        .send(Command::Delay(DelayTrack::Subtitles, DelayChange::Later))
        .unwrap();
    wait_for(
        &player,
        "subtitle delay",
        |e| matches!(e, Event::Tracks(t) if t.subtitle_delay_ms == 50),
    )
    .await?;
    let how = player.restore(RecoveryPoint {
        time_ms: 2_000,
        paused: true,
    });
    drop(player);
    let reopened = Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, Some(how));
    let (mut tracks, mut paused) = (false, false);
    wait_for(&reopened, "restored playback", |event| {
        match event {
            Event::Status(s) => {
                paused = s.state == PlayState::Paused && s.time_ms.abs_diff(2_000) < 400
            }
            Event::Tracks(t) => {
                tracks = t.subtitle_id == selected
                    && t.subtitle_delay_ms == 50
                    && t.subtitles.iter().any(|e| e.id == t.subtitle_id)
            }
            _ => (),
        }
        paused && tracks
    })
    .await?;
    // Paused status and an optimistic PTS alone are not a decoded preview.
    tokio::time::timeout(Duration::from_secs(5), async {
        while reopened.next_frame(Some(2_000)).is_none() {
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
    })
    .await?;
    let profile = dir.join("reproductor.json");
    assert!(!file_progress(&profile, &file.hash)?.contains_key(&file.index));
    reopened.commands.send(Command::TorrentSubtitle(es)).unwrap();
    reopened.commands.send(Command::TorrentSubtitle(es)).unwrap();
    let first = selected_sidecar(&reopened, es).await?;
    let chosen_path = |decoder: &Decoder| decoder.choices.lock().unwrap().torrent.as_ref().unwrap().path.clone();
    let first_path = chosen_path(&reopened);
    assert_eq!(fs::read(&first_path)?, fs::read(source.join("es/sample.srt"))?);
    reopened.commands.send(Command::TorrentSubtitle(en)).unwrap();
    let second = selected_sidecar(&reopened, en).await?;
    let second_path = chosen_path(&reopened);
    assert_eq!(fs::read(&second_path)?, fs::read(source.join("en/sample.srt"))?);
    assert_ne!(first.0, second.0);
    assert_eq!(second.1, first.1 + 1);
    reopened.commands.send(Command::TorrentSubtitle(es)).unwrap();
    assert_eq!(selected_sidecar(&reopened, es).await?, (first.0, second.1));
    let how = reopened.restore(RecoveryPoint { time_ms: 2_000, paused: true });
    drop(reopened);
    let reopened = Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, Some(how));
    selected_sidecar(&reopened, es).await?;
    assert_eq!(chosen_path(&reopened), first_path);
    reopened.commands.send(Command::Pause(false)).unwrap();
    let mut signalled = false;
    wait_for(&reopened, "natural end of resumed clip", |event| match event {
        Event::LocalFileEnded => {
            assert!(!signalled);
            signalled = true;
            false
        }
        Event::Status(s) if s.state == PlayState::Ended => {
            assert!(signalled, "local EOF must precede the terminal status");
            true
        }
        _ => false,
    })
    .await?;
    assert_eq!(file_progress(&profile, &file.hash)?.get(&file.index), Some(&FileProgress::Finished));
    drop(reopened);
    tokio::time::timeout(Duration::from_secs(5), async {
        while first_path.exists() || second_path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?;
    let scene_ms = 2_000;
    let scene = Decoder::spawn(file.clone(), desktop.clone(), &ctx, None, Some(InputStart::scene(scene_ms)));
    let mut picture = false;
    let mut native_time = None;
    let mut settled = false;
    wait_for(&scene, "saved scene in a completed short clip", |event| {
        match event {
            Event::ResumeAvailable(_) => panic!("opening a scene offered to resume the file"),
            Event::ReopenAt(_) => panic!("the explicit scene was replaced by another starting point"),
            Event::SeekSettled(at) => {
                assert_eq!(at, scene_ms);
                settled = true;
            }
            Event::Status(s) if s.state == PlayState::Playing => {
                // While waiting for libVLC the UI can show exactly the requested
                // time. Only a later timestamp demonstrates native advancement.
                if (scene_ms + 1..=scene_ms + 1_500).contains(&s.time_ms) {
                    native_time = Some(s.time_ms);
                }
            }
            Event::Status(s) if s.state == PlayState::Ended => {
                panic!("clip ended before presenting the scene: tagged picture={picture}, native time={native_time:?}, settled={settled}");
            }
            _ => {}
        }
        if let Some(frame) = scene.next_frame(Some(scene_ms)) {
            picture |= frame.rgba.chunks_exact(4).any(|p| p[0].abs_diff(p[1]) > 60);
        }
        native_time.is_some() && picture && settled
    }).await?;
    drop(scene);
    desktop.engine.stop().await;
    Ok(())
}
