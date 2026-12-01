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

use chrono::{DateTime, Utc};
use shipyard_common::error::{AppError, AppResult};
use shipyard_common::types::MqttPayload;
use shipyard_db::events::{self, Scope};
use uuid::Uuid;

use super::traefik::{remove_dormant_route, write_dormant_route};
use shipyard_engine::dormancy::WakeCore;
use crate::AppState;

// ─── In-process guard ────────────────────────────────────────────────────────

use shipyard_engine::dormancy::{
    claim, holder, is_waking, start_order, stop_order, to_svc, Guard, Op, Svc, SvcRow, SERVICE_COLUMNS,
};

/// `"waking"` while a wake runs in this process, else `"dormant"` or `"running"`.
pub fn env_state(dormant_at: Option<DateTime<Utc>>, project_id: Uuid) -> &'static str {
    if is_waking(project_id) {
        "waking"
    } else if dormant_at.is_some() {
        "dormant"
    } else {
        "running"
    }
}

/// The Docker engine for a service's node (dedicated nodes), else the local one.
async fn docker_of(state: &AppState, service_id: Uuid) -> std::sync::Arc<dyn shipyard_docker::engine::DockerEngine> {
    shipyard_engine::docker_for_service(&state.db, std::sync::Arc::clone(&state.docker), service_id).await
}

pub(super) async fn stop_one(state: &AppState, s: &Svc) -> Result<(), String> {
    let d = docker_of(state, s.id).await;
    shipyard_engine::dormancy::stop_one(d.as_ref(), &state.config.docker.label_prefix, s).await
}

pub(super) async fn start_one(state: &AppState, s: &Svc) -> Result<(), String> {
    let d = docker_of(state, s.id).await;
    shipyard_engine::dormancy::start_one(d.as_ref(), &state.config.docker.label_prefix, s).await
}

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
                AND NOT EXISTS (
                    SELECT 1 FROM deployments d JOIN services s ON s.id = d.service_id
                     WHERE s.project_id = p.id AND d.status IN ('pending', 'queued', 'running')
                )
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
        tracing::error!(%project_id, "dormancy: dormant page left in front of running app {project_id}; the sweeper's reconcile will remove it");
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

const BUSY: &str = "This environment is going to sleep or waking up; try again in a moment";

/// If `project_id` is dormant, wakes it (waiting for it) and returns the
/// outcome; `None` when it isn't dormant, so the caller carries on with its
/// start/restart. That also restarts the idle clock (`woken_at`), so an env
/// a user just started isn't put back to sleep at the next sweep. A sleep in
/// flight is a conflict: starting containers now would leave them running
/// behind the page it is putting up.
pub async fn wake_if_dormant(state: &AppState, project_id: Uuid) -> AppResult<Option<WakeOutcome>> {
    let dormant: Option<bool> = sqlx::query_scalar("SELECT dormant_at IS NOT NULL FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&state.db)
        .await
        .map_err(db_err)?;
    match dormant {
        Some(true) => wake_env(state, project_id).await.map(Some),
        Some(false) => {
            if holder(project_id) == Some(Op::Sleep) {
                return Err(AppError::Conflict(BUSY.into()));
            }
            mark_active(state, project_id).await?;
            Ok(None)
        }
        None => Ok(None),
    }
}

/// Restarts the idle clock of an awake environment.
async fn mark_active(state: &AppState, project_id: Uuid) -> AppResult<()> {
    sqlx::query("UPDATE projects SET woken_at = NOW() WHERE id = $1 AND dormant_at IS NULL")
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// How a user's Stop of one service treats dormancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAct {
    /// Awake env: stop it in Docker as usual.
    Normal,
    /// Dormant env: it is already stopped; record that the wake must leave it
    /// stopped, without touching Docker.
    RecordOnly,
    /// A sleep or wake holds the env: refuse, the user retries.
    Busy,
}

pub fn stop_act(holder: Option<Op>, dormant: bool) -> StopAct {
    match (holder, dormant) {
        (Some(_), _) => StopAct::Busy,
        (None, true) => StopAct::RecordOnly,
        (None, false) => StopAct::Normal,
    }
}

/// Called by the Stop endpoints before they touch Docker. Returns `true` when
/// the service's env is dormant and the stop was recorded (the caller returns
/// success): the service and its compose children lose
/// `replicas_before_dormant`, so the next wake doesn't start them.
pub async fn stop_while_dormant(state: &AppState, service_id: Uuid) -> AppResult<bool> {
    let row: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT p.id, p.dormant_at IS NOT NULL FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_err)?;
    let Some((project_id, dormant)) = row else { return Ok(false) };
    match stop_act(holder(project_id), dormant) {
        StopAct::Normal => Ok(false),
        StopAct::Busy => Err(AppError::Conflict(BUSY.into())),
        StopAct::RecordOnly => {
            let Some(_guard) = claim(project_id, Op::Sleep) else {
                return Err(AppError::Conflict(BUSY.into()));
            };
            let still: Option<bool> = sqlx::query_scalar("SELECT dormant_at IS NOT NULL FROM projects WHERE id = $1")
                .bind(project_id)
                .fetch_optional(&state.db)
                .await
                .map_err(db_err)?;
            if still != Some(true) {
                // Woken in between: stop it the normal way.
                return Ok(false);
            }
            sqlx::query(
                "UPDATE services
                    SET replicas_before_dormant = NULL, status = 'stopped', replicas = 0, updated_at = NOW()
                  WHERE id = $1 OR service_parent_id = $1",
            )
            .bind(service_id)
            .execute(&state.db)
            .await
            .map_err(db_err)?;
            tracing::info!(%project_id, %service_id, "dormancy: service stopped while asleep; the wake will leave it stopped");
            Ok(true)
        }
    }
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

async fn wake_claimed(state: &AppState, project_id: Uuid, guard: Guard) -> AppResult<WakeOutcome> {
    let core = shipyard_engine::dormancy::wake_core(
        &state.db,
        std::sync::Arc::clone(&state.docker),
        &state.config.docker.label_prefix,
        project_id,
        &guard,
    )
    .await?;
    let WakeCore::Woken { org_id, woken_at, service_ids } = core else {
        return Ok(WakeOutcome::AlreadyAwake);
    };

    tracing::info!(%project_id, services = service_ids.len(), "dormancy: environment woken");
    shipyard_engine::dormancy::announce_woken(&state.db, org_id, project_id, woken_at, &service_ids).await;
    notify_topology(state, org_id, project_id, "env_woken").await;
    Ok(WakeOutcome::Woken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_act_respects_a_stop_during_dormancy() {
        assert_eq!(stop_act(None, false), StopAct::Normal);
        assert_eq!(stop_act(None, true), StopAct::RecordOnly);
        for op in [Op::Sleep, Op::Wake] {
            assert_eq!(stop_act(Some(op), true), StopAct::Busy);
            assert_eq!(stop_act(Some(op), false), StopAct::Busy);
        }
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
}
