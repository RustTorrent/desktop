use super::*;
use crate::engine::{QueuePromotion, TransferTarget};

#[cfg(test)]
mod keyboard_tests;

/// Keep the two weak references across frames. Refreshing queue positions
/// alone must not steal focus or cancel a press on the same exchange.
#[derive(Default)]
pub(super) struct PromotionButton {
    current: Option<QueuePromotion>,
    revision: u64,
}

impl PromotionButton {
    pub(super) fn show(
        &mut self, ui: &mut Ui, preview: Option<QueuePromotion>, nav: &categories::Navigation,
        removing: &BTreeSet<String>,
        draw: impl FnOnce(&mut Ui, bool) -> egui::Response,
    ) -> Option<Command> {
        use std::sync::atomic::{AtomicU64, Ordering};
        // A new popup starts with fresh state. Its first command must not
        // reuse the accessibility ID of the popup that just closed.
        static NEXT_BINDING: AtomicU64 = AtomicU64::new(1);
        let preview = preview.filter(|pair| {
            !removing.contains(&pair.incoming.hash) && !removing.contains(&pair.displaced.hash)
        });
        if self.current != preview {
            self.current = preview;
            self.revision = NEXT_BINDING.fetch_add(1, Ordering::Relaxed);
        }
        let enabled = self.current.is_some() && ui.is_enabled();
        let response = ui.push_id(("download-now", self.revision), |ui| draw(ui, enabled)).inner;
        let command = self.current.as_ref()?;
        let displaced = &command.displaced;
        let original = displaced.source.upgrade().and_then(|handle| handle.name());
        let name = nav.display_for(&displaced.hash, original.as_deref().unwrap_or_default());
        let hint = if name.trim().is_empty() {
            tr("Usa un puesto ahora. Si están todos ocupados, otra descarga volverá a la cola.").to_owned()
        } else {
            tf("Volverá a la cola «{0}»", &[&name])
        };
        response.ctx.accesskit_node_builder(response.id, |node| node.set_description(hint.as_str()));
        let response = response.on_hover_text(hint);
        (enabled && response.enabled() && response.clicked())
            .then(|| Command::DownloadNow(command.clone()))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Moves {
    can_raise: bool,
    can_lower: bool,
    mixed: Option<(usize, usize)>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Command {
    DownloadNow(QueuePromotion),
    Reorder(QueueMove),
}

const MOVES: [(QueueMove, &str, Key, &str); 4] = [
    (
        QueueMove::First,
        "Mover al principio",
        Key::Home,
        "Alt+Inicio",
    ),
    (QueueMove::Up, "Subir un puesto", Key::ArrowUp, "Alt+↑"),
    (QueueMove::Down, "Bajar un puesto", Key::ArrowDown, "Alt+↓"),
    (QueueMove::Last, "Mover al final", Key::End, "Alt+Fin"),
];

impl Moves {
    pub(super) fn single(position: usize, total: usize) -> Self {
        Self { can_raise: position > 1, can_lower: position < total, mixed: None }
    }

    pub(super) fn selection(positions: impl Iterator<Item = usize>, selected: usize, total: usize) -> Option<Self> {
        let mut ranked = 0;
        let mut first = usize::MAX;
        let mut last = 0;
        for position in positions {
            first = first.min(position);
            last = last.max(position);
            ranked += 1;
        }
        // A selection already occupying the entire prefix/suffix cannot move further.
        (ranked > 0 && ranked < total).then(|| Self {
            can_raise: last > ranked,
            can_lower: first <= total - ranked,
            mixed: (ranked < selected).then_some((ranked, selected)),
        })
    }

    fn allows(self, direction: QueueMove) -> bool {
        match direction {
            QueueMove::First | QueueMove::Up => self.can_raise,
            QueueMove::Last | QueueMove::Down => self.can_lower,
        }
    }

    pub(super) fn shortcut(self, input: &mut egui::InputState) -> Option<QueueMove> {
        MOVES.into_iter().find_map(|(direction, _, key, _)| {
            (self.allows(direction) && input.consume_key(egui::Modifiers::ALT, key))
                .then_some(direction)
        })
    }

    pub(super) fn toolbar(self, ui: &mut Ui, button: egui::Response, wide: bool) -> Option<QueueMove> {
        use egui::{Modifiers, Popup};
        let id = Popup::default_response_id(&button);
        let was_open = Popup::is_id_open(ui.ctx(), id);
        let down = !Popup::is_any_open(ui.ctx()) && button.has_focus()
            && ui.input_mut(|i| i.events.iter().any(|e| matches!(e,
                egui::Event::Key { key: Key::ArrowDown, modifiers, pressed: true, repeat: false, .. }
                    if modifiers.matches_exact(Modifiers::NONE)))
                && i.consume_key(Modifiers::NONE, Key::ArrowDown));
        let opening = !was_open && (down || button.clicked());
        let mut menu = Popup::menu(&button);
        if down { menu = menu.open_memory(egui::SetOpenCommand::Bool(true)); }
        let selected = menu.show(|ui| {
            transfer_menu::layout(ui);
            self.items(ui, opening)
        }).and_then(|popup| popup.inner);
        if selected.is_some() || (was_open && ui.input(|i| i.key_pressed(Key::Escape))) {
            button.request_focus();
        }
        let open = Popup::is_id_open(ui.ctx(), id);
        // Otherwise egui applies Down a second time as spatial navigation
        // after the menu has already focused its first available action.
        if !open && ui.memory(|m| m.has_focus(button.id)) {
            if ui.memory(|m| m.had_focus_last_frame(button.id)) {
                ui.memory_mut(|m| m.set_focus_lock_filter(button.id, egui::EventFilter {
                    vertical_arrows: true, ..Default::default()
                }));
            } else {
                ui.ctx().request_discard("Route the next Down press to the queue button");
            }
        }
        ui.ctx().accesskit_node_builder(button.id, |node| {
            // A popup button supports Click. Marking it as an expanded tree
            // item suppresses the Windows Invoke pattern in this AccessKit version.
            node.set_has_popup(egui::accesskit::HasPopup::Menu);
        });
        if !open && !wide { button.on_hover_text(tr("Orden de descarga")); }
        selected
    }

    fn items(self, ui: &mut Ui, opening: bool) -> Option<QueueMove> {
        let mut keys = transfer_menu::MenuKeys::new(ui, opening);
        let mut selected = None;
        if let Some((ranked, count)) = self.mixed {
            transfer_menu::summary(ui, tf("{0} de {1} con puesto en la cola", &[&ranked, &count]));
        } else {
            // Keep command IDs stable if a live refresh adds or removes the mixed count.
            ui.skip_ahead_auto_ids(2);
        }
        for (direction, label, _, shortcut) in MOVES {
            let shortcut = tr(shortcut);
            let enabled = self.allows(direction);
            let glyph = match direction {
                QueueMove::First => Icon::First,
                QueueMove::Up => Icon::Up,
                QueueMove::Down => Icon::Down,
                QueueMove::Last => Icon::Last,
            };
            let button = transfer_menu::command(ui, glyph, enabled, tr(label), Some(shortcut));
            if keys.clicked(&button, enabled) {
                selected = Some(direction);
                ui.close();
            }
        }
        keys.finish(ui);
        selected
    }
}

pub(super) fn order_submenu(ui: &mut Ui, moves: Option<Moves>) -> Option<QueueMove> {
    let Some(moves) = moves.filter(|m| m.can_raise || m.can_lower) else {
        // A change in queue membership must not hand focus to the next command.
        ui.skip_ahead_auto_ids(1);
        return None;
    };
    let mut selected = None;
    transfer_menu::submenu(ui, Icon::Reorder, tr("Orden de descarga"), |ui, opening| {
        selected = moves.items(ui, opening);
    });
    selected
}

pub(super) struct OrderMenu {
    popup: egui::Id,
    selection: BTreeSet<String>,
    targets: Vec<TransferTarget>,
}

impl LibraryUi {
    pub(super) fn order_toolbar(&mut self, ui: &mut Ui, d: &Arc<Desktop>, moves: Option<Moves>, wide: bool) {
        use egui::Popup;
        let previous = self.order_menu.take();
        if let Some(bound) = &previous
            && (moves.is_none() || !ui.is_enabled() || bound.selection != self.transfers.hashes
                || !self.selected_transfers().filter(|r| r.queue_position.is_some())
                    .map(|r| r.info_hash.as_str()).eq(bound.targets.iter().map(|r| r.hash.as_str())))
        {
            Popup::close_id(ui.ctx(), bound.popup);
        }
        let Some(moves) = moves else {
            ui.skip_ahead_auto_ids(1);
            return;
        };
        let button = appearance::order_button(ui, wide);
        let popup = Popup::default_response_id(&button);
        let current = previous.filter(|menu| menu.popup == popup && Popup::is_id_open(ui.ctx(), popup));
        let direction = moves.toolbar(ui, button, wide);
        if let Some(direction) = direction {
            if let Some(bound) = current {
                self.reorder_targets(ui.ctx(), d, bound.targets, direction);
            }
        } else if Popup::is_id_open(ui.ctx(), popup) {
            self.order_menu = Some(current.unwrap_or_else(|| OrderMenu {
                popup,
                selection: self.transfers.hashes.clone(),
                targets: self.queue_targets(d),
            }));
        }
    }

    pub(super) fn queue_moves(&self, selected: usize, total: usize) -> Option<Moves> {
        if selected == 0 || total < 2 { return None; }
        Moves::selection(self.selected_transfers().filter_map(|r| r.queue_position), selected, total)
    }

    fn queue_targets(&self, d: &Desktop) -> Vec<TransferTarget> {
        self.selected_transfers().filter(|r| r.queue_position.is_some())
            .map(|r| d.engine.transfer_target(r.id, &r.info_hash)).collect()
    }

    pub(super) fn reorder_selected(&mut self, ctx: &Context, d: &Arc<Desktop>, direction: QueueMove) {
        self.reorder_targets(ctx, d, self.queue_targets(d), direction);
    }

    fn reorder_targets(&mut self, ctx: &Context, d: &Arc<Desktop>, targets: Vec<TransferTarget>, direction: QueueMove) {
        if targets.is_empty() { return; }
        let worker = d.clone();
        self.run(ctx, d, async move {
            worker.engine.move_queue_selection(&targets, direction).await.map_err(crate::message)?;
            Ok(Change::Refresh)
        });
    }

    pub(super) fn change_queue(&mut self, ctx: &Context, d: &Arc<Desktop>, command: Command) {
        let promotion = match command {
            Command::Reorder(direction) => return self.reorder_selected(ctx, d, direction),
            Command::DownloadNow(promotion) => promotion,
        };
        let worker = d.clone();
        self.run(ctx, d, async move {
            worker.engine.promote_queued(&promotion).await.map_err(crate::message)?;
            Ok(Change::Refresh)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::transfer_order::ranked;

    #[test]
    fn rank_order_and_commands_use_the_whole_queue() {
        let positions = [Some(2), None, Some(11), Some(1)];
        let mut sorted = positions;
        sorted.sort_by(|a, b| ranked(*a, *b, false));
        assert_eq!(sorted, [Some(1), Some(2), Some(11), None]);
        sorted.sort_by(|a, b| ranked(*a, *b, true));
        assert_eq!(sorted, [Some(11), Some(2), Some(1), None]);

        for (at, total, allowed) in [
            (1, 1, [false, false, false, false]),
            (1, 4, [false, false, true, true]),
            (2, 4, [true; 4]),
            (4, 4, [true, true, false, false]),
        ] {
            let place = Moves::single(at, total);
            assert_eq!(
                MOVES.map(|(direction, _, _, _)| place.allows(direction)),
                allowed
            );
        }
    }

    #[test]
    fn only_a_focused_eligible_row_consumes_a_queue_shortcut() {
        let ctx = Context::default();
        let id = egui::Id::new("queue-test-row");
        let render = |place, key: Option<Key>| {
            let mut action = None;
            let mut input = egui::RawInput::default();
            if let Some(key) = key {
                input.modifiers = egui::Modifiers::ALT;
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::ALT,
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (_, rect) = ui.allocate_space(vec2(210., 31.));
                    let response = ui.interact(rect, id, Sense::click());
                    action = row_action(&response, place);
                });
            });
            action
        };
        let first = Some(Moves::single(1, 3));
        render(first, None);
        assert_eq!(render(first, Some(Key::End)), None);
        ctx.memory_mut(|m| m.request_focus(id));
        render(first, None);
        assert_eq!(render(first, Some(Key::Home)), None);
        assert_eq!(render(None, Some(Key::End)), None);
        assert_eq!(
            render(first, Some(Key::End)),
            Some(RowAction::Queue(Command::Reorder(QueueMove::Last)))
        );
    }

    #[test]
    fn queue_commands_use_every_selected_position_including_nonadjacent_rows() {
        for (positions, selected, raise, lower, mixed) in [
            (vec![1, 2], 2, false, true, None),
            (vec![4, 3], 2, true, false, None),
            (vec![4, 1], 2, true, true, None),
            (vec![3, 1], 3, true, true, Some((2, 3))),
        ] {
            let moves = Moves::selection(positions.into_iter(), selected, 4).unwrap();
            assert_eq!(MOVES.map(|(dir, _, _, _)| moves.allows(dir)), [raise, raise, lower, lower]);
            assert_eq!(moves.mixed, mixed);
        }
        assert!(Moves::selection([1, 2].into_iter(), 2, 2).is_none());
        assert!(Moves::selection([].into_iter(), 2, 4).is_none());
    }
}
