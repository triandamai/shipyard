//! Event source tailing Shipyard's `platform_events` table.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

use crate::bus::EventBus;
use crate::event::{infer_category_and_severity, EventScope, WatchEvent};
use crate::source::EventSource;

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

pub struct PlatformEventsSource {
    db: PgPool,
    poll_interval: Duration,
}

impl PlatformEventsSource {
    pub fn new(db: PgPool) -> Self {
        Self {
            db,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    pub fn with_poll_interval(mut self, poll_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self
    }
}

#[derive(sqlx::FromRow)]
struct PlatformEventRow {
    id: Uuid,
    org_id: Uuid,
    project_id: Option<Uuid>,
    service_id: Option<Uuid>,
    #[sqlx(rename = "type")]
    event_type: String,
    data: Value,
    created_at: DateTime<Utc>,
}

#[async_trait]
impl EventSource for PlatformEventsSource {
    fn name(&self) -> &str {
        "platform_events"
    }

    async fn run(self: Box<Self>, bus: EventBus, mut shutdown: watch::Receiver<bool>) {
        let mut last_id: Uuid = match sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT MAX(id) FROM platform_events",
        )
        .fetch_one(&self.db)
        .await
        {
            Ok(Some(id)) => id,
            Ok(None) => Uuid::nil(),
            Err(e) => {
                tracing::warn!("watcher(platform_events): failed to init cursor: {e}");
                Uuid::nil()
            }
        };

        let mut interval = tokio::time::interval(self.poll_interval);
        interval.tick().await;

        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = interval.tick() => {
                    match sqlx::query_as::<_, PlatformEventRow>(
                        r#"
                        SELECT id, org_id, project_id, service_id, type, data, created_at
                        FROM platform_events
                        WHERE id > $1
                        ORDER BY id ASC
                        LIMIT 200
                        "#,
                    )
                    .bind(last_id)
                    .fetch_all(&self.db)
                    .await
                    {
                        Ok(rows) => {
                            for row in rows {
                                last_id = row.id;
                                let (category, severity) = infer_category_and_severity(&row.event_type);
                                let summary = format_summary(&row.event_type, &row.data);
                                let event = WatchEvent::new(row.event_type, category, "platform_events")
                                    .with_id(row.id)
                                    .with_ts(row.created_at)
                                    .severity(severity)
                                    .scope(EventScope {
                                        org_id: Some(row.org_id),
                                        project_id: row.project_id,
                                        service_id: row.service_id,
                                        node_id: None,
                                        container_id: None,
                                    })
                                    .summary(summary)
                                    .data(row.data);
                                bus.publish(event);
                            }
                        }
                        Err(e) => {
                            tracing::debug!("watcher(platform_events): poll failed: {e}");
                        }
                    }
                }
            }
        }
    }
}

fn format_summary(event_type: &str, data: &Value) -> String {
    if let Some(name) = data.get("name").and_then(Value::as_str) {
        return format!("{event_type} ({name})");
    }
    if let Some(slug) = data.get("slug").and_then(Value::as_str) {
        return format!("{event_type} ({slug})");
    }
    if let Some(err) = data.get("error").and_then(Value::as_str) {
        return format!("{event_type}: {err}");
    }
    event_type.to_string()
}
