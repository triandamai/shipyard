//! Extensible event handler traits and built-in handlers.

use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use thiserror::Error;

use crate::event::{EventFilter, EventSeverity, WatchEvent};

#[derive(Debug, Error)]
pub enum WatcherError {
    #[error("handler error: {0}")]
    Handler(String),
    #[error("source error: {0}")]
    Source(String),
}

/// Consumer of watched Shipyard events.
///
/// Implement this trait to trigger notifications, webhooks, autoscaling,
/// audit sinks, or custom automation whenever matching events occur.
#[async_trait]
pub trait EventHandler: Send + Sync {
    fn name(&self) -> &str;

    fn filter(&self) -> EventFilter {
        EventFilter::all()
    }

    async fn handle(&self, event: &WatchEvent) -> Result<(), WatcherError>;
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type HandlerFn = dyn Fn(&WatchEvent) -> BoxFuture<'_, Result<(), WatcherError>> + Send + Sync;

/// Ergonomic closure-based [`EventHandler`].
pub struct FnHandler {
    name: String,
    filter: EventFilter,
    func: Box<HandlerFn>,
}

impl FnHandler {
    pub fn new<F, Fut>(name: impl Into<String>, filter: EventFilter, func: F) -> Self
    where
        F: Fn(&WatchEvent) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), WatcherError>> + Send + 'static,
    {
        Self {
            name: name.into(),
            filter,
            func: Box::new(move |ev| Box::pin(func(ev))),
        }
    }
}

#[async_trait]
impl EventHandler for FnHandler {
    fn name(&self) -> &str {
        &self.name
    }

    fn filter(&self) -> EventFilter {
        self.filter.clone()
    }

    async fn handle(&self, event: &WatchEvent) -> Result<(), WatcherError> {
        (self.func)(event).await
    }
}

/// Built-in structured logging handler powered by `tracing`.
pub struct TracingHandler {
    filter: EventFilter,
}

impl Default for TracingHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl TracingHandler {
    pub fn new() -> Self {
        Self {
            filter: EventFilter::all(),
        }
    }

    pub fn with_filter(filter: EventFilter) -> Self {
        Self { filter }
    }
}

#[async_trait]
impl EventHandler for TracingHandler {
    fn name(&self) -> &str {
        "tracing"
    }

    fn filter(&self) -> EventFilter {
        self.filter.clone()
    }

    async fn handle(&self, event: &WatchEvent) -> Result<(), WatcherError> {
        match event.severity {
            EventSeverity::Critical => tracing::error!(
                event_id = %event.id,
                event_type = %event.event_type,
                source = %event.source,
                org_id = ?event.scope.org_id,
                service_id = ?event.scope.service_id,
                "{}",
                event.summary
            ),
            EventSeverity::Warning => tracing::warn!(
                event_id = %event.id,
                event_type = %event.event_type,
                source = %event.source,
                org_id = ?event.scope.org_id,
                service_id = ?event.scope.service_id,
                "{}",
                event.summary
            ),
            EventSeverity::Info => tracing::info!(
                event_id = %event.id,
                event_type = %event.event_type,
                source = %event.source,
                org_id = ?event.scope.org_id,
                service_id = ?event.scope.service_id,
                "{}",
                event.summary
            ),
        }
        Ok(())
    }
}
