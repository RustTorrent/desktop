use super::*;
use egui::{Event, Key, Modifiers, PointerButton, ViewportId, accesskit::{Action, ActionRequest, NodeId}};

struct PlayerWindow {
    ctx: egui::Context,
    visibility: Visibility,
    start: Instant,
    window: ViewportId,
    focused: bool,
    can_fade: bool,
    over_controls: bool,
    track_button: Option<NodeId>,
}

impl PlayerWindow {
    fn new(window: ViewportId) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        Self { ctx, visibility: Visibility::default(), start: Instant::now(), window,
            focused: true, can_fade: true, over_controls: false, track_button: None }
    }

    fn frame(&mut self, millis: u64, events: Vec<Event>) -> f32 {
        let mut input = egui::RawInput { viewport_id: self.window, events, focused: self.focused,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 350.))), ..Default::default() };
        let info = input.viewports.entry(self.window).or_default();
        info.focused = Some(self.focused);
        info.parent = (self.window != ViewportId::ROOT).then_some(ViewportId::ROOT);
        let now = self.start + Duration::from_millis(millis);
        let mut opacity = 0.;
        let out = self.ctx.run(input, |ctx| {
            self.visibility.observe(ctx, now);
            opacity = self.visibility.opacity(ctx, now, self.can_fade, self.over_controls);
            if opacity == 0. { self.visibility.focus_picture_if_hidden(ctx, ctx.screen_rect()); }
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.multiply_opacity(opacity);
                let _ = ui.button("Tracks");
            });
        });
        self.track_button = out.platform_output.accesskit_update.unwrap().nodes.into_iter()
            .find_map(|(id, n)| (n.label() == Some("Tracks")).then_some(id));
        opacity
    }
}

fn tap(key: Key) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE }).into()
}

#[test]
fn idle_video_fades_in_180_ms_and_reentry_at_the_same_point_wakes_the_player() {
    let pointer = pos2(150., 160.);
    for viewport in [ViewportId::ROOT, crate::watch::window_id()] {
        let mut player = PlayerWindow::new(viewport);
        assert_eq!(player.frame(0, vec![Event::PointerMoved(pointer)]), 1.);
        assert_eq!(player.frame(2_999, vec![Event::PointerGone]), 1.);
        let middle = player.frame(3_090, vec![]);
        assert!((middle - 0.5).abs() < 0.01);
        assert_eq!(player.frame(3_180, vec![]), 0.);
        assert!(player.track_button.is_some(), "A windowed player should still accept a screen reader action");
        assert_eq!(player.frame(3_200, vec![Event::PointerMoved(pointer)]), 1.);
        // Duplicate movement sometimes arrives when Windows recalculates a window under the cursor.
        assert_eq!(player.frame(5_000, vec![Event::PointerMoved(pointer)]), 1.);
        assert_eq!(player.frame(6_400, vec![]), 0.);
        assert_eq!(player.frame(6_500, tap(Key::F)), 1.);
        assert!(player.track_button.is_some());
    }
}

#[test]
fn tab_and_accessibility_focus_hold_controls_until_real_pointer_activity_or_window_deactivation() {
    let pointer = pos2(160., 180.);
    for accesskit in [false, true] {
        let mut player = PlayerWindow::new(crate::watch::window_id());
        player.frame(0, vec![Event::PointerMoved(pointer)]);
        let button = player.track_button.expect("visible track button");
        assert_eq!(player.frame(3_300, vec![]), 0.);
        assert_eq!(player.track_button, Some(button));
        let engage = if accesskit {
            vec![Event::AccessKitActionRequest(ActionRequest { target: button, action: Action::Focus, data: None })]
        } else { tap(Key::Tab) };
        assert_eq!(player.frame(3_400, engage), 1.);
        player.frame(3_401, vec![]);
        assert_eq!(player.frame(7_000, vec![Event::PointerMoved(pointer)]), 1.);
        assert_eq!(player.track_button, Some(button));
        let logical_focus = player.ctx.memory(|m| m.focused()).expect("tracks button has focus");
        player.focused = false;
        let inactive = player.frame(11_000, vec![Event::WindowFocused(false)]);
        assert_eq!(inactive, if accesskit { 1. } else { 0. });
        assert_eq!(player.ctx.memory(|m| m.focused()), Some(logical_focus));
        player.focused = true;
        assert_eq!(player.frame(11_100, vec![Event::WindowFocused(true)]), 1.);
        assert_eq!(player.ctx.memory(|m| m.focused()), Some(logical_focus));
        player.frame(11_110, vec![Event::AccessKitActionRequest(ActionRequest { target: button, action: Action::Focus, data: None })]);
        assert_eq!(player.frame(15_000, vec![]), 1.);
        player.frame(15_001, vec![Event::PointerMoved(pos2(165., 180.))]);
        assert_eq!(player.frame(18_200, vec![]), 0.);
    }
}

#[test]
fn viewport_activation_messages_alone_neither_restart_the_idle_delay_nor_reveal_the_bars() {
    for viewport in [ViewportId::ROOT, crate::watch::window_id()] {
        let mut player = PlayerWindow::new(viewport);
        player.frame(0, vec![Event::PointerMoved(pos2(240., 180.))]);
        for (at, focused) in [(500, false), (1_100, true), (2_700, false), (2_900, true)] {
            player.focused = focused;
            assert_eq!(player.frame(at, vec![Event::WindowFocused(focused)]), 1.);
        }
        assert_eq!(player.frame(3_190, vec![]), 0.);
        for (at, focused) in [(3_250, false), (3_400, true), (5_500, false), (6_000, true)] {
            player.focused = focused;
            assert_eq!(player.frame(at, vec![Event::WindowFocused(focused)]), 0.);
        }
        assert_eq!(player.frame(6_050, vec![Event::PointerMoved(pos2(250., 180.))]), 1.);
    }
}

#[test]
fn the_idle_deadline_restarts_after_a_pinned_surface_hover_or_completed_drag() {
    let mut player = PlayerWindow::new(ViewportId::ROOT);
    player.frame(0, vec![]);
    player.can_fade = false;
    assert_eq!(player.frame(5_000, vec![]), 1.);
    player.can_fade = true;
    assert_eq!(player.frame(7_900, vec![]), 1.);
    assert_eq!(player.frame(8_200, vec![]), 0.);
    player.over_controls = true;
    assert_eq!(player.frame(8_500, vec![]), 1.);
    assert_eq!(player.frame(15_000, vec![]), 1.);
    player.over_controls = false;
    assert_eq!(player.frame(17_950, vec![]), 1.);
    assert_eq!(player.frame(18_200, vec![]), 0.);
    let button = |pressed| vec![Event::PointerButton {
        pos: pos2(200., 190.), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
    }];
    assert_eq!(player.frame(18_300, button(true)), 1.);
    assert_eq!(player.frame(25_000, vec![]), 1.);
    assert_eq!(player.frame(25_100, button(false)), 1.);
    assert_eq!(player.frame(28_300, vec![]), 0.);
}

#[test]
fn a_hidden_speed_button_yields_space_to_the_picture_after_keyboard_navigation_ends() {
    use crate::watch::shortcuts;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut visibility = Visibility::default();
    let start = Instant::now();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(600., 350.));
    let mut draw = |millis, focused, events| {
        let now = start + Duration::from_millis(millis);
        let mut opacity = 0.;
        let mut play = false;
        let mut speed_clicked = false;
        let frame = ctx.run(egui::RawInput {
            screen_rect: Some(screen), focused, events, ..Default::default()
        }, |ctx| {
            visibility.observe(ctx, now);
            play |= shortcuts::take(ctx, Modifiers::NONE, Key::Space);
            opacity = visibility.opacity(ctx, now, true, false);
            if opacity == 0. { visibility.focus_picture_if_hidden(ctx, screen); }
            egui::CentralPanel::default().show(ctx, |ui| {
                let video = ui.interact(screen, shortcuts::video_id(), Sense::click());
                video.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Picture"));
                ui.multiply_opacity(opacity);
                let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(bar_rect(screen, false)));
                speed_clicked |= bar.button("1×").clicked();
            });
        });
        assert!(frame.viewport_output.values().all(|v|
            !v.commands.iter().any(|command| matches!(command, egui::ViewportCommand::Focus))),
            "Refocusing the film within egui must not activate a Windows window");
        let tree = frame.platform_output.accesskit_update.unwrap();
        let id = |label: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().0;
        (opacity, tree.focus, id("Picture"), id("1×"), play, speed_clicked)
    };
    for (start, lose_activation) in [(0, false), (10_000, true)] {
        let (_, _, _, speed, _, _) = draw(start, true, vec![]);
        let focus = Event::AccessKitActionRequest(ActionRequest { target: speed, action: Action::Focus, data: None });
        draw(start + 100, true, vec![focus]);
        let (opacity, focused, _, _, _, _) = draw(start + 5_000, true, vec![]);
        assert_eq!((opacity, focused), (1., speed));
        let pointer = if lose_activation { screen.center() + vec2(15., 0.) } else { screen.center() };
        draw(start + 5_100, true, vec![Event::PointerMoved(pointer)]);
        let focus_event = if lose_activation { vec![Event::WindowFocused(false)] } else { vec![] };
        let fading = draw(start + 8_180, !lose_activation, focus_event).0;
        assert!(fading > 0. && fading < 1.);
        let focused_before_handoff = ctx.memory(|m| m.focused());
        let (opacity, _, _, _, _, _) = draw(start + 8_400, !lose_activation, vec![]);
        assert_eq!(opacity, 0.);
        if focused_before_handoff.is_some() {
            assert!(ctx.memory(|m| m.has_focus(shortcuts::video_id())));
        }
        let mut activate_and_play = if lose_activation { vec![Event::WindowFocused(true)] } else { vec![] };
        activate_and_play.extend(tap(Key::Space));
        let (_, _, _, _, play, opened_speed) = draw(start + 8_500, true, activate_and_play);
        assert!(play && !opened_speed);
    }
}
