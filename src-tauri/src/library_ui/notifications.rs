use super::*;
use crate::notices::{Notice, NoticeSource, NoticeStatus, Notices};

mod panel;

const NOTICES_PER_PAGE: usize = 40;

pub(super) fn action_error(ui: &mut Ui, raw: &str) {
    let safe = crate::trackers::redact_urls(raw);
    let translated = crate::i18n::message(&safe);
    let first = translated.lines().next().unwrap_or_default().trim();
    let simple = translated.lines().count() == 1 && first.chars().count() <= 145;
    if simple {
        ui.label(RichText::new(first).color(Palette::of(ui).ink));
    } else {
        let title = if first.contains("error writing to file") {
            crate::notices::transfer_error(&safe)
        } else if !first.is_empty() && first.chars().count() <= 110 {
            first
        } else {
            tr("No se pudo completar la operación.")
        };
        ui.vertical(|ui| {
            ui.strong(title);
            ui.collapsing(tr("Detalles técnicos"), |ui| {
                ScrollArea::vertical().max_height(90.).show(ui, |ui| {
                    ui.label(&translated);
                });
            });
        });
    }
}

impl LibraryUi {
    pub(super) fn reveal_transfer(&mut self, hash: &str) {
        let Some(row) = self.rows.iter().find(|r| r.info_hash == hash) else { return };
        let id = row.id;
        if !self.nav.matches(row) {
            self.nav.scope = categories::Scope::default();
        }
        self.search_query.update(&self.search);
        if !self.nav.matches_name(row, &self.search_query) {
            self.search.clear();
        }
        self.select(id);
        self.notice_row = Some(hash.to_owned());
    }

    pub(super) fn notices_button(&mut self, ui: &mut Ui) -> bool {
        let mut center = self.notices.lock().unwrap_or_else(|e| e.into_inner());
        let bell = inspector::glyph_button(ui, Icon::Bell, tr("Notificaciones"), true);
        let unread = center.history.iter().any(|n| n.unread);
        if unread {
            ui.ctx().accesskit_node_builder(bell.id, |node| node.set_description(tr("Hay notificaciones sin leer.")));
            ui.painter().circle_filled(
                bell.rect.right_top() + vec2(-4., 4.),
                3.,
                Palette::of(ui).oxide,
            );
        }
        #[cfg(windows)]
        let open_from_tray = ui.is_enabled() && self.tray_destination.take_if(|target| {
            *target == TrayDestination::Notifications
        }).is_some();
        #[cfg(not(windows))]
        let open_from_tray = false;
        if open_from_tray && !center.history.is_empty() {
            self.pending_notices_only = false;
            self.notice_pages[0] = 0;
            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&bell));
            bell.request_focus();
        }
        let viewport = ui.ctx().screen_rect();
        let frame = Frame::popup(ui.style()).inner_margin(0).fill(Palette::of(ui).paper)
            .stroke(Stroke::new(1., Palette::of(ui).line)).corner_radius(7);
        let width = (viewport.width() - 20.).clamp(220., 420.);
        let room = (viewport.bottom() - bell.rect.bottom() - 14.).max(120.);
        let mut action = None;
        #[cfg(windows)]
        let hidden = self.hidden_in_tray;
        #[cfg(not(windows))]
        let hidden = false;
        let was_open = self.notices_visible;
        egui::Popup::menu(&bell)
            .align(egui::emath::RectAlign::BOTTOM_END)
            .align_alternatives(&[])
            .gap(4.)
            .layout(Layout::top_down(Align::Min))
            .frame(frame).width(width)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                // An Area remembers its previous height. A short filter must not constrain
                // the next, longer list, even when the popup is closed and reopened.
                ui.set_width(width);
                ui.set_max_height(room);
                ui.spacing_mut().item_spacing.y = 0.;
                ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                let can_read = !hidden && !open_from_tray && ui.is_enabled() && ui.is_visible()
                    && !ui.input(|i| i.viewport().minimized == Some(true));
                action = panel::show(ui, &mut center, &mut self.pending_notices_only, &mut self.notice_pages,
                    panel::View { can_read, from_tray: open_from_tray, missing: !self.nav.missing.is_empty() });
                // A hidden library can have an older list than the tray. Keep the
                // popup open until its destination is actually available.
                if let Some(panel::Action::Transfer(hash)) = &action
                    && !self.rows.iter().any(|row| row.info_hash == *hash)
                {
                    self.last_read = None;
                    action = None;
                    ui.ctx().request_repaint();
                }
                if action.is_some() { ui.close(); }
            });
        self.notices_visible = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&bell));
        drop(center);
        if !self.notices_visible && (matches!(action, Some(panel::Action::Close))
            || (was_open && ui.input(|i| i.key_pressed(Key::Escape)))) {
            bell.request_focus();
        }
        match action {
            Some(panel::Action::Missing) => {
                self.nav.scope = categories::Scope::State(Filter::Failed);
                self.search.clear();
                self.sync_transfer_selection();
            }
            Some(panel::Action::Release(url)) => {
                if open::that_detached(url.as_str()).is_err() {
                    self.error = Some("No se pudo abrir la página de versiones en el navegador.".to_owned());
                }
            }
            Some(panel::Action::Transfer(hash)) => {
                self.reveal_transfer(&hash);
                self.recovery_view = Default::default();
                ui.ctx().request_repaint();
            }
            #[cfg(windows)]
            Some(panel::Action::Updates) => return true,
            #[cfg(windows)]
            Some(panel::Action::Limits) => {
                self.tray_destination = Some(TrayDestination::Limits);
                ui.ctx().request_repaint();
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, TreeUpdate};

    fn click(tree: &TreeUpdate, label: &str) -> egui::Event {
        let target = tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
            .unwrap_or_else(|| panic!("missing control: {label}")).0;
        egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None })
    }

    fn draw(ctx: &Context, library: &mut LibraryUi, events: Vec<egui::Event>) -> TreeUpdate {
        ctx.run(egui::RawInput {
            events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440., 490.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| library.notices_button(ui));
        }).platform_output.accesskit_update.unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn only_unresolved_bandwidth_errors_link_to_the_limit_editor() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        let center = library.notices.clone();
        let _ = center.lock().unwrap().bandwidth_result(Some("Access denied".into()));
        let label = tr("Configurar límites…");
        for resolved in [false, true] {
            if resolved {
                let _ = center.lock().unwrap().bandwidth_result(None);
            }
            library.tray_destination = Some(TrayDestination::Notifications);
            draw(&ctx, &mut library, vec![]);
            let tree = draw(&ctx, &mut library, vec![]);
            assert!(library.notices_visible);
            assert_eq!(tree.nodes.iter().any(|(_, n)| n.label() == Some(label)), !resolved);
            if !resolved {
                draw(&ctx, &mut library, vec![click(&tree, label)]);
                draw(&ctx, &mut library, vec![]);
                assert!(!library.notices_visible);
                assert_eq!(library.tray_destination, Some(TrayDestination::Limits));
            }
        }
    }

    #[test]
    fn next_unread_reaches_another_page_and_keeps_the_shortcuts_in_place() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        let center = library.notices.clone();
        for i in 0..44 {
            let mut event = Notice::new(NoticeSource::DownloadQueue, NoticeStatus::Problem,
                format!("Test {i}"), "Queue");
            event.unread = i == 32 || i == 43;
            center.lock().unwrap().history.push_back(event);
        }
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        let at = |tree: &TreeUpdate, label: &str| tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
            .unwrap().1.bounds().unwrap();
        let next = tr("Siguiente sin leer");
        let close = tr("Cerrar notificaciones");
        let start = (at(&tree, next), at(&tree, close));
        for (slot, page) in [(32, 0), (43, 1)] {
            assert!(center.lock().unwrap().history[slot].unread);
            let current = draw(&ctx, &mut library, vec![]);
            draw(&ctx, &mut library, vec![click(&current, next)]);
            let current = draw(&ctx, &mut library, vec![]);
            assert_eq!(library.notice_pages[0], page);
            assert!(!center.lock().unwrap().history[slot].unread);
            assert_eq!(start, (at(&current, next), at(&current, close)));
        }
        let current = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&current, close)]);
        assert!(!library.notices_visible);
    }

    #[cfg(windows)]
    #[test]
    fn hidden_library_never_acknowledges_a_notice_on_a_background_repaint() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        library.hidden_in_tray = true;
        library.notices.lock().unwrap().bandwidth_result(Some("Test".into()));
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
        draw(&ctx, &mut library, vec![]);
        assert!(library.notices.lock().unwrap().history[0].unread);
        library.hidden_in_tray = false;
        draw(&ctx, &mut library, vec![]);
        assert!(!library.notices.lock().unwrap().history[0].unread);
    }

    #[test]
    fn a_short_filter_does_not_clip_the_last_message_after_switching_back() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut library = LibraryUi::new();
            let center = library.notices.clone();
            for (status, title) in [(NoticeStatus::Resolved, "Saved"), (NoticeStatus::Problem, "Missing")] {
                center.lock().unwrap().history.push_back(Notice::new(NoticeSource::DownloadQueue,
                    status, title, "A full explanation of this issue that wraps onto a second line inside the panel."));
            }
            let mut render = |events| {
                let mut input = egui::RawInput {
                    events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440., 350.))),
                    ..Default::default()
                };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| library.notices_button(ui));
                }).platform_output.accesskit_update.unwrap()
            };
            let mut tree = render(vec![]);
            for label in ["Notificaciones", "Pendientes", "Todos"] {
                if label == "Todos" { center.lock().unwrap().history[1].unread = true; }
                render(vec![click(&tree, tr(label))]);
                tree = render(vec![]);
                let bounds = |key: &'static str| tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(key)))
                    .unwrap().1.bounds().unwrap();
                let a = bounds("Todos");
                let b = bounds("Pendientes");
                assert!((a.y0 - b.y0).abs() <= 1. && (a.y1 - b.y1).abs() <= 1. && a.x1 <= b.x0 + 1.);
                assert!(b.x1 <= bounds("Siguiente sin leer").x0 + 1.);
            }
            assert!(!center.lock().unwrap().history[1].unread, "last row clipped at {scale}");
        }
    }

    #[test]
    fn opening_the_bell_reads_only_visible_notifications_and_the_user_can_acknowledge_the_rest() {
        let mut library = LibraryUi::new();
        let center = library.notices.clone();
        for index in 0..40 {
            center.lock().unwrap().history.push_back(Notice::new(
                NoticeSource::DownloadQueue, NoticeStatus::Info, format!("Aviso {index}"), "Una descarga en la cola",
            ));
        }
        let ctx = Context::default();
        ctx.enable_accesskit();
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        let unread_count = || center.lock().unwrap().history.iter().filter(|n| n.unread).count();
        let first = unread_count();
        assert!(first > 0 && first < 40);
        assert!(!center.lock().unwrap().history[0].unread);
        let title = tree.nodes.iter().find(|(_, n)| n.value() == Some("Aviso 0") || n.label() == Some("Aviso 0")).unwrap().1.bounds().unwrap();
        let pointer = egui::pos2(title.x0 as f32 + 4., title.y0 as f32 + 4.);
        for _ in 0..3 {
            draw(&ctx, &mut library, vec![egui::Event::PointerMoved(pointer), egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point, delta: vec2(0., -150.), modifiers: egui::Modifiers::NONE,
            }]);
        }
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(unread_count() < first && unread_count() > 0);
        draw(&ctx, &mut library, vec![click(&tree, tr("Marcar todo como leído"))]);
        assert_eq!(unread_count(), 0);

        #[cfg(windows)]
        {
            let tree = draw(&ctx, &mut library, vec![]);
            draw(&ctx, &mut library, vec![click(&tree, tr("Pendientes"))]);
            let tree = draw(&ctx, &mut library, vec![]);
            draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
            center.lock().unwrap().history[0].unread = true;
            library.tray_destination = Some(TrayDestination::Notifications);
            draw(&ctx, &mut library, vec![]);
            let tree = draw(&ctx, &mut library, vec![]);
            assert!(library.notices_visible);
            assert!(!library.pending_notices_only);
            assert!(!center.lock().unwrap().history[0].unread);
            draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
            draw(&ctx, &mut library, vec![]);
            assert!(!library.notices_visible);
        }
    }

    #[test]
    fn pending_filter_and_history_cleanup_keep_current_problems_reachable() {
        let mut library = LibraryUi::new();
        let center = library.notices.clone();
        for (title, status) in [("Actual", NoticeStatus::Problem), ("Terminado", NoticeStatus::Info), ("Anterior", NoticeStatus::Resolved)] {
            center.lock().unwrap().history.push_back(Notice::new(NoticeSource::DownloadQueue, status, title, "Cola"));
        }
        let ctx = Context::default();
        ctx.enable_accesskit();
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Pendientes"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        let has = |tree: &TreeUpdate, label: &str| tree.nodes.iter().any(|(_, n)| n.value() == Some(label) || n.label() == Some(label));
        assert!(has(&tree, "Actual") && !has(&tree, "Anterior") && !has(&tree, "Terminado"));
        draw(&ctx, &mut library, vec![click(&tree, tr("Borrar avisos anteriores"))]);
        assert_eq!(center.lock().unwrap().history.len(), 1);
        center.lock().unwrap().history[0].status = NoticeStatus::Resolved;
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(has(&tree, tr("No hay incidencias pendientes.")));
        draw(&ctx, &mut library, vec![click(&tree, tr("Todos"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(has(&tree, "Actual") && has(&tree, tr("Resuelto")));
    }

    #[test]
    fn the_forty_first_problem_has_its_own_page_and_resolving_it_returns_to_a_valid_page() {
        let mut library = LibraryUi::new();
        library.rows = (0..41).map(|id| TorrentRow {
            id, info_hash: format!("{id:040x}"), name: format!("Transfer {id}"), state: "error",
            manual_transfer_state: None, needs_space_review: false, can_locate_folder: false,
            queue_position: None, progress_available: true, progress_bytes: 0, fetched_bytes: 0, verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
            total_bytes: 4096, download_bps: 0, upload_bps: 0, peers: 0, seeders: 0, leechers: 0,
            unknown_peers: 0, error: Some("permission denied".into()), discovery_hint: None,
        }).collect();
        let center = library.notices.clone();
        center.lock().unwrap().sample(&library.rows, false);
        let oldest = "Transfer 0";
        assert_eq!(center.lock().unwrap().history[40].name, oldest);
        let has = |tree: &TreeUpdate, label: &str| tree.nodes.iter().any(|(_, n)| n.label() == Some(label) || n.value() == Some(label));
        let ctx = Context::default();
        ctx.enable_accesskit();
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Pendientes"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(!has(&tree, oldest) && center.lock().unwrap().history[40].unread);
        draw(&ctx, &mut library, vec![click(&tree, tr("Página siguiente"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(has(&tree, oldest) && !has(&tree, "Transfer 40"));
        assert!(!center.lock().unwrap().history[40].unread);
        draw(&ctx, &mut library, vec![click(&tree, tr("Todos"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(!has(&tree, oldest));
        draw(&ctx, &mut library, vec![click(&tree, tr("Pendientes"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, oldest)]);
        assert_eq!(library.selected, Some(0));
        assert_eq!(library.notice_row.as_deref(), Some(library.rows[0].info_hash.as_str()));

        library.rows[0].error = None;
        library.rows[0].state = "downloading";
        library.rows[0].verified_peer_bytes = 4096;
        center.lock().unwrap().sample(&library.rows, false);
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Notificaciones"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(!has(&tree, tr("Página siguiente")) && !has(&tree, oldest));
        assert_eq!(library.notice_pages[1], 0);
        draw(&ctx, &mut library, vec![click(&tree, tr("Borrar avisos anteriores"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        draw(&ctx, &mut library, vec![click(&tree, tr("Todos"))]);
        let tree = draw(&ctx, &mut library, vec![]);
        assert!(!has(&tree, tr("Página siguiente")) && !has(&tree, oldest));
        assert_eq!(center.lock().unwrap().history.len(), 40);
    }

    #[cfg(windows)]
    #[test]
    fn installer_problem_links_to_update_settings_but_restart_only_explains_the_next_step() {
        use crate::update_recovery::Outcome;
        use egui::accesskit::{Action, ActionRequest};

        for (outcome, retry) in [(Outcome::Busy, true), (Outcome::Failed, true), (Outcome::Restart, false)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut library = LibraryUi::new();
            library.notices.lock().unwrap().install_result(outcome);
            let mut render = |events| {
                let mut open_updates = false;
                let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| open_updates |= library.notices_button(ui));
                });
                (output.platform_output.accesskit_update.unwrap(), open_updates)
            };
            let click = |target| egui::Event::AccessKitActionRequest(ActionRequest {
                target, action: Action::Click, data: None,
            });
            let (closed, _) = render(vec![]);
            let bell = closed.nodes.iter().find(|(_, n)| n.label() == Some(tr("Notificaciones"))).unwrap().0;
            let (opened, requested) = render(vec![click(bell)]);
            assert!(!requested);
            let link = opened.nodes.iter().find(|(_, n)| n.label() == Some(tr("Abrir ajustes de actualización")));
            assert_eq!(link.is_some(), retry);
            if let Some((id, _)) = link {
                assert!(render(vec![click(*id)]).1);
            }
        }
    }

    #[test]
    fn bell_exposes_unread_release_and_its_action_in_the_notification_center() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        library.notices.lock().unwrap().history.push_front(Notice::new(
            NoticeSource::Release(url::Url::parse("https://github.com/RustTorrent/desktop/releases").unwrap()), NoticeStatus::Info,
            tf("Versión {0} disponible", &[&"2.0.0"]), tr("Consulta las novedades y el instalador en GitHub."),
        ));
        let mut frame = |events| {
            ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| library.notices_button(ui));
            }).platform_output.accesskit_update.unwrap()
        };
        let closed = frame(vec![]);
        let (bell, node) = closed.nodes.iter().find(|(_, n)| n.label() == Some(tr("Notificaciones"))).unwrap();
        assert_eq!(node.description(), Some(tr("Hay notificaciones sin leer.")));
        let click = egui::accesskit::ActionRequest { target: *bell, action: egui::accesskit::Action::Click, data: None };
        let opened = frame(vec![egui::Event::AccessKitActionRequest(click)]);
        assert!(opened.nodes.iter().any(|(_, n)| n.label() == Some(tr("Ver versión en GitHub"))));
        frame(vec![]);
        assert!(!library.notices.lock().unwrap().history[0].unread);
    }
}
