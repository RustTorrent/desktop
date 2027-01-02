use super::*;

#[cfg(test)]
mod statistics_tests;
#[cfg(test)]
mod statistics_interaction_tests;

pub(super) fn before_first_frame(ui: &mut Ui, screen: Rect, state: Option<PlayState>, elapsed: Duration) {
    // Fast opens go straight to the picture. Only the status label waits.
    const SHOW_AFTER: Duration = Duration::from_millis(350);
    let label = match state {
        Some(PlayState::Ended | PlayState::Stopped) => tr("Reproducción finalizada"),
        Some(PlayState::Paused) => tr("Reproducción en pausa"),
        Some(PlayState::Error) => return,
        _ if elapsed < SHOW_AFTER => {
            ui.ctx().request_repaint_after(SHOW_AFTER - elapsed);
            return;
        }
        Some(PlayState::Playing) => tr("Esperando el primer fotograma…"),
        _ => tr("Abriendo archivo…"),
    };
    let text = ui.painter().layout(label.to_owned(), egui::FontId::proportional(15.), MUTED, (screen.width() - 24.).max(1.));
    let rect = Rect::from_center_size(screen.center(), text.size());
    ui.painter().galley(rect.min, text, MUTED);
    let status = ui.interact(rect, ui.make_persistent_id("picture-status"), Sense::hover());
    status.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    ui.ctx().accesskit_node_builder(status.id, |node| {
        node.set_role(egui::accesskit::Role::Status);
        node.clear_value();
        node.set_label(label);
        node.set_live(egui::accesskit::Live::Polite);
    });
}

#[cfg(test)]
#[test]
fn first_frame_status_is_quiet_for_fast_opens_and_keeps_the_video_surface_interactive() {
    use egui::accesskit::{Live, Role};
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 350.));
    let render = |state, ms, events| {
        let mut clicked = false;
        let output = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| {
                let (video, surface, _) = surface(ui, &mut Statistics::default(), false);
                before_first_frame(ui, video, state, Duration::from_millis(ms));
                assert_eq!(screen, video);
                clicked = surface.clicked();
            });
        });
        (clicked, output.platform_output.accesskit_update.unwrap())
    };
    for state in [None, Some(PlayState::Opening), Some(PlayState::Buffering), Some(PlayState::Playing)] {
        assert!(!render(state, 349, vec![]).1.nodes.iter().any(|(_, n)| n.role() == Role::Status));
    }
    let mut id = None;
    for (state, label) in [
        (None, "Abriendo archivo…"),
        (Some(PlayState::Buffering), "Abriendo archivo…"),
        (Some(PlayState::Playing), "Esperando el primer fotograma…"),
        (Some(PlayState::Paused), "Reproducción en pausa"),
        (Some(PlayState::Ended), "Reproducción finalizada"),
    ] {
        let tree = render(state, 350, vec![]).1;
        let (node_id, node) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Status).unwrap();
        assert_eq!(node.label(), Some(tr(label)));
        assert_eq!(node.live(), Some(Live::Polite));
        assert_eq!(node.value(), None);
        assert_eq!(id.get_or_insert(*node_id), node_id);
        let bounds = node.bounds().unwrap();
        assert!(((bounds.x1 + bounds.x0) / 2. - 300.).abs() < 1.);
        assert!(((bounds.y1 + bounds.y0) / 2. - 175.).abs() < 1.);
    }
    let click = |pressed| egui::Event::PointerButton {
        pos: screen.center(), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    render(Some(PlayState::Playing), 500, vec![egui::Event::PointerMoved(screen.center()), click(true)]);
    assert!(render(Some(PlayState::Playing), 510, vec![click(false)]).0);
}

pub(super) fn picture_rect(screen: Rect, pixels: Vec2, fill: bool) -> Rect {
    let scale = vec2(screen.width() / pixels.x, screen.height() / pixels.y);
    let factor = if fill {
        scale.x.max(scale.y)
    } else {
        scale.x.min(scale.y)
    };
    Rect::from_center_size(screen.center(), pixels * factor)
}

fn physical_size(rect: Rect, scale: f32) -> String {
    let size = rect.size() * scale;
    format!("{:.0} × {:.0} px", size.x, size.y)
}

pub(super) fn chosen_next(ui: &mut Ui, path: &str) -> bool {
    let basename = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let cancel = crate::i18n::tf("Cancelar la elección de {0}", &[&path]);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.), Layout::right_to_left(Align::Center), |ui| {
        let clear = controls::button(ui, Icon::Dismiss, &cancel, false);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.), Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            ui.label(RichText::new(tr("A continuación")).size(11.).color(MUTED));
            let title = ui.add(egui::Label::new(RichText::new(basename).size(13.).color(TEXT)).truncate());
            ui.ctx().accesskit_node_builder(title.id, |node| node.set_description(path));
            title.on_hover_text(path);
        });
        clear.clicked()
    }).inner
}

pub(super) fn next_file(ui: &mut Ui, screen: Rect, path: &str) -> egui::Response {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut title = egui::text::LayoutJob::simple_singleline(name.to_owned(), egui::FontId::proportional(15.), TEXT);
    title.wrap = egui::text::TextWrapping::truncate_at_width((screen.width() - 78.).clamp(1., 284.));
    let title = ui.painter().layout_job(title);
    let label = ui.painter().layout_no_wrap(tr("A continuación").to_owned(), egui::FontId::proportional(12.), MUTED);
    let width = title.size().x.max(label.size().x) + 54.;
    let end = screen.right_bottom() - vec2(12., 57.);
    let rect = Rect::from_min_max(end - vec2(width, 49.), end);
    let response = ui.interact(rect, ui.make_persistent_id("play-next-file"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(
        egui::WidgetType::Button, true, crate::i18n::tf("Reproducir a continuación · {0}", &[&path])
    ));
    let active = response.hovered() || response.has_focus();
    let fill = if active { ui.visuals().widgets.hovered.weak_bg_fill } else { PANEL };
    let outline = if response.has_focus() { TEXT } else { controls::LINE };
    ui.painter().rect(rect, 5., fill, egui::Stroke::new(1., outline), egui::StrokeKind::Inside);
    ui.painter().galley(rect.min + vec2(11., 5.), label, MUTED);
    ui.painter().galley(rect.min + vec2(11., 23.), title, TEXT);
    let play = Rect::from_center_size(egui::pos2(rect.right() - 18., rect.center().y), vec2(15., 15.));
    controls::icon(ui, play, Icon::Play, TEXT);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(path)
}

#[cfg(test)]
#[test]
fn next_file_control_keeps_the_video_size_and_can_be_activated_by_keyboard() {
    for width in [600., 1440.] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 350.));
        let path = format!("Season 2/{}02.avi", "Northern coast ".repeat(12));
        let expected = crate::i18n::tf("Reproducir a continuación · {0}", &[&path]);
        let frame = |events: Vec<egui::Event>, focus: bool| {
            let mut clicked = false;
            let output = ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| {
                    let (video, _, _) = surface(ui, &mut Statistics::default(), false);
                    let button = next_file(ui, video, &path);
                    assert_eq!(video, screen);
                    assert!(video.contains_rect(button.rect));
                    assert!(button.rect.bottom() <= video.bottom() - 54.);
                    assert!(button.rect.width() <= 339.);
                    if focus { button.request_focus(); }
                    clicked |= button.clicked();
                });
            });
            (clicked, output.platform_output.accesskit_update.unwrap())
        };
        let (_, tree) = frame(vec![], true);
        assert!(tree.nodes.iter().any(|(_, node)| node.role() == egui::accesskit::Role::Button && node.label() == Some(expected.as_str())));
        let enter = [true, false].map(|pressed| egui::Event::Key {
            key: Key::Enter, physical_key: Some(Key::Enter), pressed, repeat: false, modifiers: egui::Modifiers::NONE,
        });
        assert!(frame(enter.into(), false).0);
    }
}

#[cfg(test)]
#[test]
fn secondary_click_and_keyboard_on_the_video_surface_open_statistics_without_resizing() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(951., 623.));
    let point = egui::pos2(screen.width() * 0.55, screen.height() * 0.45);
    let held = egui::PointerButton::Secondary;
    let mouse = |pressed| egui::Event::PointerButton {
        pos: point,
        button: held,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut statistics = Statistics::default();
    let mut render = |events: Vec<egui::Event>, focus: bool| {
        let mut chosen = None;
        let menu = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::new())
                    .show(ctx, |ui| {
                        let (video, response, action) = surface(ui, &mut statistics, true);
                        chosen = chosen.or(action);
                        assert_eq!(video, screen);
                        if focus {
                            response.request_focus();
                        }
                        for top in [true, false] {
                            let region = controls::overlay_edge(ui, video, top);
                            let mut bar =
                                ui.new_child(egui::UiBuilder::new().id_salt(top).max_rect(region));
                            controls::bar_style(&mut bar);
                            let _ = button(&mut bar, Icon::Pause, "Control", false);
                        }
                    });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap();
        (chosen, menu)
    };
    render(vec![], false);
    render(vec![egui::Event::PointerMoved(point), mouse(true)], false);
    render(vec![mouse(false)], false);
    let (_, menu) = render(vec![], false);
    assert!(
        menu.nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Estadísticas de reproducción")))
    );
    egui::Popup::close_all(&ctx);
    render(vec![], true);
    render(
        vec![egui::Event::Key {
            key: Key::F10,
            physical_key: Some(Key::F10),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        }],
        false,
    );
    let (_, menu) = render(vec![], false);
    assert!(
        menu.nodes
            .iter()
            .any(|(_, n)| n.label() == Some(tr("Estadísticas de reproducción")))
    );
    assert!(menu.nodes.iter().any(|(id, n)| *id == menu.focus && n.label() == Some(tr("Ver archivo en la biblioteca"))));
    let enter = [true, false].map(|pressed| egui::Event::Key {
        key: Key::Enter, physical_key: Some(Key::Enter), pressed, repeat: false, modifiers: egui::Modifiers::NONE,
    });
    assert_eq!(render(enter.into(), false).0, Some(SurfaceAction::ShowFile));
    assert_eq!(render(vec![], false).0, None);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SurfaceAction {
    ShowFile,
    SaveScene,
}

pub(super) fn surface(ui: &mut Ui, statistics: &mut Statistics, can_mark: bool) -> (Rect, egui::Response, Option<SurfaceAction>) {
    let (_, screen) = ui.allocate_space(ui.available_size());
    let response = ui.interact(screen, super::shortcuts::video_id(), Sense::click());
    if response.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter {
            horizontal_arrows: true, vertical_arrows: true, ..Default::default()
        }));
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tr("Superficie de vídeo"))
    });
    let ctx = ui.ctx();
    ctx.accesskit_node_builder(response.id, |node| {
        node.add_action(egui::accesskit::Action::ShowContextMenu);
    });
    let popup_id = egui::Popup::default_response_id(&response);
    let keyboard = response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10));
    let accessible = ui.input(|i| i.has_accesskit_action_request(response.id, egui::accesskit::Action::ShowContextMenu));
    if keyboard || accessible {
        egui::Popup::open_id(ctx, popup_id);
    }
    let anchored = !response.secondary_clicked() && egui::Popup::is_id_open(ctx, popup_id)
        && egui::Popup::position_of_id(ctx, popup_id).is_none();
    let mut popup = egui::Popup::context_menu(&response);
    if anchored {
        popup = popup.at_position(screen.center());
    }
    let escape = anchored && ui.input(|i| i.key_pressed(Key::Escape));
    let focus_first = anchored && !escape
        && (keyboard || accessible || ui.memory(|m| m.has_focus(response.id) || m.focused().is_none()));
    let mut action = None;
    popup.show(|ui| {
        let reveal = ui.button(tr("Ver archivo en la biblioteca"));
        if focus_first {
            reveal.request_focus();
        }
        if reveal.clicked() {
            action = Some(SurfaceAction::ShowFile);
            ui.close();
        }
        let label = tr("Guardar escena…");
        let shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::B);
        let button = ui.add_enabled(can_mark, egui::Button::new(label).shortcut_text(ui.ctx().format_shortcut(&shortcut)));
        ui.ctx().accesskit_node_builder(button.id, |n| { n.set_label(label); });
        if button.clicked() {
            action = Some(SurfaceAction::SaveScene);
            ui.close();
        }
        if statistics_item(ui, statistics.is_open()) {
            statistics.toggle(ui.ctx(), response.id);
        }
    });
    if escape || action.is_some() {
        response.request_focus();
    }
    (screen, response, action)
}

#[derive(Default)]
pub(super) struct Statistics {
    caller: Option<egui::Id>,
    focus_close: bool,
    pub(super) playlist_control: Option<egui::Id>,
}

impl Statistics {
    pub(super) fn is_open(&self) -> bool {
        self.caller.is_some()
    }

    pub(super) fn remember_playlist_control(&mut self, pane: &Ui) {
        if !self.is_open() && !egui::Popup::is_any_open(pane.ctx())
            && let Some(id) = pane.memory(|m| m.focused())
            && let Some(control) = pane.ctx().read_response(id)
            && control.interact_rect.is_positive()
            && pane.clip_rect().contains_rect(control.interact_rect)
            && control.layer_id == pane.layer_id()
        {
            self.playlist_control = Some(id);
        }
    }

    pub(super) fn toggle(&mut self, ctx: &egui::Context, caller: egui::Id) {
        if self.is_open() {
            self.close(ctx);
        } else {
            self.caller = Some(caller);
            self.focus_close = true;
        }
    }

    pub(super) fn close(&mut self, ctx: &egui::Context) {
        let caller = self.caller.take();
        self.focus_close = false;
        let target = self.playlist_control.into_iter().chain(caller).find(|&id| {
            ctx.read_response(id).is_some_and(|control| control.enabled() && control.interact_rect.is_positive())
        }).unwrap_or_else(super::shortcuts::video_id);
        ctx.memory_mut(|m| m.request_focus(target));
    }
}

pub(super) fn statistics_item(ui: &mut Ui, open: bool) -> bool {
    let clicked = ui.selectable_label(open, tr("Estadísticas de reproducción")).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

pub(super) fn playlist_rect(screen: Rect) -> Rect {
    let width = (screen.width() * 0.34).clamp(212., 332.).min(screen.width() - 12.);
    Rect::from_min_max(
        egui::pos2(screen.right() - width - 8., screen.top() + 42.),
        screen.right_bottom() - vec2(8., 55.),
    )
}

fn panel_ui(ui: &mut Ui, id: &'static str, rect: Rect) -> Ui {
    // Absorb pointer input on the painted margins without adding a tab stop.
    let mut panel = ui.new_child(egui::UiBuilder::new().id_salt(id)
        .max_rect(rect).sense(Sense::click() - Sense::focusable_noninteractive()));
    panel.set_clip_rect(rect.intersect(ui.clip_rect()));
    panel
}

pub(super) fn playlist_pane(ui: &mut Ui, rect: Rect) -> Ui {
    panel_ui(ui, "playback-queue", rect)
}

pub(super) fn notice(ui: &Ui, screen: Rect, width: f32, before_picture: bool, draw: impl FnOnce(&mut Ui)) -> Rect {
    let (pivot, anchor, frame) = if before_picture {
        (Align2::CENTER_CENTER, screen.center(), Frame::new().fill(PANEL)
            .stroke(egui::Stroke::new(1., controls::LINE)).inner_margin(egui::Margin::symmetric(16, 14)))
    } else {
        (Align2::LEFT_BOTTOM, egui::pos2(screen.left() + 12., screen.bottom() - 55.),
            Frame::new().fill(Color32::from_black_alpha(187)).inner_margin(egui::Margin::symmetric(10, 8)))
    };
    egui::Area::new(ui.make_persistent_id("playback-notice"))
        .order(egui::Order::Middle)
        .pivot(pivot)
        .fixed_pos(anchor)
        .default_size(vec2(width, 0.))
        .constrain_to(screen)
        .movable(false)
        .show(ui.ctx(), |ui| {
            set_style(ui);
            ui.set_max_width(width);
            frame.corner_radius(6).show(ui, draw)
                .response
                .rect
        })
        .inner
}

#[cfg(test)]
#[test]
fn waiting_notice_background_hugs_its_content_above_the_timeline() {
    for size in [vec2(968., 626.), vec2(600., 350.)] {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
        for before_picture in [true, false, true] {
            let mut measured = Rect::NOTHING;
            for _ in 0..4 {
                let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| {
                        measured = notice(ui, screen, 230., before_picture, |ui| {
                            ui.horizontal_wrapped(|ui| { ui.strong(tr("Esperando piezas del torrent")); });
                        });
                    });
                });
            }
            assert!(screen.contains_rect(measured));
            if before_picture {
                assert!((measured.center() - screen.center()).length() <= 1., "{measured:?}");
            } else {
                assert!((19. ..=44.).contains(&measured.height()), "{measured:?}");
                assert!((measured.bottom() - (size.y - 55.)).abs() <= 1., "{measured:?}");
                assert!(measured.top() > screen.center().y);
            }
        }
    }
}

impl Watch {
    pub(super) fn show_reading_overlay(&mut self, ui: &mut Ui, screen: Rect) -> Option<Rect> {
        if self.reading.notice.is_none() && self.message.is_none() {
            return None;
        }
        let actionable = self.reading.disk_check_paused() || self.reading.notice.is_some_and(|s| {
            matches!(
                s,
                crate::stream::TransferState::Failed
                    | crate::stream::TransferState::Paused
                    | crate::stream::TransferState::Queued
            )
        });
        let max_width: f32 = if self.message.is_some() || self.reading.storage.is_some()
            || (self.pending_seek.is_some() && self.seek_return_time().is_some()) {
            440.
        } else if actionable || (self.reading.notice == Some(crate::stream::TransferState::Downloading)
            && (self.reading.offset.is_some() || self.reading.buffer.is_some_and(|b| b.holding))) {
            325.
        } else {
            230.
        };
        let width = max_width.min((screen.width() - 24.).max(1.));
        // Keep the untouched picture area useful before the first local frame.
        // Once a picture or a side panel is visible, leave it clear for viewing.
        let before_picture = self.reading.notice.is_some() && self.opening.local_video
            && self.opening.first.is_none() && self.frame.is_none() && self.local_timeline.last_presented.is_none()
            && !self.statistics.is_open() && !self.queue_open;
        Some(notice(ui, screen, width, before_picture, |ui| {
            if self.reading.notice.is_some() {
                self.reading_controls(ui);
            }
            if let Some(note) = self.message.as_deref() {
                let dismiss = ui
                    .horizontal_wrapped(|ui| {
                        ui.label(note);
                        ui.small_button(tr("Cerrar aviso")).clicked()
                    })
                    .inner;
                if dismiss {
                    self.message = None;
                }
            }
        }))
    }

    pub(super) fn show_statistics(&mut self, ui: &mut Ui, screen: Rect, available: Rect, notice: Option<Rect>) {
        let local = self.local_output();
        let probe = local.then(|| self.decoder.read_activity()).flatten().filter(|probe| !probe.revoked());
        let now = Instant::now();
        let read = probe.as_ref().map(|probe| probe.playback_read(now));
        let last = read.as_ref().and_then(|read| read.last_recovery);
        let focus_close = self.statistics.focus_close && ui.is_visible() && !ui.is_sizing_pass();
        if focus_close { self.statistics.focus_close = false; }
        let close = statistics_panel(ui, available, notice, last, focus_close, |ui| {
            if local && (self.reading.waiting_preview || self.pending_seek.is_none())
                && let Some(target) = self.pending_read_position()
            {
                statistic(ui, "Salto pendiente", controls::time(target));
                if let Some(origin) = self.seek_return_time() {
                    statistic(ui, "Posición anterior", controls::time(origin));
                }
            }
            if let (Some(probe), Some(read)) = (&probe, &read) {
                if let Some(offset) = read.pending_offset {
                    statistic(ui, "Lectura pendiente", format!("{offset} B"));
                    if let Some(index) = probe.piece_index_at(offset) {
                        statistic(ui, "Pieza de reproducción", (u64::from(index) + 1).to_string());
                    }
                }
                if let Some(sample) = read.buffer {
                    statistic(ui, "Reserva de lectura", format!("{} / {} B", sample.available, sample.target));
                }
            }
            let scale = ui.ctx().pixels_per_point();
            statistic(ui, "Ventana de vídeo", physical_size(screen, scale));
            if local && self.resume_at.is_none() {
                let ended = self.failure.is_some()
                    || matches!(self.state(), Some(PlayState::Ended | PlayState::Stopped | PlayState::Error));
                self.opening.statistic(ui, probe.as_ref().and_then(|p| p.first_request()), ended, now);
            }
            if let Some(frame) = &self.frame {
                let image = picture_rect(screen, frame.size_vec2(), self.options.fill);
                statistic(ui, "Imagen en pantalla", physical_size(image.intersect(screen), scale));
                let [w, h] = frame.size();
                statistic(ui, "Fotograma", format!("{w} × {h} px"));
                if let Some(pts) = self.frame_pts_us {
                    statistic(ui, "PTS del fotograma", format!("{} ms", pts as f64 / 1_000.));
                }
                statistic(ui, "Fotogramas recibidos", self.received_frames.to_string());
            }
            statistic(ui, "Velocidad", format!("{}×", rate_label(self.speed)));
            #[cfg(windows)]
            if local && !self.file.audio_only {
                let value = if self.display_power.active() { "Activo" } else { "Inactivo" };
                statistic(ui, "Evitar suspensión", tr(value));
            }
            if let Some((file, verified, total)) = self.next_file_preparation() {
                let value = match (verified, total) {
                    (0, 1) => tr("1 pieza pendiente").to_owned(),
                    (1, 1) => tr("1 pieza verificada").to_owned(),
                    _ => crate::i18n::tf("{0} de {1} piezas", &[&verified, &total]),
                };
                let row = statistic(ui, "Inicio del siguiente", value);
                ui.ctx().accesskit_node_builder(row.id, |node| node.set_description(file));
                row.on_hover_text(file);
            }
        });
        if close { self.statistics.close(ui.ctx()); }
    }
}

impl PictureOpening {
    fn statistic(&self, ui: &mut Ui, first_request: Option<Instant>, ended: bool, now: Instant) {
        if !self.local_video { return; }
        let value = match self.first {
            Some(elapsed) => format!("{} ms", elapsed.as_millis()),
            None if ended => tr("Sin fotograma").to_owned(),
            None => {
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                crate::i18n::tf("Esperando · {0} s", &[&now.saturating_duration_since(self.at).as_secs()])
            }
        };
        let detail = match first_request {
            Some(at) => crate::i18n::tf("Primera solicitud de datos a los {0} ms.", &[&at.saturating_duration_since(self.at).as_millis()]),
            None => tr("El lector aún no ha solicitado datos.").to_owned(),
        };
        let (label, response) = statistic_cells(ui, tr("Primer fotograma"), value);
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(detail.clone()));
        label.on_hover_text(&detail);
        response.on_hover_text(detail);
    }
}

fn statistic(ui: &mut Ui, label: &'static str, value: impl Into<String>) -> egui::Response {
    statistic_cells(ui, tr(label), value.into()).1
}

fn statistic_cells(ui: &mut Ui, label: &str, value: String) -> (egui::Response, egui::Response) {
    // Reserve the same value column while byte counts grow and optional rows
    // come and go. Long translations and byte targets wrap within their cells.
    let gap = 12.;
    let caption = ((ui.available_width() - gap) * 0.42).round();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let name = ui.allocate_ui_with_layout(vec2(caption, 0.), Layout::top_down(Align::Min), |ui| {
            ui.set_width(caption);
            ui.add(egui::Label::new(RichText::new(label).color(MUTED).size(12.)).wrap())
        }).inner;
        let data = ui.add(egui::Label::new(RichText::new(value).monospace().color(TEXT).size(12.)).wrap());
        (name, data)
    }).inner
}

fn statistics_heading(ui: &mut Ui, title: &'static str) {
    let label = tr(title);
    let heading = ui.strong(label);
    ui.ctx().accesskit_node_builder(heading.id, |node| {
        node.set_role(egui::accesskit::Role::Heading);
        node.set_label(label);
    });
}

fn statistics_body_height(ui: &Ui, gap: f32) -> f32 {
    let available = ui.available_height().max(0.);
    let line = ui.fonts(|fonts| {
        fonts.row_height(&egui::FontId::proportional(12.))
            .max(fonts.row_height(&egui::FontId::monospace(12.)))
    });
    // A seek notice can leave just a few lines. End the viewport at the
    // last complete line, keeping the close button outside the scroller.
    let rows = ((available + gap) / (line + gap)).floor();
    (rows * (line + gap) - gap).clamp(0., available)
}

fn statistics_panel(
    ui: &mut Ui, screen: Rect, notice: Option<Rect>, last: Option<crate::stream::RecoverySample>, focus_close: bool,
    live: impl FnOnce(&mut Ui),
) -> bool {
    let preferred = (screen.width() * 0.56).clamp(344., 404.);
    let width = (screen.width() - 24.).clamp(1., preferred);
    let bottom = notice.map_or(screen.bottom() - 56., |area| area.top() - 6.);
    let rect = Rect::from_min_max(
        screen.left_top() + vec2(12., 44.),
        egui::pos2(screen.left() + 12. + width, bottom.max(screen.top() + 44.)),
    );
    let mut hud = panel_ui(ui, "playback-statistics", rect);
    Frame::new().fill(Color32::from_black_alpha(208)).corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 6)).show(&mut hud, |ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            let close = ui.horizontal(|ui| {
                statistics_heading(ui, "Estadísticas de reproducción");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close = button(ui, Icon::Dismiss, tr("Cerrar estadísticas"), false);
                    if focus_close { close.request_focus(); }
                    close.clicked()
                }).inner
            }).inner;
            ui.add(egui::Separator::default().spacing(3.));
            // The spacing stays put when the notice appears and disappears.
            let gap = if screen.height() < 400. { 1. } else { 3. };
            let height = statistics_body_height(ui, gap);
            ui.visuals_mut().clip_rect_margin = 0.;
            ui.spacing_mut().scroll.dormant_handle_opacity = 0.75;
            egui::ScrollArea::vertical().id_salt("statistics-body")
                .min_scrolled_height(0.).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    live(ui);
                    let Some(sample) = last else { return };
                    use crate::stream::RecoveryReason;
                    ui.add(egui::Separator::default().spacing(3.));
                    statistics_heading(ui, "Última recuperación");
                    let amount = if sample.available > sample.target {
                        "{0} B · objetivo {1} B"
                    } else {
                        "{0} de {1} B"
                    };
                    statistic(ui, "Reserva liberada", crate::i18n::tf(amount, &[&sample.available, &sample.target]));
                    let elapsed = crate::i18n::decimal(format!("{:.1}", sample.elapsed.as_secs_f64()));
                    statistic(ui, "Espera de la reserva", format!("{elapsed} s"));
                    statistic(ui, "Motivo", tr(match sample.reason {
                        RecoveryReason::Target => "Reserva completa",
                        RecoveryReason::Deadline => "Límite de espera",
                        RecoveryReason::EndOfRange => "Fin del rango de lectura",
                    }));
                });
            close
        }).inner
}
