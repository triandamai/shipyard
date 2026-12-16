//! In-memory broadcast bus and bounded recent-event ring buffer.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use dashmap::DashMap;
use tokio::sync::{broadcast, RwLock};

use crate::event::{EventFilter, WatchEvent};

pub const DEFAULT_BUS_CAPACITY: usize = 1024;
pub const DEFAULT_HISTORY_LIMIT: usize = 500;

struct Inner {
    tx: broadcast::Sender<WatchEvent>,
    history: RwLock<VecDeque<WatchEvent>>,
    history_limit: usize,
    total_published: AtomicU64,
    type_counts: DashMap<String, u64>,
}

/// Thread-safe event bus with pub/sub fan-out and bounded recent-event history.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Inner>,
}

impl EventBus {
    pub fn new(capacity: usize, history_limit: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(16));
        Self {
            inner: Arc::new(Inner {
                tx,
                history: RwLock::new(VecDeque::with_capacity(history_limit)),
                history_limit,
                total_published: AtomicU64::new(0),
                type_counts: DashMap::new(),
            }),
        }
    }

    pub fn publish(&self, event: WatchEvent) -> WatchEvent {
        self.inner.total_published.fetch_add(1, Ordering::Relaxed);
        *self
            .inner
            .type_counts
            .entry(event.event_type.clone())
            .or_insert(0) += 1;

        if self.inner.history_limit > 0 {
            if let Ok(mut guard) = self.inner.history.try_write() {
                if guard.len() >= self.inner.history_limit {
                    guard.pop_front();
                }
                guard.push_back(event.clone());
            } else {
                // Fall back to blocking write inside async task if contended.
                let inner = Arc::clone(&self.inner);
                let ev = event.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let mut guard = inner.history.write().await;
                        if guard.len() >= inner.history_limit {
                            guard.pop_front();
                        }
                        guard.push_back(ev);
                    });
                }
            }
        }

        let _ = self.inner.tx.send(event.clone());
        event
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WatchEvent> {
        self.inner.tx.subscribe()
    }

    /// Return matching recent events ordered newest-first, capped at `limit`.
    pub async fn recent(&self, filter: &EventFilter, limit: usize) -> Vec<WatchEvent> {
        let guard = self.inner.history.read().await;
        guard
            .iter()
            .rev()
            .filter(|e| filter.matches(e))
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn total_published(&self) -> u64 {
        self.inner.total_published.load(Ordering::Relaxed)
    }

    pub fn event_type_counts(&self) -> Vec<(String, u64)> {
        let mut counts: Vec<(String, u64)> = self
            .inner
            .type_counts
            .iter()
            .map(|r| (r.key().clone(), *r.value()))
            .collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        counts
    }
}
