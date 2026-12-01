//! Putting environments to sleep and waking them.
//!
//! Sleep: write the dormant route first (so there is never a 404 gap), stop the
//! services, then record `projects.dormant_at`. Any failure after the route is
//! written restarts what was stopped and removes the route, so an app is never
//! left half-asleep behind the sleeping page.
//!
//! Wake: start the services, wait for them, remove the route, clear
//! `dormant_at`. `projects.dormant_at` is the only source of truth; services
//! just carry `status = 'stopped'` while dormant.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use shipyard_common::error::{AppError, AppResult};
use shipyard_common::types::MqttPayload;
use shipyard_db::events::{self, Scope};
use uuid::Uuid;

use super::traefik::{remove_dormant_route, write_dormant_route};
use crate::compose::{compose_running, compose_start, compose_stop};
use crate::AppState;

/// How long a wake waits for the services to run before dropping the page anyway.
const READY_TIMEOUT: Duration = Duration::from_secs(60);
const READY_POLL: Duration = Duration::from_secs(2);

// ─── In-process guard ────────────────────────────────────────────────────────

/// What an in-flight claim is doing; `env_state` reports only wakes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Sleep,
    Wake,
}

/// Environments with a sleep or wake running in this process. One per env at
/// a time, so the sweeper and a wake never overlap.
static IN_FLIGHT: LazyLock<Mutex<HashMap<Uuid, Op>>> = LazyLock::new(Default::default);

fn in_flight() -> std::sync::MutexGuard<'static, HashMap<Uuid, Op>> {
    // A panic while holding the lock can't corrupt a set of ids.
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Holds an environment's claim; releasing on drop means a panic or an early
/// return can't leave the id stuck.
pub struct Guard(Uuid);

impl Drop for Guard {
    fn drop(&mut self) {
        in_flight().remove(&self.0);
    }
}

fn claim(id: Uuid, op: Op) -> Option<Guard> {
    let mut map = in_flight();
    if map.contains_key(&id) {
        return None;
    }
    map.insert(id, op);
    Some(Guard(id))
}

/// `"waking"` while a wake runs in this process, else `"dormant"` or `"running"`.
pub fn env_state(dormant_at: Option<DateTime<Utc>>, project_id: Uuid) -> &'static str {
    if in_flight().get(&project_id) == Some(&Op::Wake) {
        "waking"
    } else if dormant_at.is_some() {
        "dormant"
    } else {
        "running"
    }
}

// ─── Services ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct Svc {
    id: Uuid,
    kind: String,
    directory_path: String,
    /// Replicas to restore on wake (`replicas` when sleeping).
    replicas: i32,
    /// A child of another service (compose); controlled through its parent.
    child: bool,
    /// Has at least one domain.
    routed: bool,
}

impl Svc {
    /// 0 = routed, 1 = other app services, 2 = databases.
    fn tier(&self) -> u8 {
        if self.kind == "database" {
            2
        } else if self.routed {
            0
        } else {
            1
        }
    }
}

/// Routed services first (visitors stop reaching the app before its
/// dependencies go), then the others, then databases.
fn stop_order(services: &mut [Svc]) {
    services.sort_by_key(|s| s.tier());
}

/// The reverse: databases first, routed services last.
fn start_order(services: &mut [Svc]) {
    services.sort_by_key(|s| std::cmp::Reverse(s.tier()));
}

type SvcRow = (Uuid, String, String, i32, bool, bool);

fn to_svc((id, kind, directory_path, replicas, child, routed): SvcRow) -> Svc {
    Svc { id, kind, directory_path, replicas, child, routed }
}

fn swarm_name(state: &AppState, service_id: Uuid) -> String {
    format!("{}-{}", state.config.docker.label_prefix, service_id)
}

async fn stop_one(state: &AppState, s: &Svc) -> Result<(), String> {
    if s.kind == "docker_compose" {
        compose_stop(&s.directory_path, s.id).await
    } else if s.child {
        // Compose children may not be Swarm services; the parent's `compose
        // stop` is what stops them (same best-effort as the stop endpoint).
        let _ = state.docker.scale_service(&swarm_name(state, s.id), 0).await;
        Ok(())
    } else {
        state.docker.scale_service(&swarm_name(state, s.id), 0).await.map_err(|e| e.to_string())
    }
}

async fn start_one(state: &AppState, s: &Svc) -> Result<(), String> {
    let replicas = s.replicas.max(1) as u64;
    if s.kind == "docker_compose" {
        compose_start(&s.directory_path, s.id).await
    } else if s.child {
        let _ = state.docker.scale_service(&swarm_name(state, s.id), replicas).await;
        Ok(())
    } else {
        state
            .docker
            .scale_service(&swarm_name(state, s.id), replicas)
            .await
            .map_err(|e| e.to_string())
    }
}

async fn is_running(state: &AppState, s: &Svc) -> bool {
    if s.kind == "docker_compose" {
        compose_running(&s.directory_path).await
    } else if s.child {
        true
    } else {
        state
            .docker
            .list_tasks(&swarm_name(state, s.id))
            .await
            .map(|tasks| tasks.iter().any(|t| t.desired_state == "running" && t.status == "running"))
            .unwrap_or(false)
    }
}

/// Polls until every service runs or [`READY_TIMEOUT`] passes. True if all run.
async fn wait_running(state: &AppState, services: &[Svc]) -> bool {
    let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
    let mut pending: Vec<&Svc> = services.iter().collect();
    loop {
        let mut still = Vec::new();
        for s in pending {
            if !is_running(state, s).await {
                still.push(s);
            }
        }
        pending = still;
        if pending.is_empty() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(READY_POLL).await;
    }
}

const SERVICE_COLUMNS: &str = "s.id, s.type::text, COALESCE(s.directory_path, ''), {replicas},
       s.service_parent_id IS NOT NULL,
       EXISTS (SELECT 1 FROM domains d WHERE d.service_id = s.id)";

fn db_err(e: sqlx::Error) -> AppError {
    AppError::Database(e.to_string())
}

// ─── Side effects shared by sleep and wake ───────────────────────────────────

async fn audit(state: &AppState, action: &str, project_id: Uuid, metadata: serde_json::Value) {
    let _ = sqlx::query(
        r#"INSERT INTO audit_logs
               (id, user_id, actor_type, actor_id, actor_name,
                action, resource_type, resource_id, ip_address, metadata, created_at)
           VALUES ($1, NULL, 'system', NULL, 'dormancy', $2, 'project', $3, NULL, $4, NOW())"#,
    )
    .bind(Uuid::now_v7())
    .bind(action)
    .bind(project_id)
    .bind(metadata)
    .execute(&state.db)
    .await;
}

/// `(org external id, app key, environment)` when the project is an
/// environment of an integration app.
async fn integration_app(state: &AppState, project_id: Uuid) -> Option<(Option<String>, String, Option<String>)> {
    sqlx::query_as(
        "SELECT o.external_id, a.app_key, p.environment
           FROM projects p
           JOIN integration_apps a ON a.id = p.app_id
           JOIN organizations o ON o.id = p.org_id
          WHERE p.id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
}

async fn notify_topology(state: &AppState, org_id: Uuid, project_id: Uuid, reason: &str) {
    let topic = shipyard_mqtt::topics::topology(org_id, project_id);
    let _ = state
        .mqtt
        .publish_status(
            &topic,
            &MqttPayload::new("topology.changed").with_meta(serde_json::json!({ "reason": reason })),
        )
        .await;
}

// ─── Sleep ───────────────────────────────────────────────────────────────────

/// Puts an idle environment to sleep. A no-op if another sleep or wake holds
/// it, it is already dormant, or it had activity since it was selected.
pub async fn sleep_env(state: &AppState, project_id: Uuid, idle_days: i32) -> AppResult<()> {
    let Some(_guard) = claim(project_id, Op::Sleep) else {
        return Ok(());
    };

    // Every API process runs the sweeper: re-read under the guard so a sleep
    // another process finished, or a visit/deploy since selection, wins.
    let row: Option<(Uuid, bool, bool)> = sqlx::query_as(
        "SELECT p.org_id, p.dormant_at IS NOT NULL,
                COALESCE(GREATEST(
                    p.last_request_at,
                    (SELECT MAX(d.finished_at)
                       FROM deployments d JOIN services ds ON ds.id = d.service_id
                      WHERE ds.project_id = p.id AND d.status = 'success'),
                    p.woken_at,
                    p.created_at
                ) <= NOW() - make_interval(days => $2), false)
           FROM projects p WHERE p.id = $1",
    )
    .bind(project_id)
    .bind(idle_days)
    .fetch_optional(&state.db)
    .await
    .map_err(db_err)?;
    let Some((org_id, dormant, still_idle)) = row else {
        return Ok(());
    };
    if dormant || !still_idle {
        tracing::info!(%project_id, dormant, still_idle, "dormancy: environment no longer eligible, skipping");
        return Ok(());
    }

    let rows: Vec<SvcRow> = sqlx::query_as(&format!(
        "SELECT {} FROM services s
          WHERE s.project_id = $1
            AND s.status = 'running'
            AND s.type::text IN ('git', 'docker', 'docker_compose', 'manual', 'database')",
        SERVICE_COLUMNS.replace("{replicas}", "s.replicas")
    ))
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;
    let mut services: Vec<Svc> = rows.into_iter().map(to_svc).collect();
    if services.is_empty() {
        return Ok(());
    }
    stop_order(&mut services);

    // The page goes up before anything stops; if it can't, nothing stops.
    write_dormant_route(state, project_id).await?;

    let mut stopped: Vec<Svc> = Vec::new();
    for s in &services {
        if let Err(e) = stop_one(state, s).await {
            tracing::error!(%project_id, service_id = %s.id, "dormancy: stopping service failed: {e}");
            // The failed stop may have half-happened (partial compose stop, a
            // scale that applied but errored): restart it too. Starting an
            // already-running service is harmless.
            stopped.push(s.clone());
            undo_sleep(state, project_id, &stopped).await;
            return Err(AppError::Docker(format!("could not stop service {}: {e}", s.id)));
        }
        stopped.push(s.clone());
    }

    let ids: Vec<Uuid> = services.iter().map(|s| s.id).collect();
    let dormant_at = match mark_dormant(state, project_id, &ids).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!(%project_id, "dormancy: recording sleep failed: {e}");
            undo_sleep(state, project_id, &stopped).await;
            return Err(e);
        }
    };

    tracing::info!(%project_id, idle_days, services = ids.len(), "dormancy: environment put to sleep");
    audit(
        state,
        "env.dormant",
        project_id,
        serde_json::json!({ "idle_days": idle_days, "services": ids }),
    )
    .await;
    if let Some((org, app, env)) = integration_app(state, project_id).await {
        events::emit(
            &state.db,
            Scope::project(org_id, project_id),
            "app.dormant",
            serde_json::json!({ "org": org, "app": app, "env": env, "dormant_at": dormant_at, "idle_days": idle_days }),
        )
        .await;
    }
    notify_topology(state, org_id, project_id, "env_dormant").await;
    Ok(())
}

/// Records the sleep in one transaction: services stopped (remembering their
/// replicas), container rows dropped, `dormant_at` set.
async fn mark_dormant(state: &AppState, project_id: Uuid, ids: &[Uuid]) -> AppResult<DateTime<Utc>> {
    let mut tx = state.db.begin().await.map_err(db_err)?;
    // COALESCE: a racing second sleep must not overwrite the saved count with 0.
    sqlx::query(
        "UPDATE services
            SET replicas_before_dormant = COALESCE(replicas_before_dormant, replicas),
                replicas = 0, status = 'stopped', updated_at = NOW()
          WHERE id = ANY($1)",
    )
    .bind(ids)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query("DELETE FROM containers WHERE service_id = ANY($1)")
        .bind(ids)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let dormant_at: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE projects SET dormant_at = COALESCE(dormant_at, NOW()) WHERE id = $1 RETURNING dormant_at",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(dormant_at)
}

/// Rolls a failed sleep back: restart what was stopped, then drop the page.
/// `dormant_at` was never set, so the environment stays awake.
async fn undo_sleep(state: &AppState, project_id: Uuid, stopped: &[Svc]) {
    let mut restart = stopped.to_vec();
    start_order(&mut restart);
    for s in &restart {
        if let Err(e) = start_one(state, s).await {
            tracing::error!(%project_id, service_id = %s.id, "dormancy: restarting after failed sleep: {e}");
        }
    }
    if !remove_dormant_route(state, project_id).await && !remove_dormant_route(state, project_id).await {
        tracing::error!(%project_id, "dormancy: dormant page left in front of running app {project_id}");
    }
}

// ─── Wake ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// The environment was woken (from `wake_env`), or a wake was started in
    /// the background (from `spawn_wake`).
    Woken,
    /// It wasn't dormant; nothing to do.
    AlreadyAwake,
    /// A sleep or wake already holds it in this process.
    InProgress,
}

/// If `project_id` is dormant, wakes it (waiting for it) and returns the
/// outcome; `None` when it isn't dormant, so the caller carries on as usual.
pub async fn wake_if_dormant(state: &AppState, project_id: Uuid) -> AppResult<Option<WakeOutcome>> {
    let dormant: Option<bool> = sqlx::query_scalar("SELECT dormant_at IS NOT NULL FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&state.db)
        .await
        .map_err(db_err)?;
    if dormant != Some(true) {
        return Ok(None);
    }
    wake_env(state, project_id).await.map(Some)
}

/// [`wake_if_dormant`] for the project that owns `service_id`.
pub async fn wake_if_service_dormant(state: &AppState, service_id: Uuid) -> AppResult<Option<WakeOutcome>> {
    let project_id: Option<Uuid> = sqlx::query_scalar("SELECT project_id FROM services WHERE id = $1")
        .bind(service_id)
        .fetch_optional(&state.db)
        .await
        .map_err(db_err)?;
    match project_id {
        Some(p) => wake_if_dormant(state, p).await,
        None => Ok(None),
    }
}

/// Wakes a dormant environment and waits for it.
pub async fn wake_env(state: &AppState, project_id: Uuid) -> AppResult<WakeOutcome> {
    let Some(guard) = claim(project_id, Op::Wake) else {
        return Ok(WakeOutcome::InProgress);
    };
    wake_claimed(state, project_id, guard).await
}

/// Claims the environment and wakes it in the background. Returns
/// `InProgress` if a sleep or wake already holds it, else `Woken` (started).
pub fn spawn_wake(state: AppState, project_id: Uuid) -> WakeOutcome {
    let Some(guard) = claim(project_id, Op::Wake) else {
        return WakeOutcome::InProgress;
    };
    tokio::spawn(async move {
        if let Err(e) = wake_claimed(&state, project_id, guard).await {
            tracing::error!(%project_id, "dormancy: wake failed: {e}");
        }
    });
    WakeOutcome::Woken
}

async fn wake_claimed(state: &AppState, project_id: Uuid, _guard: Guard) -> AppResult<WakeOutcome> {
    let row: Option<(Uuid, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT org_id, dormant_at FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(&state.db)
            .await
            .map_err(db_err)?;
    let Some((org_id, dormant_at)) = row else {
        return Err(AppError::NotFound(format!("project {project_id} not found")));
    };
    if dormant_at.is_none() {
        // Self-heal a file left behind by an earlier wake whose route removal
        // failed after dormancy was cleared.
        remove_dormant_route(state, project_id).await;
        return Ok(WakeOutcome::AlreadyAwake);
    }

    let rows: Vec<SvcRow> = sqlx::query_as(&format!(
        "SELECT {} FROM services s
          WHERE s.project_id = $1 AND s.replicas_before_dormant IS NOT NULL",
        SERVICE_COLUMNS.replace("{replicas}", "s.replicas_before_dormant")
    ))
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;
    let mut services: Vec<Svc> = rows.into_iter().map(to_svc).collect();
    start_order(&mut services);

    for s in &services {
        if let Err(e) = start_one(state, s).await {
            tracing::error!(%project_id, service_id = %s.id, "dormancy: starting service failed: {e}");
        }
    }
    if !wait_running(state, &services).await {
        // The app's own 502 is more honest than "sleeping" from here on.
        tracing::warn!(%project_id, "dormancy: services not all running after {}s, removing the page anyway", READY_TIMEOUT.as_secs());
    }

    let mut tx = state.db.begin().await.map_err(db_err)?;
    sqlx::query(
        "UPDATE services
            SET status = 'running', replicas = GREATEST(replicas_before_dormant, 1),
                replicas_before_dormant = NULL, updated_at = NOW()
          WHERE project_id = $1 AND replicas_before_dormant IS NOT NULL",
    )
    .bind(project_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    let woken_at: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE projects SET dormant_at = NULL, woken_at = NOW() WHERE id = $1 RETURNING woken_at",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    // Clear dormancy before dropping the page: if the DB write fails the page
    // stays up and the env stays "dormant" (consistent, retryable); if the
    // removal fails after it, a retried wake is AlreadyAwake and self-heals.
    if !remove_dormant_route(state, project_id).await {
        tracing::error!(%project_id, "dormancy: dormant page left in front of running app {project_id}");
        return Err(AppError::Internal(format!(
            "could not remove the dormant route for project {project_id}; retry the wake to remove it"
        )));
    }

    tracing::info!(%project_id, services = services.len(), "dormancy: environment woken");
    let ids: Vec<Uuid> = services.iter().map(|s| s.id).collect();
    audit(state, "env.woken", project_id, serde_json::json!({ "services": ids })).await;
    if let Some((org, app, env)) = integration_app(state, project_id).await {
        events::emit(
            &state.db,
            Scope::project(org_id, project_id),
            "app.woken",
            serde_json::json!({ "org": org, "app": app, "env": env, "woken_at": woken_at }),
        )
        .await;
    }
    notify_topology(state, org_id, project_id, "env_woken").await;
    Ok(WakeOutcome::Woken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_rejects_second_claim() {
        let id = Uuid::now_v7();
        let first = claim(id, Op::Sleep).expect("first claim");
        assert!(claim(id, Op::Wake).is_none(), "second claim must fail");
        drop(first);
        assert!(claim(id, Op::Wake).is_some(), "claim after release succeeds");
    }

    #[test]
    fn guard_releases_on_panic() {
        let id = Uuid::now_v7();
        let r = std::panic::catch_unwind(|| {
            let _g = claim(id, Op::Sleep).unwrap();
            panic!("boom");
        });
        assert!(r.is_err());
        assert!(claim(id, Op::Sleep).is_some());
    }

    #[test]
    fn env_state_reports_waking_only_for_wakes() {
        let id = Uuid::now_v7();
        let now = Some(Utc::now());
        assert_eq!(env_state(None, id), "running");
        assert_eq!(env_state(now, id), "dormant");
        {
            let _g = claim(id, Op::Sleep).unwrap();
            assert_eq!(env_state(None, id), "running");
        }
        let _g = claim(id, Op::Wake).unwrap();
        assert_eq!(env_state(now, id), "waking");
    }

    fn svc(kind: &str, routed: bool) -> Svc {
        Svc {
            id: Uuid::now_v7(),
            kind: kind.into(),
            directory_path: String::new(),
            replicas: 1,
            child: false,
            routed,
        }
    }

    #[test]
    fn stops_routed_first_and_databases_last() {
        let mut v = vec![svc("database", false), svc("docker", false), svc("git", true)];
        stop_order(&mut v);
        let kinds: Vec<(&str, bool)> = v.iter().map(|s| (s.kind.as_str(), s.routed)).collect();
        assert_eq!(kinds, [("git", true), ("docker", false), ("database", false)]);
    }

    #[test]
    fn starts_databases_first_and_routed_last() {
        let mut v = vec![svc("git", true), svc("database", false), svc("docker", false)];
        start_order(&mut v);
        let kinds: Vec<(&str, bool)> = v.iter().map(|s| (s.kind.as_str(), s.routed)).collect();
        assert_eq!(kinds, [("database", false), ("docker", false), ("git", true)]);
    }
}
