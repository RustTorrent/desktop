use super::*;
use crate::{engine::Engine, watch::Queue};
use dialogs::media_choice::MediaChoice;
use librqbit::ManagedTorrent;

pub(super) fn wanted(transfer: &ManagedTorrent) -> Option<HashSet<usize>> {
    transfer.only_files().map(|indices| indices.into_iter().collect())
}

pub(super) struct Review {
    pub(super) transfer: Arc<ManagedTorrent>,
    pub(super) title: String,
    pub(super) picker: MediaChoice,
    catalog: Vec<PreviewFile>,
    revision: u64,
    wanted: Option<HashSet<usize>>,
}

impl Review {
    pub(super) fn new(
        transfer: Arc<ManagedTorrent>, title: String, files: &[FileRow], order: &[usize],
        revision: u64, wanted: Option<HashSet<usize>>,
    ) -> Self {
        let catalog: Vec<_> = order.iter().filter_map(|&pos| files.get(pos))
            .filter(|file| file.playable && file.bytes > 0)
            .map(|file| PreviewFile { index: file.index, path: file.path.clone(), bytes: file.bytes })
            .collect();
        let picker = MediaChoice::new(Self::choices(&catalog, wanted.as_ref()));
        Self { transfer, title, picker, catalog, revision, wanted }
    }

    fn choices(catalog: &[PreviewFile], wanted: Option<&HashSet<usize>>) -> Vec<PreviewFile> {
        catalog.iter().filter(|f| wanted.is_none_or(|set| set.contains(&f.index))).cloned().collect()
    }

    fn is_current(&self, engine: &Engine) -> bool {
        engine.handle(self.transfer.id()).is_ok_and(|handle| Arc::ptr_eq(&self.transfer, &handle))
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, d: &Desktop, height: f32, opening: bool) -> Option<usize> {
        if !self.is_current(&d.engine) {
            ui.weak(tr("Esta transferencia ha cambiado."));
            return None;
        }
        let revision = d.engine.selection_revision();
        if self.revision != revision {
            self.revision = revision;
            let next = wanted(&self.transfer);
            if next != self.wanted {
                self.picker.replace_files(Self::choices(&self.catalog, next.as_ref()));
                self.wanted = next;
            }
        }
        self.picker.controls(ui, height, opening)
    }
}

impl LibraryUi {
    pub(super) fn start_media_choice(&mut self, ctx: &Context, d: &Arc<Desktop>, review: &Review, index: usize) {
        let transfer = review.transfer.clone();
        self.run(ctx, d, async move {
            tokio::task::spawn_blocking(move || -> anyhow::Result<Change> {
                let (files, _) = Engine::file_detail(&transfer)?;
                anyhow::ensure!(files.iter().any(|f| f.index == index && f.wanted && f.available_for_playback()),
                    "Incluye este archivo en la descarga para reproducirlo.");
                let order = manifest::Manifest::new(files.iter().map(|f| f.path.as_str()));
                let queue = Queue::for_transfer(&transfer, &files,
                    order.files(manifest::Entry::Folder(0)), Some(index))
                    .ok_or_else(|| anyhow::anyhow!("El archivo ya no está disponible"))?;
                Ok(Change::PlayChoice { transfer, index, queue })
            }).await.map_err(|e| e.to_string())?.map_err(crate::message)
        });
    }

    pub(super) fn finish_media_choice(&mut self, d: &Desktop, transfer: Arc<ManagedTorrent>, index: usize, queue: Queue) {
        let Some(Dialog::ChooseMedia(review)) = &self.dialog else { return };
        if !Arc::ptr_eq(&review.transfer, &transfer) || !review.is_current(&d.engine) {
            self.error = Some(tr("Esta transferencia ha cambiado.").into());
        } else if transfer.only_files().is_some_and(|files| !files.contains(&index)) {
            self.error = Some(tr("Incluye este archivo en la descarga para reproducirlo.").into());
        } else {
            self.dialog = None;
            self.watch = Some(queue);
        }
    }
}
