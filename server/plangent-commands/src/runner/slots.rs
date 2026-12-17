//! In-memory FIFO queue for heavy command slots.
//!
//! Heavy commands wait for a slot up to the per-request limit (`0` selects the
//! automatic `max(2, cores / 4)` value); light commands bypass the queue.
//! Waiting respects optional queue timeouts and cancellation tokens, and a
//! lease always releases its slot when dropped.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;

use crate::models::{CommandCancellation, SlotEntry, SlotStatus};

/// Automatic heavy slot limit for the current machine: `max(2, cores / 4)`.
pub fn auto_slot_limit() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1);
    std::cmp::max(2, cores / 4)
}

/// Resolves a configured slot limit; `0` means automatic.
pub fn resolve_slot_limit(slot_limit: usize) -> usize {
    if slot_limit == 0 {
        auto_slot_limit()
    } else {
        slot_limit
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Failure to obtain a heavy slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotWaitError {
    /// The queue timeout expired before a slot was granted.
    QueueTimeout {
        /// Milliseconds spent waiting for a slot.
        waited_ms: u64,
    },
    /// The cancellation token fired before or while waiting.
    Cancelled,
}

struct Holder {
    id: u64,
    owner: String,
    command: String,
    since_ms: u64,
}

struct Waiter {
    id: u64,
    owner: String,
    command: String,
    since_ms: u64,
    sender: oneshot::Sender<SlotLease>,
}

struct SlotState {
    limit: usize,
    holders: Vec<Holder>,
    waiters: VecDeque<Waiter>,
    next_id: u64,
}

/// Shared queue of heavy command slots.
pub struct SlotQueue {
    state: Mutex<SlotState>,
}

impl SlotQueue {
    /// Creates an empty queue with the automatic default limit.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SlotState {
                limit: auto_slot_limit(),
                holders: Vec::new(),
                waiters: VecDeque::new(),
                next_id: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Acquires a heavy slot in FIFO order.
    pub async fn acquire(
        self: &Arc<Self>,
        owner: &str,
        command: &str,
        slot_limit: usize,
        queue_timeout_ms: Option<u64>,
        cancel: &dyn CommandCancellation,
    ) -> Result<SlotLease, SlotWaitError> {
        if cancel.is_cancelled() {
            return Err(SlotWaitError::Cancelled);
        }
        let since_ms = now_ms();
        let (sender, mut receiver) = oneshot::channel();
        let waiter_id;
        {
            let mut state = self.lock();
            state.limit = resolve_slot_limit(slot_limit);
            waiter_id = state.next_id;
            state.next_id += 1;
            state.waiters.push_back(Waiter {
                id: waiter_id,
                owner: owner.to_string(),
                command: command.to_string(),
                since_ms,
                sender,
            });
            drain(self, &mut state);
        }

        let mut presence = WaiterPresence {
            queue: Arc::clone(self),
            waiter_id,
            active: true,
        };
        let timeout_future = async {
            match queue_timeout_ms.filter(|value| *value > 0) {
                Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(timeout_future);
        let cancel_future = cancel.cancelled();
        tokio::pin!(cancel_future);

        enum WaitOutcome {
            Granted(Result<SlotLease, oneshot::error::RecvError>),
            Timeout,
            Cancelled,
        }

        let outcome = tokio::select! {
            result = &mut receiver => WaitOutcome::Granted(result),
            _ = &mut timeout_future => WaitOutcome::Timeout,
            _ = &mut cancel_future => WaitOutcome::Cancelled,
        };

        match outcome {
            WaitOutcome::Granted(Ok(lease)) => {
                presence.active = false;
                if cancel.is_cancelled() {
                    lease.release();
                    return Err(SlotWaitError::Cancelled);
                }
                Ok(lease)
            }
            WaitOutcome::Granted(Err(_)) => {
                presence.active = false;
                Err(SlotWaitError::Cancelled)
            }
            WaitOutcome::Timeout => {
                let waited_ms = now_ms().saturating_sub(since_ms);
                cleanup_waiter(self, waiter_id, &mut receiver, &mut presence);
                Err(SlotWaitError::QueueTimeout { waited_ms })
            }
            WaitOutcome::Cancelled => {
                cleanup_waiter(self, waiter_id, &mut receiver, &mut presence);
                Err(SlotWaitError::Cancelled)
            }
        }
    }

    /// Snapshot of running and waiting entries for the given slot limit.
    pub fn status(&self, slot_limit: usize) -> SlotStatus {
        let state = self.lock();
        SlotStatus {
            limit: resolve_slot_limit(slot_limit),
            running: state
                .holders
                .iter()
                .map(|holder| SlotEntry {
                    owner: holder.owner.clone(),
                    command: holder.command.clone(),
                    since_ms: holder.since_ms,
                })
                .collect(),
            waiting: state
                .waiters
                .iter()
                .map(|waiter| SlotEntry {
                    owner: waiter.owner.clone(),
                    command: waiter.command.clone(),
                    since_ms: waiter.since_ms,
                })
                .collect(),
        }
    }
}

impl Default for SlotQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII lease of one heavy slot; dropping it releases the slot.
pub struct SlotLease {
    queue: Arc<SlotQueue>,
    holder_id: u64,
    waited_ms: u64,
    released: bool,
}

impl std::fmt::Debug for SlotLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SlotLease")
            .field("holder_id", &self.holder_id)
            .field("waited_ms", &self.waited_ms)
            .field("released", &self.released)
            .finish()
    }
}

impl SlotLease {
    /// Milliseconds spent waiting in the queue before the slot was granted.
    pub fn waited_ms(&self) -> u64 {
        self.waited_ms
    }

    /// Releases the slot immediately; releasing again is a no-op.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut state = self.queue.lock();
        if let Some(position) = state
            .holders
            .iter()
            .position(|holder| holder.id == self.holder_id)
        {
            state.holders.remove(position);
        }
        drain(&self.queue, &mut state);
    }
}

impl Drop for SlotLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

struct WaiterPresence {
    queue: Arc<SlotQueue>,
    waiter_id: u64,
    active: bool,
}

impl Drop for WaiterPresence {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut state = self.queue.lock();
        if let Some(position) = state
            .waiters
            .iter()
            .position(|waiter| waiter.id == self.waiter_id)
        {
            state.waiters.remove(position);
        }
    }
}

fn cleanup_waiter(
    queue: &Arc<SlotQueue>,
    waiter_id: u64,
    receiver: &mut oneshot::Receiver<SlotLease>,
    presence: &mut WaiterPresence,
) {
    presence.active = false;
    {
        let mut state = queue.lock();
        if let Some(position) = state
            .waiters
            .iter()
            .position(|waiter| waiter.id == waiter_id)
        {
            state.waiters.remove(position);
            return;
        }
    }
    if let Ok(lease) = receiver.try_recv() {
        lease.release();
    }
}

fn drain(queue: &Arc<SlotQueue>, state: &mut SlotState) {
    while state.holders.len() < state.limit {
        let Some(waiter) = state.waiters.pop_front() else {
            break;
        };
        let now = now_ms();
        let holder_id = waiter.id;
        state.holders.push(Holder {
            id: holder_id,
            owner: waiter.owner,
            command: waiter.command,
            since_ms: now,
        });
        let lease = SlotLease {
            queue: Arc::clone(queue),
            holder_id,
            waited_ms: now.saturating_sub(waiter.since_ms),
            released: false,
        };
        if waiter.sender.send(lease).is_err() {
            if let Some(position) = state
                .holders
                .iter()
                .position(|holder| holder.id == holder_id)
            {
                state.holders.remove(position);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use tokio::sync::watch;

    struct NeverCancelled;

    impl CommandCancellation for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }

        fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(std::future::pending())
        }
    }

    struct TestCancellation {
        sender: watch::Sender<bool>,
    }

    impl TestCancellation {
        fn new() -> Self {
            let (sender, _) = watch::channel(false);
            Self { sender }
        }

        fn cancel(&self) {
            self.sender.send_replace(true);
        }
    }

    impl CommandCancellation for TestCancellation {
        fn is_cancelled(&self) -> bool {
            *self.sender.borrow()
        }

        fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            let mut receiver = self.sender.subscribe();
            Box::pin(async move {
                let _ = receiver.wait_for(|value| *value).await;
            })
        }
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        for _ in 0..500 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition was not met in time");
    }

    #[test]
    fn automatic_limit_is_at_least_two() {
        assert!(auto_slot_limit() >= 2);
        assert_eq!(resolve_slot_limit(0), auto_slot_limit());
        assert_eq!(resolve_slot_limit(3), 3);
    }

    #[tokio::test]
    async fn commands_beyond_limit_wait_in_fifo_order() {
        let queue = Arc::new(SlotQueue::new());
        let cancel = NeverCancelled;
        let first = queue
            .acquire("a", "one", 1, None, &cancel)
            .await
            .expect("first slot");
        assert_eq!(first.waited_ms(), 0);

        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let second = tokio::spawn({
            let queue = Arc::clone(&queue);
            let order = Arc::clone(&order);
            async move {
                let lease = queue.acquire("b", "two", 1, None, &NeverCancelled).await;
                order.lock().unwrap().push("two".to_string());
                lease
            }
        });
        let third = tokio::spawn({
            let queue = Arc::clone(&queue);
            let order = Arc::clone(&order);
            async move {
                let lease = queue.acquire("c", "three", 1, None, &NeverCancelled).await;
                order.lock().unwrap().push("three".to_string());
                lease
            }
        });

        wait_until(|| queue.status(1).waiting.len() == 2).await;
        let status = queue.status(1);
        assert_eq!(
            status
                .waiting
                .iter()
                .map(|entry| entry.command.as_str())
                .collect::<Vec<_>>(),
            vec!["two", "three"]
        );
        assert_eq!(status.running.len(), 1);

        first.release();
        let second_lease = second.await.unwrap().expect("second slot");
        assert_eq!(*order.lock().unwrap(), vec!["two"]);
        assert_eq!(queue.status(1).running.len(), 1);
        second_lease.release();

        let third_lease = third.await.unwrap().expect("third slot");
        assert_eq!(*order.lock().unwrap(), vec!["two", "three"]);
        third_lease.release();
        assert!(queue.status(1).running.is_empty());
        assert!(queue.status(1).waiting.is_empty());
    }

    #[tokio::test]
    async fn raising_the_limit_lets_waiters_in_and_keeps_fifo() {
        let queue = Arc::new(SlotQueue::new());
        let cancel = NeverCancelled;
        let first = queue.acquire("a", "one", 1, None, &cancel).await.unwrap();
        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let second = tokio::spawn({
            let queue = Arc::clone(&queue);
            let order = Arc::clone(&order);
            async move {
                let lease = queue.acquire("b", "two", 1, None, &NeverCancelled).await;
                order.lock().unwrap().push("two".to_string());
                lease
            }
        });
        wait_until(|| queue.status(1).waiting.len() == 1).await;
        let third = tokio::spawn({
            let queue = Arc::clone(&queue);
            let order = Arc::clone(&order);
            async move {
                let lease = queue.acquire("c", "three", 2, None, &NeverCancelled).await;
                order.lock().unwrap().push("three".to_string());
                lease
            }
        });
        let second_lease = second.await.unwrap().unwrap();
        wait_until(|| queue.status(2).waiting.len() == 1).await;
        let status = queue.status(2);
        assert_eq!(status.limit, 2);
        assert_eq!(status.running.len(), 2);
        assert_eq!(status.waiting[0].command, "three");

        first.release();
        second_lease.release();
        let third_lease = third.await.unwrap().unwrap();
        assert_eq!(*order.lock().unwrap(), vec!["two", "three"]);
        third_lease.release();
        assert!(queue.status(2).running.is_empty());
    }

    #[tokio::test]
    async fn waiting_stops_on_timeout_and_cancellation_without_taking_a_slot() {
        let queue = Arc::new(SlotQueue::new());
        let held = queue
            .acquire("a", "held", 1, None, &NeverCancelled)
            .await
            .unwrap();

        let timeout = queue
            .acquire("b", "late", 1, Some(20), &NeverCancelled)
            .await
            .unwrap_err();
        assert!(matches!(timeout, SlotWaitError::QueueTimeout { .. }));
        assert!(queue.status(1).waiting.is_empty());

        let cancellation = Arc::new(TestCancellation::new());
        let cancelled = tokio::spawn({
            let queue = Arc::clone(&queue);
            let cancellation = Arc::clone(&cancellation);
            async move {
                queue
                    .acquire("c", "aborted", 1, None, cancellation.as_ref())
                    .await
            }
        });
        wait_until(|| queue.status(1).waiting.len() == 1).await;
        cancellation.cancel();
        assert!(matches!(
            cancelled.await.unwrap(),
            Err(SlotWaitError::Cancelled)
        ));
        assert!(queue.status(1).waiting.is_empty());
        assert_eq!(queue.status(1).running.len(), 1);

        held.release();
        let free = queue
            .acquire("d", "free", 1, None, &NeverCancelled)
            .await
            .unwrap();
        assert_eq!(free.waited_ms(), 0);
        free.release();

        let already_cancelled = TestCancellation::new();
        already_cancelled.cancel();
        assert!(matches!(
            queue
                .acquire("e", "never", 1, None, &already_cancelled)
                .await,
            Err(SlotWaitError::Cancelled)
        ));
    }

    #[test]
    fn dropping_a_waiter_future_removes_it_from_queue() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let queue = Arc::new(SlotQueue::new());
            let held = queue
                .acquire("a", "held", 1, None, &NeverCancelled)
                .await
                .unwrap();
            let mut waiting = Box::pin(queue.acquire("b", "dropped", 1, None, &NeverCancelled));
            let _ = tokio::select! {
                result = &mut waiting => Some(result),
                _ = tokio::time::sleep(Duration::from_millis(20)) => None,
            };
            drop(waiting);
            assert!(queue.status(1).waiting.is_empty());
            held.release();
        });
    }
}
