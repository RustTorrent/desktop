use super::*;
use crate::engine::resume_space::ResumeSpace;
use crate::library_ui::dialogs::space::SpaceProbe;

pub(super) struct DraftSpace {
    revision: (u64, u64, Option<u64>, Option<crate::engine::SelectionBudget>),
    changes: Arc<(Vec<usize>, Vec<usize>)>,
    probe: SpaceProbe<ResumeSpace>,
}

impl Selection {
    pub(in crate::library_ui::dialogs) fn space_summary(
        &mut self, ui: &Ui, desktop: &Arc<Desktop>, id: usize, hash: &str,
    ) -> Option<SpaceSummary> {
        let handle = desktop.engine.checked_handle(id, hash).ok()?;
        let incident = handle.disk_full_write_incident().map(|(generation, _)| generation);
        if incident.is_none() && !(handle.is_paused() && handle.needs_space_review()) {
            self.space_preview = None;
            return None;
        }
        if self.wanted.is_empty() {
            self.space_preview = None;
            return Some(SpaceSummary::new(ui, tr("Elige al menos un archivo.").to_owned(), None, false));
        }
        let revision = (
            self.wanted_revision(), desktop.engine.selection_revision(), incident,
            desktop.engine.selection_budget(id, hash),
        );
        if self.space_preview.as_ref().is_none_or(|draft| draft.revision != revision) {
            self.space_preview = Some(Box::new(DraftSpace {
                revision,
                changes: Arc::new(self.changed_files()),
                probe: Default::default(),
            }));
        }
        let draft = self.space_preview.as_mut()?;
        let changes = Arc::clone(&draft.changes);
        let worker = Arc::clone(desktop);
        let probe_hash = hash.to_owned();
        let result = draft.probe.poll_review(ui, handle.output_folder(), &desktop.runtime,
            |sample| sample != ResumeSpace::Checking,
            move |path, cancelled| {
                Some(worker.engine.preview_selection_space(id, &probe_hash, path, &changes.0, &changes.1, cancelled)
                    .unwrap_or(ResumeSpace::Unavailable))
            });
        let shared = desktop.engine.queued_space_status(hash)
            .or_else(|| desktop.engine.space_waits.resume_wait_status(id, hash))
            .filter(|sample| matches!(sample, ResumeSpace::Shared { .. }));
        // Live contention describes the saved selection only. A draft can
        // change its cost without changing a sibling's active download.
        let unchanged = draft.changes.0.is_empty() && draft.changes.1.is_empty();
        let status = if unchanged { shared.or(result) } else { result }.unwrap_or(ResumeSpace::Checking);
        let (message, free) = match status {
            ResumeSpace::Checking => (tr("Comprobando el espacio en el destino…").to_owned(), None),
            ResumeSpace::Unavailable => (tr("No se pudo comprobar el espacio en la carpeta de descarga.").to_owned(), None),
            ResumeSpace::Fits { free } if shared.is_some() => (tr("Hay espacio para esta selección y las descargas activas.").to_owned(), Some(free)),
            ResumeSpace::Fits { free } => (tr("La selección cabe en el destino.").to_owned(), Some(free)),
            ResumeSpace::Shared { free, active, missing } => (shared_space_message(active, missing), Some(free)),
            ResumeSpace::MayReuse { free } => (tr("La selección puede caber si se verifican los archivos existentes.").to_owned(), Some(free)),
            ResumeSpace::Short { missing, free } => (tf("Faltan al menos {0} en la unidad de destino.", &[&bytes(missing)]), Some(free)),
        };
        Some(SpaceSummary::new(ui, message, free, matches!(status, ResumeSpace::Short { .. } | ResumeSpace::Shared { .. })))
    }
}

pub(in crate::library_ui::dialogs) struct SpaceSummary {
    message: Arc<egui::Galley>,
    capacity: Option<Arc<egui::Galley>>,
    stacked: bool,
    height: f32,
}

impl SpaceSummary {
    fn new(ui: &Ui, message: String, free: Option<u64>, short: bool) -> Self {
        let width = ui.available_width().max(1.);
        let palette = Palette::of(ui);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let color = if short { palette.oxide } else { palette.ink };
        let mut message = ui.painter().layout(message, font.clone(), color, width);
        // A compact picker can leave just the final word below the two
        // estimates. Keep both amounts with their explanations, without
        // inserting line breaks in the accessible value.
        if message.rows.len() == 2 && let Some((first, second)) = message.text().split_once(". ") {
            let measure = |line: String| ui.painter().layout_no_wrap(line, font.clone(), color).size().x;
            let wrap = measure(format!("{first}. ")).max(measure(second.to_owned())).ceil();
            if wrap < width {
                let split = ui.painter().layout(message.text().to_owned(), font.clone(), color, wrap);
                if split.rows.len() == 2 {
                    message = split;
                }
            }
        }
        let capacity_label = |bytes_free| ui.painter().layout(
            tf("{0} libres en el destino", &[&bytes(bytes_free)]), font.clone(), palette.secondary, width,
        );
        let capacity = free.map(capacity_label);
        // A centred two-file dialog takes its height from its contents. Size the
        // estimate for every draft state up front, including an empty selection
        // and the interval before the next disk reading arrives.
        let largest = capacity_label(u64::MAX);
        let mut extent = message.size();
        for example in [
            shared_space_message(u64::MAX, u64::MAX),
            tr("La selección puede caber si se verifican los archivos existentes.").to_owned(),
            tr("Hay espacio para esta selección y las descargas activas.").to_owned(),
        ] {
            extent = extent.max(ui.painter().layout(example, font.clone(), color, width).size());
        }
        let stacked = extent.x + 16. + largest.size().x > width;
        let height = if stacked { extent.y + 3. + largest.size().y } else { extent.y.max(largest.size().y) };
        Self { message, capacity, stacked, height }
    }

    pub(in crate::library_ui::dialogs) fn height(&self) -> f32 {
        self.height
    }

    pub(in crate::library_ui::dialogs) fn show(self, ui: &mut Ui) {
        let (_, area) = ui.allocate_space(vec2(ui.available_width(), self.height()));
        let content = self.message.size().y + if self.stacked {
            self.capacity.as_ref().map_or(0., |line| line.size().y + 3.)
        } else { 0. };
        let start = pos2(area.left(), area.top() + ((self.height - content) / 2.).max(0.));
        let message_rect = Rect::from_min_size(start, self.message.size());
        let explanation = tr("Espacio estimado para completar los archivos seleccionados.");
        let summary = ui.place(message_rect, egui::Label::new(self.message)).on_hover_text(explanation);
        ui.ctx().accesskit_node_builder(summary.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
            node.set_description(explanation);
        });
        if let Some(capacity) = self.capacity {
            let pos = if self.stacked { pos2(area.left(), message_rect.bottom() + 3.) }
                else { pos2(area.right() - capacity.size().x, start.y) };
            ui.place(Rect::from_min_size(pos, capacity.size()), egui::Label::new(capacity));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn detached_space_review_keeps_the_count_and_filter_above_the_disk_estimate() -> anyhow::Result<()> {
        use crate::engine::{ImportAttempt, import_space::ImportApproval};
        use crate::library_ui::dialogs::Dialog;
        let temp = tempfile::tempdir()?;
        let (desktop, mut app) = crate::library_ui::workspace_tests::four_transfers(temp.path()).await?;
        let mut raw = b"d4:infod5:filesl".to_vec();
        for &leaf in b"abc" {
            raw.extend_from_slice(b"d6:lengthi1e4:pathl5:Album1:");
            raw.push(leaf);
            raw.extend_from_slice(b"ee");
        }
        raw.extend_from_slice(b"e4:name7:Archive12:piece lengthi16e6:pieces20:01234567890123456789ee");
        let preview = crate::imports::preview(&raw).map_err(anyhow::Error::msg)?;
        let demand = Arc::new(preview.layout.demand(&[0, 1, 2].into()));
        let review = ImportApproval { layout: Arc::new(preview.layout), demand, allow_reuse: false, paused_for_space: true };
        let ImportAttempt::Added(torrent) = desktop.engine.import_reviewed(
            raw, None, vec![], true, None, BTreeMap::new(), Some(review),
        ).await? else { panic!("expected a paused transfer") };
        let mut selection = Selection::from_files(&desktop.engine.files(torrent.id)?);
        assert!(selection.reveal_file(2));
        app.rows = desktop.engine.list();
        let mut dialog = Dialog::Files { target: desktop.engine.transfer_target(torrent.id, &preview.hash), selection };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let child = egui::ViewportId::from_hash_of("space-held-file-chooser");
        for size in [vec2(695., 338.), vec2(460., 240.)] {
            let draw = |app: &mut LibraryUi, dialog: &mut Dialog| {
                let mut input = egui::RawInput {
                    viewport_id: child, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default()
                };
                input.viewports.entry(child).or_default().parent = Some(egui::ViewportId::ROOT);
                ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(Frame::new().inner_margin(15)).show(ctx, |ui| {
                        ui.heading(tr("Elegir archivos"));
                        ui.add_space(6.);
                        app.dialog_controls(ui, dialog, &desktop, false, true, false, None);
                    });
                }).platform_output.accesskit_update.unwrap()
            };
            draw(&mut app, &mut dialog);
            let tree = draw(&mut app, &mut dialog);
            let find = |text: &str| tree.nodes.iter().map(|(_, n)| n)
                .find(|n| n.value() == Some(text) || n.label() == Some(text)).unwrap().bounds().unwrap();
            let count = find(&tf("{0} de {1} archivos seleccionados", &[&3, &3]));
            let filter = find(tr("Todos los archivos"));
            let estimate = tree.nodes.iter().map(|(_, n)| n)
                .find(|n| n.description() == Some(tr("Espacio estimado para completar los archivos seleccionados.")))
                .unwrap().bounds().unwrap();
            let save = find(tr("Guardar"));
            assert!(count.y0 >= 0. && count.y1 <= estimate.y0 && filter.y1 <= estimate.y0);
            assert!(estimate.y1 <= save.y0 && save.y1 <= f64::from(size.y));
        }
        desktop.engine.stop().await;
        Ok(())
    }

    #[test]
    fn editing_a_shared_selection_does_not_move_the_dialog_footer() {
        for width in [360., 510., 624., 760., 940.] {
            let ctx = egui::Context::default();
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(width);
                    let height = SpaceSummary::new(ui, shared_space_message(8 << 30, 3 << 30),
                        Some(12 << 30), true).height();
                    for (message, free) in [
                        ("Comprobando el espacio en el destino…", None),
                        ("Elige al menos un archivo.", None),
                        ("Hay espacio para esta selección y las descargas activas.", Some(18 << 30)),
                        ("La selección puede caber si se verifican los archivos existentes.", Some(1024)),
                    ] {
                        assert_eq!(SpaceSummary::new(ui, tr(message).to_owned(), free, false).height(), height);
                    }
                });
            });
        }
    }

    #[test]
    fn capacity_wraps_below_the_estimate_without_displacing_the_footer() {
        let message = "La sélection pourrait tenir sur ce disque après vérification des fichiers existants.";
        let free = tf("{0} libres en el destino", &[&bytes(8_192)]);
        for width in [285., 760.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let frame = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 260.))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let summary = SpaceSummary::new(ui, message.to_owned(), Some(8_192), false);
                    let start = ui.next_widget_position().y;
                    let end = start + summary.height();
                    summary.show(ui);
                    let save = ui.button("Save draft");
                    assert!(save.rect.top() >= end);
                });
            });
            let tree = frame.platform_output.accesskit_update.unwrap();
            let label = |value: &str| tree.nodes.iter().map(|(_, node)| node)
                .find(|node| node.role() == egui::accesskit::Role::Label && node.value() == Some(value))
                .unwrap().bounds().unwrap();
            let status = label(message);
            let capacity = label(&free);
            assert!(capacity.x1 <= f64::from(width) && status.x0 >= 0.);
            if width < 300. {
                assert!(capacity.y0 >= status.y1 + 2. && (capacity.x0 - status.x0).abs() < 1.);
            } else {
                assert!(capacity.x0 >= status.x1 + 15. && (capacity.y0 - status.y0).abs() < 1.);
            }
        }
    }
}
