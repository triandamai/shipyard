//! Cooldown-aware CPU, memory, and disk spike detection.

use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde_json::json;
use uuid::Uuid;

use crate::event::{EventCategory, EventScope, EventSeverity, WatchEvent};

#[derive(Debug, Clone)]
pub struct SpikeThresholds {
    pub cpu_pct: f64,
    pub memory_pct: f64,
    pub disk_pct: f64,
    pub critical_margin_pct: f64,
    pub cooldown: Duration,
}

impl Default for SpikeThresholds {
    fn default() -> Self {
        Self {
            cpu_pct: 85.0,
            memory_pct: 90.0,
            disk_pct: 90.0,
            critical_margin_pct: 7.0,
            cooldown: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MetricSample {
    pub target_id: String,
    pub node_id: Option<String>,
    pub hostname: Option<String>,
    pub container_id: Option<String>,
    pub service_id: Option<Uuid>,
    pub cpu_pct: Option<f64>,
    pub memory_pct: Option<f64>,
    pub disk_pct: Option<f64>,
}

/// Evaluates incoming telemetry snapshots and emits spike events subject to cooldown.
pub struct SpikeDetector {
    thresholds: SpikeThresholds,
    last_fired: DashMap<(String, String), Instant>,
}

impl SpikeDetector {
    pub fn new(thresholds: SpikeThresholds) -> Self {
        Self {
            thresholds,
            last_fired: DashMap::new(),
        }
    }

    pub fn evaluate(&self, sample: &MetricSample) -> Vec<WatchEvent> {
        self.evaluate_at(sample, Instant::now())
    }

    pub fn evaluate_at(&self, sample: &MetricSample, now: Instant) -> Vec<WatchEvent> {
        let mut events = Vec::new();
        let checks = [
            ("cpu", "resource.cpu_spike", sample.cpu_pct, self.thresholds.cpu_pct),
            ("memory", "resource.memory_spike", sample.memory_pct, self.thresholds.memory_pct),
            ("disk", "resource.disk_spike", sample.disk_pct, self.thresholds.disk_pct),
        ];

        for (metric, event_type, value_opt, threshold) in checks {
            let Some(value) = value_opt else { continue };
            if value < threshold {
                continue;
            }
            let key = (sample.target_id.clone(), metric.to_string());
            if let Some(prev) = self.last_fired.get(&key) {
                if now.duration_since(*prev) < self.thresholds.cooldown {
                    continue;
                }
            }
            self.last_fired.insert(key, now);

            let severity = if value >= threshold + self.thresholds.critical_margin_pct || value >= 98.0 {
                EventSeverity::Critical
            } else {
                EventSeverity::Warning
            };

            let target_label = sample
                .hostname
                .as_deref()
                .unwrap_or(&sample.target_id);
            events.push(
                WatchEvent::new(event_type, EventCategory::Resource, "spike_detector")
                    .severity(severity)
                    .scope(EventScope {
                        org_id: None,
                        project_id: None,
                        service_id: sample.service_id,
                        node_id: sample.node_id.clone(),
                        container_id: sample.container_id.clone(),
                    })
                    .summary(format!(
                        "{metric} spike on {target_label}: {value:.1}% (threshold {threshold:.1}%)"
                    ))
                    .data(json!({
                        "metric": metric,
                        "value": value,
                        "threshold": threshold,
                        "target_id": sample.target_id,
                        "hostname": sample.hostname,
                        "node_id": sample.node_id,
                        "container_id": sample.container_id,
                    })),
            );
        }

        events
    }

    /// Normalize an external spike notification (e.g. from `shipyard-node-agent`).
    pub fn from_external_spike(
        metric: &str,
        value: f64,
        threshold: f64,
        node_id: &str,
        container_id: Option<&str>,
        service_id: Option<Uuid>,
    ) -> WatchEvent {
        let lower = metric.to_ascii_lowercase();
        let event_type = if lower.contains("cpu") {
            "resource.cpu_spike"
        } else if lower.contains("mem") {
            "resource.memory_spike"
        } else if lower.contains("disk") {
            "resource.disk_spike"
        } else if lower.contains("net") {
            "resource.network_spike"
        } else {
            "resource.spike"
        };

        let severity = if value >= threshold + 7.0 {
            EventSeverity::Critical
        } else {
            EventSeverity::Warning
        };

        WatchEvent::new(event_type, EventCategory::Resource, "node_agent")
            .severity(severity)
            .scope(EventScope {
                org_id: None,
                project_id: None,
                service_id,
                node_id: Some(node_id.to_string()),
                container_id: container_id.map(ToOwned::to_owned),
            })
            .summary(format!(
                "{metric} spike on node {node_id}: {value:.1} (threshold {threshold:.1})"
            ))
            .data(json!({
                "metric": metric,
                "value": value,
                "threshold": threshold,
                "node_id": node_id,
                "container_id": container_id,
            }))
    }
}
