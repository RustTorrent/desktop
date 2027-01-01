use super::{Confirmation, Context, Desktop, RemovalPreview, egui};
use crate::engine::REMOVAL_SCAN_LIMIT;
use futures_util::{StreamExt, stream};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use tokio::sync::mpsc;

type Entry = Result<RemovalPreview, String>;
type Update = (usize, Entry);

pub(super) struct Inventory {
    receiver: Option<mpsc::UnboundedReceiver<Update>>,
    entries: Vec<Option<Entry>>,
    completed: usize,
    totals: Option<(usize, u64)>,
    repaint_pending: Arc<AtomicBool>,
}

impl Inventory {
    pub(super) fn start(ctx: &Context, desktop: &Arc<Desktop>, confirmation: Arc<Confirmation>) -> Self {
        let count = confirmation.targets.len();
        let (sender, inventory) = Self::channel(count);
        let repaint_pending = inventory.repaint_pending.clone();
        let worker = desktop.clone();
        let ctx = ctx.clone();
        desktop.runtime.spawn(async move {
            scan(
                count, sender,
                |index| {
                    let target = &confirmation.targets[index].target;
                    let engine = &worker.engine;
                    async move { engine.removal_preview_confirmed(target).await.map_err(crate::message) }
                },
                || {
                    if !repaint_pending.swap(true, Ordering::AcqRel) {
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                },
            ).await;
        });
        inventory
    }

    pub(super) fn channel(count: usize) -> (mpsc::UnboundedSender<Update>, Self) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (sender, Self {
            receiver: Some(receiver),
            entries: vec![None; count],
            completed: 0,
            totals: Some((0, 0)),
            repaint_pending: Default::default(),
        })
    }

    pub(super) fn completed(&self) -> usize { self.completed }

    pub(super) fn is_loading(&self) -> bool { self.completed < self.entries.len() }

    pub(super) fn has_unavailable(&self) -> bool { self.totals.is_none() }

    pub(super) fn get(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index)?.as_ref()
    }

    pub(super) fn totals(&self) -> Option<(usize, u64)> {
        if self.is_loading() { None } else { self.totals }
    }

    pub(super) fn take_confirmed(&mut self) -> Option<Vec<RemovalPreview>> {
        if self.totals()?.0 == 0 { return None; }
        self.totals = None;
        std::mem::take(&mut self.entries).into_iter().map(|entry| entry?.ok()).collect()
    }

    pub(super) fn poll(&mut self) {
        let Some(mut receiver) = self.receiver.take() else { return };
        // A result after this drain starts can wake the next frame. Older
        // results in the same burst share the repaint the worker already sent.
        self.repaint_pending.store(false, Ordering::Release);
        while self.is_loading() {
            match receiver.try_recv() {
                Ok((index, entry)) => {
                    let Some(slot) = self.entries.get_mut(index) else { continue };
                    if slot.is_some() { continue; }
                    self.totals = self.totals.and_then(|(count, bytes)| {
                        let preview = entry.as_ref().ok()?;
                        if preview.unavailable.is_some() { return None; }
                        Some((count.checked_add(preview.file_count?)?, bytes.checked_add(preview.file_bytes?)?))
                    });
                    *slot = Some(entry);
                    self.completed += 1;
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    self.receiver = Some(receiver);
                    return;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    for slot in &mut self.entries {
                        slot.get_or_insert_with(|| Err("No se pudo calcular el inventario de archivos.".into()));
                    }
                    self.completed = self.entries.len();
                    self.totals = None;
                }
            }
        }
    }
}

async fn scan<F: Future<Output = Entry>>(
    count: usize,
    sender: mpsc::UnboundedSender<Update>,
    inspect: impl Fn(usize) -> F,
    repaint: impl Fn(),
) {
    let inspect = &inspect;
    let mut running = stream::iter(0..count).map(|index| async move {
        (index, inspect(index).await)
    }).buffer_unordered(REMOVAL_SCAN_LIMIT);

    loop {
        tokio::select! {
            biased;
            _ = sender.closed() => return,
            result = running.next() => {
                let Some(update) = result else { return };
                if sender.send(update).is_err() { return; }
                repaint();
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, path::PathBuf, sync::mpsc as channel};
    use tokio::sync::oneshot;

    fn preview(index: usize, bytes: u64) -> Entry {
        Ok(RemovalPreview::for_display(
            format!("{index:040x}"), PathBuf::from(format!("folder-{index}")), 1, bytes,
        ))
    }

    fn gated(index: usize, started: &channel::Sender<(usize, oneshot::Sender<u64>)>) -> impl Future<Output = Entry> + use<> {
        let (tx, rx) = oneshot::channel();
        started.send((index, tx)).unwrap();
        async move { preview(index, rx.await.unwrap()) }
    }

    #[tokio::test]
    async fn slower_transfers_keep_their_position_and_only_a_complete_group_can_delete() {
        let (tx, mut inventory) = Inventory::channel(5);
        let (started, handles) = channel::channel();
        let paints = Cell::new(0);
        let work = scan(5, tx, |index| gated(index, &started), || paints.set(paints.get() + 1));
        tokio::pin!(work);
        assert!(futures_util::poll!(work.as_mut()).is_pending());
        let mut gates: std::collections::BTreeMap<_, _> = handles.try_iter().collect();
        assert_eq!(gates.keys().copied().collect::<Vec<_>>(), [0, 1, 2]);
        gates.remove(&2).unwrap().send(20).unwrap();
        assert!(futures_util::poll!(work.as_mut()).is_pending());
        inventory.poll();
        assert_eq!(inventory.completed(), 1);
        assert!(!inventory.has_unavailable());
        assert!(inventory.get(0).is_none());
        assert_eq!(inventory.get(2).unwrap().as_ref().unwrap().file_bytes, Some(20));
        assert!(inventory.totals().is_none() && inventory.take_confirmed().is_none());
        gates.extend(handles.try_iter());
        assert_eq!(gates.keys().copied().collect::<Vec<_>>(), [0, 1, 3]);
        for index in [3, 4, 1, 0] {
            gates.remove(&index).unwrap().send(10 * index as u64).unwrap();
            let state = futures_util::poll!(work.as_mut());
            assert_eq!(state.is_ready(), index == 0);
            gates.extend(handles.try_iter());
        }
        inventory.poll();
        assert_eq!((inventory.completed(), paints.get()), (5, 5));
        assert_eq!(inventory.totals(), Some((5, 100)));
        let hashes: Vec<_> = inventory.take_confirmed().unwrap().into_iter().map(|p| p.info_hash).collect();
        assert_eq!(hashes, (0..5).map(|i| format!("{i:040x}")).collect::<Vec<_>>());
        assert!(inventory.take_confirmed().is_none());
    }

    #[tokio::test]
    async fn closing_a_dialog_drops_active_scans_without_starting_the_next_files() {
        let (tx, first) = Inventory::channel(12);
        let (started, handles) = channel::channel();
        let first_scan = scan(12, tx, |index| gated(index, &started), || panic!("closed dialog received a result"));
        tokio::pin!(first_scan);
        assert!(futures_util::poll!(first_scan.as_mut()).is_pending());
        let holds: Vec<_> = handles.try_iter().collect();
        assert_eq!(holds.len(), REMOVAL_SCAN_LIMIT);
        drop(first);
        assert!(futures_util::poll!(first_scan.as_mut()).is_ready());
        assert!(holds.iter().all(|(_, reply)| reply.is_closed()));
        assert!(handles.try_recv().is_err());
    }

    #[test]
    fn closed_or_failed_scans_preserve_good_rows_and_withhold_delete() {
        let (tx, mut inventory) = Inventory::channel(5);
        let send = |index, result| assert!(tx.send((index, result)).is_ok());
        send(1, preview(1, 10));
        send(1, preview(0, 999));
        send(40, preview(40, 999));
        send(3, Err("error de lectura".into()));
        send(4, Ok(RemovalPreview::from_inventory("4".into(), PathBuf::from("4"), Err(anyhow::anyhow!("unavailable")))));
        inventory.poll();
        assert_eq!(inventory.completed(), 3);
        assert!(inventory.has_unavailable());
        assert!(inventory.take_confirmed().is_none());
        drop(tx);
        inventory.poll();
        assert_eq!(inventory.completed(), 5);
        assert!(!inventory.is_loading());
        assert!(inventory.get(0).unwrap().is_err() && inventory.get(2).unwrap().is_err());
        assert_eq!(inventory.get(1).unwrap().as_ref().unwrap().file_bytes, Some(10));
        assert_eq!(inventory.get(3).unwrap().as_ref().err().unwrap(), "error de lectura");
        assert_eq!(inventory.get(4).unwrap().as_ref().unwrap().unavailable.as_deref(), Some("unavailable"));
        assert!(inventory.totals().is_none() && inventory.take_confirmed().is_none());
    }

    #[test]
    fn empty_folders_unavailable_files_and_overflow_never_enable_group_deletion() {
        let empty = || Ok(RemovalPreview::from_inventory("empty".into(), PathBuf::from("empty"), Ok(vec![None])));
        let unreadable = || Ok(RemovalPreview::from_inventory(
            "unreadable".into(), PathBuf::from("unreadable"), Err(anyhow::anyhow!("failed")),
        ));
        for (first, second, totals) in [
            (empty(), empty(), Some((0, 0))),
            (preview(0, 1), unreadable(), None),
            (preview(0, u64::MAX), preview(1, 1), None),
        ] {
            let (sender, mut inventory) = Inventory::channel(2);
            assert!(sender.send((1, second)).is_ok());
            assert!(sender.send((0, first)).is_ok());
            inventory.poll();
            assert_eq!(inventory.totals(), totals);
            assert!(inventory.take_confirmed().is_none());
        }
    }
}
