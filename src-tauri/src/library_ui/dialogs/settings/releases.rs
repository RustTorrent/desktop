use std::cmp::Ordering;

use super::*;
use crate::updates::{Check, catalogue::{Failure, SavedEdition}};

fn button_width(ui: &Ui, labels: &[&str]) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let ink = Palette::of(ui).ink;
    let text = labels.iter().map(|&label| {
        ui.painter().layout_no_wrap(label.into(), font.clone(), ink).size().x
    }).fold(0., f32::max);
    text.ceil() + 2. * TEXT_BUTTON_INSET
}

pub(in crate::library_ui::dialogs) fn installed(ui: &mut Ui, has_source: bool, checking: bool, downloading: bool, target: Option<&str>) -> bool {
    rows::inset_controls(ui, 4, |ui| {
        const VERSION: &str = concat!("RustTorrent ", env!("CARGO_PKG_VERSION"));
        let colors = Palette::of(ui);
        let search = tr("Buscar actualización");
        let busy = tr("Consultando versiones…");
        ui.label(RichText::new(tr("Versión instalada")).color(colors.secondary));
        let version = |ui: &mut Ui| ui.label(RichText::new(VERSION).size(20.).strong().color(colors.ink));
        let mut clicked = false;
        if has_source {
            ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
            let button_width = button_width(ui, &[search, busy]);
            let mut check = |ui: &mut Ui| {
                let response = ui.add_enabled(!checking && !downloading,
                    egui::Button::new(if checking { busy } else { search }).min_size(vec2(button_width, CONTROL_HEIGHT)));
                focus_match(&response, target == Some("Buscar actualización"));
                clicked = response.clicked();
            };
            let version_width = ui.painter().layout_no_wrap(VERSION.into(), FontId::proportional(20.), colors.ink).size().x;
            if ui.available_width() >= version_width + button_width + 20. {
                ui.allocate_ui_with_layout(vec2(ui.available_width(), CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                    version(ui);
                    ui.with_layout(Layout::right_to_left(Align::Center), check);
                });
            } else {
                version(ui);
                check(ui);
            }
        } else {
            version(ui);
        }
        if !crate::updates::configured() {
            ui.weak(tr("Esta compilación de prueba se actualiza con el instalador."));
        }
        clicked
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::library_ui::dialogs) enum TransferAction { Proceed, Cancel, Discard }

fn download_progress(ui: &mut Ui, written: u64, total: Option<u64>, focus: bool) -> Option<TransferAction> {
    let amount = format_bytes(written);
    let mut cancel = false;
    let label = tr("Cancelar descarga");
    let text = tr("Descargando y verificando la actualización…");
    ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
    let counter = match total {
        Some(size) if size > 0 => format!("{amount} / {}", format_bytes(size)),
        _ => amount,
    };
    let width = button_width(ui, &[label]);
    let available = ui.available_width();
    let summary = |ui: &mut Ui| {
        ui.label(text);
        ui.weak(counter);
    };
    let mut stop = |ui: &mut Ui| {
        let response = ui.add(egui::Button::new(label).min_size(vec2(width, CONTROL_HEIGHT)));
        focus_match(&response, focus);
        cancel = response.clicked();
    };
    if available - width - 16. >= 16. * ui.text_style_height(&egui::TextStyle::Body) {
        ui.allocate_ui_with_layout(vec2(available, CONTROL_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
            stop(ui);
            ui.add_space((16. - ui.spacing().item_spacing.x).max(0.));
            ui.with_layout(Layout::top_down(Align::Min), summary);
        });
    } else {
        summary(ui);
        ui.add_space(5.);
        stop(ui);
    }
    if let Some(total) = total.filter(|&n| n > 0) {
        ui.add_space(7.);
        let fraction = (written as f64 / total as f64).clamp(0., 1.) as f32;
        ui.add(egui::ProgressBar::new(fraction).desired_width(ui.available_width())
            .desired_height(6.).fill(Palette::of(ui).action));
    }
    // The worker updates atomics, so a hidden Settings window needs no animation timer.
    if ui.is_rect_visible(ui.min_rect()) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    cancel.then_some(TransferAction::Cancel)
}

pub(in crate::library_ui::dialogs) fn transfer(
    ui: &mut Ui, library: &LibraryUi, prefs: &UpdatePrefs, pending_settings: bool, target: Option<&str>,
) -> Option<TransferAction> {
    let preparation = &library.preparation;
    let report = library.update_report.as_ref();
    let offered = report.and_then(Check::installable);
    let ready = preparation.package.is_some();
    if preparation.handoff_job.is_some()
        || (!ready && offered.is_none() && !preparation.downloading() && preparation.error.is_none())
    {
        return None;
    }
    rows::inset_controls(ui, 0, |ui| ui.separator());
    rows::inset_controls(ui, 10, |ui| {
        ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        if let Some((written, total)) = preparation.progress() {
            return download_progress(ui, written, total, target == Some("Buscar actualización"));
        }
        if !ready && let Some(version) = offered {
            ui.label(tf("Paquete firmado disponible para la versión {0}.", &[&version]));
        }
        if let Some(error) = &preparation.error {
            if ready {
                // Only typed, pre-launch space errors can retain the verified package.
                ui.label(RichText::new(tr("Actualización pendiente por falta de espacio")).size(15.).strong());
                ui.add_space(2.);
                ui.add(egui::Label::new(crate::i18n::message(error)).wrap());
            } else {
                crate::library_ui::notifications::action_error(ui, error);
            }
        }
        let block = library.install_block(pending_settings);
        if ready {
            let message = if !preparation.confirmed(report) {
                "Paquete verificado. Vuelve a consultar el canal para confirmar la versión."
            } else if let Some(reason) = block {
                reason.message()
            } else if preparation.error.is_some() {
                "El paquete está verificado. Puedes reintentar la instalación sin descargarlo otra vez."
            } else if !prefs.check || !prefs.install || !preparation.automatic_ready(report) {
                "La actualización está lista para instalar."
            } else if library.rows.iter().any(|row| row.state != "paused") {
                "Paquete verificado. La instalación automática espera a que las transferencias estén en pausa."
            } else {
                "Paquete verificado. Se instalará en la bandeja cuando no haya transferencias activas."
            };
            ui.add(egui::Label::new(RichText::new(tr(message)).color(Palette::of(ui).secondary)).wrap());
        }
        ui.add_space(7.);
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if let Some(version) = offered {
                let label = if ready { tf("Instalar {0}", &[&version]) } else { tf("Descargar {0}", &[&version]) };
                let enabled = library.checking_updates.is_none()
                    && (!ready || (block.is_none() && preparation.confirmed(report)));
                let button = ui.push_id(("package", version, ready, enabled), |ui| primary_button(ui, &label, enabled)).inner;
                if enabled && button.clicked() { action = Some(TransferAction::Proceed); }
            }
            if ready && ui.add(egui::Button::new(tr("Descartar paquete")).min_size(vec2(0., CONTROL_HEIGHT))).clicked() {
                action = Some(TransferAction::Discard);
            }
        });
        action
    })
}

fn channel(value: &str) -> &str {
    match value {
        "en pruebas" | "preview" => tr("En pruebas"),
        "estable" | "stable" => tr("Estable"),
        other => other,
    }
}

fn notes(ui: &mut Ui, version: &str, lines: &[String], expanded: &mut Option<String>) {
    const PREVIEW: usize = 3;
    let note = |ui: &mut Ui, text: &str| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().interact_size.y = 0.;
            ui.spacing_mut().item_spacing.x = 8.;
            ui.weak("•");
            ui.add(egui::Label::new(text).wrap());
        });
    };
    let open = expanded.as_deref() == Some(version);
    // Isolate the variable number of labels from the button's keyboard ID.
    ui.push_id(("release-notes", version), |ui| {
        let count = if open { lines.len() } else { PREVIEW };
        for text in lines.iter().take(count) { note(ui, text); }
    });
    if lines.len() > PREVIEW {
        let more = tf("Ver las {0} notas", &[&lines.len()]);
        let less = tr("Ver menos notas");
        let label = if open { less } else { more.as_str() };
        let width = button_width(ui, &[&more, less]);
        ui.spacing_mut().button_padding.x = TEXT_BUTTON_INSET;
        ui.add_space(4.);
        let toggle = ui.add(egui::Button::new(label).min_size(vec2(width, CONTROL_HEIGHT)));
        ui.ctx().accesskit_node_builder(toggle.id, |node| node.set_expanded(open));
        if toggle.clicked() {
            *expanded = (!open).then(|| version.to_owned());
            ui.ctx().request_repaint();
        }
    }
}

fn checked_at(saved: &SavedEdition) -> String {
    let local = saved.checked_at.with_timezone(&chrono::Local);
    tf("Consultado el {0} a las {1}", &[&local.format(tr("%d/%m/%Y")), &local.format("%H:%M")])
}

pub(in crate::library_ui::dialogs) fn status(
    ui: &mut Ui, report: Option<&Check>, saved: Option<&SavedEdition>, expanded: &mut Option<String>,
) -> Option<url::Url> {
    let catalogue = report.filter(|r| r.language == crate::i18n::active()).and_then(|r| r.catalogue.as_ref());
    // The transfer row owns the signed offer, its progress and the retry message.
    let signed = report.and_then(|r| r.signed.as_ref()).filter(|s| !matches!(s, Ok(Some(_))));
    if catalogue.is_none() && saved.is_none() && signed.is_none() { return None; }
    rows::inset_controls(ui, 0, |ui| ui.separator());
    rows::inset_controls(ui, 4, |ui| {
        let mut open_release = None;
        if let Some(Err(error)) = catalogue {
            ui.label(tr(match error {
                Failure::Network => "No se pudo conectar con rusttorrent.com. Comprueba tu conexión y vuelve a intentarlo.",
                Failure::Unavailable => "El índice de versiones no está disponible. Inténtalo más tarde.",
                Failure::Invalid => "El servidor devolvió datos de versión no válidos.",
            }));
            if saved.is_some() { ui.add_space(4.); }
        }
        if let Some(Ok(edition)) = catalogue {
            let comparison = edition.compare(env!("CARGO_PKG_VERSION"));
            let title = match comparison {
                Ordering::Greater => tf("Versión {0} disponible", &[&edition.version]),
                Ordering::Equal => tr("Tienes la versión más reciente.").to_owned(),
                Ordering::Less => tr("Tu instalación es posterior a la versión publicada.").to_owned(),
            };
            ui.strong(title);
            ui.label(tf("Notas de la versión {0} · {1}", &[&edition.version, &channel(&edition.channel)]));
            if let Some(saved) = saved.filter(|s| s.version == edition.version) { ui.weak(checked_at(saved)); }
            notes(ui, &edition.version, &edition.notes, expanded);
            if comparison == Ordering::Greater {
                if ui.link(tr("Ver versión en GitHub")).clicked() { open_release = Some(edition.release_url()); }
            }
        } else if let Some(saved) = saved {
            ui.strong(tf("Notas guardadas de la versión {0}", &[&saved.version]));
            ui.weak(format!("{} · {}", channel(&saved.channel), checked_at(saved)));
            notes(ui, &saved.version, &saved.notes, expanded);
        }
        if let Some(signed) = signed {
            if saved.is_some() || matches!(catalogue, Some(Ok(_))) {
                ui.add_space(6.);
            }
            match signed {
                Ok(None) if report.is_some_and(|r| r.catalogue.is_none()) => { ui.label(tr("Tienes la versión más reciente.")); }
                Err(()) => { ui.label(tr("No se pudo consultar el canal de instalación firmada.")); }
                Ok(_) => {}
            }
        }
        open_release
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::catalogue::Edition;

    #[cfg(windows)]
    #[tokio::test]
    async fn action_row_requires_a_current_offer_for_install_but_always_allows_discard() -> anyhow::Result<()> {
        use egui::accesskit::{Action, ActionRequest};
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut library = LibraryUi::new();
        let current = || Check { signed: Some(Ok(Some("1.2.3".into()))), ..Default::default() };
        library.loaded = true;
        let pending = std::cell::Cell::new(false);
        let draw = |library: &LibraryUi, events| {
            let mut action = None;
            let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(325.);
                    action = transfer(ui, library, &UpdatePrefs { check: true, install: true }, pending.get(), None);
                });
            });
            (output.platform_output.accesskit_update.unwrap(), action)
        };
        let click = |library: &LibraryUi, name: &str| {
            let tree = draw(library, vec![]).0;
            let id = tree.nodes.iter().find(|(_, node)| node.label() == Some(name))?.0;
            draw(library, vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target: id, action: Action::Click, data: None,
            })]).1
        };
        let install = tf("Instalar {0}", &[&"1.2.3"]);
        library.update_report = Some(current());
        pending.set(true);
        assert_eq!(click(&library, &install), None);
        assert_eq!(click(&library, &tf("Descargar {0}", &[&"1.2.3"])), Some(TransferAction::Proceed));
        library.preparation.package = Some(crate::updates::tests::signed_fixture("1.2.3").await?);
        assert_eq!(click(&library, &install), None);
        assert_eq!(click(&library, tr("Descartar paquete")), Some(TransferAction::Discard));
        pending.set(false);
        library.play_after_selection = Some((std::sync::Weak::new(), None));
        assert_eq!(click(&library, &install), None);
        library.play_after_selection = None;
        library.pending_view_save = Some(8);
        assert_eq!(click(&library, &install), None);
        library.pending_view_save = None;
        library.new_magnet(String::new());
        assert_eq!(click(&library, &install), None);
        library.dialog = None;
        assert_eq!(click(&library, &install), Some(TransferAction::Proceed));
        library.preparation.error = Some(crate::updates::storage::check_space(Some(0), 0, 1024).unwrap_err().to_string());
        assert_eq!(click(&library, &install), Some(TransferAction::Proceed));
        library.update_report = Some(Check { signed: Some(Err(())), ..Default::default() });
        assert_eq!(click(&library, &install), None);
        assert_eq!(click(&library, tr("Descartar paquete")), Some(TransferAction::Discard));
        Ok(())
    }

    #[test]
    fn cancellation_stays_in_place_with_known_unknown_and_changing_update_sizes() {
        use egui::accesskit::{Action, ActionRequest};
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            ctx.set_pixels_per_point(scale);
            for width in [280., 490.] {
                let mut anchor = None;
                for (written, total) in [(0, Some(1 << 28)), (16 << 20, Some(1 << 28)), (16 << 20, None)] {
                    let frame = |events| {
                        let mut action = None;
                        let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                ui.set_width(width);
                                action = download_progress(ui, written, total, true);
                            });
                        });
                        (output.platform_output.accesskit_update.unwrap(), action)
                    };
                    let (tree, action) = frame(vec![]);
                    assert!(action.is_none());
                    let (id, button) = tree.nodes.iter()
                        .find(|(_, n)| n.label() == Some(tr("Cancelar descarga"))).unwrap();
                    let bounds = button.bounds().unwrap();
                    assert_eq!(bounds, *anchor.get_or_insert(bounds));
                    assert!((bounds.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1.);
                    let click = egui::Event::AccessKitActionRequest(ActionRequest {
                        target: *id, action: Action::Click, data: None,
                    });
                    assert_eq!(frame(vec![click]).1, Some(TransferAction::Cancel));
                }
            }
        }
    }

    #[test]
    fn update_title_version_switch_and_notes_share_the_same_text_edge() {
        for (width, sidebar) in [(286., false), (442., false), (467., true), (568., true)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut navigation = Navigation { section: Section::Updates, ..Default::default() };
            let mut anchor = None;
            let label = "Automatic check";
            let saved = SavedEdition {
                version: "999.0.0".into(), channel: "preview".into(),
                notes: vec!["Note".into()],
                checked_at: chrono::DateTime::from_timestamp(1_750_000_000, 0).unwrap(),
            };
            for busy in [false, true] {
                let tree = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(700., 620.))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(width);
                        navigation.page(ui, 540., sidebar, &mut |ui, _, _| {
                            installed(ui, true, busy, false, None);
                            let mut automatic = true;
                            switch(ui, &mut automatic, label);
                            assert!(status(ui, None, Some(&saved), &mut None).is_none());
                        });
                    });
                }).platform_output.accesskit_update.unwrap();
                let bounds = |text: &str| tree.nodes.iter()
                    .find(|(_, n)| n.value() == Some(text) || n.label() == Some(text))
                    .unwrap_or_else(|| panic!("missing {text} at {width}")).1.bounds().unwrap();
                let left = bounds(label).x0 + f64::from(rows::ROW_INSET);
                let header = tf("Notas guardadas de la versión {0}", &[&saved.version]);
                let running = format!("RustTorrent {}", env!("CARGO_PKG_VERSION"));
                for text in [tr("Versión instalada"), running.as_str(), header.as_str()] {
                    assert!((bounds(text).x0 - left).abs() <= 1., "{text} at {width}");
                }
                if sidebar {
                    assert!((bounds(Section::Updates.label()).x0 - left).abs() <= 1.);
                }
                let check = bounds(tr(if busy { "Consultando versiones…" } else { "Buscar actualización" }));
                assert_eq!(check, *anchor.get_or_insert(check));
                assert!((check.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1.);
            }
        }
    }

    #[test]
    fn offline_notes_expand_independently_of_the_live_check_and_its_install_actions() {
        use egui::accesskit::{Action, ActionRequest, TreeUpdate};
        let saved = SavedEdition {
            version: "999.0.0".into(), channel: "preview".into(),
            notes: ["First", "Second", "Third", "Fourth"].map(str::to_owned).to_vec(),
            checked_at: chrono::DateTime::from_timestamp(1_750_000_000, 0).unwrap(),
        };
        let offline = Check {
            language: crate::i18n::active(), catalogue: Some(Err(Failure::Network)), signed: None,
        };
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut expanded = None;
        let mut render = |report: Option<&Check>, events| {
            ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(status(ui, report, Some(&saved), &mut expanded).is_none());
                });
            }).platform_output.accesskit_update.unwrap()
        };
        let contains = |tree: &TreeUpdate, label: &str| tree.nodes.iter()
            .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label));
        let collapsed = render(None, vec![]);
        let header = tf("Notas guardadas de la versión {0}", &[&saved.version]);
        assert!(contains(&collapsed, &header) && contains(&collapsed, "Third") && !contains(&collapsed, "Fourth"));
        let all = tf("Ver las {0} notas", &[&4]);
        let disclosure = |tree: &TreeUpdate, caption: &str, last_note: &str| {
            let (id, button) = tree.nodes.iter().find(|(_, n)| n.label() == Some(caption)).unwrap();
            let note = tree.nodes.iter().find(|(_, n)| n.value() == Some(last_note)).unwrap().1.bounds().unwrap();
            let bounds = button.bounds().unwrap();
            assert!(bounds.y0 >= note.y1 && bounds.y0 - note.y1 <= 12.);
            assert!((bounds.height() - f64::from(CONTROL_HEIGHT)).abs() <= 1.);
            (*id, bounds)
        };
        let (toggle, more) = disclosure(&collapsed, &all, "Third");
        let click = |target| egui::Event::AccessKitActionRequest(ActionRequest { target, action: Action::Click, data: None });
        render(None, vec![click(toggle)]);
        let open = render(Some(&offline), vec![]);
        assert!(contains(&open, &header) && contains(&open, "Fourth"));
        assert!(contains(&open, tr("No se pudo conectar con rusttorrent.com. Comprueba tu conexión y vuelve a intentarlo.")));
        assert!(!contains(&open, tr("Tienes la versión más reciente.")) && !contains(&open, tr("Ver versión en GitHub")));
        let (toggle, less) = disclosure(&open, tr("Ver menos notas"), "Fourth");
        assert_eq!((more.x0, more.x1), (less.x0, less.x1));
        render(Some(&offline), vec![click(toggle)]);
        assert!(!contains(&render(Some(&offline), vec![]), "Fourth"));
    }

    fn check_status(report: &Check) -> (Vec<String>, Option<url::Url>) {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |events| {
            let mut target = None;
            let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    target = status(ui, Some(report), None, &mut None);
                });
            });
            (output.platform_output.accesskit_update.unwrap(), target)
        };
        let (tree, initial) = render(vec![]);
        assert!(initial.is_none());
        let link = tree.nodes.iter().find(|(_, n)| n.label() == Some(tr("Ver versión en GitHub")));
        let target = link.and_then(|(id, _)| {
            let click = egui::accesskit::ActionRequest {
                target: *id,
                action: egui::accesskit::Action::Click,
                data: None,
            };
            render(vec![egui::Event::AccessKitActionRequest(click)]).1
        });
        let labels = tree.nodes.into_iter()
            .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
            .collect();
        (labels, target)
    }

    #[test]
    fn catalogue_displays_notes_links_only_future_releases_and_never_grants_installation() {
        for (version, newer) in [
            (env!("CARGO_PKG_VERSION"), false),
            ("999.0.0", true),
            ("0.0.1", false),
        ] {
            let raw = serde_json::json!({"platform":"Windows x64","version":version,"channel":"en pruebas","notes":["Detalle visible"]});
            let report = Check {
                language: crate::i18n::active(),
                catalogue: Some(Ok(
                    Edition::parse(&serde_json::to_vec(&raw).unwrap()).unwrap()
                )),
                signed: None,
            };
            let (tree, target) = check_status(&report);
            assert!(
                tree.iter().any(|label| label.contains("Detalle visible")),
                "{tree:?}"
            );
            assert_eq!(
                tree.iter()
                    .any(|label| label == tr("Ver versión en GitHub")),
                newer
            );
            assert_eq!(
                target.as_ref().map(url::Url::as_str),
                newer.then_some("https://github.com/RustTorrent/desktop/releases/tag/windows-preview-999.0.0"),
            );
            assert!(report.installable().is_none());
            let other_language = Check {
                language: if report.language == crate::i18n::Preference::French {
                    crate::i18n::Preference::English
                } else {
                    crate::i18n::Preference::French
                },
                ..report
            };
            let (tree, target) = check_status(&other_language);
            assert!(!tree.iter().any(|label| label.contains("Detalle visible")));
            assert!(target.is_none());
        }
        let report = Check {
            language: crate::i18n::active(),
            catalogue: Some(Err(Failure::Invalid)),
            signed: None,
        };
        assert!(
            check_status(&report).0
                .iter()
                .any(|label| label == tr("El servidor devolvió datos de versión no válidos."))
        );
    }
}
