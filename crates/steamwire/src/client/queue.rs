//! The queue behind [`Events`](super::Events), GC subscriptions and
//! [`ReconnectingClient`](super::ReconnectingClient): unbounded by default;
//! with a capacity, items past it are dropped (the newest, as `Cs2`'s
//! events) unless they must be kept, and the receiver learns how many were
//! lost, at the place they were lost, as [`Item::Lagged`]. Sending never
//! blocks, so the reader task never waits for a slow consumer.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

/// What the receiver gets.
#[derive(Debug)]
pub(crate) enum Item<T> {
    Value(T),
    /// This many items were dropped here.
    Lagged(u64),
}

#[derive(Debug)]
struct State<T> {
    items: VecDeque<Item<T>>,
    /// Dropped since the last `Lagged`, which goes in when there is room again.
    dropped: u64,
    sender_gone: bool,
    receiver_gone: bool,
}

#[derive(Debug)]
struct Shared<T> {
    state: Mutex<State<T>>,
    notify: Notify,
    capacity: Option<usize>,
}

/// A queue for up to `capacity` items (`None`: unbounded).
pub(crate) fn queue<T>(capacity: Option<usize>) -> (QueueSender<T>, QueueReceiver<T>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State { items: VecDeque::new(), dropped: 0, sender_gone: false, receiver_gone: false }),
        notify: Notify::new(),
        capacity: capacity.map(|c| c.max(1)),
    });
    (QueueSender(shared.clone()), QueueReceiver(shared))
}

#[derive(Debug)]
pub(crate) struct QueueSender<T>(Arc<Shared<T>>);

impl<T> QueueSender<T> {
    /// Queues `value`, or drops it if the queue is full and it needn't be
    /// `kept`. Returns false once the receiver is gone.
    pub(crate) fn send(&self, value: T, keep: bool) -> bool {
        let mut state = self.0.state.lock().unwrap();
        if state.receiver_gone {
            return false;
        }
        let full = self.0.capacity.is_some_and(|capacity| state.items.len() >= capacity);
        if full && !keep {
            if state.dropped == 0 {
                tracing::debug!(capacity = self.0.capacity, "events aren't read in time: dropping them");
            }
            state.dropped += 1;
            return true;
        }
        if state.dropped > 0 {
            let lagged = std::mem::take(&mut state.dropped);
            tracing::warn!(target: super::METRICS, metric = "events_dropped", lagged, capacity = self.0.capacity);
            state.items.push_back(Item::Lagged(lagged));
        }
        state.items.push_back(Item::Value(value));
        drop(state);
        self.0.notify.notify_one();
        true
    }
}

impl<T> Drop for QueueSender<T> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().sender_gone = true;
        self.0.notify.notify_one();
    }
}

#[derive(Debug)]
pub(crate) struct QueueReceiver<T>(Arc<Shared<T>>);

impl<T> QueueReceiver<T> {
    /// The next item, waiting for one; `None` once the sender is gone and
    /// everything was read. Cancel-safe.
    pub(crate) async fn recv(&mut self) -> Option<Item<T>> {
        let shared = self.0.clone();
        loop {
            let notified = shared.notify.notified();
            tokio::pin!(notified);
            // registered before looking, so that a send in between wakes it
            notified.as_mut().enable();
            match self.try_recv() {
                Some(item) => return item,
                None => notified.await,
            }
        }
    }

    /// `None` if nothing waits, `Some(None)` once the sender is gone and
    /// everything was read.
    pub(crate) fn try_recv(&self) -> Option<Option<Item<T>>> {
        let mut state = self.0.state.lock().unwrap();
        if let Some(item) = state.items.pop_front() {
            // a burst doesn't keep its memory
            if state.items.is_empty() && state.items.capacity() > 1024 {
                state.items.shrink_to_fit();
            }
            return Some(Some(item));
        }
        if state.dropped > 0 {
            // dropped after everything read
            return Some(Some(Item::Lagged(std::mem::take(&mut state.dropped))));
        }
        state.sender_gone.then_some(None)
    }

    /// The items waiting (a `Lagged` counts as one).
    pub(crate) fn len(&self) -> usize {
        let state = self.0.state.lock().unwrap();
        state.items.len() + usize::from(state.dropped > 0)
    }
}

impl<T> Drop for QueueReceiver<T> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        state.receiver_gone = true;
        state.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rx: &mut QueueReceiver<u32>) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().flatten())
            .map(|item| match item {
                Item::Value(v) => v.to_string(),
                Item::Lagged(n) => format!("lagged {n}"),
            })
            .collect()
    }

    #[test]
    fn unbounded_keeps_everything() {
        let (tx, mut rx) = queue(None);
        for i in 0..5000 {
            assert!(tx.send(i, false));
        }
        assert_eq!(rx.len(), 5000);
        assert_eq!(drain(&mut rx).len(), 5000);
    }

    #[test]
    fn drops_the_newest_past_capacity_and_says_where() {
        let (tx, mut rx) = queue(Some(2));
        for i in 1..=5 {
            tx.send(i, false);
        }
        // kept past capacity, after the lag
        tx.send(6, true);
        assert_eq!(rx.len(), 4);
        assert_eq!(drain(&mut rx), ["1", "2", "lagged 3", "6"]);
        tx.send(7, false);
        tx.send(8, false);
        tx.send(9, false);
        assert_eq!(drain(&mut rx), ["7", "8", "lagged 1"]);
    }

    #[tokio::test]
    async fn ends_once_read_after_the_sender_is_gone() {
        let (tx, mut rx) = queue(Some(1));
        tx.send(1, false);
        tx.send(2, false);
        drop(tx);
        assert!(matches!(rx.recv().await, Some(Item::Value(1))));
        assert!(matches!(rx.recv().await, Some(Item::Lagged(1))));
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn wakes_a_waiting_receiver_and_is_cancel_safe() {
        let (tx, mut rx) = queue::<u32>(None);
        // a recv cancelled while waiting loses nothing
        assert!(tokio::time::timeout(std::time::Duration::from_millis(10), rx.recv()).await.is_err());
        let waiting = tokio::spawn(async move { rx.recv().await.map(|i| matches!(i, Item::Value(3))) });
        tokio::task::yield_now().await;
        tx.send(3, false);
        assert_eq!(waiting.await.unwrap(), Some(true));
    }

    #[test]
    fn the_sender_learns_the_receiver_is_gone() {
        let (tx, rx) = queue(None);
        drop(rx);
        assert!(!tx.send(1, true));
    }
}
