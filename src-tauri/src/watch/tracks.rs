use eframe::egui::{self, RichText, Ui, vec2};

use super::{Command, Watch, controls};
use crate::{
    i18n::tr,
    player::{PlayState, Track, Tracks},
};

mod browser;
mod catalog;
mod sync;
pub(super) use browser::Browser;
pub(super) use sync::SyncPanel;

impl Watch {
    pub(super) fn track_menu(&mut self, ui: &mut Ui) {
        let many = self.tracks.as_ref().is_some_and(Browser::needed);
        let mut button = egui::containers::menu::MenuButton::new(tr("Pistas"));
        if many {
            button = button.config(egui::containers::menu::MenuConfig::default()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside));
        }
        let (menu, contents) = button.ui(ui, |ui| {
            let screen = ui.ctx().screen_rect();
            ui.set_width((screen.width() - 24.).clamp(160., if many { 320. } else { 292. }));
            let airplay = self.airplay_running();
            let local = self.cast.receiver.is_none() && !airplay;
            let opening = matches!(self.state(), None | Some(PlayState::Opening | PlayState::Buffering));
            let tracks = self.tracks.as_ref().filter(|tracks| {
                !opening || tracks.audio.iter().chain(&tracks.subtitles).any(|track| track.id >= 0)
            });
            let hint = tr("Usa los idiomas de audio y subtítulos que elijas en los demás archivos de este torrent.");
            let mut remember = self.remember_track_languages.unwrap_or_default();
            let toggle = ui.add_enabled(
                local && self.remember_track_languages.is_some() && tracks.is_some(),
                egui::Checkbox::new(&mut remember, tr("Recordar idiomas para este torrent")),
            );
            ui.ctx().accesskit_node_builder(toggle.id, |node| node.set_description(hint));
            if toggle.on_hover_text(hint).changed()
                && self.decoder.commands.send(Command::RememberTrackLanguages(remember)).is_ok()
            {
                self.remember_track_languages = Some(remember);
            }
            ui.separator();

            let selection = ui.add_enabled_ui(!airplay, |ui| {
                if let Some(tracks) = tracks.filter(|_| many) {
                    self.track_browser.show(ui, tracks, (screen.height() - 163.).clamp(145., 390.))
                } else {
                    self.track_browser.closed();
                    track_list(ui, tracks, (screen.height() - 218.).clamp(80., 372.))
                }
            }).inner;
            if let Some(command) = selection {
                if matches!(command, Command::Subtitle(_)) {
                    self.subtitle_selection.select_other_track();
                }
                self.command(command);
                ui.close();
            }
            ui.separator();
            if local && !self.queue.subtitles.is_empty() && ui.button(tr("Subtítulos del torrent…")).clicked() {
                self.subtitle_selection.open();
                ui.close();
            }
            if ui.add_enabled(!airplay, egui::Button::new(tr("Añadir desde archivo…"))).clicked() {
                ui.close();
                self.pick_external_subtitle(ui.ctx());
            }
            if ui.add_enabled(self.track_delays().is_some(), egui::Button::new(tr("Sincronización"))).clicked() {
                self.click_deadline = None;
                self.sync_panel = SyncPanel::Opening;
                ui.close();
            }
        });
        if contents.is_none() { self.track_browser.closed(); }
        let menu = menu.on_hover_text(tr("Pistas de audio y subtítulos"));
        self.subtitle_selection.picker.focus_player_control(&menu);
        if self.sync_panel == SyncPanel::Returning {
            menu.request_focus();
        }
        crate::guide::mark(ui.ctx(), crate::guide::Spot::Tracks, menu.rect);
    }

    pub(super) fn chapter_list(&mut self, ui: &mut Ui, reveal_current: &mut bool) -> bool {
        if self.chapters.entries.is_empty() {
            return false;
        }
        ui.separator();
        ui.label(RichText::new(tr("Capítulos")).strong());
        let airplay = self.airplay_running();
        let current = if airplay || self.pending_seek.is_some() || self.local_timeline.reopening || self.chapters.current < 0 {
            self.chapters.at_time(self.at()).map_or(-1, |chapter| chapter.index)
        } else {
            self.chapters.current
        };
        let indexed = !airplay && !self.local_timeline.reopening && self.pending_seek.is_none();
        let selected = chapter_rows(ui, &self.chapters.entries, current, self.can_seek(), indexed,
            std::mem::take(reveal_current)).inner;
        if let Some((index, at)) = selected {
            self.select_chapter(index, at);
            return true;
        }
        false
    }

    pub(super) fn select_chapter(&mut self, index: i32, at: i64) {
        if self.airplay_running() {
            self.seek(at);
        } else {
            self.dispatch_seek(Command::Chapter {
                title: self.chapters.title,
                index,
                start_ms: (at >= 0).then(|| super::timeline::seek_target(at, self.length())),
                stalled_origin: self.stalled_seek_origin(),
            });
        }
    }

    fn track_delays(&self) -> Option<sync::Delays> {
        if !self.local_output() || !matches!(self.state(),
            Some(PlayState::Playing | PlayState::Paused | PlayState::Buffering))
        {
            return None;
        }
        let tracks = self.tracks.as_ref()?;
        let audio = (tracks.audio_id >= 0).then_some(tracks.audio_delay_ms);
        let subtitles = (tracks.subtitle_id >= 0).then_some(tracks.subtitle_delay_ms);
        (audio.is_some() || subtitles.is_some()).then_some(sync::Delays { audio, subtitles })
    }

    pub(super) fn show_sync_panel(&mut self, ctx: &egui::Context) {
        let delays = self.track_delays();
        if let Some(command) = self.sync_panel.show(ctx, delays) {
            self.command(command);
        }
    }
}

fn chapter_rows(
    ui: &mut Ui, entries: &[crate::player::Chapter], current: i32, seekable: bool,
    can_select_index: bool, reveal: bool,
) -> egui::scroll_area::ScrollAreaOutput<Option<(i32, i64)>> {
    // The modal's button padding makes a text button taller than interact_size.
    // Virtualization and the visible button must use the same physical stride.
    let row_height = ui.spacing().interact_size.y
        .max(ui.text_style_height(&egui::TextStyle::Button) + 2. * ui.spacing().button_padding.y)
        .ceil();
    let height = (ui.ctx().screen_rect().height() - 245.).clamp(48., 172.);
    let mut list = egui::ScrollArea::vertical().id_salt("capitulos-del-titulo")
        .max_height(height).auto_shrink([false, true]);
    if reveal {
        let index = entries.iter().position(|c| c.index == current).unwrap_or(0);
        let top = index as f32 * (row_height + ui.spacing().item_spacing.y);
        list = list.vertical_scroll_offset((top - (height - row_height) / 2.).max(0.));
    }
    list.show_rows(ui, row_height, entries.len(), |ui, range| {
        let mut selected = None;
        for chapter in &entries[range] {
            let name = chapter.label();
            let enabled = seekable && (chapter.start_ms >= 0 || can_select_index);
            let mut button = egui::Button::selectable(current == chapter.index, name.as_ref())
                .truncate().min_size(vec2(ui.available_width(), row_height));
            let label = if chapter.start_ms >= 0 {
                let time = controls::time(chapter.start_ms);
                button = button.right_text(RichText::new(&time).monospace().small());
                format!("{time}   {name}")
            } else {
                name.to_string()
            };
            let response = ui.add_enabled(enabled, button);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &label));
            if response.on_hover_text(&label).clicked() {
                selected = Some((chapter.index, chapter.start_ms));
            }
        }
        selected
    })
}

fn track_list(ui: &mut Ui, tracks: Option<&Tracks>, height: f32) -> Option<Command> {
    let Some(tracks) = tracks else {
        ui.weak(tr("Las pistas aún no están disponibles."));
        return None;
    };
    let mut choice = None;
    egui::ScrollArea::vertical()
        .id_salt("embedded-tracks")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            ui.label(RichText::new(tr("Audio")).small().weak());
            let audio = &tracks.audio;
            if audio.iter().all(|track| track.id < 0) {
                ui.weak(tr("Sin pistas de audio"));
            }
            if let Some(id) = selectable_tracks(ui, audio, tracks.audio_id) {
                choice = Some(Command::Audio(id));
            }
            ui.separator();
            ui.label(RichText::new(tr("Subtítulos")).small().weak());
            if track_row(ui, tr("Desactivados"), "", tracks.subtitle_id < 0, None).clicked() {
                choice = Some(Command::Subtitle(-1));
            }
            if let Some(id) = selectable_tracks(ui, &tracks.subtitles, tracks.subtitle_id) {
                choice = Some(Command::Subtitle(id));
            }
        });
    choice
}

fn track_text(track: &Track) -> (&str, String) {
    // VLC 3 appends its human-readable language to the stream name. Keep this
    // strictly presentational. Only the demuxer's language tag is remembered.
    let tag = track.language.as_deref().filter(|s| !s.eq_ignore_ascii_case("und"));
    let split = tag
        .and_then(|_| track.name.strip_suffix(']')?.rsplit_once(" - ["))
        .filter(|(name, language)| {
            !name.is_empty()
                && !language.is_empty()
                && track.description.as_deref().is_none_or(|title| title == *name)
        });
    let title = track.description.as_deref()
        .unwrap_or_else(|| split.map_or(track.name.as_str(), |(name, _)| name));
    let translated = tag.and_then(crate::player::language::name_source).map(tr);
    let language = translated.or(tag);
    let variant = tag.filter(|tag| {
        tag.contains(['-', '_']) && language.is_some_and(|name| !tag.eq_ignore_ascii_case(name))
    });
    let native = (split.is_none() && !track.name.is_empty() && track.description.is_some())
        .then_some(track.name.as_str());
    let native_language = split.map(|(_, name)| name).filter(|name| {
        translated.is_none() && tag.is_some_and(|tag| !name.eq_ignore_ascii_case(tag))
    });
    let detail = [language, variant, native_language, native, track.format.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.eq_ignore_ascii_case(title))
        .collect::<Vec<_>>()
        .join(" · ");
    (title, detail)
}

fn selectable_tracks(ui: &mut Ui, tracks: &[Track], selected: i32) -> Option<i32> {
    let mut choice = None;
    for row in catalog::display_rows(tracks) {
        if track_row(ui, &row.title, &row.detail, row.id == selected, None).clicked() {
            choice = Some(row.id);
        }
    }
    choice
}

fn track_row(ui: &mut Ui, title: &str, detail: &str, selected: bool, fixed_height: Option<f32>) -> egui::Response {
    let has_detail = !detail.is_empty();
    let title_font = egui::TextStyle::Button.resolve(ui.style());
    let mut detail_font = title_font.clone();
    detail_font.size = (title_font.size * 0.92).max(12.);
    let title_height = ui.text_style_height(&egui::TextStyle::Button);
    let detail_height = if has_detail {
        ui.fonts(|fonts| fonts.row_height(&detail_font)) + 2.
    } else {
        0.
    };
    let height = fixed_height.unwrap_or_else(|| (title_height + detail_height + 8.).ceil().max(25.));
    let size = vec2(ui.available_width(), height);
    let (response, rect) = if fixed_height.is_some() {
        let (id, rect) = ui.allocate_space(size);
        let visible = rect.intersect(ui.clip_rect());
        let response = ui.interact(visible, id, egui::Sense::click());
        if !visible.is_positive() { return response; }
        let visuals = ui.style().interact_selectable(&response, selected);
        if selected || response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
        }
        if response.has_focus() {
            ui.painter().rect_stroke(rect.shrink(0.5), visuals.corner_radius,
                egui::Stroke::new(1., ui.visuals().selection.stroke.color), egui::StrokeKind::Inside);
        }
        (response, rect)
    } else {
        let response = ui.add(egui::Button::selectable(selected, "").min_size(size));
        let rect = response.rect;
        (response, rect)
    };
    if ui.is_rect_visible(rect) {
        let left = rect.left() + 8.;
        let width = (rect.width() - 34.).max(1.);
        let top = rect.center().y - (title_height + detail_height) * 0.5;
        let line = |text: &str, font, color, y| {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            ui.painter().galley(egui::pos2(left, y), ui.painter().layout_job(job), color);
        };
        line(title, title_font, ui.visuals().text_color(), top);
        if has_detail {
            line(detail, detail_font, ui.visuals().weak_text_color(), top + title_height + 2.);
        }
        if selected {
            let mark = egui::Rect::from_center_size(rect.right_center() - vec2(12., 0.), vec2(15., 15.));
            controls::icon(ui, mark, controls::Icon::Check, ui.visuals().text_color());
        }
    }
    let label = if has_detail { format!("{title} · {detail}") } else { title.to_owned() };
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::RadioButton);
        node.set_label(label.as_str());
        node.set_toggled(if selected {
            egui::accesskit::Toggled::True
        } else {
            egui::accesskit::Toggled::False
        });
    });
    response.on_hover_text(label)
}

#[cfg(test)]
#[test]
fn opening_the_chapter_list_reveals_the_active_native_index_once() {
    let chapters: Vec<_> = (0..28).map(|n| crate::player::Chapter {
        index: n * 2, start_ms: i64::from(n) * 3000, name: format!("Costa {}", n + 1),
    }).collect();
    for size in [vec2(600., 350.), vec2(944., 616.)] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |current, reveal| {
            let mut viewport = egui::Rect::NOTHING;
            let frame = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls::set_style(ui);
                    ui.label(tr("Capítulos"));
                    viewport = chapter_rows(ui, &chapters, current, true, true, reveal).inner_rect;
                });
            });
            let rows = frame.platform_output.accesskit_update.unwrap().nodes.into_iter()
                .filter_map(|(_, node)| Some((node.label()?.to_owned(), node.bounds()?)))
                .collect::<std::collections::BTreeMap<_, _>>();
            (viewport, rows)
        };
        draw(40, true);
        let (clip, late) = draw(40, false);
        for name in ["0:57   Costa 20", "1:00   Costa 21", "1:03   Costa 22"] {
            let bounds = late[name];
            assert!(bounds.y0 >= f64::from(clip.top()) && bounds.y1 <= f64::from(clip.bottom()),
                "{size:?}: {name}, {bounds:?} outside {clip:?}");
        }
        let active = late["1:00   Costa 21"];
        assert!(((active.y0 + active.y1) / 2. - f64::from(clip.center().y)).abs() <= 2.);
        assert!(!late.contains_key("0:00   Costa 1"));
        // Browsing the list keeps its position when playback changes chapters.
        assert_eq!(draw(2, false).1, late);
        let (_, reopened) = draw(2, true);
        assert!(reopened.contains_key("0:03   Costa 2"));
        assert!(!reopened.contains_key("1:00   Costa 21"));
    }
}

#[cfg(test)]
#[test]
fn a_long_track_list_keeps_the_footer_in_view_and_exposes_the_selected_track() {
    use crate::player::Track;
    use egui::accesskit::{Role, Toggled};

    let tracks = Tracks {
        audio: (0..32).map(|id| Track {
            id,
            name: format!("Audio {id}"),
            language: None,
            description: None,
            format: None,
        }).collect(),
        audio_id: 1,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(280., 240.))),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let top = ui.cursor().top();
            assert!(track_list(ui, Some(&tracks), 110.).is_none());
            let footer = ui.button("Footer");
            assert!(footer.rect.top() <= top + 120.);
            assert!(ui.clip_rect().contains_rect(footer.rect));
        });
    });
    let tree = output.platform_output.accesskit_update.unwrap();
    for (label, state) in [("Audio 0", Toggled::False), ("Audio 1", Toggled::True)] {
        let (_, node) = tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap();
        assert_eq!(node.role(), Role::RadioButton);
        assert_eq!(node.toggled(), Some(state));
    }
}

#[cfg(test)]
#[test]
fn same_language_tracks_keep_the_complete_title_and_format_in_a_narrow_popup() {
    use egui::accesskit::{Role, Toggled};
    let long_title = format!("{}Audio-Description", "En las montañas · ".repeat(25));
    let audio = |id, title: &str, tag: &str, format: &str| Track {
        id,
        name: format!("{title} - [Spanish]"),
        language: Some(tag.into()),
        description: Some(title.into()),
        format: Some(format.into()),
    };
    let tracks = Tracks {
        audio: vec![
            audio(11, "Principal", "spa", "2 canales · AAC"),
            audio(3, &long_title, "es-MX", "6 canales · AC-3"),
            audio(1, "Principal", "spa", "2 canales · AAC"),
        ],
        audio_id: 3,
        ..Default::default()
    };
    for width in [160., 292.] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut content = egui::Rect::NOTHING;
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width + 20., 340.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // CentralPanel already includes its full frame. The popup has its own width.
                let popup = egui::Rect::from_min_size(ui.cursor().min, vec2(width, ui.available_height()));
                ui.scope_builder(egui::UiBuilder::new().max_rect(popup), |ui| {
                    ui.set_width(width);
                    content = ui.available_rect_before_wrap();
                    assert!(track_list(ui, Some(&tracks), 200.).is_none());
                    let footer = ui.button("Footer").rect;
                    assert!(content.contains_rect(footer), "footer {footer:?}, content {content:?}");
                });
            });
        });
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let names: Vec<_> = nodes.iter().filter(|(_, node)| node.role() == Role::RadioButton)
            .filter_map(|(_, node)| node.label()).collect();
        let language = tr("Español");
        let marked = format!("{long_title} · {language} · es-MX · 6 canales · AC-3");
        let (_, selected) = nodes.iter().find(|(_, node)| node.label() == Some(marked.as_str())).unwrap();
        assert_eq!(selected.toggled(), Some(Toggled::True));
        assert!((content.width() - width).abs() <= 1., "{width}: {content:?}");
        for (_, node) in nodes.iter().filter(|(_, node)| node.role() == Role::RadioButton) {
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= f64::from(content.left() - 1.)
                && bounds.x1 <= f64::from(content.right() + 1.),
                "{}: {bounds:?}, content {content:?}", node.label().unwrap_or_default());
        }
        for ordinal in [1, 3] {
            let expected = format!("Principal · {} · {language} · 2 canales · AAC", crate::i18n::tf("Pista {0}", &[&ordinal]));
            assert!(names.contains(&expected.as_str()), "{names:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn track_language_uses_the_interface_language_and_preserves_the_exact_unlisted_tag() {
    assert_eq!(crate::player::language::name_source("SPA"), Some("Español"));
    let mut track = Track {
        id: 9,
        name: "Voz guía - [Spanish]".into(),
        language: Some("SPA".into()),
        description: Some("Voz guía".into()),
        format: Some(tr("Subtítulos de texto").into()),
    };
    assert_eq!(track_text(&track), ("Voz guía", format!("{} · {}", tr("Español"), tr("Subtítulos de texto"))));
    track.language = Some("ase".into());
    track.name = "Voz guía - [American Sign Language]".into();
    track.format = None;
    assert_eq!(track_text(&track), ("Voz guía", "ase · American Sign Language".into()));
}

#[cfg(test)]
#[test]
fn opening_a_file_does_not_announce_a_missing_audio_stream_or_disabled_subtitles() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            assert!(track_list(ui, None, 120.).is_none());
        });
    });
    let tree = output.platform_output.accesskit_update.unwrap();
    let labels: Vec<_> = tree.nodes.iter().flat_map(|(_, node)| [node.label(), node.value()]).flatten().collect();
    assert!(labels.contains(&tr("Las pistas aún no están disponibles.")));
    assert!(!labels.contains(&tr("Sin pistas de audio")) && !labels.contains(&tr("Desactivados")));
}
