//! Event source streaming Docker container lifecycle events (`start`, `die`, `oom`, `health_status`).

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use bollard::system::EventsOptions;
use bollard::Docker;
use futures::StreamExt;
use serde_json::json;
use tokio::sync::watch;
use uuid::Uuid;

use crate::bus::EventBus;
use crate::event::{EventCategory, EventScope, EventSeverity, WatchEvent};
use crate::source::EventSource;

pub struct DockerEventsSource {
    docker: Docker,
    label_prefix: String,
}

impl DockerEventsSource {
    pub fn new(docker: Docker, label_prefix: String) -> Self {
        Self {
            docker,
            label_prefix,
        }
    }
}

#[async_trait]
impl EventSource for DockerEventsSource {
    fn name(&self) -> &str {
        "docker_events"
    }

    async fn run(self: Box<Self>, bus: EventBus, mut shutdown: watch::Receiver<bool>) {
        let mut backoff = Duration::from_secs(1);

        loop {
            if *shutdown.borrow() {
                break;
            }

            let mut filters = HashMap::new();
            filters.insert("type".to_string(), vec!["container".to_string()]);
            filters.insert(
                "event".to_string(),
                vec![
                    "start".to_string(),
                    "die".to_string(),
                    "oom".to_string(),
                    "health_status".to_string(),
                ],
            );

            let mut stream = self.docker.events(Some(EventsOptions::<String> {
                filters,
                ..Default::default()
            }));

            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            return;
                        }
                    }
                    item = stream.next() => {
                        match item {
                            Some(Ok(ev)) => {
                                backoff = Duration::from_secs(1);
                                if let Some(watch_ev) = translate_docker_event(&ev, &self.label_prefix) {
                                    bus.publish(watch_ev);
                                }
                            }
                            Some(Err(e)) => {
                                tracing::warn!("watcher(docker_events): stream error: {e}");
                                break;
                            }
                            None => break,
                        }
                    }
                }
            }

            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }
}

fn translate_docker_event(
    ev: &bollard::models::EventMessage,
    label_prefix: &str,
) -> Option<WatchEvent> {
    let action = ev.action.as_deref()?;
    let actor = ev.actor.as_ref()?;
    let container_id = actor.id.clone()?;
    let attrs = actor.attributes.as_ref();

    let attr_str = |k: &str| -> Option<&str> {
        attrs.and_then(|m| m.get(k)).map(String::as_str)
    };
    let get_uuid = |k: &str| -> Option<Uuid> {
        attrs
            .and_then(|m| {
                m.get(&format!("{label_prefix}.{k}"))
                    .or_else(|| m.get(&format!("shipyard.{k}")))
                    .or_else(|| m.get(k))
            })
            .and_then(|s| Uuid::parse_str(s).ok())
    };

    let cname = attr_str("name").unwrap_or(&container_id).to_string();
    let image = attr_str("image");
    let exit_code = attr_str("exitCode");

    let (event_type, severity, summary) = if action == "start" {
        (
            "docker.container.started".to_string(),
            EventSeverity::Info,
            format!("Container started: {cname}"),
        )
    } else if action == "die" {
        let non_zero = exit_code.is_some_and(|c| c != "0");
        let sev = if non_zero {
            EventSeverity::Critical
        } else {
            EventSeverity::Warning
        };
        (
            "docker.container.died".to_string(),
            sev,
            format!(
                "Container exited ({}): {cname}",
                exit_code.unwrap_or("unknown")
            ),
        )
    } else if action == "oom" {
        (
            "docker.container.oom".to_string(),
            EventSeverity::Critical,
            format!("Container killed by OOM: {cname}"),
        )
    } else if action.starts_with("health_status") {
        let unhealthy = action.contains("unhealthy");
        (
            "docker.container.health_status".to_string(),
            if unhealthy {
                EventSeverity::Warning
            } else {
                EventSeverity::Info
            },
            format!("Container health {action}: {cname}"),
        )
    } else {
        return None;
    };

    Some(
        WatchEvent::new(event_type, EventCategory::Docker, "docker_events")
            .severity(severity)
            .scope(EventScope {
                org_id: get_uuid("org_id"),
                project_id: get_uuid("project_id"),
                service_id: get_uuid("service_id"),
                node_id: None,
                container_id: Some(container_id),
            })
            .summary(summary)
            .data(json!({
                "container_name": cname,
                "action": action,
                "image": image,
                "exit_code": exit_code,
            })),
    )
}
