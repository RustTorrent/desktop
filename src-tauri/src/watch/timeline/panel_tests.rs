use super::{CHAPTER_TICK, SCENE_TICK};
use crate::{
    Desktop, Engine, NetworkSettings,
    engine::{FileRow, scenes::Scene},
    i18n::tr,
    player::{Chapter, PlayState, PlaybackStatus},
    watch::{Command, Queue, Watch},
};
use eframe::egui::{
    self, Color32, Event, FullOutput, Modifiers, PointerButton, Pos2, Rect, Shape, pos2, vec2,
};
use std::sync::{Arc, mpsc};

fn draw(watch: &mut Watch, screen: Rect, events: Vec<Event>) -> FullOutput {
    let ctx = watch.ctx.clone();
    ctx.run(
        egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
        |ctx| {
            let modal_open = watch.seek_picker.is_some();
            let _ = super::super::shortcuts::guard_escape(ctx, watch.last_focus, modal_open);
            watch.guard_scrub(ctx, modal_open);
            if !modal_open {
                assert!(!watch.shortcuts(ctx), "a timeline gesture closed the player");
            }
            assert!(!watch.panels(ctx, 1.));
            if watch.seek_picker.is_some() {
                watch.show_seek_picker(ctx);
            }
        },
    )
}

fn bounds(output: &FullOutput, label: &str) -> Rect {
    let node = output.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
        .find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing player control: {label}")).1.bounds().unwrap();
    Rect::from_min_max(pos2(node.x0 as f32, node.y0 as f32), pos2(node.x1 as f32, node.y1 as f32))
}

fn painted_tick(output: &FullOutput, color: Color32) -> Pos2 {
    output.shapes.iter().find_map(|shape| match shape.shape {
        Shape::LineSegment { points, stroke } if stroke.color == color => {
            Some(points[0].lerp(points[1], 0.5))
        }
        _ => None,
    }).expect("Missing painted timeline marker")
}

fn pointer_button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn key(key: egui::Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
}

fn escape(pressed: bool) -> Event {
    key(egui::Key::Escape, pressed, Modifiers::NONE)
}

async fn player_fixture() -> anyhow::Result<(tempfile::TempDir, Arc<Desktop>, [FileRow; 1])> {
    let dir = tempfile::tempdir()?;
    let downloads = dir.path().join("downloads");
    let desktop = Arc::new(Desktop {
        engine: Engine::new(downloads.clone(), dir.path().join("session"), false).await?,
        downloads,
        network: NetworkSettings::load(dir.path())?,
        state_dir: dir.path().into(),
        runtime: tokio::runtime::Handle::current(),
        resources: dir.path().into(),
        restart: false.into(),
    });
    let files = [FileRow {
        index: 0, path: "Harbour.mkv".into(), bytes: 128, mime: "video/x-matroska".into(),
        playable: true, wanted: true, progress_bytes: Some(128), priority: Default::default(),
    }];
    Ok((dir, desktop, files))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_duration_exposes_the_clock_without_faking_a_seek_range() -> anyhow::Result<()> {
    use egui::accesskit::{Action, Role};
    let (_dir, desktop, files) = player_fixture().await?;
    for size in [vec2(480., 280.), vec2(888., 540.)] {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let queue = Queue::from_files(0, "harbour", &files, &[0], None).unwrap();
        let mut watch = Watch::new(queue, &desktop, &ctx, &eframe::Frame::_new_kittest());
        let (sender, commands) = mpsc::channel();
        watch.decoder.commands = sender;
        watch.status = Some(PlaybackStatus { state: PlayState::Opening, time_ms: 0, length_ms: 0, seekable: false });
        watch.pending_seek = Some((48_000, std::time::Instant::now()));
        let name = tr("Posición de reproducción");
        let mute = tr("Silenciar (M)");
        let opening = draw(&mut watch, screen, vec![]);
        let rail = bounds(&opening, name);
        let node = opening.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
            .find(|(_, node)| node.label() == Some(name)).unwrap();
        assert_eq!(node.1.role(), Role::Label);
        assert_eq!(node.1.description(), Some("0:48"));
        assert!(node.1.numeric_value().is_none() && node.1.max_numeric_value().is_none());
        assert!(!node.1.supports_action(Action::SetValue));
        let half = rail.center();
        let click = vec![Event::PointerMoved(half), pointer_button(half, true), pointer_button(half, false)];
        draw(&mut watch, screen, click);
        assert_eq!(watch.at(), 48_000);
        assert!(commands.try_recv().is_err());
        watch.status = Some(PlaybackStatus { state: PlayState::Playing, time_ms: 48_000, length_ms: 72_000, seekable: true });
        watch.pending_seek = None;
        let ready = draw(&mut watch, screen, vec![]);
        assert_eq!(rail, bounds(&ready, name));
        assert_eq!(bounds(&opening, mute), bounds(&ready, mute));
        let (_, slider) = ready.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
            .find(|(_, node)| node.label() == Some(name)).unwrap();
        assert_eq!(slider.role(), Role::Slider);
        assert_eq!((slider.numeric_value(), slider.max_numeric_value()), (Some(48_000.), Some(72_000.)));
        assert!(slider.supports_action(Action::SetValue) && commands.try_recv().is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_panels_route_pointer_to_chapter_and_personal_scene_at_the_same_pixel() -> anyhow::Result<()> {
    let (_dir, desktop, files) = player_fixture().await?;
    for (size, state) in [(vec2(480., 280.), PlayState::Paused), (vec2(980., 570.), PlayState::Playing)] {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        // With no live transfer this decoder cannot open a media device. Capture the
        // same commands the native playback worker receives from Watch::transport.
        let queue = Queue::from_files(0, "harbour", &files, &[0], None).unwrap();
        let mut watch = Watch::new(queue, &desktop, &ctx, &eframe::Frame::_new_kittest());
        let (sender, commands) = mpsc::channel();
        watch.decoder.commands = sender;
        watch.status = Some(PlaybackStatus { state, time_ms: 9_000, length_ms: 72_000, seekable: true });
        watch.frame = Some(ctx.load_texture(
            "video frame", egui::ColorImage::filled([32, 18], Color32::BLUE), Default::default(),
        ));
        watch.chapters.title = 0;
        watch.chapters.set_entries(vec![Chapter { index: 7, start_ms: 24_000, name: "Harbour".into() }]);
        watch.scenes.entries.push(Scene { at_ms: 24_023, name: "The boat".into() });

        let initial = draw(&mut watch, screen, vec![]);
        let rail = bounds(&initial, tr("Posición de reproducción"));
        let surface = bounds(&initial, tr("Superficie de vídeo"));
        let head = bounds(&initial, tr("Volver a transferencias (Esc)"));
        let transport = bounds(&initial, watch.transport_action().unwrap().control().1);
        assert!(surface.contains_rect(rail) && head.bottom() < rail.top() && rail.bottom() <= transport.top());
        let chapter = painted_tick(&initial, CHAPTER_TICK);
        let scene = painted_tick(&initial, SCENE_TICK);
        assert!(rail.contains(chapter) && rail.contains(scene));
        assert!((chapter.x - scene.x).abs() < 0.5 && chapter.y < scene.y);
        for (pos, caption, target) in [(chapter, "0:24  Harbour", 24_000), (scene, "0:24  The boat", 24_023)] {
            let before = watch.at();
            let hover = draw(&mut watch, screen, vec![Event::PointerMoved(pos)]);
            let hint = hover.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == caption => Some(text.visual_bounding_rect()),
                _ => None,
            }).unwrap_or_else(|| panic!("Missing hover text on the video overlay at {pos:?}: {caption}"));
            assert!(surface.contains_rect(hint) && hint.bottom() <= rail.top());
            assert_eq!(watch.at(), before);
            assert_eq!(watch.state(), Some(&state));
            assert!(watch.pause_request.is_none() && watch.click_deadline.is_none());
            assert!(commands.try_recv().is_err(), "hover sent a playback command");

            draw(&mut watch, screen, vec![pointer_button(pos, true)]);
            draw(&mut watch, screen, vec![pointer_button(pos, false)]);
            let sent: Vec<_> = commands.try_iter().collect();
            assert_eq!(sent.len(), 1, "one release should seek once at {pos:?}");
            for cmd in sent {
                if pos == chapter {
                    assert!(matches!(cmd, Command::Chapter { title: 0, index: 7, start_ms: Some(24_000), .. }));
                } else {
                    assert!(matches!(cmd, Command::Seek { at: 24_023, .. }));
                }
            }
            assert_eq!(watch.at(), target);
            assert!(watch.click_deadline.is_none(), "the video surface swallowed the marker click");
            assert_eq!(watch.state(), Some(&state));
        }
        // An earlier seek can still be waiting for pieces when the user explores the rail.
        // Cancelling the new draft must leave that request and its return point intact.
        watch.local_timeline.return_to = Some(9_000);
        watch.fullscreen = true;
        let waiting = watch.pending_seek;
        let position = watch.reading.position.time_ms;
        let target = rail.center();
        for interrupted in [vec![escape(true)], vec![Event::WindowFocused(false)]] {
            draw(&mut watch, screen, vec![Event::PointerMoved(target), pointer_button(target, true)]);
            assert!(watch.scrub.active());
            assert_ne!(watch.scrub.preview(), Some(watch.at()));
            assert_eq!(watch.at(), waiting.unwrap().0, "the transport still owns the submitted seek");
            draw(&mut watch, screen, interrupted);
            assert!(watch.scrub.preview().is_none() && watch.fullscreen);
            let outside = rail.left_top() - vec2(10., 16.);
            draw(&mut watch, screen, vec![Event::PointerMoved(outside), pointer_button(outside, false), escape(false)]);
            assert_eq!(watch.pending_seek, waiting);
            assert_eq!(watch.local_timeline.return_to, Some(9_000));
            assert_eq!(watch.reading.position.time_ms, position);
            assert!(watch.pause_request.is_none());
            assert!(commands.try_recv().is_err(), "cancel or release issued a playback command");
        }
        // Key and initial mouse press sometimes arrive in the same native frame.
        draw(&mut watch, screen, vec![Event::PointerMoved(target), pointer_button(target, true), escape(true)]);
        assert!(watch.scrub.preview().is_none() && watch.fullscreen);
        draw(&mut watch, screen, vec![pointer_button(target, false), escape(false)]);
        assert!(commands.try_recv().is_err());

        draw(&mut watch, screen, vec![Event::PointerMoved(target), pointer_button(target, true)]);
        assert!(watch.scrub.active());
        watch.set_detached(&ctx, true);
        draw(&mut watch, screen, vec![pointer_button(target, false)]);
        assert_eq!(watch.pending_seek, waiting);
        assert!(commands.try_recv().is_err(), "old viewport released a seek after detaching");
        draw(&mut watch, screen, vec![Event::PointerMoved(chapter), pointer_button(chapter, true)]);
        draw(&mut watch, screen, vec![pointer_button(chapter, false)]);
        assert_eq!(commands.try_iter().count(), 1, "a fresh gesture should commit");

        // Ctrl+G snapshots the last submitted position, even if another point is
        // being previewed. Later playback updates and the release cannot move it.
        assert_eq!(watch.at(), 24_000);
        draw(&mut watch, screen, vec![Event::PointerMoved(target), pointer_button(target, true)]);
        assert_ne!(watch.scrub.preview().unwrap(), watch.at());
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        draw(&mut watch, screen, vec![key(egui::Key::G, true, ctrl)]);
        assert!(watch.seek_picker.is_some());
        assert!(watch.scrub.preview().is_none());
        watch.pending_seek = None;
        watch.status.as_mut().unwrap().time_ms = 34_000;
        assert_eq!(watch.at(), 34_000);
        draw(&mut watch, screen, vec![key(egui::Key::G, false, ctrl), pointer_button(target, false)]);
        draw(&mut watch, screen, vec![Event::Text("+0.375".into())]);
        assert!(watch.seek_picker.is_some() && commands.try_recv().is_err());
        draw(&mut watch, screen, vec![key(egui::Key::Enter, true, Modifiers::NONE)]);
        assert!(watch.seek_picker.is_none());
        assert!(matches!(commands.try_recv(), Ok(Command::Seek { at: 24_375, .. })));
        assert!(commands.try_recv().is_err());
    }
    Ok(())
}
