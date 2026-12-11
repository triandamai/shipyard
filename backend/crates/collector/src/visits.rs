//! Human-visit tracking from Traefik access logs (feeds app dormancy).
//!
//! Every access-log line passes through [`VisitBuffer::record`]; lines from bots
//! and uptime monitors are ignored. A periodic [`VisitBuffer::flush`] bumps
//! `projects.last_request_at` and writes the collector heartbeat
//! (`system_config.last_access_log_seen_at`) that the sweeper checks before
//! trusting "no visits".

use std::collections::HashSet;
use std::sync::Mutex;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

/// Heartbeat key in `system_config` (RFC 3339 string).
pub const HEARTBEAT_KEY: &str = "last_access_log_seen_at";

/// Lowercase substrings of a `User-Agent` that mark a non-human client.
const BOT_UA_PATTERNS: &[&str] = &[
    "bot",
    "crawler",
    "spider",
    "slurp",
    "uptimerobot",
    "pingdom",
    "statuscake",
    "betteruptime",
    "better stack",
    "freshping",
    "site24x7",
    "hetrixtools",
    "uptime-kuma",
    "newrelicpinger",
    "datadog",
    "checkly",
    "healthcheck",
    "curl/",
    "wget/",
    "python-requests",
    "go-http-client",
    "headlesschrome",
    "lighthouse",
];

/// True when the request should not count as a human visit.
pub fn is_bot_user_agent(ua: Option<&str>) -> bool {
    let Some(ua) = ua.map(str::trim).filter(|u| !u.is_empty()) else {
        return true;
    };
    let ua = ua.to_ascii_lowercase();
    BOT_UA_PATTERNS.iter().any(|p| ua.contains(p))
}

/// Parse a Swarm service name (`svc<32 hex>@docker`) into the service id.
/// Router names and anything else return `None` (the host fallback resolves them).
pub fn service_id_from_traefik_name(name: &str) -> Option<Uuid> {
    let (base, provider) = name.split_once('@')?;
    if provider != "docker" {
        return None;
    }
    let hex = base.strip_prefix("svc")?;
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Uuid::parse_str(hex).ok()
}

#[derive(Default)]
struct Inner {
    service_ids: HashSet<Uuid>,
    hosts: HashSet<String>,
    seen_any: bool,
}

/// Accumulates visits between flushes.
#[derive(Default)]
pub struct VisitBuffer {
    inner: Mutex<Inner>,
}

impl VisitBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lock the state, recovering from poisoning rather than dropping visits.
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Record one parsed Traefik access-log record.
    pub fn record(&self, line: &serde_json::Value) {
        // Without the header key, header logging is off: the line says nothing
        // about who visited, so it is neither a visit nor a heartbeat.
        let Some(ua_value) = line.get("request_User-Agent") else { return };
        let mut inner = self.lock();
        // A line carrying the key (even empty) proves header logging is on.
        inner.seen_any = true;

        let ua = ua_value.as_str();
        if is_bot_user_agent(ua) {
            return;
        }
        let service_name = line.get("ServiceName").and_then(|v| v.as_str());
        // The sleeping page (`/_dormant`) is served by the backend under the
        // app's own host; a visit there must not keep a dormant app "active".
        if service_name.is_some_and(|n| n.starts_with("shipyard-backend")) {
            return;
        }
        let service = service_name.and_then(service_id_from_traefik_name);
        if let Some(id) = service {
            inner.service_ids.insert(id);
        } else if let Some(host) = line.get("RequestHost").and_then(|v| v.as_str()) {
            let host = host.trim().to_ascii_lowercase();
            if !host.is_empty() {
                inner.hosts.insert(host);
            }
        }
    }

    /// Persist collected visits and the heartbeat. On DB failure the visits are
    /// put back so the next flush retries.
    pub async fn flush(&self, db: &PgPool) {
        let (ids, hosts, seen_any) = {
            let mut inner = self.lock();
            let taken = std::mem::take(&mut *inner);
            (taken.service_ids, taken.hosts, taken.seen_any)
        };
        if !seen_any {
            return;
        }
        let id_vec: Vec<Uuid> = ids.iter().copied().collect();
        let host_vec: Vec<String> = hosts.iter().cloned().collect();

        if let Err(e) = Self::write(db, &id_vec, &host_vec).await {
            tracing::warn!("Failed to flush visit buffer: {e}");
            let mut inner = self.lock();
            inner.service_ids.extend(ids);
            inner.hosts.extend(hosts);
            inner.seen_any = true;
        }
    }

    async fn write(db: &PgPool, ids: &[Uuid], hosts: &[String]) -> Result<(), sqlx::Error> {
        if !ids.is_empty() || !hosts.is_empty() {
            sqlx::query(
                "UPDATE projects SET last_request_at = NOW()
                 WHERE id IN (
                     SELECT project_id FROM services WHERE id = ANY($1)
                     UNION
                     SELECT s.project_id FROM domains d
                       JOIN services s ON s.id = d.service_id
                      WHERE lower(d.hostname) = ANY($2)
                 )",
            )
            .bind(ids)
            .bind(hosts)
            .execute(db)
            .await?;
        }
        sqlx::query(
            "INSERT INTO system_config (key, value, updated_at)
             VALUES ($1, to_jsonb($2::text), NOW())
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
        )
        .bind(HEARTBEAT_KEY)
        .bind(Utc::now().to_rfc3339())
        .execute(db)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bot_user_agents() {
        for ua in [
            None,
            Some(""),
            Some("UptimeRobot/2.0"),
            Some("Mozilla/5.0 (compatible; Googlebot/2.1)"),
            Some("curl/8.4.0"),
            Some("Better Stack Better Uptime Bot"),
            Some("Uptime-Kuma/1.23"),
        ] {
            assert!(is_bot_user_agent(ua), "{ua:?} should be a bot");
        }
    }

    #[test]
    fn human_user_agents() {
        assert!(!is_bot_user_agent(Some(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36"
        )));
        assert!(!is_bot_user_agent(Some(
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1"
        )));
    }

    #[test]
    fn parses_service_names() {
        let id = Uuid::parse_str("0193a1b2c3d4e5f60718293a4b5c6d7e").unwrap();
        assert_eq!(
            service_id_from_traefik_name("svc0193a1b2c3d4e5f60718293a4b5c6d7e@docker"),
            Some(id)
        );
        assert_eq!(service_id_from_traefik_name("api@internal"), None);
        assert_eq!(service_id_from_traefik_name("my-router@docker"), None);
        assert_eq!(service_id_from_traefik_name("svc0193a1b2@docker"), None);
    }

    #[test]
    fn record_collects_humans_only() {
        let buf = VisitBuffer::new();
        let ua = "Mozilla/5.0 Chrome/120";
        buf.record(&json!({"ServiceName":"svc0193a1b2c3d4e5f60718293a4b5c6d7e@docker","request_User-Agent":ua}));
        buf.record(&json!({"ServiceName":"x@file","RequestHost":"App.Example.com","request_User-Agent":ua}));
        buf.record(&json!({"RequestHost":"bot.example.com","request_User-Agent":"curl/8"}));
        let inner = buf.lock();
        assert!(inner.seen_any);
        assert_eq!(inner.service_ids.len(), 1);
        assert_eq!(inner.hosts.iter().collect::<Vec<_>>(), vec!["app.example.com"]);
    }

    #[test]
    fn sleeping_page_requests_are_not_visits() {
        let buf = VisitBuffer::new();
        let ua = "Mozilla/5.0 Chrome/120";
        buf.record(&json!({"ServiceName":"shipyard-backend@file","RequestHost":"app.example.com","request_User-Agent":ua}));
        buf.record(&json!({"ServiceName":"shipyard-backend","RequestHost":"b.example.com","request_User-Agent":ua}));
        let inner = buf.lock();
        assert!(inner.seen_any, "still a heartbeat");
        assert!(inner.hosts.is_empty() && inner.service_ids.is_empty());
    }

    #[test]
    fn line_without_user_agent_key_is_not_seen() {
        let buf = VisitBuffer::new();
        buf.record(&json!({"ServiceName":"svc0193a1b2c3d4e5f60718293a4b5c6d7e@docker","RequestHost":"a.example.com"}));
        let inner = buf.lock();
        assert!(!inner.seen_any);
        assert!(inner.service_ids.is_empty() && inner.hosts.is_empty());
        drop(inner);
        // An empty UA proves header logging is on: heartbeat yes, visit no.
        buf.record(&json!({"RequestHost":"a.example.com","request_User-Agent":""}));
        let inner = buf.lock();
        assert!(inner.seen_any);
        assert!(inner.hosts.is_empty());
    }
}
