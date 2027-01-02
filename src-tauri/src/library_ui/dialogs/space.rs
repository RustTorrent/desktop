use super::*;
use std::path::Path;
use crate::engine::import_space::Destination;
pub(super) use crate::engine::import_space::ImportSpace;
pub(in crate::library_ui) use crate::engine::import_space::volume_space;
use tokio::sync::oneshot;

const REFRESH: Duration = Duration::from_secs(30);
// A disconnected network drive must not hold the import controls indefinitely.
const FIRST_SAMPLE_WAIT: Duration = Duration::from_millis(650);

/// One cache per open view. Changing destinations drops the old reply channel
/// immediately, including when a slower volume completes after the new one.
pub(in crate::library_ui) struct SpaceProbe<T> {
    path: Option<PathBuf>,
    reply: Option<oneshot::Receiver<Option<T>>>,
    sample: Option<T>,
    answered: bool,
    started: Option<Instant>,
}

impl<T> Default for SpaceProbe<T> {
    fn default() -> Self {
        Self {
            path: None,
            reply: None,
            sample: None,
            answered: false,
            started: None,
        }
    }
}

impl<T: Send + Copy + 'static> SpaceProbe<T> {
    pub(in crate::library_ui) fn record(&mut self, path: PathBuf, sample: T) {
        self.path = Some(path);
        self.reply = None;
        self.sample = Some(sample);
        self.answered = true;
        self.started = Some(Instant::now());
    }

    pub(in crate::library_ui) fn refresh(&mut self) {
        // Keep the last result and any read already in flight. Rechecking the
        // same folder must not briefly turn "Add paused" into "Add".
        if self.reply.is_none() {
            self.started = None;
        }
    }

    pub(in crate::library_ui) fn poll(
        &mut self,
        ui: &Ui,
        path: &Path,
        runtime: &tokio::runtime::Handle,
        read: impl FnOnce(&Path) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        self.poll_while_open(ui, path, runtime, Some(REFRESH), move |path, _| read(path))
    }

    /// Retry verification promptly. Other transfers may consume space even
    /// when the selection is unchanged. Keep the last result during each read.
    pub(in crate::library_ui) fn poll_review(
        &mut self,
        ui: &Ui,
        path: &Path,
        runtime: &tokio::runtime::Handle,
        settled: impl FnOnce(T) -> bool,
        read: impl FnOnce(&Path, &dyn Fn() -> bool) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let interval = if self.sample.is_some_and(settled) {
            crate::space_wait::POLL_INTERVAL
        } else {
            Duration::from_secs(1)
        };
        ui.ctx().request_repaint_after(interval);
        self.poll_while_open(ui, path, runtime, Some(interval), read)
    }

    pub(in crate::library_ui) fn poll_while_open(
        &mut self,
        ui: &Ui,
        path: &Path,
        runtime: &tokio::runtime::Handle,
        refresh: Option<Duration>,
        read: impl FnOnce(&Path, &dyn Fn() -> bool) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let changed = self.path.as_deref() != Some(path);
        let expired = self.started.zip(refresh).is_some_and(|(at, interval)| at.elapsed() >= interval);
        if changed || ((self.started.is_none() || expired) && self.reply.is_none()) {
            let (send, receive) = oneshot::channel();
            let path = path.to_owned();
            self.path = Some(path.clone());
            if changed {
                self.answered = false;
                self.sample = None;
            }
            self.started = Some(Instant::now());
            self.reply = Some(receive);
            let ctx = ui.ctx().clone();
            let target = ctx.viewport_id();
            runtime.spawn_blocking(move || {
                let measured = read(&path, &|| send.is_closed());
                if send.send(measured).is_ok() {
                    ctx.request_repaint_of(target);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        }
        if let Some(reply) = &mut self.reply {
            let result = match reply.try_recv() {
                Ok(measured) => Some(measured),
                Err(oneshot::error::TryRecvError::Closed) => Some(None),
                Err(oneshot::error::TryRecvError::Empty) => None,
            };
            if let Some(sample) = result {
                self.sample = sample;
                self.answered = true;
                self.reply = None;
            }
        }
        self.sample
    }

    pub(super) fn reading(&self) -> bool {
        self.reply.is_some()
    }

    fn checking(&self, ctx: &Context) -> bool {
        if !self.answered
            && let Some(left) = self
                .started
                .and_then(|at| FIRST_SAMPLE_WAIT.checked_sub(at.elapsed()))
        {
            ctx.request_repaint_after(left);
            return true;
        }
        false
    }
}

impl ImportSpace {
    pub(super) fn can_add(self) -> bool {
        !matches!(self, Self::Checking | Self::Unavailable)
    }

    /// Returns true when the user asks to measure the destination again.
    pub(super) fn show(self, ui: &mut Ui, import: &Import) -> bool {
        let mut recheck = false;
        let colors = Palette::of(ui);
        let capacity = |free, active| if active > 0 {
            tf("{0} libres en el destino · {1} pendientes en otras descargas", &[&bytes(free), &bytes(active)])
        } else {
            tf("{0} libres en el destino", &[&bytes(free)])
        };
        let help = |free| tf("{0} libres. Elige menos archivos o cambia de unidad.", &[&bytes(free)]);
        let partial_shared = |active, missing| tf(
            "Otras descargas necesitan {0}. Faltan al menos {1} para completar todas.",
            &[&bytes(active), &bytes(missing)],
        );
        let message = match self {
            Self::Short { free, active, missing, partial } if active > 0 => {
                let title = if partial { partial_shared(active, missing) } else { shared_space_message(active, missing) };
                Some((RichText::new(title).strong().color(colors.oxide), Some(help(free))))
            }
            Self::Short { free, missing, partial, .. } => {
                let title = tf(if partial { "Faltan al menos {0} en la unidad de destino." }
                    else { "Faltan {0} en la unidad de destino." }, &[&bytes(missing)]);
                Some((RichText::new(title).strong().color(colors.oxide),
                    Some(tf("{0} libres. Para empezar ahora, elige menos archivos o cambia de carpeta.", &[&bytes(free)]))))
            }
            Self::MayReuse { free, active } if active > 0 => Some((
                RichText::new(tr("Se comprobarán los archivos que ya hay en el destino.")),
                Some(capacity(free, active)))),
            Self::MayReuse { free, .. } => Some((RichText::new(tf(
                "La selección supera los {0} libres. Se comprobarán los archivos que ya hay en el destino.", &[&bytes(free)])), None)),
            Self::Fits { free, active } => Some((RichText::new(capacity(free, active))
                .size(12.).color(colors.secondary), None)),
            Self::Pending if import.disk.answered =>
                Some((RichText::new(tr("Calculando el espacio que necesitan las otras descargas…")), None)),
            Self::Checking | Self::Pending =>
                Some((RichText::new(tr("Comprobando el espacio en el destino…")).color(colors.secondary), None)),
            Self::Unavailable => Some((RichText::new(tr(
                "No se puede usar esta carpeta. Comprueba la unidad o elige otro destino.")), None)),
            Self::Ready => None,
        };
        let required = import.required_bytes();
        let extra = required.saturating_sub(import.selection.selected_bytes());
        let piece_text = |extra, dense| {
            let detail = if dense {
                "Esta unidad necesita {0} adicionales para ampliar los archivos que comparten piezas."
            } else {
                "{0} adicionales en piezas compartidas con archivos desmarcados."
            };
            RichText::new(tf(detail, &[&bytes(extra)])).size(12.).color(colors.secondary)
        };
        let piece_note = (extra > 0).then(|| piece_text(extra, required > import.demand.bytes));
        if let Some((title, detail)) = message {
            let width = ui.available_width();
            let text_width = (width - CONTROL_HEIGHT - ui.spacing().item_spacing.x).max(1.);
            let layout = |text: egui::WidgetText| text.into_galley(ui, Some(egui::TextWrapMode::Wrap),
                text_width, egui::TextStyle::Body);
            // Keep the controls under the pointer when an edit changes the
            // estimate in a centred dialog. The longer French title can wrap.
            let longest = layout(RichText::new(partial_shared(u64::MAX, u64::MAX)).strong().into());
            let hint = layout(help(u64::MAX).into());
            let note = piece_note.map(|line| layout(line.into()));
            let note_height = note.as_ref().map_or(0., |line| 2. + line.size().y);
            // A centred dialog must not move on undo. The *layout*, not
            // the current selection or disk probe, determines which notes
            // can appear. Aligned files never need a shared-piece row.
            let shared_height = if import.layout.shares_pieces {
                [false, true].into_iter().map(|dense| {
                    2. + layout(piece_text(u64::MAX, dense).into()).size().y
                }).fold(0_f32, f32::max)
            } else { 0. };
            let reserve = longest.size().y + 2. + hint.size().y + shared_height;
            if self == Self::Unavailable {
                let retry = tr("Reintentar");
                let caption = ui.painter().layout_no_wrap(retry.to_owned(),
                    egui::TextStyle::Button.resolve(ui.style()), colors.ink);
                let button = vec2((caption.size().x + 2. * TEXT_BUTTON_INSET).ceil(), CONTROL_HEIGHT);
                let label = egui::WidgetText::from(title).into_galley(ui, Some(egui::TextWrapMode::Wrap),
                    (width - button.x - ui.spacing().item_spacing.x).max(1.), egui::TextStyle::Body);
                let (_, slot) = ui.allocate_space(vec2(width, reserve.max(button.y).max(label.size().y)));
                let center = slot.center().y;
                let text = Rect::from_center_size(pos2(slot.left() + label.size().x / 2., center), label.size());
                let status = ui.place(text, egui::Label::new(label));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
                let action = Rect::from_center_size(pos2(slot.right() - button.x / 2., center), button);
                return ui.place(action, egui::Button::new(retry).min_size(button)).clicked();
            }
            let title = layout(title.into());
            let detail = detail.map(|text| layout(text.into()));
            let text_height = title.size().y + detail.as_ref().map_or(0., |line| 2. + line.size().y) + note_height;
            let (_, rect) = ui.allocate_space(vec2(width, CONTROL_HEIGHT.max(text_height).max(reserve)));
            let center = pos2(rect.right() - CONTROL_HEIGHT / 2., rect.center().y);
            let button = ui.place(Rect::from_center_size(center, vec2(CONTROL_HEIGHT, CONTROL_HEIGHT)),
                egui::Button::new("").frame_when_inactive(false));
            let label = tr("Volver a comprobar el espacio");
            let checking = import.disk.reply.is_some() && import.disk.started.is_some_and(|start| {
                let delay = Duration::from_millis(200).saturating_sub(start.elapsed());
                if !delay.is_zero() { ui.ctx().request_repaint_after(delay); }
                delay.is_zero()
            });
            let hint = if checking { tr("Comprobando el espacio en el destino…") } else { label };
            ui.ctx().accesskit_node_builder(button.id, |node| {
                node.set_label(label);
                if checking { node.set_description(hint); }
            });
            if checking {
                egui::Spinner::new().color(colors.secondary).paint_at(ui, button.rect.shrink(8.));
            } else {
                icon(ui, button.rect, Icon::Retry, colors.ink);
            }
            recheck = button.on_hover_text(hint).clicked();
            let top = rect.center().y - text_height / 2.;
            let title_rect = Rect::from_min_size(pos2(rect.left(), top), title.size());
            let status = ui.place(title_rect, egui::Label::new(title));
            ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
            let mut y = title_rect.bottom();
            for line in detail.into_iter().chain(note) {
                let area = Rect::from_min_size(pos2(rect.left(), y + 2.), line.size());
                ui.place(area, egui::Label::new(line));
                y = area.bottom();
            }
        }
        recheck
    }

    pub(super) fn offer_paused(self) -> bool {
        matches!(self, Self::Short { .. } | Self::Pending)
    }
}

impl Import {
    fn required_bytes(&self) -> u64 {
        match self.disk.sample {
            Some(Destination::Folder { sparse, .. }) => self.demand.required(sparse),
            _ => self.demand.bytes,
        }
    }

    pub(in crate::library_ui) fn apply_space_measurement(&mut self, path: PathBuf, sample: Destination) {
        self.disk.record(path, sample);
    }

    pub(super) fn space(&mut self, ui: &Ui, desktop: &Arc<Desktop>, root: &Path) -> ImportSpace {
        let path = root.join(&self.hash);
        let revision = self.selection.wanted_revision();
        if revision != self.measured_revision {
            self.demand = Arc::new(self.layout.demand(&self.selection.wanted));
            self.measured_revision = revision;
            // Free capacity applies to any selection on this volume. Reuse estimates only
            // apply to the exact requested ranges, including their shared piece edges.
            if self.disk.path.as_deref() == Some(&path)
                && let Some(Destination::Folder { free, sparse, active, .. }) = self.disk.sample
                && self.demand.required(sparse) <= free.saturating_sub(active)
            {
                // Drop any response for the previous ranges. Revalidate
                // active writes in the background without hiding a safe fit.
                self.disk.record(path.clone(), Destination::Folder { free, possible: 0, sparse, active });
                self.disk.refresh();
            } else {
                self.disk = Default::default();
            }
        }
        let worker = desktop.clone();
        let layout = self.layout.clone();
        let demand = self.demand.clone();
        let measurement = self.disk.poll_review(ui, &path, &desktop.runtime,
            |sample| sample != Destination::Pending, move |path, cancelled| {
                if worker.engine.contains_hash(path.file_name()?.to_str()?) {
                    return None;
                }
                worker.engine.inspect_import_space(path, Some(&worker.downloads), &layout, &demand, cancelled)
            });
        let checking = self.disk.checking(ui.ctx());
        if !self.disk.answered && self.disk.reply.is_some() && !checking {
            return ImportSpace::Pending;
        }
        ImportSpace::assess(measurement, self.required_bytes(), checking)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn sample() -> (crate::imports::DownloadLayout, crate::imports::StorageDemand) {
        let preview = crate::imports::preview(b"d4:infod6:lengthi9e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee").unwrap();
        let demand = preview.layout.demand(&[0].into());
        (preview.layout, demand)
    }

    #[test]
    fn pending_import_has_only_the_two_safe_add_actions() {
        let pending = ImportSpace::assess(Some(Destination::Pending), 12, false);
        assert!(pending.offer_paused() && pending.can_add());
        assert!(!ImportSpace::Checking.can_add());
        assert!(!ImportSpace::Unavailable.can_add());
        let partial = Destination::Folder { free: 16, active: 12, possible: 3, sparse: true };
        assert_eq!(ImportSpace::assess(Some(partial), 9, false),
            ImportSpace::Short { free: 16, active: 12, missing: 2, partial: true });
        assert_eq!(ImportSpace::assess(Some(partial), 7, false),
            ImportSpace::MayReuse { free: 16, active: 12 });
    }

    #[tokio::test]
    async fn shared_import_keeps_the_footer_fixed_when_the_selected_files_fit() -> anyhow::Result<()> {
        use crate::library_ui::view::InitialContent;
        use egui::accesskit::Role;
        let dir = tempfile::tempdir()?;
        let (desktop, mut app) = crate::library_ui::workspace_tests::four_transfers(dir.path()).await?;
        let raw = b"d4:infod5:filesld6:lengthi16e4:pathl8:clip.mkveed6:lengthi16e4:pathl8:data.bineee4:name5:Atlas12:piece lengthi16e6:pieces40:0123456789012345678901234567890123456789ee";
        let sample = Destination::Folder { free: 56, active: 32, possible: 0, sparse: true };
        for scale in [1., 1.25, 1.5, 2.] {
            for (detached, size) in [
                (false, vec2(680., 470.)), (true, vec2(625., 428.)), (true, vec2(504., 441.)),
            ] {
                let ctx = Context::default();
                ctx.enable_accesskit();
                let viewport = if detached {
                    egui::ViewportId::from_hash_of("import")
                } else { egui::ViewportId::ROOT };
                let mut input = egui::RawInput {
                    viewport_id: viewport, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                };
                let info = input.viewports.entry(viewport).or_default();
                if detached { info.parent = Some(egui::ViewportId::ROOT); }
                info.native_pixels_per_point = Some(scale);
                let mut primary = None;
                let mut secondary = None;
                let enough = Destination::Folder { free: 64, active: 32, possible: 0, sparse: true };
                for (content, measured, held, video) in [
                    (InitialContent::All, Some(sample), true, true),
                    (InitialContent::Video, Some(sample), false, true),
                    (InitialContent::All, None, false, true),
                    (InitialContent::All, Some(Destination::Pending), true, true),
                    (InitialContent::All, Some(Destination::Unavailable), false, true),
                    (InitialContent::All, Some(enough), false, false),
                ] {
                    let view = ViewPrefs { initial_content: content, ..Default::default() };
                    let mut data = raw.to_vec();
                    if !video {
                        let index = data.windows(3).position(|w| w == b"mkv").unwrap();
                        data[index..index + 3].copy_from_slice(b"bin");
                    }
                    let mut import = Import::prepare(data, vec![], view, dir.path())
                        .map_err(anyhow::Error::msg)?;
                    let path = desktop.engine.default_folder().join(&import.hash);
                    let (_hold, reply) = oneshot::channel();
                    if let Some(sample) = measured {
                        import.disk.record(path, sample);
                    } else {
                        import.disk.path = Some(path);
                        import.disk.started = Some(Instant::now());
                        import.disk.reply = Some(reply);
                    }
                    app.dialog = Some(Dialog::Import(import));
                    let mut draw = || ctx.run(input.clone(), |ctx| {
                        if detached {
                            egui::CentralPanel::default().frame(Frame::new().inner_margin(15)).show(ctx, |ui| {
                                let mut dialog = app.dialog.take().unwrap();
                                app.dialog_controls(ui, &mut dialog, &desktop, false, true, false, None);
                                app.dialog = Some(dialog);
                            });
                        } else {
                            app.show_dialog(ctx, &desktop);
                        }
                    });
                    let _ = draw();
                    let _ = draw();
                    let tree = draw().platform_output.accesskit_update.unwrap();
                    let action = |key| tree.nodes.iter().map(|(_, node)| node)
                        .find(|n| n.role() == Role::Button && n.label() == Some(tr(key)));
                    let wait = "Añadir y esperar espacio";
                    let play = "Añadir y reproducir";
                    assert!(action(if held { play } else { wait }).is_none());
                    let unavailable = measured == Some(Destination::Unavailable);
                    let rect = |key| {
                        let node = action(key).unwrap_or_else(|| panic!("missing {key}"));
                        assert_eq!(node.is_disabled(), (measured.is_none() || unavailable) && key != "Cancelar");
                        node.bounds().unwrap()
                    };
                    let cancel = rect("Cancelar");
                    let add = rect(if held { "Añadir en pausa" } else { "Añadir" });
                    assert_eq!(*primary.get_or_insert((cancel, add)), (cancel, add));
                    if unavailable {
                        let label = tr("No se puede usar esta carpeta. Comprueba la unidad o elige otro destino.");
                        let text = tree.nodes.iter().map(|(_, n)| n)
                            .find(|n| n.value() == Some(label)).unwrap().bounds().unwrap();
                        let retry = action("Reintentar").unwrap().bounds().unwrap();
                        assert!(text.x1 < retry.x0 && retry.y1 < cancel.y0);
                        assert!((text.y0 + text.y1 - retry.y0 - retry.y1).abs() <= 2.);
                    }
                    if video {
                        let other = rect(if held { wait } else { play });
                        if size.x == 504. {
                            assert!(other.y1 < add.y0 && other.y1 < cancel.y0);
                        } else {
                            assert!(cancel.x1 < other.x0 && other.x1 < add.x0);
                        }
                        if !held {
                            let paused = tree.nodes.iter().map(|(_, n)| n)
                                .find(|n| n.role() == Role::CheckBox && n.label() == Some(tr("Añadir en pausa")))
                                .unwrap().bounds().unwrap();
                            assert!(paused.x1 < other.x0 && (paused.y0 + paused.y1 - other.y0 - other.y1).abs() <= 2.);
                        }
                        assert_eq!(*secondary.get_or_insert(other), other);
                    } else {
                        assert!(action(play).is_none());
                    }
                }
            }
        }
        desktop.engine.stop().await;
        Ok(())
    }

    #[test]
    fn selection_is_compared_to_free_space_and_existing_data_remains_a_choice() -> anyhow::Result<()>
    {
        let profile = tempfile::tempdir()?;
        let destination = profile.path().join("not-created-yet");
        let (layout, demand) = sample();
        let inspect = || Destination::inspect(&destination, Some(profile.path()), &layout, &demand, || false);
        assert!(matches!(inspect(), Some(Destination::Folder { possible: 0, .. })));
        assert!(!destination.exists());
        fs::create_dir(&destination)?;
        assert!(matches!(inspect(), Some(Destination::Folder { possible: 0, .. })));
        fs::write(
            destination.join("part"),
            b"available for the engine to verify",
        )?;
        assert!(matches!(inspect(), Some(Destination::Folder { possible: 0, .. })));
        let limited = Some(Destination::Folder { free: 8, possible: 0, sparse: true, active: 0 });
        assert_eq!(ImportSpace::assess(limited, 8, false), ImportSpace::Fits { free: 8, active: 0 });
        assert_eq!(
            ImportSpace::assess(limited, 9, false),
            ImportSpace::Short {
                free: 8,
                missing: 1, partial: false, active: 0,
            }
        );
        assert_eq!(
            ImportSpace::assess(
                Some(Destination::Folder {
                    free: 8,
                    possible: 1,
                    active: 0,
                    sparse: true,
                }),
                9,
                false
            ),
            ImportSpace::MayReuse { free: 8, active: 0 }
        );
        assert_eq!(ImportSpace::assess(None, 9, false), ImportSpace::Ready);
        assert_eq!(ImportSpace::assess(None, 9, true), ImportSpace::Checking);
        Ok(())
    }

    #[test]
    fn saved_folder_must_be_online_and_retry_observes_reconnected_folder() -> anyhow::Result<()> {
        let profile = tempfile::tempdir()?;
        let factory = profile.path().join("Downloads");
        let archive = profile.path().join("Sound archive");
        let target = archive.join("hash");
        let (layout, demand) = sample();
        let inspect = || ImportSpace::assess(Destination::inspect(&target, Some(&factory), &layout, &demand, || false), 8, false);
        assert_eq!(inspect(), ImportSpace::Unavailable);
        assert!(!inspect().can_add() && !archive.exists());
        fs::create_dir(&archive)?;
        assert!(matches!(inspect(), ImportSpace::Fits { .. }));
        fs::write(&target, b"existing user file")?;
        assert_eq!(inspect(), ImportSpace::Unavailable);
        assert_eq!(fs::read(&target)?, b"existing user file");
        assert!(matches!(
            Destination::inspect(&factory.join("hash"), Some(&factory), &layout, &demand, || false),
            Some(Destination::Folder { possible: 0, .. })
        ));
        assert!(!factory.exists());
        Ok(())
    }

    #[tokio::test]
    async fn manual_space_recheck_keeps_the_last_result_and_coalesces_repeated_clicks() {
        let path = Path::new("destination");
        let mut probe = SpaceProbe::default();
        probe.record(path.to_owned(), 7u64);
        probe.refresh();
        let (release, waiting) = std::sync::mpsc::channel();
        let (sent, finished) = oneshot::channel();
        let ctx = Context::default();
        let runtime = tokio::runtime::Handle::current();
        let mut reader = Some(move |_: &Path| {
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            sent.send(()).unwrap();
            Some(23u64)
        });
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(read) = reader.take() {
                    assert_eq!(probe.poll(ui, path, &runtime, read), Some(7));
                    probe.refresh();
                    assert_eq!(probe.poll(ui, path, &runtime, |_| panic!("duplicate probe")), Some(7));
                }
            });
        });
        release.send(()).unwrap();
        finished.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while probe.sample != Some(23) {
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        probe.poll(ui, path, &runtime, |_| panic!("unexpected third read"));
                    });
                });
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn changing_drives_discards_the_old_measurement_and_a_slow_volume_does_not_block() {
        use std::sync::mpsc;
        let mut probe = SpaceProbe::default();
        let ctx = Context::default();
        let runtime = tokio::runtime::Handle::current();
        let (send, receive) = mpsc::channel::<()>();
        let (finished, saw_cancellation) = oneshot::channel();
        let mut old_read = Some(move |_: &Path, cancelled: &dyn Fn() -> bool| {
            let _ = receive.recv_timeout(Duration::from_secs(3));
            let _ = finished.send(cancelled());
            Some(7u64)
        });
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(read) = old_read.take() {
                    assert_eq!(probe.poll_review(ui, Path::new("one"), &runtime, |_| true, read), None);
                    probe.started =
                        Some(Instant::now() - FIRST_SAMPLE_WAIT - Duration::from_secs(1));
                    assert!(!probe.checking(ctx));
                }
            });
        });
        let mut next = None;
        for _ in 0..100 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    next = probe.poll(ui, Path::new("two"), &runtime, |_| Some(39));
                });
            });
            if next.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(next, Some(39));
        send.send(()).unwrap();
        assert!(saw_cancellation.await.unwrap());
        assert_eq!(probe.sample, Some(39));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn low_space_import_offers_a_paused_transfer_in_the_compact_viewport()
    -> anyhow::Result<()> {
        use crate::{engine::Engine, network_settings::NetworkSettings};
        let dir = tempfile::tempdir()?;
        let state = dir.path();
        let downloads = state.join("downloads");
        let desktop = Arc::new(Desktop {
            engine: Engine::new(downloads.clone(), state.join("session"), false).await?,
            network: NetworkSettings::load(state)?,
            runtime: tokio::runtime::Handle::current(),
            state_dir: state.to_owned(),
            resources: state.to_owned(),
            downloads,
            restart: false.into(),
        });
        let raw = b"d4:infod6:lengthi5e4:name8:clip.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee".to_vec();
        let mut import = Import::prepare(raw.clone(), vec![], Default::default(), state)
            .map_err(anyhow::Error::msg)?;
        let hash = import.hash.clone();
        import.disk.path = Some(desktop.engine.default_folder().join(&hash));
        import.disk.sample = Some(Destination::Folder {
            free: 0,
            active: 0,
            possible: 0,
            sparse: true,
        });
        import.disk.answered = true;
        import.disk.started = Some(Instant::now());
        let mut library = LibraryUi::new();
        library.dialog = Some(Dialog::Import(import));
        let ctx = Context::default();
        ctx.enable_accesskit();
        let render = |app: &mut LibraryUi, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.show_dialog(ctx, &desktop),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        for _ in 0..3 {
            render(&mut library, vec![]);
        }
        let tree = render(&mut library, vec![]);
        let (id, button) = tree
            .nodes
            .iter()
            .find(|(_, n)| {
                n.role() == egui::accesskit::Role::Button
                    && n.label() == Some(tr("Añadir en pausa"))
            })
            .expect("explicit paused import action");
        assert!(!button.is_disabled());
        let primary = button.bounds().unwrap();
        assert!(primary.y0 >= 0. && primary.y1 <= 470. && primary.x0 >= 0. && primary.x1 <= 680.);
        let (_, wait_button) = tree.nodes.iter().find(|(_, n)| {
            n.role() == egui::accesskit::Role::Button && n.label() == Some(tr("Añadir y esperar espacio"))
        }).expect("explicit one-shot wait next to the default paused action");
        assert!(!wait_button.is_disabled());
        let wait = wait_button.bounds().unwrap();
        assert!(wait.x0 >= 0. && wait.x1 <= primary.x0);
        assert_eq!((wait.y0, wait.y1), (primary.y0, primary.y1));
        assert!(
            tree.nodes
                .iter()
                .all(|(_, n)| n.label() != Some(tr("Añadir y reproducir")))
        );
        let file_label = tf("Seleccionar {0}", &[&"clip.mkv"]);
        let (file_id, file) = tree.nodes.iter()
            .find(|(_, node)| node.label() == Some(file_label.as_str()))
            .expect("checked video in the import review");
        let menu = egui::accesskit::Action::ShowContextMenu;
        assert!(!file.supports_action(menu));
        let attempted = render(&mut library, vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest { target: *file_id, action: menu, data: None },
        )]);
        assert!(attempted.nodes.iter().all(|(_, node)|
            node.label() != Some(tr("Añadir y reproducir este archivo"))));
        assert!(desktop.engine.list().is_empty());
        render(
            &mut library,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    target: *id,
                    action: egui::accesskit::Action::Click,
                    data: None,
                },
            )],
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while library.dialog.is_some() {
                library.apply_events(&ctx, &desktop);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let transfers = desktop.engine.list();
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0].state, "paused");
        assert!(desktop.engine.contains_hash(&hash));
        assert!(desktop.engine.space_waits.resume_wait_status(transfers[0].id, &hash).is_none());
        let mut duplicate =
            Import::prepare(raw, vec![], Default::default(), state).map_err(anyhow::Error::msg)?;
        for _ in 0..100 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    duplicate.space(ui, &desktop, &desktop.downloads);
                });
            });
            if duplicate.disk.answered {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(duplicate.disk.answered && duplicate.disk.sample.is_none());
        desktop.engine.stop().await;
        Ok(())
    }
}
