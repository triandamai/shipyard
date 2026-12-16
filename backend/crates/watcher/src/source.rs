//! Trait implemented by long-running event producers attached to [`crate::Watcher`].

use async_trait::async_trait;
use tokio::sync::watch;

use crate::bus::EventBus;

/// Producer of [`crate::WatchEvent`]s from databases, Docker daemons, metrics, or external feeds.
#[async_trait]
pub trait EventSource: Send + Sync {
    fn name(&self) -> &str;

    /// Stream events into `bus` until `shutdown` switches to `true`.
    async fn run(self: Box<Self>, bus: EventBus, shutdown: watch::Receiver<bool>);
}
