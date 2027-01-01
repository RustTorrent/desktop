use super::*;

const FILM: &str = "film/1";

#[test]
fn automatic_recovery_preserves_forget_until_an_explicit_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reproductor.json");
    fs::write(&path, r#"{"files":[["film/1",37000],["film/2",22000]],"extra":true}"#)?;
    let mut writer = HistoryWriter::default();
    let session = ProgressSession::default();
    let mut old = writer.open_session(&path, FILM, session.clone());
    // A replacement input can be queued before the user clicks Forget.
    let replacement = session.clone();
    writer.forget(&path, FILM)?;
    let mut recovered = writer.open_session(&path, FILM, replacement);
    old.volume = 12;
    assert!(!writer.save(&path, FILM, &old)?);
    recovered.remember(FILM, 48_000, 90_000, false);
    recovered.muted = true;
    assert!(!writer.save(&path, FILM, &recovered)?);
    let mut next = writer.open_session(&path, FILM, session);
    next.set_progress(FILM, Some(FileProgress::Finished));
    next.speed = 1.5;
    assert!(!writer.save(&path, FILM, &next)?);
    let disk = History::read(&path)?;
    assert_eq!(disk.files, [("film/2".into(), 22_000)]);
    assert!(disk.finished.is_empty() && disk.muted && disk.other["extra"] == true);
    assert_eq!((disk.speed, disk.volume), (1.5, 85));
    let mut fresh = writer.open(&path, FILM);
    fresh.remember(FILM, 19_000, 90_000, false);
    assert!(writer.save(&path, FILM, &fresh)?);
    assert!(!writer.save(&path, FILM, &next)?);
    assert_eq!(History::read(&path)?.position(FILM), Some(19_000));
    Ok(())
}

#[test]
fn a_preference_edit_after_a_failed_read_preserves_recovered_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reproductor.json");
    for marker in [FileProgress::Resume(37_000), FileProgress::Finished] {
        fs::write(&path, b"unreadable")?;
        let mut writer = HistoryWriter::default();
        let mut player = writer.open(&path, FILM);
        player.volume = 42;
        assert!(writer.save(&path, FILM, &player).is_err());
        assert_eq!(fs::read(&path)?, b"unreadable");
        let mut restored = History { speed: 1.5, muted: true, ..History::default() };
        restored.set_progress(FILM, Some(marker));
        restored.set_progress("film/2", Some(FileProgress::Resume(22_000)));
        restored.other.insert("extra".into(), true.into());
        crate::folders::write_json(&path, &restored)?;
        assert!(!writer.save(&path, FILM, &player)?);
        let disk = History::read(&path)?;
        assert_eq!(disk.progress(FILM), Some(marker));
        assert_eq!(disk.position("film/2"), Some(22_000));
        assert_eq!((disk.volume, disk.speed, disk.muted), (42, 1.5, true));
        assert_eq!(disk.other["extra"], true);
        player.remember(FILM, 25_000, 90_000, false);
        assert!(writer.save(&path, FILM, &player)?);
        assert_eq!(History::read(&path)?.position(FILM), Some(25_000));
    }
    Ok(())
}

#[test]
fn changing_only_volume_does_not_restore_a_position_cleared_elsewhere() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reproductor.json");
    fs::write(&path, r#"{"files":[["film/1",37000]]}"#)?;
    let mut writer = HistoryWriter::default();
    let mut player = writer.open(&path, FILM);
    fs::write(&path, r#"{"files":[]}"#)?;
    player.volume = 40;
    assert!(!writer.save(&path, FILM, &player)?);
    assert!(History::read(&path)?.files.is_empty());
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_persistent_reader_neither_commits_forget_nor_blocks_the_decoder_checkpoint() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reproductor.json");
    let original = br#"{"files":[["film/1",37000],["film/2",22000]]}"#;
    fs::write(&path, original)?;
    let lock = Mutex::new(HistoryWriter::default());
    let mut writer = lock.lock().unwrap();
    let mut player = writer.open(&path, FILM);
    let reader = fs::File::options().read(true).share_mode(3).open(&path)?;
    assert!(try_checkpoint(&lock).is_none());
    assert!(writer.forget(&path, FILM).is_err());
    assert_eq!(fs::read(&path)?, original);
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    drop(reader);
    drop(writer);
    let mut writer = try_checkpoint(&lock).unwrap();
    player.remember(FILM, 41_000, 90_000, false);
    assert!(writer.save(&path, FILM, &player)?);
    assert_eq!(History::read(&path)?.position(FILM), Some(41_000));
    writer.forget(&path, FILM)?;
    assert_eq!(History::read(&path)?.files, [("film/2".into(), 22_000)]);
    Ok(())
}

fn status(state: PlayState, time_ms: i64) -> PlaybackStatus {
    PlaybackStatus { state, time_ms, length_ms: 90_000, seekable: true }
}

#[test]
fn pending_destinations_survive_periodic_save_close_and_reopen_at_the_last_presented_scene() -> Result<()> {
    for origin in [None, Some(FileProgress::Resume(32_000)), Some(FileProgress::Finished)] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reproductor.json");
        fs::write(&path, r#"{"volume":73,"extra":true,"files":[["film/2",21000]]}"#)?;
        let mut writer = HistoryWriter::default();
        let mut history = writer.open(&path, FILM);
        history.set_progress(FILM, origin);
        writer.save(&path, FILM, &history)?;
        for target in [1_000, 54_000, 85_000, 12_000] {
            let mut history = writer.open(&path, FILM);
            let mut bookmark = PlaybackBookmark::default();
            let mut clock = SeekClock::new(SeekTarget::Saved(target), None);
            let raw = status(PlayState::Playing, target);
            let mut shown = raw;
            for seconds in [0, 8, 16] {
                let now = clock.since_ready + Duration::from_secs(seconds);
                let projected = clock.sample(&mut shown, false, now);
                assert!(clock.settled(raw, PausedPreview::None).is_none());
                bookmark.observe(raw, projected, Some(&clock), true);
                bookmark.apply(&mut history, FILM, false);
                history.muted = true;
                writer.save(&path, FILM, &history)?;
            }
            assert!(clock.landed, "the display clock can land without presenting");
            let disk = History::read(&path)?;
            assert_eq!(disk.progress(FILM), origin);
            assert_eq!(disk.position("film/2"), Some(21_000));
            assert!(disk.muted && disk.volume == 73 && disk.other["extra"] == true);
        }
    }
    Ok(())
}

#[test]
fn immediate_second_seek_keeps_the_confirmed_paused_scene_and_rejects_old_frames() {
    let mut history = History::default();
    let mut bookmark = PlaybackBookmark::default();
    let origin = status(PlayState::Playing, 28_000);
    bookmark.observe(origin, origin.time_ms, None, true);
    let mut clock = SeekClock::direct(48_000, origin.time_ms, Some(12));
    let paused = status(PlayState::Paused, 48_000);
    clock.landed = true;
    for (sequence, blocked, pts) in [(12, false, 48_000), (13, true, 48_000), (13, false, 28_000)] {
        let native = status(PlayState::Paused, pts);
        clock.confirm_paused_picture(native, sequence, blocked);
        assert!(clock.settled(native, PausedPreview::None).is_none());
        bookmark.observe(native, 48_000, Some(&clock), false);
        bookmark.apply(&mut history, FILM, false);
        assert_eq!(history.position(FILM), Some(28_000));
    }
    let mut fresh = SeekClock::new(SeekTarget::Saved(48_000), None);
    let mut preview = PausedPreview::WaitingForFrame(48_000);
    assert_eq!(preview.frame_arrived(false), FrameAction::PublishAndPause);
    assert!(fresh.settled(paused, preview).is_none());
    assert_eq!(preview.acknowledged(paused.state), Some(48_000));
    assert_eq!(fresh.settled(paused, preview), Some(48_000));
    bookmark.observe(paused, 48_000, Some(&fresh), false);
    let pending = SeekClock::direct(87_000, 48_000, Some(1));
    bookmark.observe(status(PlayState::Paused, 87_000), 87_000, Some(&pending), false);
    bookmark.apply(&mut history, FILM, false);
    assert_eq!(history.position(FILM), Some(48_000));
}

#[test]
fn playing_audio_can_confirm_without_a_picture_and_video_needs_a_new_frame() {
    for audio in [false, true] {
        let mut history = History::default();
        let mut bookmark = PlaybackBookmark::default();
        let mut clock = SeekClock::direct(22_000, 48_000, None);
        let start = status(PlayState::Playing, 22_000);
        let advanced = status(PlayState::Playing, 22_220);
        assert!(!clock.confirm_presentation(start, 9, audio, false));
        assert_eq!(clock.confirm_presentation(advanced, 9, audio, false), audio);
        if !audio {
            assert!(clock.settled(advanced, PausedPreview::None).is_none());
            assert!(clock.confirm_presentation(advanced, 10, false, false));
        }
        assert_eq!(clock.settled(advanced, PausedPreview::None), Some(22_000));
        bookmark.observe(advanced, advanced.time_ms, Some(&clock), true);
        bookmark.apply(&mut history, FILM, false);
        assert_eq!(history.position(FILM), Some(22_220));
    }
}

#[test]
fn a_one_second_jump_keeps_its_retry_while_the_old_range_and_clock_are_still_active() {
    for before in [47_000, 49_000] {
        for audio in [false, true] {
            for echo in [false, true] {
                let mut clock = SeekClock::direct(48_000, before, (!audio).then_some(9));
                let start = clock.since_ready;
                if echo {
                    let optimistic = status(PlayState::Playing, 48_000);
                    assert!(!clock.confirm_presentation(optimistic, 9, audio, true));
                }
                for (elapsed, frame) in [(0, 10), (220, 11), (440, 12), (660, 13)] {
                    let raw = status(PlayState::Playing, before + elapsed);
                    assert!(!clock.confirm_presentation(raw, frame, audio, true));
                    let mut displayed = raw;
                    clock.sample(&mut displayed, true, start + Duration::from_millis(elapsed as u64));
                    assert_eq!(displayed.time_ms, 48_000);
                    assert!(clock.settled(raw, PausedPreview::None).is_none());
                    assert!(!clock.bookmark_ready());
                }
                // A genuine jump inside the decoder buffer can still complete
                // without waiting for the outstanding HTTP request.
                let arrived = status(PlayState::Playing, 48_000);
                let advanced = status(PlayState::Playing, 48_220);
                assert!(!clock.confirm_presentation(arrived, 14, audio, true));
                assert!(clock.confirm_presentation(advanced, 15, audio, true));
                assert_eq!(clock.settled(advanced, PausedPreview::None), Some(48_000));
                assert!(clock.bookmark_ready());
            }
        }
    }
}

#[test]
fn a_distant_seek_can_land_at_an_earlier_keyframe_while_the_old_range_waits() {
    let mut clock = SeekClock::direct(48_000, 8_000, Some(9));
    assert!(!clock.confirm_presentation(status(PlayState::Playing, 47_000), 10, false, true));
    let advanced = status(PlayState::Playing, 47_220);
    assert!(clock.confirm_presentation(advanced, 11, false, true));
    assert_eq!(clock.settled(advanced, PausedPreview::None), Some(48_000));
}

#[test]
fn sparse_timestamps_can_cross_a_short_backward_jump_after_the_old_read_clears() {
    let mut clock = SeekClock::direct(48_000, 49_000, Some(9));
    assert!(!clock.confirm_presentation(status(PlayState::Playing, 48_000), 10, false, true));
    let advanced = status(PlayState::Playing, 49_500);
    assert!(clock.confirm_presentation(advanced, 11, false, false));
    assert_eq!(clock.settled(advanced, PausedPreview::None), Some(48_000));
}

#[test]
fn a_paused_audio_cursor_releases_without_overwriting_history_until_playback() {
    let mut history = History::default();
    let mut bookmark = PlaybackBookmark::default();
    let origin = status(PlayState::Playing, 32_000);
    bookmark.observe(origin, origin.time_ms, None, true);
    let paused = status(PlayState::Paused, 65_000);
    let mut clock = SeekClock::direct(65_000, 32_000, None);
    clock.landed = true;
    assert!(clock.paused_audio_cursor(paused, true).is_none());
    assert_eq!(clock.paused_audio_cursor(paused, false), Some(65_000));
    assert!(!clock.bookmark_ready());
    bookmark.observe(paused, paused.time_ms, Some(&clock), false);
    bookmark.apply(&mut history, FILM, false);
    assert_eq!(history.position(FILM), Some(32_000));
    assert!(!clock.confirm_presentation(status(PlayState::Playing, 65_000), 0, true, false));
    let playing = status(PlayState::Playing, 65_220);
    assert!(clock.confirm_presentation(playing, 0, true, false));
    assert!(clock.bookmark_ready());
    assert!(clock.settled(playing, PausedPreview::None).is_none());
    bookmark.observe(playing, playing.time_ms, Some(&clock), true);
    bookmark.apply(&mut history, FILM, false);
    assert_eq!(history.position(FILM), Some(65_220));
}

#[test]
fn another_title_can_confirm_its_own_paused_picture_without_reopening_the_default_title() {
    let paused = status(PlayState::Paused, 43_000);
    let mut clock = SeekClock::direct(43_000, 32_000, Some(12));
    clock.paused_retry = None;
    clock.landed = true;
    clock.confirm_paused_picture(paused, 12, false);
    assert!(clock.settled(paused, PausedPreview::None).is_none());
    clock.confirm_paused_picture(paused, 13, false);
    assert_eq!(clock.settled(paused, PausedPreview::None), Some(43_000));
    assert!(clock.bookmark_ready());
}

#[test]
fn a_picture_already_waiting_in_the_mailbox_cannot_confirm_the_next_seek() {
    let paused = status(PlayState::Paused, 42_000);
    let mut sequence = 10;
    let queued = VideoFrame { sequence: 11, width: 1, height: 1, rgba: vec![0; 4], media_pts_us: None };
    let floor = discard_queued_frame(&mut sequence, |last| {
        assert_eq!(last, 10);
        Some(queued)
    });
    assert_eq!(sequence, 11);
    let mut clock = SeekClock::direct(42_000, 25_000, Some(floor));
    clock.landed = true;
    clock.confirm_paused_picture(paused, sequence, false);
    assert!(clock.settled(paused, PausedPreview::None).is_none());
    clock.confirm_paused_picture(paused, 12, false);
    assert_eq!(clock.settled(paused, PausedPreview::None), Some(42_000));
}

#[test]
fn a_seek_in_a_queued_partial_video_requires_a_picture_from_its_new_input() {
    let at = 48_000;
    let paused = status(PlayState::Paused, at);
    for (mut old, recovering) in [(PausedPreview::None, false), (PausedPreview::Frozen(2_300), true)] {
        let point = old.replacement(at, recovering, true, || (true, true)).unwrap();
        assert_eq!(point.time_ms, at);
        assert!(point.paused);
        let mut preview = PausedPreview::WaitingForFrame(point.time_ms);
        let mut clock = SeekClock::new(SeekTarget::Saved(at), None);
        // The clock alone, even at exactly 0:48, cannot end the wait.
        assert_eq!(preview.acknowledged(paused.state), None);
        assert_eq!(clock.settled(paused, preview), None);
        assert_eq!(preview.frame_arrived(false), FrameAction::PublishAndPause);
        assert_eq!(clock.settled(paused, preview), None);
        assert_eq!(preview.acknowledged(paused.state), Some(at));
        assert_eq!(clock.settled(paused, preview), Some(at));
        assert_eq!(clock.settled(paused, preview), None);
    }
    for seekable in [false, true] {
        assert!(PausedPreview::None.replacement(at, false, true, || (seekable, false)).is_none());
        assert!(PausedPreview::None.replacement(at, false, false, || panic!("complete or indexed video")).is_none());
    }
}

#[test]
fn a_reopened_partial_scene_discards_its_preroll_even_if_the_clock_has_already_arrived() {
    let at = 60_000;
    let now = Instant::now();
    let mut opening = SavedStart::new(super::super::LibraryStart::Scene(at));
    assert_eq!(opening.observe(status(PlayState::Playing, 500), now, true), StartAction::Wait);
    assert_eq!(opening.observe(status(PlayState::Playing, at), now, true), StartAction::Ready);
    assert!(opening.discard_preroll(true, true));
    assert!(!opening.discard_preroll(true, false));
    let mut sequence = 0;
    let red = VideoFrame { sequence: 1, width: 1, height: 1, rgba: vec![255, 0, 0, 255], media_pts_us: None };
    discard_queued_frame(&mut sequence, |_| Some(red));
    assert_eq!(sequence, 1);
    let mut preview = PausedPreview::saved_start_ready(at, false, true);
    let mut clock = SeekClock::new(SeekTarget::Saved(at), None);
    let paused = status(PlayState::Paused, at);
    assert_eq!(preview.acknowledged(paused.state), None);
    assert_eq!(clock.settled(paused, preview), None);
    assert_eq!(preview.frame_arrived(false), FrameAction::PublishAndPause);
    assert_eq!(preview.acknowledged(paused.state), Some(at));
    assert_eq!(clock.settled(paused, preview), Some(at));
}
