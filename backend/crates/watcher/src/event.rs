//! Core event types and filtering primitives for `shipyard-watcher`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// High-level domain bucket for a watched event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventCategory {
    Lifecycle,
    Deployment,
    Resource,
    Docker,
    System,
    Custom,
}

/// Relative severity of a watched event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventSeverity {
    Info,
    Warning,
    Critical,
}

/// Optional tenancy and infrastructure entity identifiers attached to an event.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventScope {
    pub org_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub service_id: Option<Uuid>,
    pub node_id: Option<String>,
    pub container_id: Option<String>,
}

impl EventScope {
    pub fn org(org_id: Uuid) -> Self {
        Self {
            org_id: Some(org_id),
            ..Default::default()
        }
    }

    pub fn project(org_id: Uuid, project_id: Uuid) -> Self {
        Self {
            org_id: Some(org_id),
            project_id: Some(project_id),
            ..Default::default()
        }
    }

    pub fn service(org_id: Uuid, project_id: Uuid, service_id: Uuid) -> Self {
        Self {
            org_id: Some(org_id),
            project_id: Some(project_id),
            service_id: Some(service_id),
            ..Default::default()
        }
    }

    pub fn node(node_id: impl Into<String>) -> Self {
        Self {
            node_id: Some(node_id.into()),
            ..Default::default()
        }
    }

    pub fn container(container_id: impl Into<String>) -> Self {
        Self {
            container_id: Some(container_id.into()),
            ..Default::default()
        }
    }
}

/// Normalized event emitted by every source connected to [`crate::Watcher`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchEvent {
    pub id: Uuid,
    pub event_type: String,
    pub category: EventCategory,
    pub severity: EventSeverity,
    pub source: String,
    pub ts: DateTime<Utc>,
    pub scope: EventScope,
    pub summary: String,
    pub data: serde_json::Value,
}

impl WatchEvent {
    pub fn new(
        event_type: impl Into<String>,
        category: EventCategory,
        source: impl Into<String>,
    ) -> Self {
        let event_type = event_type.into();
        let summary = event_type.clone();
        Self {
            id: Uuid::now_v7(),
            event_type,
            category,
            severity: EventSeverity::Info,
            source: source.into(),
            ts: Utc::now(),
            scope: EventScope::default(),
            summary,
            data: serde_json::Value::Object(serde_json::Map::new()),
        }
    }

    pub fn with_id(mut self, id: Uuid) -> Self {
        self.id = id;
        self
    }

    pub fn with_ts(mut self, ts: DateTime<Utc>) -> Self {
        self.ts = ts;
        self
    }

    pub fn severity(mut self, severity: EventSeverity) -> Self {
        self.severity = severity;
        self
    }

    pub fn scope(mut self, scope: EventScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = summary.into();
        self
    }

    pub fn data(mut self, data: serde_json::Value) -> Self {
        self.data = data;
        self
    }
}

/// Subscription filter used by [`crate::EventHandler`]s and HTTP/SSE queries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventFilter {
    /// Event type patterns: `*`, `prefix.*`, or exact event type.
    pub patterns: Vec<String>,
    pub categories: Option<Vec<EventCategory>>,
    pub min_severity: Option<EventSeverity>,
}

impl EventFilter {
    pub fn all() -> Self {
        Self {
            patterns: vec!["*".to_string()],
            categories: None,
            min_severity: None,
        }
    }

    pub fn patterns<I, S>(patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let collected: Vec<String> = patterns
            .into_iter()
            .map(Into::into)
            .filter(|s| !s.trim().is_empty())
            .collect();
        Self {
            patterns: if collected.is_empty() {
                vec!["*".to_string()]
            } else {
                collected
            },
            categories: None,
            min_severity: None,
        }
    }

    pub fn with_categories(mut self, categories: Vec<EventCategory>) -> Self {
        self.categories = Some(categories);
        self
    }

    pub fn with_min_severity(mut self, min_severity: EventSeverity) -> Self {
        self.min_severity = Some(min_severity);
        self
    }

    pub fn matches(&self, event: &WatchEvent) -> bool {
        let type_matches = if self.patterns.is_empty() {
            true
        } else {
            self.patterns
                .iter()
                .any(|pat| pattern_matches(pat, &event.event_type))
        };
        if !type_matches {
            return false;
        }
        if let Some(cats) = &self.categories {
            if !cats.is_empty() && !cats.contains(&event.category) {
                return false;
            }
        }
        if let Some(min_sev) = self.min_severity {
            if event.severity < min_sev {
                return false;
            }
        }
        true
    }
}

pub fn pattern_matches(pattern: &str, event_type: &str) -> bool {
    let pattern = pattern.trim();
    if pattern == "*" || pattern == event_type {
        return true;
    }
    match pattern.strip_suffix(".*") {
        Some(prefix) => event_type.starts_with(&format!("{prefix}.")),
        None => false,
    }
}

/// Infer [`EventCategory`] and [`EventSeverity`] from a Shipyard `platform_events.type` string.
pub fn infer_category_and_severity(event_type: &str) -> (EventCategory, EventSeverity) {
    let category = if event_type.starts_with("deployment.") || event_type.starts_with("publish.") {
        EventCategory::Deployment
    } else if event_type == "service.resource_alert"
        || event_type == "service.error_rate_alert"
        || event_type.starts_with("resource.")
    {
        EventCategory::Resource
    } else if event_type.starts_with("docker.") {
        EventCategory::Docker
    } else if event_type.starts_with("system.") {
        EventCategory::System
    } else if event_type.starts_with("org.")
        || event_type.starts_with("project.")
        || event_type.starts_with("service.")
        || event_type.starts_with("app.")
        || event_type.starts_with("domain.")
        || event_type.starts_with("volume.")
        || event_type.starts_with("network.")
        || event_type.starts_with("database.")
        || event_type.starts_with("dev_database.")
        || event_type.starts_with("secret.")
    {
        EventCategory::Lifecycle
    } else {
        EventCategory::Custom
    };

    let severity = if event_type.contains("crashed")
        || event_type.contains("failed")
        || event_type.ends_with(".oom")
    {
        EventSeverity::Critical
    } else if event_type.contains("alert")
        || event_type.contains("spike")
        || event_type.contains("dormant")
        || event_type.contains("terminated")
        || event_type.contains("deleted")
    {
        EventSeverity::Warning
    } else {
        EventSeverity::Info
    };

    (category, severity)
}
