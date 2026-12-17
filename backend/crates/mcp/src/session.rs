//! Lightweight MCP session store (`Mcp-Session-Id`).

use std::sync::Arc;
use std::time::Duration;

use axum::response::sse::Event;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use tokio::sync::mpsc;
use uuid::Uuid;

/// Per-session SSE outbound broker for Legacy HTTP+SSE (`2024-11-05`) clients.
#[derive(Clone, Default)]
pub struct SseBroker {
    channels: Arc<DashMap<String, mpsc::Sender<Event>>>,
}

impl SseBroker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new SSE session channel with buffer capacity 64.
    pub fn register(&self, session_id: String) -> mpsc::Receiver<Event> {
        let (tx, rx) = mpsc::channel(64);
        self.channels.insert(session_id, tx);
        rx
    }

    pub fn contains(&self, session_id: &str) -> bool {
        self.channels.contains_key(session_id)
    }

    /// Forward an SSE event to `session_id`, cloning the sender before `.await`
    /// so no `DashMap` lock is held across suspension points.
    pub async fn send(&self, session_id: &str, event: Event) -> bool {
        let tx = self.channels.get(session_id).map(|entry| entry.clone());
        let Some(tx) = tx else {
            return false;
        };
        tx.send(event).await.is_ok()
    }

    pub fn remove(&self, session_id: &str) {
        self.channels.remove(session_id);
    }

    pub fn len(&self) -> usize {
        self.channels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub created_at: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub protocol_version: String,
}

#[derive(Debug, Clone, Default)]
pub struct SessionStore {
    sessions: Arc<DashMap<String, SessionEntry>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&self, protocol_version: impl Into<String>) -> String {
        let id = Uuid::now_v7().to_string();
        let now = Utc::now();
        self.sessions.insert(
            id.clone(),
            SessionEntry {
                created_at: now,
                last_seen: now,
                protocol_version: protocol_version.into(),
            },
        );
        id
    }

    pub fn touch(&self, id: &str) -> bool {
        if let Some(mut entry) = self.sessions.get_mut(id) {
            entry.last_seen = Utc::now();
            true
        } else {
            false
        }
    }

    pub fn get_protocol_version(&self, id: &str) -> Option<String> {
        self.sessions.get(id).map(|e| e.protocol_version.clone())
    }

    pub fn remove(&self, id: &str) -> bool {
        self.sessions.remove(id).is_some()
    }

    pub fn prune_expired(&self, max_age: Duration) {
        let cutoff = Utc::now()
            - chrono::Duration::from_std(max_age).unwrap_or_else(|_| chrono::Duration::hours(24));
        self.sessions.retain(|_, v| v.last_seen >= cutoff);
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}
