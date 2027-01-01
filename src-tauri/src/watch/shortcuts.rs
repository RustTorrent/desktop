use eframe::egui::{self, Context, Event, Key, Modifiers};

pub(super) fn video_id() -> egui::Id {
    egui::Id::new("rusttorrent-player-video")
}

/// Returning from a pending seek can move focus to the picture while the
/// activation key is still down. Filter repeats before a popup or playlist
/// takes over keyboard handling. Text, IME commits and releases pass through.
pub(super) fn guard_activation(ctx: &Context) {
    ctx.input_mut(|input| {
        input.events.retain(|event| !matches!(event, Event::Key {
            key: Key::Enter | Key::Space, pressed: true, repeat: true, ..
        }));
    });
}

pub(super) fn dismiss_overlay(
    ctx: &Context, statistics: &mut super::overlay::Statistics, queue_open: &mut bool,
    search: &mut super::queue::Search, files: usize, reveal_current: &mut bool,
) -> bool {
    if !(statistics.is_open() || *queue_open) || !take(ctx, Modifiers::NONE, Key::Escape) {
        return false;
    }
    if statistics.is_open() {
        statistics.close(ctx);
    } else if search.clear() {
        *reveal_current = true;
        if search.visible(files) {
            ctx.memory_mut(|m| m.request_focus(super::queue::Search::id()));
        }
    } else {
        *queue_open = false;
        ctx.memory_mut(|m| m.surrender_focus(super::queue::Search::id()));
    }
    true
}

/// Popups, the guide and the seek dialog handle Escape themselves. Give each
/// physical press to one layer, including when a dialog closes between frames.
pub(super) fn guard_escape(ctx: &Context, previous_focus: Option<egui::Id>, modal_open: bool) -> Option<egui::Id> {
    let discarded = ctx.input_mut(|input| {
        let mut discarded = false;
        input.events.retain(|event| {
            let skip = matches!(event, Event::Key {
                key: Key::Escape, pressed: true, repeat, modifiers, ..
            } if *repeat || !modifiers.matches_exact(Modifiers::NONE));
            discarded |= skip;
            !skip
        });
        discarded
    });
    let leaving_modal = !modal_open && ctx.memory(|m| m.top_modal_layer().is_some());
    if discarded || leaving_modal {
        // Raw Escape has already gone through egui's focus navigation.
        restore_focus(ctx, previous_focus);
        previous_focus
    } else {
        None
    }
}

// On the first frame after a modal closes egui can still mark controls behind
// its old layer unfocusable while laying them out. Restore the caller after layout too.
pub(super) fn restore_focus(ctx: &Context, previous: Option<egui::Id>) -> Option<egui::Id> {
    ctx.memory_mut(|m| {
        if m.focused().is_none() && let Some(id) = previous {
            m.request_focus(id);
        }
        m.focused()
    })
}

pub(super) fn take(ctx: &Context, modifiers: Modifiers, key: Key) -> bool {
    let arrow = matches!(key, Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight);
    let widget_key = (arrow || key == Key::Space)
        && ctx.memory(|m| m.focused().is_some_and(|id| id != video_id()));
    if arrow && widget_key {
        // A focused slider uses its own step for held arrow keys.
        return false;
    }
    let continuous = arrow || matches!(key, Key::J | Key::L);
    ctx.input_mut(|input| {
        let mut fire = false;
        input.events.retain(|event| {
            if let Event::Key { key: event_key, modifiers: held, pressed: true, repeat, .. } = event
                && *event_key == key && held.matches_exact(modifiers)
            {
                if widget_key {
                    // Space activates the focused button once per physical press.
                    return !repeat;
                }
                fire |= continuous || !repeat;
                false
            } else {
                true
            }
        });
        fire
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
    }

    fn frame<T>(ctx: &Context, events: Vec<Event>, mut draw: impl FnMut(&Context) -> T) -> T {
        let input = egui::RawInput { events, ..Default::default() };
        let mut first = None;
        let _ = ctx.run(input, |ctx| {
            let id = egui::Id::new("last-test-focus");
            let previous = ctx.data(|d| d.get_temp::<egui::Id>(id));
            let restore = guard_escape(ctx, previous, false);
            guard_activation(ctx);
            first.get_or_insert(draw(ctx));
            if let Some(focus) = restore_focus(ctx, restore) {
                ctx.data_mut(|d| d.insert_temp(id, focus));
            } else {
                ctx.data_mut(|d| d.remove::<egui::Id>(id));
            }
        });
        first.unwrap()
    }

    #[test]
    fn holding_activation_keeps_text_composition_navigation_and_key_releases() {
        for code in [Key::Enter, Key::Space] {
            let ctx = Context::default();
            let press = |key_code| key(key_code, true, Modifiers::NONE);
            let release = key(code, false, Modifiers::NONE);
            let navigation = press(Key::ArrowDown);
            let text = Event::Text(" ".into());
            let commit = Event::Ime(egui::ImeEvent::Commit("海".into()));
            let events = |keys| frame(&ctx, keys, |ctx| ctx.input(|i| i.events.clone()));
            assert_eq!(events(vec![press(code)]), vec![press(code)]);
            let input = vec![press(code), text.clone(), navigation.clone(), commit.clone(), release.clone(), press(code)];
            assert_eq!(events(input), vec![text, navigation, commit, release, press(code)]);
        }
    }

    #[test]
    fn discrete_player_shortcuts_fire_once_until_release_and_require_exact_modifiers() {
        for (binding, key_code) in [
            (Modifiers::NONE, Key::PageDown), (Modifiers::NONE, Key::PageUp),
            (Modifiers::NONE, Key::Space), (Modifiers::NONE, Key::F), (Modifiers::NONE, Key::M),
            (Modifiers::NONE, Key::F1), (Modifiers::COMMAND, Key::F), (Modifiers::COMMAND, Key::G),
        ] {
            let ctx = Context::default();
            let press = |down, mods| frame(&ctx, vec![key(key_code, down, mods)], |ctx| {
                take(ctx, binding, key_code)
            });
            let actual = if binding.command { Modifiers::CTRL | binding } else { binding };
            assert!(press(true, actual), "{key_code:?}");
            assert!(!press(true, actual), "held {key_code:?}");
            assert!(!press(false, actual));
            for other in [Modifiers::ALT, Modifiers::SHIFT] {
                assert!(!press(true, actual | other), "modified {key_code:?}");
                assert!(!press(false, actual | other));
            }
            assert!(press(true, actual), "second physical press {key_code:?}");
        }
        for key_code in [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::J, Key::L] {
            let ctx = Context::default();
            for _ in 0..3 {
                assert!(frame(&ctx, vec![key(key_code, true, Modifiers::NONE)], |ctx| {
                    take(ctx, Modifiers::NONE, key_code)
                }), "continuous {key_code:?}");
            }
        }
    }

    #[test]
    fn holding_escape_after_dismissing_the_player_guide_leaves_playback_open() {
        let ctx = Context::default();
        let mut guide = crate::guide::Guide::default();
        guide.start(true);
        let mut run = |events| frame(&ctx, events, |ctx| {
            if guide.active() {
                let target = egui::Rect::from_center_size(ctx.screen_rect().center(), egui::vec2(40., 24.));
                crate::guide::mark(ctx, crate::guide::Spot::Transport, target);
                guide.show_with_skip(ctx, 10);
                false
            } else {
                take(ctx, Modifiers::NONE, Key::Escape)
            }
        });
        assert!(!run(vec![]));
        assert!(!run(vec![key(Key::Escape, true, Modifiers::ALT)]));
        assert!(!run(vec![key(Key::Escape, false, Modifiers::ALT)]));
        assert!(!run(vec![key(Key::Escape, true, Modifiers::NONE)]));
        for _ in 0..3 {
            assert!(!run(vec![key(Key::Escape, true, Modifiers::NONE)]));
        }
        assert!(!run(vec![key(Key::Escape, false, Modifiers::NONE)]));
        assert!(run(vec![key(Key::Escape, true, Modifiers::NONE)]));
    }

    #[test]
    fn held_escape_preserves_restored_focus_and_the_next_button_activation() {
        let ctx = Context::default();
        let mut open = true;
        let mut run = |events| frame(&ctx, events, |ctx| {
            let back = !open && take(ctx, Modifiers::NONE, Key::Escape);
            let play = !open && take(ctx, Modifiers::NONE, Key::Space);
            let caller = egui::CentralPanel::default().show(ctx, |ui| ui.button("Ir a un momento")).inner;
            if open {
                let modal = egui::Modal::new(egui::Id::new("time-dialog")).show(ctx, |ui| ui.label("Tiempo"));
                if modal.should_close() {
                    open = false;
                    caller.request_focus();
                }
            }
            (back, play, caller.id, caller.clicked())
        });
        run(vec![]);
        run(vec![]);
        let (back, play, caller, clicked) = run(vec![key(Key::Escape, true, Modifiers::NONE)]);
        assert!(!back && !play && !clicked && ctx.memory(|m| m.has_focus(caller)));
        assert_eq!(run(vec![key(Key::Escape, true, Modifiers::NONE)]), (false, false, caller, false));
        assert!(ctx.memory(|m| m.has_focus(caller)));
        run(vec![key(Key::Escape, false, Modifiers::NONE)]);
        assert_eq!(run(vec![key(Key::Space, true, Modifiers::NONE)]), (false, false, caller, true));
        assert_eq!(run(vec![key(Key::Space, true, Modifiers::NONE)]), (false, false, caller, false));
    }

    #[test]
    fn focused_controls_receive_their_own_keys_and_held_escape_keeps_search_editable() {
        let ctx = Context::default();
        let field = super::super::queue::Search::id();
        let mut text = String::new();
        let mut draw = |events, focus| frame(&ctx, events, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut player_used = Vec::new();
                for key in [Key::Space, Key::ArrowLeft] {
                    if take(ctx, Modifiers::NONE, key) {
                        player_used.push(key);
                    }
                }
                let input = ui.add(egui::TextEdit::singleline(&mut text).id(field));
                if focus { input.request_focus(); }
                player_used
            }).inner
        });
        draw(vec![], true);
        assert!(draw(vec![key(Key::Space, true, Modifiers::NONE), Event::Text(" ".into())], false).is_empty());
        assert!(draw(vec![key(Key::ArrowLeft, true, Modifiers::NONE)], false).is_empty());
        draw(vec![Event::Text("x".into())], false);
        draw(vec![key(Key::Escape, true, Modifiers::NONE)], true);
        draw(vec![key(Key::Escape, true, Modifiers::NONE)], false);
        assert!(ctx.memory(|m| m.has_focus(field)));
        assert_eq!(text, "x ");
    }
}
