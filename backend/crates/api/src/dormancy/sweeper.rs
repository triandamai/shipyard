//! Idle-environment selection and the sweeper loop.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use shipyard_common::error::{AppError, AppResult};
use sqlx::PgPool;
use uuid::Uuid;

use crate::AppState;

/// How often the sweeper runs.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// The sweeper does nothing if the access-log heartbeat is older than this.
const HEARTBEAT_MAX_AGE: chrono::Duration = chrono::Duration::hours(1);
/// `system_config` key written by the collector.
const HEARTBEAT_KEY: &str = "last_access_log_seen_at";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleEnv {
    pub project_id: Uuid,
    pub org_id: Uuid,
    pub idle_days: i32,
}

/// True when the collector has seen an access-log line within the last hour.
/// A missing, unparseable or stale heartbeat means "no visits" cannot be trusted.
pub async fn access_log_healthy(db: &PgPool, now: DateTime<Utc>) -> bool {
    let value: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM system_config WHERE key = $1")
            .bind(HEARTBEAT_KEY)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
    let Some(seen) = value
        .as_ref()
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
    else {
        return false;
    };
    now.signed_duration_since(seen.with_timezone(&Utc)) <= HEARTBEAT_MAX_AGE
}

/// Environments (projects) idle for at least their org's effective limit.
///
/// Limit resolution mirrors `settings::resolve_dormant`: override -1 = never,
/// override >= 1 = that many days, anything else inherits the plan (NULL = never).
/// Idle clock = GREATEST(last_request_at, latest successful deployment finish
/// for the project's services, woken_at, created_at).
///
/// Only container services count (`git`, `docker`, `docker_compose`, `manual`);
/// static sites, edge functions, sandboxes and databases never qualify an env.
pub async fn select_idle_envs(db: &PgPool, now: DateTime<Utc>) -> AppResult<Vec<IdleEnv>> {
    let rows: Vec<(Uuid, Uuid, i32)> = sqlx::query_as(
        "SELECT project_id, org_id, limit_days FROM (
             SELECT p.id AS project_id, p.org_id,
                    CASE WHEN q.dormant_after_days = -1 THEN NULL
                         WHEN q.dormant_after_days >= 1 THEN q.dormant_after_days
                         ELSE pl.dormant_after_days END AS limit_days,
                    GREATEST(
                        p.last_request_at,
                        (SELECT MAX(d.finished_at)
                           FROM deployments d JOIN services ds ON ds.id = d.service_id
                          WHERE ds.project_id = p.id AND d.status = 'success'),
                        p.woken_at,
                        p.created_at
                    ) AS idle_since
               FROM projects p
               JOIN organizations o ON o.id = p.org_id
               LEFT JOIN plans pl ON pl.id = o.plan_id
               LEFT JOIN org_quota q ON q.org_id = o.id
              WHERE p.dormant_at IS NULL
                AND NOT EXISTS (
                    SELECT 1 FROM deployments d JOIN services ds ON ds.id = d.service_id
                     WHERE ds.project_id = p.id AND d.status IN ('pending', 'queued', 'running')
                )
                AND EXISTS (
                    SELECT 1 FROM services s
                     WHERE s.project_id = p.id
                       AND s.status = 'running'
                       AND s.type::text IN ('git', 'docker', 'docker_compose', 'manual')
                       AND EXISTS (SELECT 1 FROM domains dm WHERE dm.service_id = s.id)
                )
         ) t
         WHERE limit_days IS NOT NULL
           AND idle_since <= $1 - make_interval(days => limit_days)",
    )
    .bind(now)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Database(e.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|(project_id, org_id, idle_days)| IdleEnv { project_id, org_id, idle_days })
        .collect())
}

/// One sweep: reconciles leftover dormancy state, then puts every environment idle past its limit to sleep, one at a
/// time. A failure on one environment is logged and doesn't stop the others.
pub async fn sweep_once(state: &AppState) -> AppResult<()> {
    if state.maintenance_mode.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(());
    }
    // Repairs don't depend on visit data, so they run even without a heartbeat.
    super::reconcile::reconcile_dormancy(state, false).await;
    let now = Utc::now();
    if !access_log_healthy(&state.db, now).await {
        tracing::warn!("dormancy sweeper: access-log heartbeat missing or stale, skipping");
        return Ok(());
    }
    let idle = select_idle_envs(&state.db, now).await?;
    for env in &idle {
        tracing::info!(
            project_id = %env.project_id,
            org_id = %env.org_id,
            idle_days = env.idle_days,
            "dormancy sweeper: environment is idle past its limit"
        );
        if let Err(e) = super::lifecycle::sleep_env(state, env.project_id, env.idle_days).await {
            tracing::error!(project_id = %env.project_id, "dormancy sweeper: sleep failed: {e}");
        }
    }
    Ok(())
}

/// Reconciles once at startup (re-stopping dormant envs a crash may have
/// left half-woken), then runs `sweep_once` every [`SWEEP_INTERVAL`].
pub async fn run(state: Arc<AppState>) {
    super::reconcile::reconcile_dormancy(&state, true).await;
    let mut interval = tokio::time::interval(SWEEP_INTERVAL);
    loop {
        interval.tick().await;
        if let Err(e) = sweep_once(&state).await {
            tracing::error!("dormancy sweeper error: {e}");
        }
    }
}
