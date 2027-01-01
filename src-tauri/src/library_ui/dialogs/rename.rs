//! One local label per info hash. Never pass the draft to the torrent engine.
use super::*;
use crate::engine::TransferTarget;
use categories::{ALIAS_LIMIT, valid_alias};

const NAME_HELP: &str = "Los archivos y el enlace magnet siguen intactos.";

pub(in crate::library_ui) struct Editor {
    pub(super) target: TransferTarget,
    pub(super) original: String,
    initial: String,
    draft: String,
}

impl Editor {
    fn value(&self) -> &str {
        if self.draft == self.original { &self.original } else { self.draft.trim() }
    }

    fn changed(&self) -> bool {
        self.value() != self.initial && (self.draft == self.original || valid_alias(&self.draft))
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, opening: bool, live: bool) -> (bool, bool) {
        let colors = Palette::of(ui);
        let label = tr("Nombre en la biblioteca");
        let id = ui.make_persistent_id(("library-name", &self.target.hash));
        ui.horizontal(|ui| {
            ui.strong(label);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let count = self.draft.chars().count();
                if self.draft != self.original || count <= ALIAS_LIMIT {
                    ui.label(RichText::new(format!("{count} / {ALIAS_LIMIT}")).color(colors.secondary));
                }
            });
        });
        ui.add_space(3.);
        let field = ui.add_enabled(live, egui::TextEdit::singleline(&mut self.draft)
            .id(id).desired_width(f32::INFINITY).char_limit(ALIAS_LIMIT)
            .margin(egui::Margin::symmetric(10, 2))
            .min_size(vec2(0., CONTROL_HEIGHT)).vertical_align(Align::Center));
        ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(label));
        ui.add_space(4.);
        let reset = ui.horizontal(|ui| {
            let text = tr("Usar nombre original");
            let font = egui::TextStyle::Button.resolve(ui.style());
            let width = ui.painter().layout_no_wrap(text.to_owned(), font, colors.ink).size().x.ceil()
                + 2. * TEXT_BUTTON_INSET;
            let left = (ui.available_width() - width - ui.spacing().item_spacing.x).max(1.);
            ui.allocate_ui_with_layout(vec2(left, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(left);
                ui.add(egui::Label::new(tf("Nombre original · {0}", &[&self.original])).truncate())
                    .on_hover_text(&self.original);
            });
            ui.add_enabled(live && self.draft != self.original,
                egui::Button::new(text).min_size(vec2(width, CONTROL_HEIGHT))).clicked()
        }).inner;
        if reset {
            self.draft.clone_from(&self.original);
        }
        if (opening || reset) && live {
            field.request_focus();
            select_search_text(ui.ctx(), field.id, &self.draft);
        }
        let hint = if !live {
            tr("La transferencia ya no está en la biblioteca.")
        } else if self.draft != self.original && !valid_alias(&self.draft) {
            tr("Escribe un nombre válido para la biblioteca.")
        } else {
            tr(NAME_HELP)
        };
        ui.add_space(3.);
        ui.label(RichText::new(hint).color(colors.secondary));
        let submit = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        (live && self.changed(), submit)
    }
}

impl LibraryUi {
    pub(in crate::library_ui) fn rename_selected(&mut self, desktop: &Desktop) {
        let Some(row) = self.selected.and_then(|id| self.rows.iter().find(|row| row.id == id)) else { return };
        if self.busy || self.removing.contains(&row.info_hash)
            || self.transfers.hashes.len() != 1 || !self.transfers.hashes.contains(&row.info_hash)
        {
            return;
        }
        let target = self.detail.as_ref()
            .filter(|d| d.id == row.id && d.hash == row.info_hash)
            .map(Detail::transfer_target)
            .unwrap_or_else(|| desktop.engine.transfer_target(row.id, &row.info_hash));
        if target.resolve(&desktop.engine).is_err() {
            self.error = Some(tr("La transferencia ya no está en la biblioteca.").to_owned());
            self.last_read = None;
            return;
        }
        let initial = self.nav.display_name(row).to_owned();
        self.error = None;
        self.dialog = Some(Dialog::Rename(Editor {
            target, original: row.name.clone(), draft: initial.clone(), initial,
        }));
    }

    pub(super) fn save_library_name(&mut self, desktop: &Desktop, editor: &Editor) -> bool {
        let target = &editor.target;
        if self.busy || !editor.changed() || self.removing.contains(&target.hash) {
            return false;
        }
        if target.resolve(&desktop.engine).is_err() {
            self.error = Some(tr("La transferencia ya no está en la biblioteca.").to_owned());
            return false;
        }
        let edit = categories::Edit::Alias {
            id: target.id, hash: target.hash.clone(), name: editor.draft.clone(),
        };
        if self.nav.edit(&desktop.state_dir, &self.rows, edit).is_err() {
            self.error = Some(tr("No se pudo guardar el nombre en la biblioteca.").to_owned());
            return false;
        }
        self.refresh_recent_name(&target.hash, &editor.original);
        self.error = None;
        self.sync_transfer_selection();
        if self.selected == Some(target.id) {
            self.notice_row = Some(target.hash.clone());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_ui::workspace_tests::four_transfers;

    #[test]
    fn every_name_hint_fits_above_the_footer_at_minimum_width() {
        let hints = [
            NAME_HELP,
            "Escribe un nombre válido para la biblioteca.",
            "La transferencia ya no está en la biblioteca.",
        ];
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(395., 244.))),
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(Frame::NONE.inner_margin(15)).show(ctx, |ui| {
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    for catalog in ["", include_str!("../../../locales/desktop.en.tsv"),
                        include_str!("../../../locales/desktop.fr.tsv")]
                    {
                        for key in hints {
                            let text = if catalog.is_empty() { key } else {
                                catalog.lines().filter_map(|line| line.split_once('\t'))
                                    .find(|(k, _)| *k == key).unwrap().1
                            };
                            let line = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), Color32::BLACK);
                            assert!(line.size().x <= ui.available_width(), "{text} at {scale}×");
                        }
                    }
                });
            });
        }
    }

    #[tokio::test]
    async fn names_survive_restart_search_sort_reset_and_prune_without_changing_the_source() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let (desktop, mut library) = four_transfers(dir).await?;
        let row = &library.rows[0];
        let edit = |name: &str| categories::Edit::Alias {
            id: row.id, hash: row.info_hash.clone(), name: name.to_owned(),
        };
        let name = "Álbum 02 · 東京";
        for invalid in ["", "  ", "a\nb", "a\u{202e}txt", &"界".repeat(ALIAS_LIMIT + 1)] {
            assert!(library.nav.edit(dir, &library.rows, edit(invalid)).is_err());
        }
        library.nav.edit(dir, &library.rows, edit(&"界".repeat(ALIAS_LIMIT)))?;
        library.nav.edit(dir, &library.rows, edit(&format!("  {name} ")))?;
        library.nav = categories::Navigation::default();
        library.nav.load(dir)?;
        library.nav.sync(dir, &library.rows)?;
        assert_eq!(library.nav.display_name(row), name);
        let mut query = crate::library_ui::transfer_search::Query::default();
        for (text, expected) in [("álbum", true), ("bron", true), ("cobre", false), ("東京 album BRON", true)] {
            query.update(text);
            assert_eq!(library.nav.matches_name(row, &query), expected);
        }
        assert_eq!(row.name, "Bronce");
        library.nav.edit(dir, &library.rows, edit("A 2"))?;
        assert!(!library.nav.matches_name(row, &query));
        let sorted = |library: &LibraryUi| {
            let mut rows = library.rows.iter().collect::<Vec<_>>();
            library.sort_transfer_rows(&mut rows, |_| "");
            rows[0].id
        };
        assert_eq!(sorted(&library), row.id);
        library.nav.edit(dir, &library.rows, edit("Bronce"))?;
        assert_eq!(library.nav.display_name(row), "Bronce");
        assert_ne!(sorted(&library), row.id);
        library.nav.edit(dir, &library.rows, edit(name))?;
        library.nav.sync(dir, &library.rows[1..])?;
        let mut reopened = categories::Navigation::default();
        reopened.load(dir)?;
        assert_eq!(reopened.display_name(row), "Bronce");
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_detached_name_follows_its_instance_and_never_changes_shared_data() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (desktop, mut library) = four_transfers(temp.path()).await?;
        let bytes = b"d4:infod6:lengthi1e4:name5:Atlas12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let id = desktop.engine.add_bytes(bytes.to_vec()).await?;
        desktop.engine.handle(id)?.wait_until_initialized().await?;
        library.rows = desktop.engine.list();
        library.select(id);
        library.rename_selected(&desktop);
        let Some(Dialog::Rename(mut editor)) = library.dialog.take() else { panic!("missing rename editor") };
        assert!(!editor.changed());
        let hash = &editor.target.hash;
        let before = desktop.engine.share_transfer(id, hash)?;
        library.inspect_transfer(None);
        editor.draft = "Private label".to_owned();
        assert!(library.save_library_name(&desktop, &editor));
        assert_eq!(library.nav.display_name(&library.rows[0]), "Private label");
        let after = desktop.engine.share_transfer(id, hash)?;
        assert_eq!(before.magnet(false)?, after.magnet(false)?);
        assert_eq!(before.torrent_bytes(false)?, after.torrent_bytes(false)?);
        desktop.engine.remove(id).await?;
        assert_eq!(desktop.engine.add_bytes(bytes.to_vec()).await?, id);
        editor.draft = "Unrelated replacement".to_owned();
        assert!(!library.save_library_name(&desktop, &editor));
        assert_eq!(library.nav.display_name(&library.rows[0]), "Private label");
        desktop.engine.stop().await;
        Ok(())
    }
}
