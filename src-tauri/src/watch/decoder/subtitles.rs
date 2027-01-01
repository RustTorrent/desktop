use super::*;
use crate::engine::{SubtitleSnapshot, TransferTarget};

struct Loaded {
    file: Arc<SubtitleSnapshot>,
    track: Option<i32>,
    added: bool,
}

struct Identify {
    index: usize,
    previous: Vec<i32>,
    since: Instant,
    next: Instant,
}

struct External {
    path: PathBuf,
    previous: Vec<i32>,
    select: bool,
    since: Instant,
    next: Instant,
}

impl External {
    // The list and active ID may arrive in separate libVLC callbacks. An
    // unrelated newly discovered stream must not inherit our file's identity.
    fn identify(&self, tracks: &Tracks) -> Option<i32> {
        let mut added = tracks.subtitles.iter()
            .filter(|track| track.id >= 0 && !self.previous.contains(&track.id))
            .map(|track| track.id);
        if self.select {
            added.find(|&id| id == tracks.subtitle_id)
        } else {
            let only = added.next()?;
            added.next().is_none().then_some(only)
        }
    }
}

struct Read {
    index: usize,
    result: mpsc::Receiver<Result<SubtitleSnapshot>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Read {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct TorrentSubtitles {
    loaded: Vec<Loaded>,
    read: Option<Read>,
    identifying: Option<Identify>,
    external: Option<External>,
    files: Vec<(PathBuf, i32)>,
    wanted: Option<usize>,
}

impl TorrentSubtitles {
    pub(super) fn request(
        &mut self,
        index: usize,
        desktop: &Arc<Desktop>,
        transfer: &Arc<librqbit::ManagedTorrent>,
        activity: &ReadActivity,
    ) {
        if self.wanted == Some(index) {
            return;
        }
        self.cancel_request();
        self.wanted = Some(index);
        if self.loaded.iter().any(|entry| entry.file.index == index) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let (tx, result) = mpsc::channel();
        let target = TransferTarget::from_handle(transfer);
        let (desktop, activity) = (desktop.clone(), activity.clone());
        desktop.runtime.clone().spawn_blocking(move || {
            let snapshot = desktop
                .engine
                .subtitle_snapshot(&target, index, || {
                    stop.load(Ordering::Acquire) || activity.revoked()
                });
            let _ = tx.send(snapshot);
        });
        self.read = Some(Read {
            index,
            result,
            cancelled,
        });
    }

    pub(super) fn restore(&mut self, file: Arc<SubtitleSnapshot>) {
        self.wanted = Some(file.index);
        self.loaded.push(Loaded {
            file,
            track: None,
            added: false,
        });
    }

    pub(super) fn cancel_request(&mut self) {
        self.wanted = None;
        self.read = None;
    }

    pub(super) fn external_id(&self, path: &Path) -> Option<i32> {
        self.files.iter().find(|(file, _)| file == path).map(|(_, id)| *id)
    }

    pub(super) fn choice(&self, id: i32) -> SubtitleChoice {
        match self.files.iter().find(|(_, track)| *track == id) {
            Some((path, _)) => SubtitleChoice::File(path.clone()),
            None => SubtitleChoice::Stream(id),
        }
    }

    pub(super) fn open_file(&mut self, player: &NativePlayer, path: &Path, select: bool) -> Result<()> {
        if let Some(id) = self.external_id(path) {
            return if select { player.set_subtitle(id) } else { Ok(()) };
        }
        let previous = player.tracks().subtitles.iter().map(|t| t.id).collect();
        player.add_subtitle(path, select)?;
        let now = Instant::now();
        self.external = Some(External { path: path.to_owned(), previous, select, since: now, next: now });
        Ok(())
    }

    pub(super) fn poll_file(&mut self, player: &NativePlayer, now: Instant) -> bool {
        let Some(probe) = &mut self.external else { return false };
        if now < probe.next { return false; }
        if let Some(id) = probe.identify(&player.tracks()) {
            self.files.push((probe.path.clone(), id));
        } else if now.duration_since(probe.since) < Duration::from_secs(5) {
            probe.next = now + Duration::from_millis(80);
            return false;
        }
        self.external = None;
        true
    }

    pub(super) fn for_track(&self, id: i32) -> Option<Arc<SubtitleSnapshot>> {
        self.loaded
            .iter()
            .find(|entry| entry.track == Some(id))
            .map(|entry| entry.file.clone())
    }

    pub(super) fn pending_identification(&self) -> bool {
        self.identifying.is_some() || self.external.is_some()
    }

    pub(super) fn awaiting_selection(&self) -> bool {
        self.working() || self.external.is_some()
    }

    pub(super) fn working(&self) -> bool {
        self.wanted.is_some() || self.identifying.is_some()
    }

    pub(super) fn poll(
        &mut self,
        player: &NativePlayer,
        revoked: bool,
    ) -> Option<(usize, Result<Arc<SubtitleSnapshot>>)> {
        const UNAVAILABLE: &str = "No se pudo activar la pista de subtítulos del torrent.";
        if revoked {
            self.identifying = None;
            let index = self.wanted?;
            self.cancel_request();
            return Some((index, Err(anyhow::anyhow!("La reproducción ha cambiado."))));
        }
        if let Some(read) = &self.read {
            let result = match read.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!(UNAVAILABLE)),
            };
            let index = read.index;
            self.read = None;
            match result {
                Ok(file) => self.loaded.push(Loaded {
                    file: Arc::new(file),
                    track: None,
                    added: false,
                }),
                Err(error) => {
                    self.wanted = None;
                    return Some((index, Err(error)));
                }
            }
        }
        if let Some(probe) = &self.identifying {
            // libVLC discovers and selects a slave asynchronously. Track IDs
            // are input-local; never infer them from a filename or add order.
            if Instant::now() < probe.next {
                return None;
            }
            let tracks = player.tracks();
            let id = tracks.subtitle_id;
            if id >= 0
                && !probe.previous.contains(&id)
                && tracks.subtitles.iter().any(|t| t.id == id)
            {
                self.loaded
                    .iter_mut()
                    .find(|e| e.file.index == probe.index)?
                    .track = Some(id);
                self.identifying = None;
            } else if probe.since.elapsed() >= Duration::from_secs(5) {
                let index = probe.index;
                self.identifying = None;
                if self.wanted == Some(index) {
                    self.wanted = None;
                    return Some((index, Err(anyhow::anyhow!(UNAVAILABLE))));
                }
            } else {
                self.identifying.as_mut()?.next = Instant::now() + Duration::from_millis(100);
                return None;
            }
        }
        // Selecting even an existing track can mask the ID of a manual
        // attachment while the decoder is still discovering it.
        if self.external.is_some() {
            return None;
        }
        let index = self.wanted?;
        let entry = self.loaded.iter_mut().find(|e| e.file.index == index)?;
        if let Some(id) = entry.track {
            self.wanted = None;
            return Some((index, player.set_subtitle(id).map(|()| entry.file.clone())));
        }
        if !entry.added {
            let tracks = player.tracks();
            let previous = tracks.subtitles.iter().map(|track| track.id).collect();
            if let Err(error) = player.add_subtitle(&entry.file.path, true) {
                self.wanted = None;
                return Some((index, Err(error)));
            }
            entry.added = true;
            self.identifying = Some(Identify {
                index,
                previous,
                since: Instant::now(),
                next: Instant::now(),
            });
            return None;
        }
        self.wanted = None;
        Some((index, Err(anyhow::anyhow!(UNAVAILABLE))))
    }
}
