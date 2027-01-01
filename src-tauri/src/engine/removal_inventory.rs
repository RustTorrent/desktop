use std::sync::{Arc, LazyLock};
use tokio::{sync::Semaphore, task::JoinError};
use tokio_util::sync::CancellationToken;

pub(super) static DISK_SCANS: LazyLock<DiskScans> = LazyLock::new(|| DiskScans::new(super::REMOVAL_SCAN_LIMIT));

pub(super) struct DiskScans {
    slots: Arc<Semaphore>,
}

impl DiskScans {
    fn new(count: usize) -> Self {
        Self { slots: Arc::new(Semaphore::new(count)) }
    }

    pub(super) async fn read<T: Send + 'static>(
        &self,
        inspect: impl FnOnce(&CancellationToken) -> T + Send + 'static,
    ) -> Result<T, JoinError> {
        let permit = self.slots.clone().acquire_owned().await.expect("inventory semaphore stays open");
        let token = CancellationToken::new();
        let _cancel_on_drop = token.clone().drop_guard();
        tokio::task::spawn_blocking(move || {
            // Closing the review cancels the walk. The OS may still be waiting
            // for a device, so only this blocking call may release its disk slot.
            let _permit = permit;
            inspect(&token)
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn closing_the_review_keeps_its_disk_slot_until_the_blocked_read_returns() {
        let scans = DiskScans::new(1);
        let (started, active) = oneshot::channel();
        let (unblock, blocked) = mpsc::channel();
        let mut first = Box::pin(scans.read(move |token| {
            started.send(token.clone()).unwrap();
            blocked.recv_timeout(Duration::from_secs(10)).unwrap();
        }));
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        let token = active.await.unwrap();
        assert!(!token.is_cancelled());
        drop(first);
        assert!(token.is_cancelled());
        assert_eq!(scans.slots.available_permits(), 0);

        let (started, mut active) = oneshot::channel();
        let mut next = Box::pin(scans.read(move |_| started.send(()).unwrap()));
        assert!(futures_util::poll!(next.as_mut()).is_pending());
        assert!(matches!(active.try_recv(), Err(oneshot::error::TryRecvError::Empty)));

        unblock.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), next).await.unwrap().unwrap();
        active.await.unwrap();
        assert_eq!(scans.slots.available_permits(), 1);
    }
}
