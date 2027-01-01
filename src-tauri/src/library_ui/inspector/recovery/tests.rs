use super::*;
use egui::accesskit::{ActionRequest, Role};

#[test]
fn a_pending_folder_change_keeps_restart_and_cancel_reachable() {
    let destination = std::path::Path::new("F:/Transferencias/120c2825a557f1302a1771517de91ab2c29c6efd");
    for width in [320., 800.] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |events| {
            let mut action = None;
            let frame = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 200.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = pending_relink(ui, RelinkMode::UseFolder, destination, None, true);
                });
            });
            (frame.platform_output.accesskit_update.unwrap(), action)
        };
        for (caption, restart) in [("Reiniciar y usar carpeta", true), ("Cancelar cambio de carpeta", false)] {
            let (tree, _) = render(vec![]);
            let (id, node) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button
                && n.label() == Some(tr(caption))).unwrap();
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width) && bounds.y1 <= 200.);
            assert!(bounds.y1 - bounds.y0 >= f64::from(CONTROL_HEIGHT) - 1.);
            let (_, action) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target: *id, action: egui::accesskit::Action::Click, data: None,
            })]);
            assert!(matches!((restart, action), (true, Some(Action::RestartMove)) | (false, Some(Action::CancelMove))));
        }
    }
}

fn held_import() -> Detail {
    let folder = std::env::temp_dir().join("Archivo de mapas").join("120c2825a557f1302a1771517de91ab2c29c6efd");
    Detail {
        source: Default::default(),
        id: 1, loaded_tab: Tab::Files, hash: "held".into(), failed_file_index: None, files: vec![],
        folder: FolderStatus { path: folder, pending_token: None, pending_path: None, pending_relink: None, move_error: None, recovery_folder: None },
        trackers: TrackerList { urls: vec![], private: false }, pieces: None, swarm: None,
    }
}

#[test]
fn a_disk_poll_cannot_swap_an_immediate_resume_and_an_automatic_restart() {
    use egui::{Event, PointerButton};

    let detail = held_import();
    let fits = ResumeSpace::Fits { free: 8192 };
    let short = ResumeSpace::Short { free: 1024, missing: 4096 };
    for width in [320., 840.] {
        for (from, to, same_action, resume) in [
            (fits, short, ResumeSpace::Short { free: 2048, missing: 3072 }, false),
            (short, fits, ResumeSpace::Fits { free: 9216 }, true),
        ] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let draw = |sample, events| {
                let mut result = None;
                let output = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 300.))),
                    events, ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        result = paused_space(ui, Some(sample), ImportHold::Manual, &detail, true, true);
                    });
                });
                let tree = output.platform_output.accesskit_update.unwrap();
                let label = tr(if matches!(sample, ResumeSpace::Fits { .. }) {
                    "Reanudar ahora"
                } else {
                    "Reanudar cuando haya espacio"
                });
                let (id, node) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(label)).unwrap();
                (result, *id, node.bounds().unwrap())
            };
            let click = |target| vec![Event::AccessKitActionRequest(ActionRequest {
                target, action: egui::accesskit::Action::Click, data: None,
            })];
            let (_, original, first) = draw(from, vec![]);
            let (_, _, next) = draw(to, vec![]);
            // Press inside both button faces, including when a description wraps.
            let pos = egui::pos2((first.x0.max(next.x0) + 12.) as f32, (first.y0.max(next.y0) + 3.) as f32);
            assert!(f64::from(pos.y) < first.y1.min(next.y1));
            let press = |pressed| vec![Event::PointerMoved(pos), Event::PointerButton {
                pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }];
            draw(from, vec![]);
            draw(from, press(true));
            let (released, current, _) = draw(to, press(false));
            assert!(released.is_none());
            assert_ne!(original, current);
            assert!(draw(to, click(original)).0.is_none());
            let accepted = |action| matches!((resume, action),
                (true, Some(Action::Resume)) | (false, Some(Action::WaitToResume)));
            assert!(accepted(draw(to, click(current)).0));
            draw(to, press(true));
            let (fresh, refreshed, _) = draw(same_action, press(false));
            assert_eq!(current, refreshed);
            assert!(accepted(fresh));
        }
    }
}

#[test]
fn a_held_import_offers_the_correct_resume_actions_and_keeps_cancel_accessible() {
    let detail = held_import();
    let full = detail.folder.path.display().to_string();
    let short = ResumeSpace::Short { free: 1024, missing: 4096 };
    for width in [320., 840.] {
        for (sample, waiting) in [
            (short, false), (short, true), (ResumeSpace::Checking, true),
            (ResumeSpace::Shared { free: 8192, active: 6144, missing: 2048 }, true),
            (ResumeSpace::Unavailable, true), (ResumeSpace::Unavailable, false),
            (ResumeSpace::Fits { free: 8192 }, false), (ResumeSpace::MayReuse { free: 2048 }, false),
            (ResumeSpace::MayReuse { free: 2048 }, true), (ResumeSpace::Fits { free: 8192 }, true),
        ] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let render = |events| {
                let mut action = None;
                let frame = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 240.))),
                    events, ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let hold = if waiting { ImportHold::Monitoring } else { ImportHold::Manual };
                        action = paused_space(ui, Some(sample), hold, &detail, true, true);
                    });
                });
                (frame.platform_output, action)
            };
            let tree = render(vec![]).0.accesskit_update.unwrap();
            let (copy_id, copy) = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(full.as_str())).unwrap();
            assert_eq!(copy.description(), Some(tr("Copiar ubicación")));
            let bounds = copy.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width));
            let (copied, action) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target: *copy_id, action: egui::accesskit::Action::Click, data: None,
            })]);
            assert!(action.is_none());
            assert!(copied.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == &full)));
            let button = |label| tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(label)));
            if let Some((_, refresh)) = button("Volver a comprobar el espacio") {
                let refresh = refresh.bounds().unwrap();
                assert!(refresh.x1 <= f64::from(width) && bounds.x1 <= refresh.x0);
                let center_delta = (bounds.y0 + bounds.y1 - refresh.y0 - refresh.y1) * 0.5;
                assert!(center_delta.abs() <= 1., "Path and refresh control: {bounds:?}, {refresh:?}");
            }
            let arm = button("Reanudar cuando haya espacio");
            let cancel = button("Cancelar espera");
            let resume = button("Reanudar ahora");
            let uncertain = matches!(sample, ResumeSpace::MayReuse { .. });
            assert_eq!(arm.is_some(), (sample == short || uncertain) && !waiting);
            assert_eq!(cancel.is_some(), waiting);
            assert_eq!(resume.is_some(), uncertain || (!waiting && matches!(sample, ResumeSpace::Fits { .. })));
            assert!(button("Reintentar al liberar espacio").is_none());
            if let Some((target, node)) = arm.or(cancel) {
                let bounds = node.bounds().unwrap();
                assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width) && bounds.y1 <= 240.);
                assert!(bounds.y1 - bounds.y0 >= f64::from(CONTROL_HEIGHT) - 1.);
                if !waiting {
                    assert!(node.description().is_some());
                }
                let (_, action) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    target: *target, action: egui::accesskit::Action::Click, data: None,
                })]);
                assert!(matches!((waiting, action),
                    (false, Some(Action::WaitToResume)) | (true, Some(Action::CancelSpaceWait))
                ));
            }
            if let Some((target, _)) = resume {
                let (_, action) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    target: *target, action: egui::accesskit::Action::Click, data: None,
                })]);
                assert!(matches!(action, Some(Action::Resume)));
            }
        }
    }
}

#[tokio::test]
async fn queued_disk_contention_names_the_shortfall_and_cancels_the_guarded_intent() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let row = &mut library.rows[0];
    row.state = "queued";
    row.needs_space_review = true;
    let state_label = table_state_labels(&library.verification, &desktop.engine.space_waits);
    assert!(Filter::Space.matches(row) && Filter::Queued.matches(row));
    assert_eq!(state_label(row), tr("Esperando espacio"));
    assert!(!can_download_now(row));
    row.needs_space_review = false;
    assert!(can_download_now(row) && !Filter::Space.matches(row));
    assert_ne!(state_label(row), tr("Esperando espacio"));

    let detail = Detail {
        source: Default::default(), id: row.id, loaded_tab: Tab::Files, hash: row.info_hash.clone(), failed_file_index: None,
        files: (0..2).map(|index| FileRow {
            index, path: format!("{index}.txt"), bytes: 4096, progress_bytes: Some(0), mime: "text/plain".into(),
            playable: false, wanted: true, priority: Default::default(),
        }).collect(),
        folder: FolderStatus { path: temp.path().into(), pending_token: None, pending_path: None,
            pending_relink: None, move_error: None, recovery_folder: None },
        trackers: TrackerList { urls: vec![], private: false }, pieces: None, swarm: None,
    };
    let shared = ResumeSpace::Shared { free: 12288, active: 10240, missing: 6144 };
    for sample in [shared, ResumeSpace::Short { free: 1, missing: 8191 }, ResumeSpace::MayReuse { free: 1 }] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |events| {
            let mut action = None;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(652., 165.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = paused_space(ui, Some(sample), ImportHold::Queued, &detail, false, true);
                });
            });
            (output.platform_output.accesskit_update.unwrap(), action)
        };
        let (tree, _) = render(vec![]);
        let find = |name: &str| tree.nodes.iter().find(|(_, n)| n.label().or(n.value()) == Some(name));
        assert!(find(tr("Reanudar ahora")).is_none() && find(tr("Reanudar cuando haya espacio")).is_none());
        let (cancel, button) = find(tr("Cancelar espera")).unwrap();
        let mut prior = button.bounds().unwrap();
        if sample == shared {
            let message = find(&shared_space_message(10240, 6144)).unwrap().1.bounds().unwrap();
            let free = find(&tf("{0} libres en el destino", &[&bytes(12288)])).unwrap().1.bounds().unwrap();
            assert!(free.y1 <= message.y0 && message.y1 <= prior.y0);
        }
        for label in ["Elegir archivos…", "Mover descarga…"] {
            let next = find(tr(label)).unwrap().1.bounds().unwrap();
            assert!(next.x0 > prior.x1 && next.x1 <= 652. && next.y1 <= 165.);
            assert!((next.y0 - prior.y0).abs() <= 1. && next.height() >= f64::from(CONTROL_HEIGHT) - 1.);
            prior = next;
        }
        let (_, action) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target: *cancel, action: egui::accesskit::Action::Click, data: None,
        })]);
        assert!(matches!(action, Some(Action::CancelQueuedSpace)));
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn a_missing_destination_has_no_parent_capacity_and_becomes_actionable_when_it_returns() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let row = &mut library.rows[0];
    row.state = "error";
    let folder = temp.path().join(&row.info_hash);
    row.can_locate_folder = true;
    let detail = Detail {
        source: Default::default(),
        id: row.id, loaded_tab: Tab::Trackers, hash: row.info_hash.clone(), failed_file_index: None,
        files: vec![], folder: FolderStatus { path: folder.clone(), pending_token: None, pending_path: None, pending_relink: None, move_error: None, recovery_folder: None },
        trackers: TrackerList { urls: vec![], private: false }, pieces: None, swarm: None,
    };
    assert!(crate::engine::exact_volume_space(temp.path()).is_some());
    for available in [false, true] {
        if available { std::fs::create_dir(&folder)?; }
        let space = crate::engine::exact_volume_space(&folder);
        assert_eq!(space.is_some(), available);
        assert_eq!(folder.exists(), available);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let tree = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360., 390.))), ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(ui, row, Some(&detail), crate::engine::SAVED_FOLDER_UNAVAILABLE,
                    IssueKind::DriveUnavailable, space, None, SpaceWait::Unavailable);
            });
        }).platform_output.accesskit_update.unwrap();
        let button = |label| tree.nodes.iter().map(|(_, n)| n)
            .find(|n| n.role() == Role::Button && n.label() == Some(tr(label))).unwrap();
        let title = tr(if available { "La carpeta de descarga está disponible." }
            else { "La carpeta de descarga ya no está disponible." });
        assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(title) || n.value() == Some(title)));
        assert_eq!(button("Abrir carpeta de descarga").is_disabled(), !available);
        assert_eq!(button("Abrir carpeta de descarga").description(), folder.to_str());
        assert!(!button("Reintentar").is_disabled());
        let locate = tree.nodes.iter().find(|(_, node)| node.role() == Role::Button && node.label() == Some(tr("Localizar carpeta…")));
        assert_eq!(locate.is_some(), !available);
        if let Some((_, locate)) = locate {
            assert!(locate.description().is_some());
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn locate_after_a_write_failure_keeps_the_affected_file_and_exact_path_accessible() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let row = &mut library.rows[0];
    row.state = "error";
    let filename = "Volumen 2/Cartografía/Atlántico/Índice.txt";
    let folder = temp.path().join("Archivo exterior").join("Cartografía").join(&row.info_hash);
    let full = folder.display().to_string();
    let mut detail = Detail {
        source: Default::default(),
        id: row.id, loaded_tab: Tab::Files, hash: row.info_hash.clone(), failed_file_index: None,
        files: vec![FileRow {
            index: 3, path: filename.into(), bytes: 1024, progress_bytes: Some(512),
            mime: "text/plain".into(), playable: false, wanted: true, priority: Default::default(),
        }],
        folder: FolderStatus { path: folder, pending_token: None, pending_path: None, pending_relink: None, move_error: None, recovery_folder: None },
        trackers: TrackerList { urls: vec![], private: false }, pieces: None, swarm: None,
    };
    for (width, eligible, connected) in [(320., true, false), (720., true, false), (320., true, true), (320., false, false)] {
        row.can_locate_folder = eligible;
        row.error = Some(if eligible { "escritura interrumpida" } else { "peer read failed (os error 64)" }.into());
        detail.failed_file_index = eligible.then_some(3);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let draw = |connected: bool, events| {
            let mut action = None;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 400.))), events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(ui, row, Some(&detail), row.error.as_deref().unwrap(), SpaceWait::Unavailable.issue_kind(row),
                        connected.then_some((1024, 4096)), None, SpaceWait::Unavailable);
                });
            });
            (output, action)
        };
        let render = |events| draw(connected, events);
        let (output, _) = render(vec![]);
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let button = |label: &str| tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(label));
        assert!(button(tr("Mover descarga…")).is_none());
        let locate = button(tr("Localizar carpeta…"));
        assert_eq!(locate.is_some(), eligible && !connected);
        if !eligible {
            assert!(button(tr("Abrir carpeta de descarga")).is_none());
            assert!(button(tr("Revisar archivo…")).is_none());
            assert!(button(&full).is_none());
            assert!(button(tr("Reintentar")).is_some());
            continue;
        }
        assert_eq!(button(tr("Abrir carpeta de descarga")).unwrap().1.is_disabled(), !connected);
        let (review_id, review) = button(tr("Revisar archivo…")).unwrap();
        assert_eq!(review.description(), Some(filename));
        let click = |target| vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target, action: egui::accesskit::Action::Click, data: None,
        })];
        let (_, action) = render(click(*review_id));
        assert!(matches!(action, Some(Action::EditFiles(Some(3)))));
        let (copy_id, copy) = button(&full).unwrap();
        assert_eq!(copy.description(), Some(tr("Copiar ubicación")));
        let (output, _) = render(click(*copy_id));
        assert!(output.platform_output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == &full)));
        if let Some((id, node)) = locate {
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width) && bounds.y1 <= 400.);
            assert!(bounds.y1 - bounds.y0 >= f64::from(CONTROL_HEIGHT) - 1.);
            assert!(matches!(render(click(*id)).1, Some(Action::LocateFolder)));
            assert!(draw(true, click(*id)).1.is_none(), "Locate became Retry after the drive returned");
        } else if connected {
            let (retry_id, _) = button(tr("Reintentar")).unwrap();
            assert!(matches!(render(click(*retry_id)).1, Some(Action::Retry)));
            assert!(draw(false, click(*retry_id)).1.is_none(), "Retry became Locate after disconnection");
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn review_a_failed_write_uses_the_metainfo_index_and_keeps_the_filename_visible() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let row = &mut library.rows[0];
    row.state = "error";
    let file = |index, path: &str| FileRow {
        index, path: path.into(), bytes: 16, progress_bytes: Some(0), mime: "text/plain".into(),
        playable: false, wanted: true, priority: Default::default(),
    };
    let path = "Segundo volumen/Mapas de las islas exteriores/Edición de invierno/Índice.txt";
    let mut detail = Detail {
        source: Default::default(),
        id: row.id, loaded_tab: Tab::Trackers, hash: row.info_hash.clone(), failed_file_index: None,
        files: vec![file(0, "Primer volumen/Índice.txt"), file(4, path)],
        folder: FolderStatus { path: temp.path().into(), pending_token: None, pending_path: None, pending_relink: None, move_error: None, recovery_folder: None },
        trackers: TrackerList { urls: vec![], private: false }, pieces: None, swarm: None,
    };
    for (width, index) in [(320., Some(4)), (800., Some(4)), (320., Some(1)), (320., None)] {
        detail.failed_file_index = index;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |events| {
            let mut action = None;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 300.))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(ui, row, Some(&detail), "error writing to file 0", IssueKind::DiskFull,
                        Some((1024, 8192)), None, SpaceWait::Available);
                });
            });
            (output, action)
        };
        let (output, _) = render(vec![]);
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let button = |label: &'static str| tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(label)));
        if index == Some(4) {
            let (target, node) = button("Revisar archivo…").unwrap();
            assert_eq!(node.description(), Some(path));
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= width as f64 && bounds.y1 <= 300.);
            assert!(button("Elegir archivos…").is_none());
            let shown = if width < 400. { "Índice.txt" } else { path };
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
                if text.galley.text() == shown && !text.galley.elided
                    && shape.clip_rect.contains_rect(text.visual_bounding_rect()))));
            let (_, action) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target: *target, action: egui::accesskit::Action::Click, data: None,
            })]);
            assert!(matches!(action, Some(Action::EditFiles(Some(4)))));
        } else {
            assert!(button("Revisar archivo…").is_none());
            assert!(button("Elegir archivos…").is_some());
        }
    }
    desktop.engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn one_time_disk_retry_is_actionable_in_compact_views_and_hidden_for_other_errors()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) =
        crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
    let row = &mut library.rows[0];
    row.state = "error";
    let detail = Detail {
        source: Default::default(),
        id: row.id,
        loaded_tab: Tab::Files,
        hash: row.info_hash.clone(),
        folder: FolderStatus {
            path: temp.path().join("Downloads").join(&row.info_hash),
            pending_token: None,
            pending_path: None,
            pending_relink: None,
            move_error: None,
            recovery_folder: None,
        },
        files: vec![],
        failed_file_index: None,
        trackers: TrackerList {
            urls: vec![],
            private: false,
        },
        pieces: None,
        swarm: None,
    };
    let target = 64 << 20;
    let free = 16 << 20;
    let shortage = tf("Faltan {0} para reintentar con {1} libres.", &[&bytes(48 << 20), &bytes(target)]);
    let reached = tf("Hay al menos {0} libres. Reintento pendiente.", &[&bytes(target)]);
    let threshold = tf("Reintento automático al alcanzar {0} libres.", &[&bytes(target)]);
    assert_eq!(SpaceWait::Available.issue_kind(row), IssueKind::DiskFull);
    row.error = Some("disk quota exceeded".into());
    assert_eq!(SpaceWait::Available.issue_kind(row), IssueKind::DiskQuota);
    assert_eq!(SpaceWait::Waiting(target).issue_kind(row), IssueKind::DiskQuota);
    row.error = None;
    for width in [320., 800.] {
        for (kind, wait, choice, available, status) in [
            (
                IssueKind::DiskFull,
                SpaceWait::Available,
                "Reintentar al liberar espacio",
                Some(free), None,
            ),
            (
                IssueKind::DiskFull,
                SpaceWait::Waiting(target),
                "Cancelar espera",
                Some(free), Some(&shortage),
            ),
            (
                IssueKind::DiskQuota,
                SpaceWait::Waiting(target),
                "Cancelar espera",
                Some(target), Some(&reached),
            ),
            (
                IssueKind::DiskFull,
                SpaceWait::Waiting(target),
                "Cancelar espera",
                None, Some(&threshold),
            ),
            // A storage fault, or a full-disk message without a current payload-write
            // incident in the engine, must never arm an automatic retry.
            (
                IssueKind::FileInUse,
                SpaceWait::for_transfer(&desktop, row, Some(&detail)),
                "Reintentar",
                Some(free), None,
            ),
            (
                IssueKind::DiskFull,
                SpaceWait::for_transfer(&desktop, row, Some(&detail)),
                "Reintentar",
                Some(free), None,
            ),
        ] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let render = |events| {
                let mut action = None;
                let frame = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 240.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            action = show(
                                ui,
                                row,
                                Some(&detail),
                                "local write failed",
                                kind,
                                available.map(|free| (free, 1 << 30)),
                                Some((8192, Some(4096))),
                                wait,
                            );
                        });
                    },
                );
                (frame.platform_output.accesskit_update.unwrap(), action)
            };
            let (tree, _) = render(vec![]);
            let button = |label| {
                tree.nodes
                    .iter()
                    .find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(label)))
            };
            assert!(button("Reintentar").is_some());
            assert_eq!(
                button("Reintentar al liberar espacio").is_some(),
                matches!(wait, SpaceWait::Available)
            );
            assert_eq!(
                button("Cancelar espera").is_some(),
                matches!(wait, SpaceWait::Waiting(_))
            );
            for message in [&shortage, &reached, &threshold] {
                let visible = tree.nodes.iter().any(|(_, n)| {
                    n.value() == Some(message.as_str()) || n.label() == Some(message.as_str())
                });
                assert_eq!(visible, status == Some(message));
            }
            if kind.is_space_limit() {
                let full = detail.folder.path.to_str().unwrap();
                let copy = tree.nodes.iter().find(|(_, n)| n.role() == Role::Button && n.label() == Some(full)).unwrap();
                assert_eq!(copy.1.description(), Some(tr("Copiar ubicación")));
            }
            let (target, node) = button(choice).unwrap();
            let bounds = node.bounds().unwrap();
            assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(width) && bounds.y1 <= 240.);
            assert!(bounds.y1 - bounds.y0 >= f64::from(CONTROL_HEIGHT) - 1.);
            let (_, clicked) = render(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target: *target,
                action: egui::accesskit::Action::Click,
                data: None,
            })]);
            assert!(matches!(
                (wait, clicked),
                (SpaceWait::Available, Some(Action::WaitForSpace))
                    | (SpaceWait::Waiting(_), Some(Action::CancelSpaceWait))
                    | (SpaceWait::Unavailable, Some(Action::Retry))
            ));
        }
    }
    desktop.engine.stop().await;
    Ok(())
}
