use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Gesture {
    Only,
    Toggle,
    Range(bool),
    All,
    Focus,
}

impl Gesture {
    pub(super) fn from_click(response: &egui::Response) -> Self {
        response.ctx.input(|input| {
            let keys = input
                .events
                .iter()
                .rev()
                .find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers,
                    } if response.rect.contains(*pos) => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or(input.modifiers);
            Self::from_modifiers(keys)
        })
    }

    fn from_modifiers(keys: egui::Modifiers) -> Self {
        let additive = keys.command || keys.ctrl;
        if keys.shift {
            Self::Range(additive)
        } else if additive {
            Self::Toggle
        } else {
            Self::Only
        }
    }
}

#[derive(Default)]
pub(super) struct TransferSelection {
    pub(super) hashes: BTreeSet<String>,
    pub(super) primary: Option<String>,
    anchor: Option<String>,
    // An import can be physically paused while its monitor has permission to start it.
    pub(super) waits: std::collections::BTreeMap<usize, WaitKey>,
}

impl TransferSelection {
    pub(super) fn command_id(&self) -> egui::Id {
        egui::Id::new((&self.hashes, &self.waits))
    }

    fn eligible(&self, row: &TorrentRow, paused: bool) -> bool {
        if row.needs_space_review {
            if self.waits.contains_key(&row.id) {
                return paused;
            }
            // As for the single-row control, don't pause a newly promoted download
            // while its previous disk hold is still visible in a stale snapshot.
            if row.state == "queued" {
                return false;
            }
        }
        eligible(row, paused)
    }

    pub(super) fn replace(&mut self, hash: &str) {
        self.hashes.clear();
        self.hashes.insert(hash.to_owned());
        self.primary = Some(hash.to_owned());
        self.anchor.clone_from(&self.primary);
    }

    pub(super) fn apply(&mut self, order: &[&TorrentRow], index: usize, gesture: Gesture) {
        let hash = &order[index].info_hash;
        match gesture {
            Gesture::Only => self.replace(hash),
            Gesture::Focus if self.hashes.contains(hash) => self.primary = Some(hash.clone()),
            Gesture::Focus => self.replace(hash),
            Gesture::Toggle => {
                if self.hashes.remove(hash) {
                    if self.primary.as_ref() == Some(hash) {
                        self.primary = order
                            .iter()
                            .find(|r| self.hashes.contains(&r.info_hash))
                            .map(|r| r.info_hash.clone());
                    }
                } else {
                    self.hashes.insert(hash.clone());
                    self.primary = Some(hash.clone());
                }
                self.anchor = Some(hash.clone());
            }
            Gesture::Range(additive) => {
                let from = self
                    .anchor
                    .as_ref()
                    .and_then(|anchor| order.iter().position(|r| r.info_hash == *anchor))
                    .unwrap_or(index);
                if !additive {
                    self.hashes.clear();
                }
                self.hashes.extend(
                    order[from.min(index)..=from.max(index)]
                        .iter()
                        .map(|r| r.info_hash.clone()),
                );
                self.anchor = Some(order[from].info_hash.clone());
                self.primary = Some(hash.clone());
            }
            Gesture::All => {
                self.hashes = order.iter().map(|r| r.info_hash.clone()).collect();
                self.primary = Some(hash.clone());
                self.anchor.clone_from(&self.primary);
            }
        }
    }
}

pub(super) fn keyboard(
    response: &egui::Response,
    index: usize,
    last: usize,
    page: usize,
) -> Option<(usize, Gesture)> {
    if !response.has_focus() || !response.enabled() || egui::Popup::is_any_open(&response.ctx) {
        return None;
    }
    response.ctx.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            response.id,
            egui::EventFilter {
                vertical_arrows: true,
                ..Default::default()
            },
        )
    });
    response.ctx.input_mut(|input| {
        let (key, modifiers, target, gesture) = input.events.iter().find_map(|event| {
            let egui::Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
            else {
                return None;
            };
            if modifiers.alt {
                return None;
            }
            let command = modifiers.ctrl || modifiers.command;
            let (target, gesture) = match key {
                Key::A if command && !modifiers.shift => (index, Gesture::All),
                Key::Space if command && !modifiers.shift => (index, Gesture::Toggle),
                Key::ArrowDown | Key::ArrowUp | Key::PageDown | Key::PageUp | Key::Home | Key::End
                    if !command || modifiers.shift =>
                {
                    let target = match key {
                        Key::ArrowDown => (index + 1).min(last),
                        Key::ArrowUp => index.saturating_sub(1),
                        Key::PageDown => index.saturating_add(page).min(last),
                        Key::PageUp => index.saturating_sub(page),
                        Key::Home => 0,
                        _ => last,
                    };
                    (target, Gesture::from_modifiers(*modifiers))
                }
                _ => return None,
            };
            Some((*key, *modifiers, target, gesture))
        })?;
        input
            .consume_key(modifiers, key)
            .then_some((target, gesture))
    })
}

impl LibraryUi {
    pub(super) fn refresh_group_waits(&mut self, engine: &crate::engine::Engine) {
        self.transfers.waits.clear();
        if self.transfers.hashes.len() < 2 {
            return;
        }
        for row in &self.rows {
            if row.needs_space_review && self.transfers.hashes.contains(&row.info_hash)
                && let Some(key) = engine.space_wait_key(row.id, &row.info_hash)
            {
                self.transfers.waits.insert(row.id, key);
            }
        }
    }

    pub(super) fn selected_transfers(&self) -> impl Iterator<Item = &TorrentRow> {
        self.rows
            .iter()
            .filter(|r| self.transfers.hashes.contains(&r.info_hash))
    }

    pub(super) fn group_actions(&self) -> (usize, bool, bool) {
        if self.selected.is_none() || self.transfers.hashes.is_empty() {
            return (0, false, false);
        }
        self.selected_transfers()
            .fold((0, false, false), |(n, pause, resume), r| {
                (
                    n + 1,
                    pause || self.transfers.eligible(r, true),
                    resume || self.transfers.eligible(r, false),
                )
            })
    }

    pub(super) fn group_targets(&self, paused: bool) -> Vec<(usize, String)> {
        self.selected_transfers()
            .filter(|r| self.transfers.eligible(r, paused))
            .map(|r| (r.id, r.info_hash.clone()))
            .collect()
    }

    pub(super) fn sync_transfer_selection(&mut self) {
        if self.selected.is_none() {
            self.transfers = TransferSelection::default();
            return;
        }
        self.search_query.update(&self.search);
        if self.transfers.primary.is_none() {
            // An import can open its inspector before the first snapshot contains the new row.
            if let Some(row) = self.rows.iter().find(|r| Some(r.id) == self.selected) {
                if self.transfer_visible(row) {
                    self.transfers.replace(&row.info_hash);
                } else {
                    self.inspect_transfer(None);
                }
            }
            return;
        }
        let mut retained = BTreeSet::new();
        let mut kept_primary = None;
        let mut first = None;
        let mut kept_anchor = false;
        for row in &self.rows {
            let selected = self.transfers.hashes.contains(&row.info_hash);
            let anchor = self.transfers.anchor.as_ref() == Some(&row.info_hash);
            if !(selected || anchor) || !self.transfer_visible(row) {
                continue;
            }
            kept_anchor |= anchor;
            if selected {
                retained.insert(row.info_hash.as_str());
                first.get_or_insert(row);
                if self.transfers.primary.as_ref() == Some(&row.info_hash) {
                    kept_primary = Some(row);
                }
            }
        }
        self.transfers
            .hashes
            .retain(|hash| retained.contains(hash.as_str()));
        if !kept_anchor {
            self.transfers.anchor = None;
        }
        let primary = kept_primary.or(first);
        let selected_id = primary.map(|r| r.id);
        if kept_primary.is_none() {
            self.transfers.primary = primary.map(|r| r.info_hash.clone());
            self.detail = None;
            self.play_after_selection = None;
            self.last_read = None;
        }
        self.inspect_transfer(selected_id);
    }
}

fn eligible(row: &TorrentRow, paused: bool) -> bool {
    if paused {
        matches!(
            row.transfer_state(),
            "checking" | "downloading" | "queued" | "complete"
        )
    } else {
        row.transfer_state() == "paused"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_keeps_select_all_and_focused_row_handles_range_keys() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let editor = egui::Id::new("selection-search");
        let row_id = |i: usize| egui::Id::new(("selection-test-row", i));
        let mut query = String::from("Atlas");
        let mut frame = |events: Vec<egui::Event>, modifiers| {
            let input = egui::RawInput {
                events,
                modifiers,
                ..Default::default()
            };
            let mut actions = vec![];
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    // Render rows first to verify they cannot intercept Ctrl+A from the editor.
                    for i in 0..4 {
                        let (_, rect) = ui.allocate_space(vec2(150., 25.));
                        let row = ui.interact(rect, row_id(i), Sense::click());
                        if let Some(action) = keyboard(&row, i, 3, 2) {
                            actions.push(action);
                        }
                    }
                    ui.add(egui::TextEdit::singleline(&mut query).id(editor));
                });
            });
            (actions, query.clone())
        };
        let tap = |key, modifiers| {
            [true, false]
                .map(|pressed| egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .into()
        };
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers::SHIFT;
        let command = egui::Modifiers {
            ctrl: true,
            command: true,
            ..none
        };
        frame(vec![], none);
        ctx.memory_mut(|m| m.request_focus(editor));
        assert!(frame(tap(Key::End, none), none).0.is_empty());
        assert!(frame(tap(Key::PageDown, none), none).0.is_empty());
        assert!(frame(tap(Key::A, command), command).0.is_empty());
        let (actions, text) = frame(vec![egui::Event::Text("Z".into())], none);
        assert!(actions.is_empty());
        assert_eq!(text, "Z");

        let focus_row = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: row_id(2).value().into(),
            action: egui::accesskit::Action::Focus,
            data: None,
        });
        frame(vec![focus_row], none);
        for (key, target) in [
            (Key::Home, 0),
            (Key::End, 3),
            (Key::PageUp, 0),
            (Key::PageDown, 3),
            (Key::ArrowUp, 1),
            (Key::ArrowDown, 3),
        ] {
            let (actions, _) = frame(tap(key, shift), shift);
            assert!(
                actions.as_slice() == [(target, Gesture::Range(false))],
                "{key:?}"
            );
        }
        let (actions, _) = frame(tap(Key::A, command), command);
        assert!(actions.as_slice() == [(2, Gesture::All)]);
    }

    fn row(id: usize, hash: &str, state: &'static str) -> TorrentRow {
        TorrentRow {
            id,
            info_hash: hash.into(),
            name: hash.into(),
            state,
            manual_transfer_state: None,
            needs_space_review: false,
            can_locate_folder: false,
            queue_position: None,
            progress_available: true,
            progress_bytes: 0,
            fetched_bytes: 0,
            verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
            total_bytes: 1024,
            download_bps: 0,
            upload_bps: 0,
            peers: 0,
            seeders: 0,
            leechers: 0,
            unknown_peers: 0,
            error: None,
            discovery_hint: None,
        }
    }

    #[test]
    fn scan_rows_keep_the_network_action_and_sidebar_filter_for_the_current_intent() {
        let mut row = row(1, "A", "checking");
        for (intent, filter, action) in [
            ("paused", Filter::Paused, "Reanudar"),
            ("queued", Filter::Queued, "Pausar"),
            ("downloading", Filter::Active, "Pausar"),
            ("complete", Filter::Done, "Pausar"),
        ] {
            row.manual_transfer_state = Some(intent);
            for candidate in [Filter::Active, Filter::Queued, Filter::Paused, Filter::Done] {
                assert_eq!(candidate.matches(&row), candidate == filter);
            }
            assert_eq!(transfer_control(row.transfer_state()).1, tr(action));
            assert_eq!(eligible(&row, false), intent == "paused");
            assert_eq!(eligible(&row, true), intent != "paused");
            assert_eq!(status(&row), tr("Verificando"));
        }
    }

    #[test]
    fn ranges_follow_visible_order_and_retain_the_anchor_when_reversed() {
        let rows = [
            row(2, "B", "paused"),
            row(7, "A", "queued"),
            row(1, "C", "complete"),
            row(8, "D", "error"),
        ];
        let visible = [&rows[3], &rows[1], &rows[0]];
        let mut selection = TransferSelection::default();
        selection.apply(&visible, 2, Gesture::Only);
        selection.apply(&visible, 0, Gesture::Range(false));
        assert_eq!(selection.hashes, ["A", "B", "D"].map(String::from).into());
        selection.apply(&visible, 1, Gesture::Range(false));
        assert_eq!(selection.hashes, ["A", "B"].map(String::from).into());
        selection.apply(&visible, 0, Gesture::Toggle);
        selection.apply(&visible, 0, Gesture::Toggle);
        assert_eq!(selection.hashes, ["A", "B"].map(String::from).into());
        assert_eq!(selection.primary.as_deref(), Some("A"));
        selection.apply(&visible, 1, Gesture::Range(true));
        assert_eq!(selection.hashes, ["A", "B", "D"].map(String::from).into());
        selection.apply(&visible, 1, Gesture::Focus);
        assert_eq!(selection.hashes.len(), 3);
        assert_eq!(selection.primary.as_deref(), Some("A"));
    }

    #[test]
    fn mixed_search_limits_bulk_actions_and_survives_an_in_scope_notice() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut library = LibraryUi::new();
        library.rows = vec![
            row(1, "a", "paused"), row(2, "b", "paused"), row(3, "c", "paused"),
        ];
        for row in &mut library.rows {
            row.name = "Guía del litoral".into();
        }
        library.nav.edit(dir.path(), &library.rows, categories::Edit::Create {
            name: "Océan".into(), assign: vec!["a".into(), "b".into()], folder: None,
        })?;
        let visible = library.rows.iter().collect::<Vec<_>>();
        library.transfers.apply(&visible, 0, Gesture::All);
        library.inspect_transfer(Some(1));
        library.search = "  ocean LITORAL   guia ".into();
        library.sync_transfer_selection();
        assert_eq!(library.group_targets(false), [(1, "a".into()), (2, "b".into())]);
        library.reveal_transfer("b");
        assert_eq!(library.search, "  ocean LITORAL   guia ");
        assert_eq!(library.selected, Some(2));
        library.nav.edit(dir.path(), &library.rows, categories::Edit::Update {
            previous: "Océan".into(), name: "Mapas".into(), folder: None,
        })?;
        library.sync_transfer_selection();
        assert!(library.selected.is_none());
        library.reveal_transfer("c");
        assert!(library.search.is_empty());
        assert_eq!(library.selected, Some(3));
        Ok(())
    }

    #[test]
    fn snapshot_reconciles_hashes_and_search_limits_group_actions() {
        let mut library = LibraryUi::new();
        library.rows = vec![
            row(4, "A", "checking"),
            row(6, "B", "paused"),
            row(7, "C", "error"),
            row(8, "D", "queued"),
        ];
        let visible = library.rows.iter().collect::<Vec<_>>();
        library.transfers.apply(&visible, 1, Gesture::All);
        library.inspect_transfer(Some(6));
        assert_eq!(library.group_actions(), (4, true, true));
        assert_eq!(
            library.group_targets(true),
            [(4, "A".into()), (8, "D".into())]
        );
        assert_eq!(library.group_targets(false), [(6, "B".into())]);

        library.rows = vec![
            row(6, "X", "paused"),
            row(9, "A", "complete"),
            row(4, "B", "error"),
        ];
        library.sync_transfer_selection();
        assert_eq!(library.selected, Some(4));
        assert_eq!(library.group_actions(), (2, true, false));
        assert_eq!(library.group_targets(true), [(9, "A".into())]);

        library.search = "a".into();
        library.sync_transfer_selection();
        assert_eq!(library.selected, Some(9));
        assert_eq!(library.group_actions(), (1, true, false));
        library.rows.clear();
        library.sync_transfer_selection();
        assert_eq!(library.selected, None);
        assert_eq!(library.group_actions(), (0, false, false));
    }
}
