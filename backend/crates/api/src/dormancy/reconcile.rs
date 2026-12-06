//! Repairs dormancy state that an interrupted sleep or wake left inconsistent.
//!
//! `projects.dormant_at` is the source of truth; the dormant Traefik file and
//! the services' Docker state follow it. A crash, an API restart or a failed
//! file removal can leave them apart:
//!
//! - a dormant file while `dormant_at` is NULL (an interrupted sleep, a sleep
//!   rollback or a wake whose removal failed): every wake path skips the env
//!   because it isn't dormant, so the sleeping page would stay for good. The
//!   env's `running` services are started again and the file removed.
//! - `dormant_at` set but the file missing or out of date: the file is
//!   rewritten from the current domains.
//! - at startup only, a dormant env whose page is up has its services stopped
//!   again, in case the process died in the middle of a wake.
//!
//! Runs at startup and at the start of every sweep (before the heartbeat
//! gate: repairing never depends on visit data). Environments held by a sleep
//! or wake in this process are skipped; a file whose project no longer exists
//! is left to the orphan scan.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use shipyard_common::error::AppError;
use shipyard_engine::dormancy::{
    claim, parse_dormant_file_name, start_order, stop_order, to_svc, Op, Svc, SvcRow, SERVICE_COLUMNS,
};
use uuid::Uuid;

use super::lifecycle::{start_one, stop_one};
use super::traefik::{remove_dormant_route, render_for_project, write_dormant_route};
use crate::AppState;

/// A dormant file younger than this with `dormant_at` NULL may belong to a
/// sleep still running in another API process (the guard is per process), so
/// it is left for a later pass. A sleep takes seconds to a few minutes.
const RESTORE_MIN_AGE: Duration = Duration::from_secs(15 * 60);

/// The dormant file as found on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Missing,
    /// Present, with the content the env's current domains render to.
    Current,
    /// Present, but out of date (or unreadable, or not renderable).
    Stale,
}

/// What reconcile does for one environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconcile {
    Nothing,
    /// Not dormant but the page is up: start its `running` services, remove the file.
    Restore,
    /// Dormant without a correct page: write it (and at startup re-stop the services).
    Rewrite { restop: bool },
    /// Dormant with its page (startup only): stop the services again.
    Restop,
}

/// Pure decision. `settled`: the file is older than [`RESTORE_MIN_AGE`].
pub fn reconcile_act(file: FileState, dormant: bool, settled: bool, at_startup: bool) -> Reconcile {
    match (dormant, file) {
        (false, FileState::Missing) => Reconcile::Nothing,
        (false, _) if settled => Reconcile::Restore,
        (false, _) => Reconcile::Nothing,
        (true, FileState::Current) if at_startup => Reconcile::Restop,
        (true, FileState::Current) => Reconcile::Nothing,
        (true, _) => Reconcile::Rewrite { restop: at_startup },
    }
}

/// `dormant-<uuid>.yml` files in the dynamic dir, with their age.
async fn dormant_files(dir: &str) -> HashMap<Uuid, Duration> {
    let mut out = HashMap::new();
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else { return out };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let Some(id) = entry.file_name().to_str().and_then(parse_dormant_file_name) else { continue };
        let age = entry
            .metadata()
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .unwrap_or_default();
        out.insert(id, age);
    }
    out
}

async fn file_state(state: &AppState, project_id: Uuid, present: bool) -> FileState {
    if !present {
        return FileState::Missing;
    }
    let Ok((path, want)) = render_for_project(state, project_id).await else {
        return FileState::Stale;
    };
    match tokio::fs::read_to_string(&path).await {
        Ok(have) if have == want => FileState::Current,
        _ => FileState::Stale,
    }
}

/// One reconcile pass. `at_startup` enables re-stopping dormant envs.
pub async fn reconcile_dormancy(state: &AppState, at_startup: bool) {
    let Some(dir) = state.config.traefik.dynamic_config_dir.clone() else { return };
    let files = dormant_files(&dir).await;
    let file_ids: Vec<Uuid> = files.keys().copied().collect();
    let projects: Vec<(Uuid, bool)> = match sqlx::query_as(
        "SELECT id, dormant_at IS NOT NULL FROM projects WHERE dormant_at IS NOT NULL OR id = ANY($1)",
    )
    .bind(&file_ids)
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!("dormancy reconcile: loading projects failed: {e}");
            return;
        }
    };
    for (project_id, dormant) in projects {
        let age = files.get(&project_id).copied();
        let file = file_state(state, project_id, age.is_some()).await;
        let settled = age.is_some_and(|a| a >= RESTORE_MIN_AGE);
        match reconcile_act(file, dormant, settled, at_startup) {
            Reconcile::Nothing => {}
            Reconcile::Restore => restore(state, project_id).await,
            Reconcile::Rewrite { restop } => rewrite(state, project_id, restop).await,
            Reconcile::Restop => {
                if let Some(_guard) = claim(project_id, Op::Sleep) {
                    if is_dormant(state, project_id).await == Some(true) {
                        restop_services(state, project_id).await;
                    }
                }
            }
        }
    }
}

async fn is_dormant(state: &AppState, project_id: Uuid) -> Option<bool> {
    sqlx::query_scalar("SELECT dormant_at IS NOT NULL FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
}

async fn load(state: &AppState, project_id: Uuid, filter: &str, replicas: &str) -> Vec<Svc> {
    let rows: Result<Vec<SvcRow>, _> = sqlx::query_as(&format!(
        "SELECT {} FROM services s WHERE s.project_id = $1 AND {filter}",
        SERVICE_COLUMNS.replace("{replicas}", replicas)
    ))
    .bind(project_id)
    .fetch_all(&state.db)
    .await;
    match rows {
        Ok(rows) => rows.into_iter().map(to_svc).collect(),
        Err(e) => {
            tracing::error!(%project_id, "dormancy reconcile: loading services failed: {e}");
            Vec::new()
        }
    }
}

/// Not dormant, page up: bring back what the DB says runs, then drop the page.
async fn restore(state: &AppState, project_id: Uuid) {
    let Some(_guard) = claim(project_id, Op::Wake) else { return };
    if is_dormant(state, project_id).await != Some(false) {
        return;
    }
    let mut services = load(
        state,
        project_id,
        "s.status = 'running' AND s.type::text IN ('git', 'docker', 'docker_compose', 'manual', 'database')",
        "s.replicas",
    )
    .await;
    start_order(&mut services);
    for s in &services {
        if let Err(e) = start_one(state, s).await {
            tracing::error!(%project_id, service_id = %s.id, "dormancy reconcile: starting service failed: {e}");
        }
    }
    if remove_dormant_route(state, project_id).await {
        tracing::warn!(%project_id, services = services.len(), "dormancy reconcile: removed a sleeping page left over an awake environment");
    }
}

/// Dormant, page missing or stale: write it from the current domains.
async fn rewrite(state: &AppState, project_id: Uuid, restop: bool) {
    let Some(_guard) = claim(project_id, Op::Sleep) else { return };
    if is_dormant(state, project_id).await != Some(true) {
        return;
    }
    match write_dormant_route(state, project_id).await {
        Ok(()) => tracing::warn!(%project_id, "dormancy reconcile: rewrote the dormant route of a sleeping environment"),
        // No routed domain left: nothing to put a page on; a stale file would
        // keep claiming removed hostnames.
        Err(AppError::Conflict(_)) => {
            remove_dormant_route(state, project_id).await;
        }
        Err(e) => tracing::error!(%project_id, "dormancy reconcile: rewriting the dormant route failed: {e}"),
    }
    if restop {
        restop_services(state, project_id).await;
    }
}

/// Stops a dormant env's services again (idempotent): a wake interrupted
/// before it committed may have started some of them behind the page.
async fn restop_services(state: &AppState, project_id: Uuid) {
    let mut services = load(state, project_id, "s.replicas_before_dormant IS NOT NULL", "s.replicas_before_dormant").await;
    stop_order(&mut services);
    for s in &services {
        if let Err(e) = stop_one(state, s).await {
            tracing::error!(%project_id, service_id = %s.id, "dormancy reconcile: re-stopping service failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FileState::*;

    #[test]
    fn awake_env_without_file_is_left_alone() {
        for settled in [false, true] {
            for startup in [false, true] {
                assert_eq!(reconcile_act(Missing, false, settled, startup), Reconcile::Nothing);
            }
        }
    }

    #[test]
    fn leftover_page_over_awake_env_is_restored_once_settled() {
        for file in [Current, Stale] {
            for startup in [false, true] {
                assert_eq!(reconcile_act(file, false, true, startup), Reconcile::Restore);
                // Maybe a sleep in flight in another process: wait.
                assert_eq!(reconcile_act(file, false, false, startup), Reconcile::Nothing);
            }
        }
    }

    #[test]
    fn dormant_env_missing_or_stale_page_is_rewritten() {
        for file in [Missing, Stale] {
            for settled in [false, true] {
                assert_eq!(reconcile_act(file, true, settled, false), Reconcile::Rewrite { restop: false });
                assert_eq!(reconcile_act(file, true, settled, true), Reconcile::Rewrite { restop: true });
            }
        }
    }

    #[test]
    fn dormant_env_with_current_page_is_restopped_only_at_startup() {
        assert_eq!(reconcile_act(Current, true, true, false), Reconcile::Nothing);
        assert_eq!(reconcile_act(Current, true, true, true), Reconcile::Restop);
    }
}
