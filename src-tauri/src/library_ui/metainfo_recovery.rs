use super::*;

#[derive(Clone, Copy)]
enum Action { Locate, Forget }

impl LibraryUi {
    pub(super) fn metadata_recovery_panel(&mut self, ui: &mut Ui, ctx: &Context, d: &Arc<Desktop>) -> usize {
        if self.nav.missing.is_empty() { return 0; }
        let visible: Vec<_> = self.nav.missing.iter().filter(|item| {
            let in_scope = match &self.nav.scope {
                categories::Scope::State(filter) => matches!(filter, Filter::All | Filter::Failed),
                categories::Scope::Unassigned => self.nav.category(&item.hash).is_none(),
                categories::Scope::Category(name) => self.nav.category(&item.hash) == Some(name.as_str()),
            };
            in_scope && !self.removing.contains(&item.hash) && self.nav.matches_missing(item, &self.search_query)
        }).collect();
        let count = visible.len();
        if count == 0 { return 0; }

        ui.separator();
        ui.strong(tr("Se necesita el .torrent original"));
        let mut chosen = None;
        let height = CONTROL_HEIGHT;
        let available = (ui.available_height() * 0.36).max(height);
        ScrollArea::vertical().id_salt("metainfo-recovery").max_height(available.min(height * 4.))
            .show_rows(ui, height, visible.len(), |ui, range| {
                for item in &visible[range] {
                    let original = item.name.clone().unwrap_or_else(|| tf("Transferencia {0}", &[&item.id]));
                    let label = self.nav.display_for(&item.hash, &original);
                    let review = if label == original { original.clone() } else { format!("{label} · {original}") };
                    ui.push_id(("missing-metainfo", item.id, &item.hash), |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let remove = inspector::glyph_button(ui, Icon::Remove, tr("Quitar de la biblioteca…"), true);
                                egui::Popup::menu(&remove).show(|ui| {
                                    ui.set_max_width(300.);
                                    ui.strong(&review);
                                    ui.label(tr("Los archivos descargados se conservarán."));
                                    ui.horizontal(|ui| {
                                        if ui.add(egui::Button::new(tr("Cancelar")).min_size(vec2(0., height))).clicked() {
                                            ui.close();
                                        }
                                        if ui.add(egui::Button::new(tr("Quitar de la biblioteca")).min_size(vec2(0., height))).clicked() {
                                            chosen = Some((Action::Forget, item.id, item.hash.clone()));
                                            ui.close();
                                        }
                                    });
                                });
                                let button = ui.add(egui::Button::new(tr("Localizar .torrent…")).min_size(vec2(0., height)));
                                ui.ctx().accesskit_node_builder(button.id, |node| node.set_description(format!("{review} · {}", item.hash)));
                                if button.clicked() { chosen = Some((Action::Locate, item.id, item.hash.clone())); }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(format!("{label} · {}", &item.hash[..12])).truncate())
                                        .on_hover_text(format!("{review}\n{}", item.hash));
                                });
                            });
                        });
                    });
                }
            });
        ui.separator();
        if let Some((action, id, hash)) = chosen {
            let worker = d.clone();
            self.run(ctx, d, async move {
                let hash = hash.parse().map_err(crate::message)?;
                if let Action::Forget = action {
                    worker.engine.forget_metainfo(id, hash).await.map_err(crate::message)?;
                    return Ok(Change::Refresh);
                }
                let Some(file) = rfd::AsyncFileDialog::new().set_title(tr("Localizar el archivo .torrent original"))
                    .add_filter(tr("Archivos BitTorrent"), &["torrent"]).pick_file().await else {
                    return Ok(Change::Refresh);
                };
                let (_, bytes) = crate::imports::read_torrent_file(file.path()).await?;
                let torrent = worker.engine.repair_metainfo(id, hash, bytes)
                    .await.map_err(crate::message)?;
                Ok(Change::Imported { torrent, play: None, destination: None, space_wait_error: None })
            });
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recovery_preserves_category_membership_and_respects_library_filters() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (desktop, mut library) = workspace_tests::four_transfers(dir.path()).await?;
        let missing = library.rows.remove(0);
        library.nav.missing = vec![crate::engine::MissingMetainfo {
            id: missing.id, hash: missing.info_hash.clone(), name: Some("Atlas del puerto".into()),
        }];
        library.nav.edit(dir.path(), &library.rows, categories::Edit::Create {
            name: "Cartas".into(), assign: vec![], folder: None,
        })?;
        library.nav.edit(dir.path(), &library.rows, categories::Edit::AssignImported {
            hash: missing.info_hash.clone(), name: "Cartas".into(),
        })?;
        library.nav.sync(dir.path(), &library.rows)?;
        assert_eq!(library.nav.category(&missing.info_hash), Some("Cartas"));
        assert_eq!(library.nav.count(&categories::Scope::Category("Cartas".into())), 1);
        assert_eq!(library.nav.count(&categories::Scope::default()), 4);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let check = |library: &mut LibraryUi, scope, search: &str, visible| {
            library.nav.scope = scope;
            library.search = search.into();
            library.search_query.update(&library.search);
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(library.metadata_recovery_panel(ui, ctx, &desktop), usize::from(visible));
                });
            });
            let tree = output.platform_output.accesskit_update.unwrap();
            if visible {
                assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(tr("Localizar .torrent…"))
                    && n.description().is_some_and(|desc| desc.contains(&missing.info_hash))));
            }
        };
        check(&mut library, categories::Scope::State(Filter::Failed), "PUERTO", true);
        check(&mut library, categories::Scope::default(), " puérto  cartas  atlas ", true);
        check(&mut library, categories::Scope::default(), &missing.id.to_string(), true);
        check(&mut library, categories::Scope::State(Filter::Done), "", false);
        check(&mut library, categories::Scope::Category("Cartas".into()), "otra", false);
        check(&mut library, categories::Scope::Category("Cartas".into()), &missing.info_hash[..8], true);
        let mut notices = library.notices.lock().unwrap();
        notices.metainfo_status(true);
        notices.metainfo_status(true);
        assert_eq!(notices.history.len(), 1);
        notices.metainfo_status(false);
        assert_eq!(notices.history[0].status, crate::notices::NoticeStatus::Resolved);
        drop(notices);
        desktop.engine.stop().await;
        Ok(())
    }
}
