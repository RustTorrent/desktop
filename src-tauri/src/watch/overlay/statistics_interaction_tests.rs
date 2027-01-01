use super::*;
use crate::engine::FileRow;
use crate::watch::{queue, shortcuts};
use egui::accesskit::{Action, ActionRequest};
use egui::{Event, Key, Modifiers, PointerButton};

fn tap(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into()
}

#[test]
fn dismissing_statistics_restores_the_filtered_playlist_field_or_row() {
    for focus_row in [false, true] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let files = (0..10)
            .map(|index| FileRow {
                index,
                path: format!("Season {}/Episode {index}.avi", index % 2),
                bytes: 16,
                mime: "video/avi".into(),
                playable: true,
                wanted: true,
                progress_bytes: Some(16),
                priority: Default::default(),
            })
            .collect::<Vec<_>>();
        let queue =
            queue::Queue::from_files(1, "playlist", &files, &(0..10).collect::<Vec<_>>(), None)
                .unwrap();
        let mut search = queue::Search::default();
        let mut stats = Statistics::default();
        let mut open = true;
        let mut reveal = false;
        let mut frame = |events, show_stats| {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(760., 360.));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                shortcuts::dismiss_overlay(
                    ctx,
                    &mut stats,
                    &mut open,
                    &mut search,
                    files.len(),
                    &mut reveal,
                );
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        let (video, _, _) = surface(ui, &mut stats, false);
                        assert_eq!(screen, video);
                        if open {
                            let rect =
                                Rect::from_min_max(egui::pos2(380., 46.), egui::pos2(748., 314.));
                            let mut pane = ui.new_child(
                                egui::UiBuilder::new().id_salt("playlist").max_rect(rect),
                            );
                            pane.set_clip_rect(rect);
                            queue.show(&mut pane, &mut search, false, &Default::default());
                            stats.remember_playlist_control(&pane);
                        }
                        if show_stats && !stats.is_open() {
                            stats.toggle(ctx, shortcuts::video_id());
                        }
                        if stats.is_open() {
                            let focus = std::mem::take(&mut stats.focus_close);
                            if statistics_panel(ui, video, None, None, focus, |ui| {
                                statistic(ui, "Fotogramas recibidos", "42");
                            }) {
                                stats.close(ctx);
                            }
                        }
                    });
            })
            .platform_output
            .accesskit_update
            .unwrap()
        };
        frame(vec![], false);
        ctx.memory_mut(|m| m.request_focus(queue::Search::id()));
        frame(vec![Event::Text("Season 1".into())], false);
        if focus_row {
            frame(tap(Key::ArrowDown), false);
        }
        frame(vec![], false);
        let original = ctx.memory(|m| m.focused()).unwrap();
        assert_eq!(original != queue::Search::id(), focus_row);
        let opened = frame(vec![], true);
        let (close, _) = opened
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(tr("Cerrar estadísticas")))
            .unwrap();
        assert_eq!(opened.focus, *close);
        let events = if focus_row {
            vec![Event::AccessKitActionRequest(ActionRequest {
                target: *close,
                action: Action::Click,
                data: None,
            })]
        } else {
            tap(Key::Escape)
        };
        frame(events, false);
        let closed = frame(vec![], false);
        assert_eq!(ctx.memory(|m| m.focused()), Some(original));
        assert!(
            closed
                .nodes
                .iter()
                .any(|(_, n)| n.value() == Some("Season 1"))
        );
        assert!(
            !closed
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some(tr("Cerrar estadísticas")))
        );
    }
}

#[test]
fn playlist_margins_and_waiting_actions_leave_the_picture_interactive_between_panels() {
    let ctx = egui::Context::default();
    let mut stats = Statistics::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 350.));
    let queue = playlist_rect(screen);
    let mut frame = |events| {
        let mut hit = false;
        let mut row = Rect::NOTHING;
        let mut selected = false;
        let mut waiting = Rect::NOTHING;
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                let (video, response, _) = surface(ui, &mut stats, false);
                assert_eq!(video, screen);
                hit |= response.clicked() || response.secondary_clicked();
                let mut pane = playlist_pane(ui, queue);
                Frame::new().inner_margin(10).show(&mut pane, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add_space(160.);
                    let button = ui.button("Episode 6");
                    row = button.rect;
                    selected |= button.clicked();
                });
                let mut available = video;
                available.max.x = queue.left();
                waiting = notice(ui, available, available.width() - 24., false, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(tr("Esperando piezas del torrent"));
                    let _ = ui.button("0:06");
                });
            });
        });
        assert!(waiting.right() <= queue.left() - 11.);
        (hit, selected, row)
    };
    frame(vec![]);
    let (_, _, row) = frame(vec![]);
    let mut click = |pos, button| {
        let press = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        frame(vec![Event::PointerMoved(pos), press(true)]);
        frame(vec![press(false)])
    };
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        assert!(!click(queue.left_top() + vec2(40., 4.), button).0);
    }
    assert!(click(row.center(), PointerButton::Primary).1);
    assert!(click(egui::pos2(queue.left() - 6., row.center().y), PointerButton::Primary).0);
}

#[test]
fn statistics_margins_consume_pointer_clicks_only_inside_the_painted_panel() {
    let ctx = egui::Context::default();
    let mut stats = Statistics::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 350.));
    let mut frame = |events| {
        let mut hit = false;
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(Frame::NONE)
                .show(ctx, |ui| {
                    let (video, response, _) = surface(ui, &mut stats, false);
                    assert_eq!(video, screen);
                    hit |= response.clicked() || response.secondary_clicked();
                    statistics_panel(ui, video, None, None, false, |ui| {
                        statistic(ui, "Fotogramas recibidos", "42");
                    });
                });
        });
        hit
    };
    frame(vec![]);
    frame(vec![]);
    let mut click = |pos, button| {
        let press = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos), press(true)]);
        frame(vec![press(false)])
    };
    // Top padding of the HUD, then the picture below this short, content-sized HUD.
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        assert!(!click(egui::pos2(40., 47.), button));
    }
    assert!(click(egui::pos2(40., 240.), PointerButton::Primary));
}
