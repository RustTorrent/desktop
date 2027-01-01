use super::*;
use egui::{Id, Modifiers, Popup, Response};
use std::borrow::Cow;

#[derive(Clone, Copy)]
enum Command {
    Scope(Choice<'static>),
    Video(usize),
    VideoSubtitles,
}

struct MenuRow {
    label: Cow<'static, str>,
    command: Command,
    enabled: bool,
}

impl MenuRow {
    fn scope(label: &'static str, choice: Choice<'static>, enabled: bool) -> Self {
        Self { label: label.into(), command: Command::Scope(choice), enabled }
    }
}

const LEVELS: [FilePriority; 3] = [FilePriority::Low, FilePriority::Normal, FilePriority::High];

impl Selection {
    fn menu_rows(&mut self) -> Vec<MenuRow> {
        let any = !self.visible.is_empty();
        let mut rows = vec![
            MenuRow::scope(tr("Marcar todos"), Choice::Check(true), any),
            MenuRow::scope(tr("Desmarcar todos"), Choice::Check(false), any),
        ];
        for (kind, label) in [(MediaKind::Video, tr("Solo vídeos")), (MediaKind::Audio, tr("Solo audio"))] {
            let slot = media_slot(kind);
            if self.all_kind_counts[slot] != 0 {
                rows.push(MenuRow::scope(label, Choice::Only(kind), self.scope_kind_counts[slot] != 0));
            }
        }
        if let Some((video, label)) = self.single_video_with_subtitles() {
            rows.push(MenuRow { label: label.into(), command: Command::Video(video), enabled: true });
        } else if !self.flat_view() && self.all_kind_counts[media_slot(MediaKind::Video)] > 1 {
            let subtitles = self.series_subtitles.get_or_insert_with(|| {
                crate::subtitle_match::companions_for_all_videos(&self.files)
            });
            if !subtitles.is_empty() {
                rows.push(MenuRow {
                    label: tr("Vídeos y subtítulos").into(),
                    command: Command::VideoSubtitles,
                    enabled: true,
                });
            }
        }
        rows.push(MenuRow::scope(tr("Restaurar selección inicial"), Choice::Initial, any));
        rows
    }

    pub(super) fn selection_menu(&mut self, ui: &mut Ui) {
        let scope = self.scope_label();
        let button = menu_anchor(ui, tr("Seleccionar"), TEXT_BUTTON_INSET);
        let id = Popup::default_response_id(&button);
        let was_open = Popup::is_id_open(ui.ctx(), id);
        // A delivered key can precede Windows' viewport activation event.
        let down = !Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.has_focus(button.id))
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
        let opening = !was_open && (button.clicked() || down);
        let priority_label = if self.review_filter != ReviewFilter::All {
            tr("Prioridad de los archivos visibles")
        } else if self.searching {
            tr("Prioridad de los resultados")
        } else {
            tr("Prioridad de todos los archivos")
        };
        let mut menu = Popup::menu(&button).align(egui::emath::RectAlign::BOTTOM_END)
            .align_alternatives(&[egui::emath::RectAlign::TOP_END])
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if down { menu = menu.open_memory(egui::SetOpenCommand::Bool(true)); }
        let popup = menu.show(|ui| {
            let rows = self.menu_rows();
            let selected = menu_contents(ui, &button, opening, scope, priority_label, &rows, !self.visible.is_empty());
            if selected.is_some() { ui.close(); }
            selected
        });
        let choice = popup.and_then(|p| p.inner);
        let escape = was_open && ui.input(|i| i.key_pressed(Key::Escape));
        if escape || choice.is_some() { button.request_focus(); }
        match choice {
            Some(Command::Video(pos)) => self.select_only_video(pos),
            Some(Command::VideoSubtitles) => {
                let positions = self.kinds.iter().enumerate()
                    .filter(|(pos, kind)| **kind == Some(MediaKind::Video) && self.files[*pos].bytes > 0)
                    .map(|(pos, _)| pos)
                    .chain(self.series_subtitles.iter().flatten().copied())
                    .collect();
                self.set_scope(Choice::Positions(&positions));
            }
            Some(Command::Scope(choice)) => self.set_scope(choice),
            None => {}
        }
        if choice.is_some() {
            ui.ctx().request_discard("refresh the file selection after a menu command");
        }
        ui.ctx().accesskit_node_builder(button.id, |node| {
            node.set_has_popup(egui::accesskit::HasPopup::Menu);
            node.set_description(scope);
        });
        button.on_hover_ui(|ui| {
            ui.label(scope);
            ui.label(tr("Usa Mayús+clic o Mayús+Espacio para marcar o desmarcar un intervalo."));
        });
    }
}

fn caption(ui: &mut Ui, label: &str) {
    Frame::new().inner_margin(egui::Margin::symmetric(TEXT_BUTTON_INSET as i8, 0)).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(label).weak()).wrap());
    });
}

fn focus_outline(ui: &Ui, item: &Response) {
    if item.enabled() && ui.is_rect_visible(item.rect) && ui.memory(|m| m.has_focus(item.id)) {
        ui.painter().rect_stroke(item.rect.shrink(1.), 3., Stroke::new(1., Palette::of(ui).oxide), egui::StrokeKind::Inside);
    }
}

fn menu_contents(ui: &mut Ui, anchor: &Response, opening: bool, scope: &str, priority_label: &str,
    rows: &[MenuRow], can_prioritize: bool) -> Option<Command> {
    let viewport = ui.ctx().screen_rect();
    let margin = Frame::popup(ui.style()).total_margin().sum();
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().scroll.floating = false;
    ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
    let bar = ui.spacing().scroll.allocated_width();
    let font = egui::TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let text_width = |s: &str| ui.painter().layout_no_wrap(s.into(), font.clone(), color).size().x.ceil();
    let commands_width = rows.iter().map(|r| text_width(&r.label)).fold(0., f32::max);
    let level_width = LEVELS.iter().map(|&p| text_width(file_priority::label(Some(p)))).fold(0., f32::max)
        + 2. * TEXT_BUTTON_INSET;
    let width = ((commands_width + bar).max(text_width(scope)).max(text_width(priority_label)) + 2. * TEXT_BUTTON_INSET)
        .max(3. * level_width + 2. * spacing.x).min((viewport.width() - margin.x).max(1.));
    ui.set_width(width);

    let font = egui::TextStyle::Body.resolve(ui.style());
    let footer_line = ui.painter().layout(priority_label.into(), font, color, (width - 2. * TEXT_BUTTON_INSET).max(1.)).size().y;
    let room = (viewport.bottom() - anchor.rect.bottom()).max(anchor.rect.top() - viewport.top());
    let start = ui.next_widget_position().y;
    caption(ui, scope);
    let header = ui.next_widget_position().y - start;
    let footer = 1. + footer_line + CONTROL_HEIGHT + 3. * spacing.y;
    let list_height = (room - margin.y - header - footer - 1.).max(CONTROL_HEIGHT);
    let key = ui.make_persistent_id("pending-menu-focus");
    let pending = ui.data_mut(|d| d.remove_temp::<Option<Id>>(key).flatten());
    let opening_key = key.with("opening");
    if opening { ui.data_mut(|d| d.insert_temp(opening_key, true)); }
    let mut items = Vec::with_capacity(rows.len() + LEVELS.len());
    let mut command = None;
    let mut scroll = ScrollArea::vertical().id_salt("selection-commands")
        .min_scrolled_height(CONTROL_HEIGHT).max_height(list_height).animated(false);
    if opening { scroll = scroll.vertical_scroll_offset(0.); }
    scroll.show(ui, |ui| {
        ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
            for row in rows {
                let button = egui::Button::new(row.label.as_ref()).wrap().min_size(vec2(0., CONTROL_HEIGHT));
                let response = ui.add_enabled(row.enabled, button);
                if response.clicked() { command = Some(row.command); }
                if pending == Some(response.id) {
                    response.request_focus();
                }
                // Windows accessibility can focus a command directly without moving through its neighbours.
                if (response.gained_focus() || pending == Some(response.id)) && !ui.clip_rect().contains_rect(response.rect) {
                    response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                }
                focus_outline(ui, &response);
                items.push(response);
            }
        });
    });
    ui.add(egui::Separator::default().spacing(1.));
    caption(ui, priority_label);
    ui.horizontal(|ui| {
        let width = ((ui.available_width() - 2. * spacing.x) / 3.).max(1.);
        for level in LEVELS {
            let label = file_priority::label(Some(level));
            let button = egui::Button::new(label).min_size(vec2(width, CONTROL_HEIGHT)).wrap();
            let response = ui.add_enabled(can_prioritize, button);
            ui.ctx().accesskit_node_builder(response.id, |n| n.set_description(priority_label));
            if pending == Some(response.id) { response.request_focus(); }
            if response.clicked() { command = Some(Command::Scope(Choice::Priority(level))); }
            focus_outline(ui, &response);
            items.push(response);
        }
    });
    if command.is_none() && !ui.is_sizing_pass() {
        let first = ui.data_mut(|d| d.remove_temp::<bool>(opening_key)).unwrap_or(false);
        navigate(ui, key, first || anchor.has_focus(), &items, rows.len());
    }
    command
}

fn navigate(ui: &mut Ui, key: Id, opening: bool, items: &[Response], priority_start: usize) {
    let enabled: Vec<_> = items.iter().enumerate().filter(|(_, item)| item.enabled()).collect();
    if enabled.is_empty() { return; }
    let current = ui.memory(|m| enabled.iter().position(|(_, item)| m.has_focus(item.id)));
    let previous = ui.memory(|m| enabled.iter().position(|(_, item)| m.had_focus_last_frame(item.id)));
    let pos = previous.or(current).unwrap_or(0);
    let last = enabled.len() - 1;
    let priority = enabled.iter().position(|(i, _)| *i >= priority_start).unwrap_or(enabled.len());
    let next = ui.input_mut(|input| {
        let (key, modifiers, next) = input.events.iter().find_map(|event| {
            let egui::Event::Key { key, pressed: true, modifiers, .. } = event else { return None };
            let next = match *key {
                Key::Tab if modifiers.matches_exact(Modifiers::SHIFT) => (pos + last) % enabled.len(),
                _ if !modifiers.matches_exact(Modifiers::NONE) => return None,
                Key::Tab => (pos + 1) % enabled.len(),
                Key::Home => 0,
                Key::End => last,
                Key::ArrowDown if pos < priority => (pos + 1).min(last),
                Key::ArrowUp => pos.min(priority).saturating_sub(1),
                Key::ArrowRight if pos >= priority => (pos + 1).min(last),
                Key::ArrowLeft if pos >= priority => pos.saturating_sub(1).max(priority),
                Key::ArrowDown | Key::ArrowRight | Key::ArrowLeft => pos,
                _ => return None,
            };
            Some((*key, *modifiers, next))
        })?;
        input.consume_key(modifiers, key).then_some(next)
    });
    if let Some(pos) = next.or_else(|| (opening && current.is_none()).then_some(0)) {
        let dest = enabled[pos].1;
        dest.request_focus();
        ui.data_mut(|data| data.insert_temp(key, Some(dest.id)));
        ui.ctx().request_discard("reveal and focus the selected menu command");
        ui.ctx().request_repaint();
    }
    if let Some(id) = ui.memory(|m| m.focused()) {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter {
            tab: true, horizontal_arrows: true, vertical_arrows: true, ..Default::default()
        }));
    }
}

#[cfg(test)]
mod tests;
