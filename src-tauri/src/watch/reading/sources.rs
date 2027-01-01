use std::{
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

use librqbit::PieceSources;

use crate::i18n::{tf, tr};

/// Poll a single missing read without walking the swarm on the video thread.
#[derive(Default)]
pub(super) struct Sources {
    offset: Option<u64>,
    sample: Option<PieceSources>,
    next_check: Option<Instant>,
    pending: Option<Lookup>,
}

struct Lookup {
    current: bool,
    result: Receiver<Option<PieceSources>>,
}

impl Sources {
    pub(super) fn select(&mut self, offset: Option<u64>) {
        if self.offset != offset {
            self.offset = offset;
            self.sample = None;
            self.next_check = None;
            if let Some(job) = &mut self.pending {
                job.current = false;
            }
        }
    }

    pub(super) fn poll(
        &mut self, now: Instant, offset: Option<u64>,
        lookup: impl FnOnce(u64) -> Receiver<Option<PieceSources>>,
    ) {
        self.select(offset);
        if let Some(job) = &self.pending {
            let sample = match job.result.try_recv() {
                Ok(sample) => sample,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            };
            if job.current {
                self.sample = sample;
                self.next_check = Some(now + Duration::from_secs(1));
            }
            self.pending = None;
        }
        if let Some(offset) = offset && self.next_check.is_none_or(|at| now >= at) {
            self.pending = Some(Lookup { current: true, result: lookup(offset) });
        }
    }

    pub(super) fn notice(&self) -> Option<(u64, String)> {
        let offset = self.offset?;
        let Some(sources) = self.sample.as_ref() else {
            return Some((offset, tr("Disponibilidad de la pieza sin confirmar.").to_owned()));
        };
        let label = match sources.announced {
            1 => tr("Un par anuncia esta pieza.").to_owned(),
            n if n > 1 => tf("{0} pares anuncian esta pieza.", &[&n]),
            _ if sources.connected == 0 => tr("Aún no hay pares conectados.").to_owned(),
            _ if sources.unknown > 0 => tr("Esperando información de los pares conectados.").to_owned(),
            _ => tr("Ningún par ha anunciado la pieza pendiente.").to_owned(),
        };
        Some((offset, label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_missing_piece_keeps_unknown_inventory_distinct_from_an_absent_source() {
        for (connected, announced, unknown, expected) in [
            (0, 0, 0, tr("Aún no hay pares conectados.").to_owned()),
            (2, 0, 0, tr("Ningún par ha anunciado la pieza pendiente.").to_owned()),
            (2, 0, 1, tr("Esperando información de los pares conectados.").to_owned()),
            (2, 1, 1, tr("Un par anuncia esta pieza.").to_owned()),
            (3, 2, 0, tf("{0} pares anuncian esta pieza.", &[&2])),
        ] {
            let sources = Sources {
                offset: Some(37),
                sample: Some(PieceSources { connected, announced, unknown }),
                ..Default::default()
            };
            assert_eq!(sources.notice(), Some((37, expected)));
        }
    }

    #[test]
    fn a_late_lookup_cannot_describe_a_new_seek_even_back_at_the_same_offset() {
        let now = Instant::now();
        let mut sources = Sources::default();
        let (first, response) = mpsc::channel();
        sources.poll(now, Some(16), |_| response);
        sources.poll(now, Some(32), |_| panic!("one lookup at a time"));
        first.send(Some(PieceSources { connected: 2, announced: 2, unknown: 0 })).unwrap();
        let (second, response) = mpsc::channel();
        sources.poll(now, Some(16), |offset| { assert_eq!(offset, 16); response });
        assert_eq!(sources.notice(), Some((16, tr("Disponibilidad de la pieza sin confirmar.").to_owned())));
        second.send(Some(PieceSources { connected: 1, announced: 0, unknown: 1 })).unwrap();
        sources.poll(now, Some(16), |_| panic!("sampled too early"));
        assert_eq!(sources.notice(), Some((16, tr("Esperando información de los pares conectados.").to_owned())));
        sources.poll(now + Duration::from_millis(999), Some(16), |_| panic!("sampled too early"));
        sources.poll(now + Duration::from_secs(1), None, |_| panic!("no missing read"));
        assert_eq!(sources.notice(), None);
    }
}
