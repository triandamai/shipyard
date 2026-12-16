//! Extensible unified event watcher for Shipyard.
//!
//! [`Watcher`] ingests events from built-in [`EventSource`]s (`platform_events`,
//! `docker_events`) as well as direct telemetry ([`SpikeDetector`]) and manual
//! emissions, routes them through an in-memory [`EventBus`], and fans them out
//! to registered [`EventHandler`]s matching each handler's [`EventFilter`].

pub mod bus;
pub mod event;
pub mod handler;
pub mod source;
pub mod sources;
pub mod spike;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tokio::sync::{broadcast, watch, Mutex};

pub use bus::{EventBus, DEFAULT_BUS_CAPACITY, DEFAULT_HISTORY_LIMIT};
pub use event::{
    infer_category_and_severity, pattern_matches, EventCategory, EventFilter, EventScope,
    EventSeverity, WatchEvent,
};
pub use handler::{EventHandler, FnHandler, TracingHandler, WatcherError};
pub use source::EventSource;
pub use sources::{DockerEventsSource, PlatformEventsSource};
pub use spike::{MetricSample, SpikeDetector, SpikeThresholds};

#[derive(Debug, Clone, Serialize)]
pub struct EventTypeCount {
    pub event_type: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WatcherStatus {
    pub running: bool,
    pub total_published: u64,
    pub sources: Vec<String>,
    pub handlers: Vec<String>,
    pub event_type_counts: Vec<EventTypeCount>,
}

/// Fluent builder for constructing a configured [`Watcher`].
pub struct WatcherBuilder {
    bus_capacity: usize,
    history_limit: usize,
    thresholds: SpikeThresholds,
    sources: Vec<Box<dyn EventSource>>,
    handlers: Vec<Arc<dyn EventHandler>>,
}

impl Default for WatcherBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl WatcherBuilder {
    pub fn new() -> Self {
        Self {
            bus_capacity: DEFAULT_BUS_CAPACITY,
            history_limit: DEFAULT_HISTORY_LIMIT,
            thresholds: SpikeThresholds::default(),
            sources: Vec::new(),
            handlers: Vec::new(),
        }
    }

    pub fn with_bus_capacity(mut self, capacity: usize) -> Self {
        self.bus_capacity = capacity;
        self
    }

    pub fn with_history_limit(mut self, history_limit: usize) -> Self {
        self.history_limit = history_limit;
        self
    }

    pub fn with_thresholds(mut self, thresholds: SpikeThresholds) -> Self {
        self.thresholds = thresholds;
        self
    }

    pub fn with_source<S: EventSource + 'static>(mut self, source: S) -> Self {
        self.sources.push(Box::new(source));
        self
    }

    pub fn with_handler<H: EventHandler + 'static>(mut self, handler: H) -> Self {
        self.handlers.push(Arc::new(handler));
        self
    }

    pub fn build(self) -> Watcher {
        let (shutdown_tx, _) = watch::channel(false);
        let source_names = self.sources.iter().map(|s| s.name().to_string()).collect();
        let handler_names = self.handlers.iter().map(|h| h.name().to_string()).collect();
        Watcher {
            bus: EventBus::new(self.bus_capacity, self.history_limit),
            spike_detector: Arc::new(SpikeDetector::new(self.thresholds)),
            sources: Mutex::new(self.sources),
            handlers: Arc::new(self.handlers),
            source_names,
            handler_names,
            started: AtomicBool::new(false),
            shutdown_tx,
        }
    }
}

/// Central Shipyard event hub coordinating sources, spike detection, and handlers.
pub struct Watcher {
    bus: EventBus,
    spike_detector: Arc<SpikeDetector>,
    sources: Mutex<Vec<Box<dyn EventSource>>>,
    handlers: Arc<Vec<Arc<dyn EventHandler>>>,
    source_names: Vec<String>,
    handler_names: Vec<String>,
    started: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
}

impl Watcher {
    /// Inert watcher suitable for unit/integration tests that do not need background sources.
    pub fn noop() -> Self {
        WatcherBuilder::new().with_history_limit(100).build()
    }

    /// Spawn the dispatcher loop and all registered [`EventSource`] tasks.
    pub async fn start(&self) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }

        // Handler dispatcher subscribed to the broadcast channel.
        if !self.handlers.is_empty() {
            let mut rx = self.bus.subscribe();
            let handlers = Arc::clone(&self.handlers);
            let mut shutdown = self.shutdown_tx.subscribe();

            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = shutdown.changed() => {
                            if *shutdown.borrow() {
                                break;
                            }
                        }
                        msg = rx.recv() => {
                            match msg {
                                Ok(event) => {
                                    for h in handlers.iter() {
                                        if h.filter().matches(&event) {
                                            if let Err(err) = h.handle(&event).await {
                                                tracing::warn!(
                                                    handler = h.name(),
                                                    event_type = %event.event_type,
                                                    "watcher handler error: {err}"
                                                );
                                            }
                                        }
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                    tracing::warn!(skipped, "watcher handler lagged behind event bus");
                                }
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            });
        }

        let sources = {
            let mut guard = self.sources.lock().await;
            std::mem::take(&mut *guard)
        };
        for src in sources {
            let name = src.name().to_string();
            let bus = self.bus.clone();
            let shutdown = self.shutdown_tx.subscribe();
            tracing::info!(source = %name, "Starting shipyard-watcher event source");
            tokio::spawn(async move {
                src.run(bus, shutdown).await;
            });
        }
    }

    /// Signal all sources and the handler dispatcher to stop cleanly.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Publish an event directly onto the watcher bus.
    pub fn publish(&self, event: WatchEvent) -> WatchEvent {
        self.bus.publish(event)
    }

    /// Evaluate a telemetry sample and publish any detected CPU, memory, or disk spikes.
    pub fn evaluate_metrics(&self, sample: &MetricSample) -> Vec<WatchEvent> {
        let spikes = self.spike_detector.evaluate(sample);
        for ev in &spikes {
            self.bus.publish(ev.clone());
        }
        spikes
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WatchEvent> {
        self.bus.subscribe()
    }

    pub async fn recent(&self, filter: &EventFilter, limit: usize) -> Vec<WatchEvent> {
        self.bus.recent(filter, limit).await
    }

    pub fn status(&self) -> WatcherStatus {
        let counts = self
            .bus
            .event_type_counts()
            .into_iter()
            .map(|(event_type, count)| EventTypeCount { event_type, count })
            .collect();

        WatcherStatus {
            running: self.started.load(Ordering::Relaxed) && !*self.shutdown_tx.borrow(),
            total_published: self.bus.total_published(),
            sources: self.source_names.clone(),
            handlers: self.handler_names.clone(),
            event_type_counts: counts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    #[test]
    fn filter_supports_exact_prefix_and_wildcard() {
        let ev = WatchEvent::new(
            "deployment.succeeded",
            EventCategory::Deployment,
            "test",
        )
        .severity(EventSeverity::Info);

        assert!(EventFilter::all().matches(&ev));
        assert!(EventFilter::patterns(["deployment.*"]).matches(&ev));
        assert!(EventFilter::patterns(["deployment.succeeded"]).matches(&ev));
        assert!(!EventFilter::patterns(["service.*"]).matches(&ev));
        assert!(!EventFilter::patterns(["deploymentx.*"]).matches(&ev));
        assert!(!EventFilter::all()
            .with_min_severity(EventSeverity::Warning)
            .matches(&ev));
        assert!(!EventFilter::all()
            .with_categories(vec![EventCategory::Resource])
            .matches(&ev));
    }

    #[tokio::test]
    async fn bus_ring_buffer_and_broadcast_work() {
        let bus = EventBus::new(16, 2);
        let mut rx = bus.subscribe();

        bus.publish(WatchEvent::new("a.one", EventCategory::Lifecycle, "t"));
        bus.publish(WatchEvent::new("a.two", EventCategory::Lifecycle, "t"));
        bus.publish(WatchEvent::new("b.three", EventCategory::Deployment, "t"));

        assert_eq!(bus.total_published(), 3);
        let recent = bus.recent(&EventFilter::all(), 10).await;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].event_type, "b.three");
        assert_eq!(recent[1].event_type, "a.two");

        assert_eq!(rx.recv().await.unwrap().event_type, "a.one");
        assert_eq!(rx.recv().await.unwrap().event_type, "a.two");
        assert_eq!(rx.recv().await.unwrap().event_type, "b.three");
    }

    #[tokio::test]
    async fn custom_handler_dispatches_and_isolates_errors() {
        let handled = Arc::new(AtomicUsize::new(0));
        let handled_clone = Arc::clone(&handled);

        let watcher = WatcherBuilder::new()
            .with_handler(FnHandler::new(
                "failing",
                EventFilter::all(),
                |_ev| async { Err(WatcherError::Handler("simulated failure".into())) },
            ))
            .with_handler(FnHandler::new(
                "counter",
                EventFilter::patterns(["service.*"]),
                move |_ev| {
                    let c = Arc::clone(&handled_clone);
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    }
                },
            ))
            .build();

        watcher.start().await;
        tokio::task::yield_now().await;

        watcher.publish(WatchEvent::new(
            "service.created",
            EventCategory::Lifecycle,
            "test",
        ));
        watcher.publish(WatchEvent::new(
            "deployment.started",
            EventCategory::Deployment,
            "test",
        ));

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(handled.load(Ordering::SeqCst), 1);
        watcher.shutdown();
    }

    #[test]
    fn spike_detector_respects_thresholds_severity_and_cooldown() {
        let detector = SpikeDetector::new(SpikeThresholds {
            cpu_pct: 80.0,
            memory_pct: 85.0,
            disk_pct: 90.0,
            critical_margin_pct: 10.0,
            cooldown: Duration::from_secs(60),
        });

        let sample = MetricSample {
            target_id: "node-1".into(),
            node_id: Some("node-1".into()),
            hostname: Some("mgr-01".into()),
            container_id: None,
            service_id: Some(Uuid::nil()),
            cpu_pct: Some(92.0), // >= 80 + 10 => Critical
            memory_pct: Some(86.0), // >= 85 => Warning
            disk_pct: Some(40.0), // below threshold
        };

        let t0 = Instant::now();
        let evs1 = detector.evaluate_at(&sample, t0);
        assert_eq!(evs1.len(), 2);
        assert_eq!(evs1[0].event_type, "resource.cpu_spike");
        assert_eq!(evs1[0].severity, EventSeverity::Critical);
        assert_eq!(evs1[1].event_type, "resource.memory_spike");
        assert_eq!(evs1[1].severity, EventSeverity::Warning);

        // Within cooldown: suppressed.
        assert!(detector
            .evaluate_at(&sample, t0 + Duration::from_secs(10))
            .is_empty());

        // Past cooldown: fires again.
        let evs2 = detector.evaluate_at(&sample, t0 + Duration::from_secs(61));
        assert_eq!(evs2.len(), 2);
    }

    struct MockSource;

    #[async_trait::async_trait]
    impl EventSource for MockSource {
        fn name(&self) -> &str {
            "mock_source"
        }

        async fn run(self: Box<Self>, bus: EventBus, mut shutdown: watch::Receiver<bool>) {
            bus.publish(WatchEvent::new("custom.boot", EventCategory::Custom, "mock"));
            let _ = shutdown.changed().await;
        }
    }

    #[tokio::test]
    async fn builder_lifecycle_starts_sources_and_shuts_down() {
        let watcher = WatcherBuilder::new().with_source(MockSource).build();
        watcher.start().await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        let status = watcher.status();
        assert!(status.running);
        assert_eq!(status.sources, vec!["mock_source"]);
        assert!(status.total_published >= 1);

        watcher.shutdown();
        assert!(!watcher.status().running);
    }
}
