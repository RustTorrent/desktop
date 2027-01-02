//! A draft owns its worker. Closing it cancels the read and drops the result.
//! Neither scanning nor hashing opens a session or contacts a tracker.
use super::*;
use crate::engine::create::{self, Plan, Progress};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use url::Url;

#[derive(Default)]
struct Meter {
    stopped: AtomicBool,
    bytes: AtomicU64,
    files: AtomicUsize,
}

impl Meter {
    fn update(&self, value: Progress) {
        self.bytes.store(value.bytes, Relaxed);
        self.files.store(value.files, Relaxed);
    }
}

pub(super) enum Outcome {
    Inspected(Arc<Plan>),
    Saved(Saved),
    Dismissed,
    Failed(String),
}

#[derive(Clone, Copy)]
enum Stage { PickSource, Scan, PickDestination, Hash }

pub(super) struct Job {
    meter: Arc<Meter>,
    stage: Stage,
    phase: mpsc::Receiver<Stage>,
    result: mpsc::Receiver<Outcome>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.meter.stopped.store(true, Relaxed);
    }
}

pub(super) struct Export {
    pub plan: Arc<Plan>,
    pub piece: Option<u32>,
    pub private: bool,
    pub trackers: Vec<Url>,
}

fn message(error: create::Error) -> String {
    use create::Error::*;
    tr(match error {
        Cancelled => "Creación cancelada.",
        Read => "No se pudo leer el origen. Comprueba los permisos.",
        Changed => "El contenido cambió. Vuelve a elegir el origen.",
        UnsafePath => "Hay enlaces o nombres no compatibles. Revisa el origen.",
        Empty => "Elige un archivo o carpeta que contenga datos.",
        TooLarge => "Demasiadas piezas o archivos. Prueba con piezas más grandes.",
        InvalidPieceLength => "Elige otro tamaño de pieza.",
        InvalidTrackers => "Revisa las direcciones de los trackers.",
        MissingTracker => "Un torrent privado necesita un tracker.",
        Encode => "No se pudo preparar el archivo .torrent.",
    }).to_owned()
}

fn save(export: Export, path: PathBuf, desktop: &Desktop, meter: &Meter) -> Outcome {
    let mut roots = desktop.engine.managed_output_folders();
    let source = &export.plan.source;
    if export.plan.directory {
        roots.push(source.clone());
    } else if dunce::canonicalize(&path).ok().zip(dunce::canonicalize(source).ok())
        .is_some_and(|(dst, src)| dst == src)
    {
        return Outcome::Failed(tr("Guarda el .torrent fuera del origen.").to_owned());
    }
    let mut problem = None;
    let result = crate::torrent_export::create(&path, &desktop.state_dir, &roots, &meter.stopped, || {
        let payload = create::build(
            &export.plan, export.piece, export.private, &export.trackers,
            &meter.stopped, |p| meter.update(p),
        ).map_err(|e| {
            problem = Some(message(e));
            anyhow::anyhow!("Torrent creation failed")
        })?;
        anyhow::ensure!(!meter.stopped.load(Relaxed), "Creación cancelada.");
        Ok(payload)
    });
    match result {
        Ok(payload) => Outcome::Saved(Saved { path, metadata: Arc::new(payload) }),
        Err(error) => Outcome::Failed(problem.unwrap_or_else(|| crate::i18n::message(&error.to_string()))),
    }
}

impl Job {
    fn start<F, Fut>(ctx: &Context, desktop: &Desktop, stage: Stage, task: F) -> Self
    where
        F: FnOnce(Arc<Meter>, mpsc::Sender<Stage>) -> Fut,
        Fut: Future<Output = Outcome> + Send + 'static,
    {
        let (send, result) = mpsc::channel();
        let (step, phase) = mpsc::channel();
        let meter = Arc::new(Meter::default());
        let future = task(Arc::clone(&meter), step);
        let ctx = ctx.clone();
        desktop.runtime.spawn(async move {
            let _ = send.send(future.await);
            ctx.request_repaint();
        });
        Self { meter, stage, phase, result }
    }

    pub(super) fn inspect(ctx: &Context, desktop: &Desktop, folder: bool) -> Self {
        Self::start(ctx, desktop, Stage::PickSource, move |meter, step| async move {
            let picker = rfd::AsyncFileDialog::new();
            let picked = if folder {
                picker.set_title(tr("Carpeta de origen")).pick_folder().await
            } else {
                picker.set_title(tr("Archivo de origen")).pick_file().await
            };
            let Some(handle) = picked else { return Outcome::Dismissed };
            if step.send(Stage::Scan).is_err() { return Outcome::Dismissed; }
            tokio::task::spawn_blocking(move || {
                match create::scan(handle.path(), &meter.stopped, |p| meter.update(p)) {
                    Ok(_) if meter.stopped.load(Relaxed) => Outcome::Failed(message(create::Error::Cancelled)),
                    Ok(plan) => Outcome::Inspected(Arc::new(plan)),
                    Err(error) => Outcome::Failed(message(error)),
                }
            }).await.unwrap_or_else(|_| Outcome::Failed(message(create::Error::Read)))
        })
    }

    pub(super) fn export(ctx: &Context, desktop: &Arc<Desktop>, export: Export) -> Self {
        let worker = desktop.clone();
        Self::start(ctx, desktop, Stage::PickDestination, move |meter, step| async move {
            let name = crate::torrent_export::suggested_name(&export.plan.name, "");
            let mut picker = rfd::AsyncFileDialog::new().set_title(tr("Guardar archivo .torrent"))
                .set_file_name(name).add_filter(tr("Archivo .torrent"), &["torrent"]);
            if let Some(parent) = export.plan.source.parent() {
                picker = picker.set_directory(parent);
            }
            let Some(handle) = picker.save_file().await else { return Outcome::Dismissed };
            if step.send(Stage::Hash).is_err() { return Outcome::Dismissed; }
            tokio::task::spawn_blocking(move || save(export, handle.path().to_owned(), &worker, &meter))
                .await.unwrap_or_else(|_| Outcome::Failed(message(create::Error::Encode)))
        })
    }

    pub(super) fn poll(&mut self, ctx: &Context) -> Option<Outcome> {
        if let Ok(stage) = self.phase.try_recv() { self.stage = stage; }
        match self.result.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Disconnected) => Some(Outcome::Failed(message(create::Error::Read))),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(120));
                None
            }
        }
    }

    pub(super) fn progress(&self, total: u64) -> (String, Option<f32>) {
        if self.meter.stopped.load(Relaxed) {
            return (tr("Cancelando…").to_owned(), None);
        }
        let done = self.meter.bytes.load(Relaxed);
        let text = match self.stage {
            Stage::PickSource => tr("Elige el origen…").to_owned(),
            Stage::PickDestination => tr("Elige dónde guardar…").to_owned(),
            Stage::Scan => tf("Revisando archivos · {0}", &[&self.meter.files.load(Relaxed)]),
            Stage::Hash => tf("Calculando piezas · {0} de {1}", &[&bytes(done), &bytes(total)]),
        };
        (text, matches!(self.stage, Stage::Hash).then(|| done as f32 / total.max(1) as f32))
    }

    pub(super) fn inspecting(&self) -> bool {
        matches!(self.stage, Stage::Scan | Stage::PickSource)
    }

    pub(super) fn cancel(&self) {
        self.meter.stopped.store(true, Relaxed);
    }
}
