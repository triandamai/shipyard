//! Dormancy helpers shared by the engine and the API.
//!
//! The API puts idle environments to sleep and wakes them; the engine clears
//! dormancy when it deploys into a sleeping environment. The engine crate can't
//! depend on the API crate, so the pieces both sides need live here.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use shipyard_common::error::{AppError, AppResult};
use shipyard_docker::engine::DockerEngine;
use sqlx::PgPool;
use uuid::Uuid;

/// File name of a project's dormant Traefik file-provider config, inside
/// `traefik.dynamic_config_dir`. Derived from the id only, never a slug.
///
/// Uses the full id: project ids are UUIDv7, whose first 8 hex characters are
/// timestamp bits shared by projects created about a minute apart.
pub fn dormant_file_name(project_id: Uuid) -> String {
    format!("dormant-{project_id}.yml")
}

/// Deletes the project's dormant file from `dynamic_config_dir`, so Traefik
/// routes its domains to the app again. A file that is already gone is fine.
pub async fn remove_dormant_file(dynamic_config_dir: &str, project_id: Uuid) -> std::io::Result<()> {
    let path = std::path::Path::new(dynamic_config_dir).join(dormant_file_name(project_id));
    match tokio::fs::remove_file(&path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

// ─── Process-wide Traefik dir ────────────────────────────────────────────────

static DYNAMIC_CONFIG_DIR: OnceLock<Option<String>> = OnceLock::new();

/// Sets the Traefik file-provider directory once, at API startup, before
/// anything deploys. Later calls are ignored.
pub fn set_dynamic_config_dir(dir: Option<String>) {
    let _ = DYNAMIC_CONFIG_DIR.set(dir);
}

/// The directory set by [`set_dynamic_config_dir`], if any.
pub fn dynamic_config_dir() -> Option<&'static str> {
    DYNAMIC_CONFIG_DIR.get().and_then(|d| d.as_deref())
}

// ─── In-process guard ────────────────────────────────────────────────────────

/// What an in-flight claim is doing; only wakes are reported as "waking".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Sleep,
    Wake,
}

/// Environments with a sleep or wake running in this process. One per env at
/// a time, so the sweeper, a wake and a deploy never overlap.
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

/// Claims `id` for `op`, or `None` if a sleep or wake already holds it.
pub fn claim(id: Uuid, op: Op) -> Option<Guard> {
    let mut map = in_flight();
    if map.contains_key(&id) {
        return None;
    }
    map.insert(id, op);
    Some(Guard(id))
}

/// What currently holds `id`, if anything.
pub fn holder(id: Uuid) -> Option<Op> {
    in_flight().get(&id).copied()
}

/// True while a wake runs for `id` in this process.
pub fn is_waking(id: Uuid) -> bool {
    in_flight().get(&id) == Some(&Op::Wake)
}

// ─── Services ────────────────────────────────────────────────────────────────

/// A service of a dormant (or sleeping) environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Svc {
    pub id: Uuid,
    pub kind: String,
    pub directory_path: String,
    /// Replicas to restore on wake (`replicas` when sleeping).
    pub replicas: i32,
    /// A child of another service (compose); controlled through its parent.
    pub child: bool,
    /// Has at least one domain.
    pub routed: bool,
}

impl Svc {
    /// 0 = routed, 1 = other app services, 2 = databases.
    pub fn tier(&self) -> u8 {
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
pub fn stop_order(services: &mut [Svc]) {
    services.sort_by_key(|s| s.tier());
}

/// The reverse: databases first, routed services last.
pub fn start_order(services: &mut [Svc]) {
    services.sort_by_key(|s| std::cmp::Reverse(s.tier()));
}

pub type SvcRow = (Uuid, String, String, i32, bool, bool);

pub fn to_svc((id, kind, directory_path, replicas, child, routed): SvcRow) -> Svc {
    Svc { id, kind, directory_path, replicas, child, routed }
}

/// Column list for `SELECT ... FROM services s`; `{replicas}` is the replicas expression.
pub const SERVICE_COLUMNS: &str = "s.id, s.type::text, COALESCE(s.directory_path, ''), {replicas},
       s.service_parent_id IS NOT NULL,
       EXISTS (SELECT 1 FROM domains d WHERE d.service_id = s.id)";

fn swarm_name(label_prefix: &str, service_id: Uuid) -> String {
    format!("{label_prefix}-{service_id}")
}

/// Compose file names in the order a wake looks for them. The engine deploys
/// `.shipyard-compose.yml` when it had to rewrite the user's file (networks,
/// isolation), so it comes first: `up` with the original file would recreate
/// the containers without those changes.
const COMPOSE_FILES: [&str; 5] =
    [".shipyard-compose.yml", "docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"];

/// The compose file a wake (or the image-prune keep set) uses in
/// `directory_path`; `exists` is the filesystem check, injectable for tests.
pub fn compose_wake_file(directory_path: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    COMPOSE_FILES
        .iter()
        .map(|f| format!("{directory_path}/{f}"))
        .find(|p| exists(p))
}

fn compose_file_in(directory_path: &str) -> Option<String> {
    compose_wake_file(directory_path, |p| std::path::Path::new(p).exists())
}

async fn compose_cmd(directory_path: &str, service_id: Uuid, args: &[&str]) -> Result<(), String> {
    let Some(cf) = compose_file_in(directory_path) else {
        return Err(format!("compose file not found in '{directory_path}'"));
    };
    let mut full = vec!["compose", "-f", cf.as_str()];
    full.extend_from_slice(args);
    let what = args.join(" ");
    match tokio::process::Command::new("docker").args(&full).current_dir(directory_path).output().await {
        Ok(out) if out.status.success() => {
            tracing::info!(%service_id, "docker compose {what} succeeded");
            Ok(())
        }
        Ok(out) => Err(format!("docker compose {what}: {}", String::from_utf8_lossy(&out.stderr))),
        Err(e) => Err(format!("docker compose {what} spawn failed: {e}")),
    }
}

/// `up -d` rather than `start`: it recreates containers that were removed
/// while the app slept (e.g. an admin container prune), from the images the
/// prune keeps. Same flags as the engine's compose deploy; no `--build`, so
/// existing images are reused (compose only builds an image that is missing).
async fn compose_up(directory_path: &str, service_id: Uuid) -> Result<(), String> {
    compose_cmd(directory_path, service_id, &["up", "-d", "--remove-orphans"]).await
}

async fn compose_stop(directory_path: &str, service_id: Uuid) -> Result<(), String> {
    compose_cmd(directory_path, service_id, &["stop"]).await
}

async fn compose_running(directory_path: &str) -> bool {
    let Some(cf) = compose_file_in(directory_path) else { return false };
    match tokio::process::Command::new("docker")
        .args(["compose", "-f", &cf, "ps", "--status", "running", "-q"])
        .current_dir(directory_path)
        .output()
        .await
    {
        Ok(out) => out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        Err(_) => false,
    }
}

/// Starts one service, restoring its replicas (at least 1).
pub async fn start_one(docker: &dyn DockerEngine, label_prefix: &str, s: &Svc) -> Result<(), String> {
    let replicas = s.replicas.max(1) as u64;
    if s.kind == "docker_compose" {
        compose_up(&s.directory_path, s.id).await
    } else if s.child {
        // Compose children may not be Swarm services; best effort.
        let _ = docker.scale_service(&swarm_name(label_prefix, s.id), replicas).await;
        Ok(())
    } else {
        docker.scale_service(&swarm_name(label_prefix, s.id), replicas).await.map_err(|e| e.to_string())
    }
}

/// Stops one service (`compose stop`, or scales its Swarm service to 0).
pub async fn stop_one(docker: &dyn DockerEngine, label_prefix: &str, s: &Svc) -> Result<(), String> {
    if s.kind == "docker_compose" {
        compose_stop(&s.directory_path, s.id).await
    } else if s.child {
        // Compose children may not be Swarm services; the parent's `compose
        // stop` is what stops them (same best-effort as the stop endpoint).
        let _ = docker.scale_service(&swarm_name(label_prefix, s.id), 0).await;
        Ok(())
    } else {
        docker.scale_service(&swarm_name(label_prefix, s.id), 0).await.map_err(|e| e.to_string())
    }
}

/// True when a service that has a domain failed to start: the wake must not
/// drop the sleeping page in front of an app that can't answer.
pub fn routed_start_failed(services: &[Svc], failed: &[Uuid]) -> bool {
    services.iter().any(|s| s.routed && failed.contains(&s.id))
}

/// A plausible image ref: no whitespace, no unresolved `$`, no empty
/// segment left by an unset variable (`/app:`, `reg//app`, `app:`).
fn is_plausible_ref(r: &str) -> bool {
    !r.is_empty()
        && !r.contains('$')
        && r.chars().all(|c| c.is_ascii_alphanumeric() || "._-/:@".contains(c))
        && !r.starts_with(['/', ':', '@', '.', '-'])
        && !r.ends_with(['/', ':', '@'])
        && !r.contains("//")
}

/// Parses `docker compose config --images` output (one ref per line).
/// Fails closed: empty output, or any line that isn't a plausible ref
/// (a warning, an unset variable's leftover), is an error.
pub fn parse_config_images(stdout: &str) -> Result<Vec<String>, String> {
    let refs: Vec<String> = stdout.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    if refs.is_empty() {
        return Err("docker compose config --images listed no images".into());
    }
    if let Some(bad) = refs.iter().find(|r| !is_plausible_ref(r)) {
        return Err(format!("docker compose config --images gave an unusable ref '{bad}'"));
    }
    Ok(refs)
}

/// Fallback when `docker compose config --images` can't run: image refs read
/// from the compose file itself. Each service's `image:`, and for build-only
/// services the name compose gives the built image (`<project>-<service>`,
/// v1's `<project>_<service>` too). The project name is the top-level `name:`
/// or, as compose derives it, the directory's base name lowercased with
/// anything but `[a-z0-9_-]` dropped.
///
/// Fails closed whenever it can't be sure: unparseable YAML, no services,
/// interpolation (`${...}`/`$VAR`), `extends`, merge keys, or a service with
/// neither `image` nor `build`.
pub fn compose_image_refs(yaml: &str, directory_path: &str) -> Result<Vec<String>, String> {
    let doc = serde_yaml::from_str::<serde_yaml::Value>(yaml).map_err(|e| format!("invalid compose YAML: {e}"))?;
    let project = doc
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let base = directory_path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            base.to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
                .collect()
        });
    let services = doc
        .get("services")
        .and_then(|v| v.as_mapping())
        .filter(|m| !m.is_empty())
        .ok_or("compose file has no services")?;
    let mut out = Vec::new();
    for (name, svc) in services {
        let name = name.as_str().ok_or("non-string service name")?;
        if svc.get("extends").is_some() || svc.get("<<").is_some() {
            return Err(format!("service '{name}' uses extends or a merge key; its image can't be resolved"));
        }
        if let Some(image) = svc.get("image").and_then(|v| v.as_str()) {
            out.push(image.to_string());
        } else if svc.get("build").is_some() && !project.is_empty() {
            out.push(format!("{project}-{name}"));
            out.push(format!("{project}_{name}"));
        } else {
            return Err(format!("service '{name}' has no resolvable image"));
        }
    }
    if let Some(bad) = out.iter().find(|r| !is_plausible_ref(r)) {
        return Err(format!("image ref '{bad}' needs interpolation"));
    }
    Ok(out)
}

/// Every image a compose project in `directory_path` uses, for the image
/// prune's keep set. Asks compose itself (`docker compose -f <file> config
/// --images`, local Docker, run in the directory so `.env` applies), which
/// resolves interpolation, anchors, `extends` and built-image names; falls
/// back to [`compose_image_refs`] when the command can't run. Uses the file a
/// wake uses. `Ok(None)` when the directory is gone (nothing to wake from);
/// any doubt otherwise is an error, so the caller skips the prune.
pub async fn compose_project_images(directory_path: &str) -> Result<Option<Vec<String>>, String> {
    if !std::path::Path::new(directory_path).is_dir() {
        return Ok(None);
    }
    let Some(cf) = compose_file_in(directory_path) else {
        return Err(format!("no compose file in '{directory_path}'"));
    };
    let out = tokio::process::Command::new("docker")
        .args(["compose", "-f", &cf, "config", "--images"])
        .current_dir(directory_path)
        .output()
        .await;
    match out {
        Ok(out) if out.status.success() => parse_config_images(&String::from_utf8_lossy(&out.stdout)).map(Some),
        other => {
            let why = match other {
                Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_string(),
                Err(e) => e.to_string(),
            };
            tracing::warn!(directory_path, "docker compose config --images failed ({why}); parsing {cf} instead");
            let yaml = tokio::fs::read_to_string(&cf).await.map_err(|e| format!("cannot read {cf}: {e}"))?;
            compose_image_refs(&yaml, directory_path).map(Some)
        }
    }
}

async fn is_running(docker: &dyn DockerEngine, label_prefix: &str, s: &Svc) -> bool {
    if s.kind == "docker_compose" {
        compose_running(&s.directory_path).await
    } else if s.child {
        true
    } else {
        docker
            .list_tasks(&swarm_name(label_prefix, s.id))
            .await
            .map(|tasks| tasks.iter().any(|t| t.desired_state == "running" && t.status == "running"))
            .unwrap_or(false)
    }
}

/// How long a wake waits for the services to run before dropping the page anyway.
const READY_TIMEOUT: Duration = Duration::from_secs(60);
const READY_POLL: Duration = Duration::from_secs(2);

/// Polls until every service runs or [`READY_TIMEOUT`] passes. True if all run.
async fn wait_running(label_prefix: &str, services: &[(Svc, Arc<dyn DockerEngine>)]) -> bool {
    let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
    let mut pending: Vec<&(Svc, Arc<dyn DockerEngine>)> = services.iter().collect();
    loop {
        let mut still = Vec::new();
        for entry in pending {
            if !is_running(entry.1.as_ref(), label_prefix, &entry.0).await {
                still.push(entry);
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

// ─── Wake ────────────────────────────────────────────────────────────────────

/// What [`wake_core`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeCore {
    /// The environment wasn't dormant (a leftover file was removed).
    AlreadyAwake,
    Woken { org_id: Uuid, woken_at: DateTime<Utc>, service_ids: Vec<Uuid> },
}

fn db_err(e: sqlx::Error) -> AppError {
    AppError::Database(e.to_string())
}

/// Wakes a dormant environment: starts its services (databases first, routed
/// last, restoring `replicas_before_dormant`, min 1), waits for them, commits
/// the DB clear, then removes the dormant file. If a routed service fails to
/// start, everything is stopped again and the environment stays dormant
/// behind its page (an error is returned); another service that fails is
/// recorded as stopped and the wake goes on. The caller holds the claim
/// (`_guard`). Without a configured Traefik dir the file can't be removed, so
/// a dormant environment is left untouched rather than marked awake.
pub async fn wake_core(
    db: &PgPool,
    base: Arc<dyn DockerEngine>,
    label_prefix: &str,
    project_id: Uuid,
    _guard: &Guard,
) -> AppResult<WakeCore> {
    let row: Option<(Uuid, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT org_id, dormant_at FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(db)
            .await
            .map_err(db_err)?;
    let Some((org_id, dormant_at)) = row else {
        return Err(AppError::NotFound(format!("project {project_id} not found")));
    };
    let dir = dynamic_config_dir();
    if dormant_at.is_none() {
        // Self-heal a file left behind by an earlier wake whose removal failed
        // after dormancy was cleared.
        if let Some(dir) = dir {
            if let Err(e) = remove_dormant_file(dir, project_id).await {
                tracing::error!(%project_id, "dormancy: could not remove leftover dormant file: {e}");
            }
        }
        return Ok(WakeCore::AlreadyAwake);
    }
    let Some(dir) = dir else {
        tracing::error!(%project_id, "dormancy: traefik dynamic_config_dir is not set; leaving the environment dormant");
        return Err(AppError::Internal(
            "traefik dynamic_config_dir is not configured; cannot remove the dormant page".into(),
        ));
    };

    let rows: Vec<SvcRow> = sqlx::query_as(&format!(
        "SELECT {} FROM services s
          WHERE s.project_id = $1 AND s.replicas_before_dormant IS NOT NULL",
        SERVICE_COLUMNS.replace("{replicas}", "s.replicas_before_dormant")
    ))
    .bind(project_id)
    .fetch_all(db)
    .await
    .map_err(db_err)?;
    let mut services: Vec<Svc> = rows.into_iter().map(to_svc).collect();
    start_order(&mut services);

    // Each service on its own node's engine (dedicated nodes), `base` otherwise.
    let mut placed: Vec<(Svc, Arc<dyn DockerEngine>)> = Vec::with_capacity(services.len());
    for s in services {
        let d = crate::docker_for_service(db, Arc::clone(&base), s.id).await;
        placed.push((s, d));
    }
    let mut failed: Vec<Uuid> = Vec::new();
    for (s, d) in &placed {
        if let Err(e) = start_one(d.as_ref(), label_prefix, s).await {
            tracing::error!(%project_id, service_id = %s.id, "dormancy: starting service failed: {e}");
            failed.push(s.id);
        }
    }
    let svcs: Vec<Svc> = placed.iter().map(|(s, _)| s.clone()).collect();
    if routed_start_failed(&svcs, &failed) {
        // Back to a consistent sleep: the page stays, `dormant_at` stays, and
        // what did start is stopped again (never running behind the page).
        let mut back: Vec<&(Svc, Arc<dyn DockerEngine>)> = placed.iter().collect();
        back.sort_by_key(|(s, _)| s.tier());
        for (s, d) in back {
            if let Err(e) = stop_one(d.as_ref(), label_prefix, s).await {
                tracing::error!(%project_id, service_id = %s.id, "dormancy: re-stopping after failed wake: {e}");
            }
        }
        return Err(AppError::Docker(format!(
            "could not start routed service(s) {failed:?} of project {project_id}; it stays asleep"
        )));
    }
    let started: Vec<(Svc, Arc<dyn DockerEngine>)> =
        placed.iter().filter(|(s, _)| !failed.contains(&s.id)).cloned().collect();
    if !wait_running(label_prefix, &started).await {
        // The app's own 502 is more honest than "sleeping" from here on.
        tracing::warn!(%project_id, "dormancy: services not all running after {}s, removing the page anyway", READY_TIMEOUT.as_secs());
    }

    let mut tx = db.begin().await.map_err(db_err)?;
    sqlx::query(
        "UPDATE services
            SET status = 'running', replicas = GREATEST(replicas_before_dormant, 1),
                replicas_before_dormant = NULL, updated_at = NOW()
          WHERE project_id = $1 AND replicas_before_dormant IS NOT NULL AND NOT (id = ANY($2))",
    )
    .bind(project_id)
    .bind(&failed)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    // A non-routed service that wouldn't start is recorded as stopped, not
    // running; the rest of the app wakes without it.
    sqlx::query(
        "UPDATE services
            SET status = 'stopped', replicas = 0, replicas_before_dormant = NULL, updated_at = NOW()
          WHERE id = ANY($1)",
    )
    .bind(&failed)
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
    if let Err(e) = remove_dormant_file(dir, project_id).await {
        tracing::error!(%project_id, "dormancy: dormant page left in front of running app {project_id}: {e}");
        return Err(AppError::Internal(format!(
            "could not remove the dormant route for project {project_id}; retry the wake to remove it"
        )));
    }
    Ok(WakeCore::Woken { org_id, woken_at, service_ids: placed.iter().map(|(s, _)| s.id).collect() })
}

/// Records a finished wake for observers: the `env.woken` audit row and, for
/// integration apps, the `app.woken` event. Shared by the API wake and the
/// deploy-triggered wake.
pub async fn announce_woken(
    db: &PgPool,
    org_id: Uuid,
    project_id: Uuid,
    woken_at: DateTime<Utc>,
    service_ids: &[Uuid],
) {
    let _ = sqlx::query(
        r#"INSERT INTO audit_logs
               (id, user_id, actor_type, actor_id, actor_name,
                action, resource_type, resource_id, ip_address, metadata, created_at)
           VALUES ($1, NULL, 'system', NULL, 'dormancy', 'env.woken', 'project', $2, NULL, $3, NOW())"#,
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(serde_json::json!({ "services": service_ids }))
    .execute(db)
    .await;
    let app: Option<(Option<String>, String, Option<String>)> = sqlx::query_as(
        "SELECT o.external_id, a.app_key, p.environment
           FROM projects p
           JOIN integration_apps a ON a.id = p.app_id
           JOIN organizations o ON o.id = p.org_id
          WHERE p.id = $1",
    )
    .bind(project_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    if let Some((org, app, env)) = app {
        shipyard_db::events::emit(
            db,
            shipyard_db::events::Scope::project(org_id, project_id),
            "app.woken",
            serde_json::json!({ "org": org, "app": app, "env": env, "woken_at": woken_at }),
        )
        .await;
    }
}

async fn is_dormant(db: &PgPool, project_id: Uuid) -> Option<bool> {
    match sqlx::query_scalar("SELECT dormant_at IS NOT NULL FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(db)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(%project_id, "dormancy: checking dormancy failed: {e}");
            None
        }
    }
}

async fn wake_claimed_after_deploy(db: &PgPool, base: Arc<dyn DockerEngine>, label_prefix: &str, project_id: Uuid, guard: Guard) {
    match wake_core(db, base, label_prefix, project_id, &guard).await {
        Ok(WakeCore::Woken { org_id, woken_at, service_ids }) => {
            announce_woken(db, org_id, project_id, woken_at, &service_ids).await;
        }
        Ok(WakeCore::AlreadyAwake) => {}
        Err(e) => tracing::error!(%project_id, "dormancy: waking after deploy failed: {e}"),
    }
}

/// How long a deploy waits for a sleep to finish before giving up on waking.
const SLEEP_WAIT_POLL: Duration = Duration::from_secs(2);
const SLEEP_WAIT_MAX: Duration = Duration::from_secs(120);

/// What a finished deploy does about dormancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    WakeNow,
    WaitForSleep,
    Skip,
}

/// Decides from who holds the environment and whether it is dormant. A sleep
/// in flight hasn't set `dormant_at` yet, so the holder wins over `dormant`.
pub fn deploy_act(holder: Option<Op>, dormant: bool) -> Act {
    match (holder, dormant) {
        (Some(Op::Sleep), _) => Act::WaitForSleep,
        (Some(Op::Wake), _) => Act::Skip,
        (None, true) => Act::WakeNow,
        (None, false) => Act::Skip,
    }
}

/// After a successful deploy or rollback: if the environment is dormant, wake
/// all of it (not just the redeployed service), each service on its own node's
/// Docker (`base` is the local engine). A wake already running makes this a
/// no-op; a sleep holding the environment (even before it has committed
/// `dormant_at`) is waited out in the background and the environment is
/// re-checked afterwards. Failures are logged, never returned: the deploy
/// itself succeeded.
pub async fn wake_after_deploy(db: &PgPool, base: Arc<dyn DockerEngine>, label_prefix: &str, project_id: Uuid) {
    // Twice: a claim can lose a race to a sleep that started in between.
    for _ in 0..2 {
        let held = holder(project_id);
        let dormant = held.is_none() && is_dormant(db, project_id).await == Some(true);
        match deploy_act(held, dormant) {
            Act::Skip => return,
            Act::WakeNow => {
                if let Some(guard) = claim(project_id, Op::Wake) {
                    wake_claimed_after_deploy(db, base, label_prefix, project_id, guard).await;
                    return;
                }
            }
            Act::WaitForSleep => break,
        }
    }
    if holder(project_id) != Some(Op::Sleep) {
        return;
    }
    let (db, prefix) = (db.clone(), label_prefix.to_string());
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + SLEEP_WAIT_MAX;
        loop {
            tokio::time::sleep(SLEEP_WAIT_POLL).await;
            if let Some(guard) = claim(project_id, Op::Wake) {
                if is_dormant(&db, project_id).await == Some(true) {
                    wake_claimed_after_deploy(&db, base, &prefix, project_id, guard).await;
                }
                return;
            }
            match holder(project_id) {
                Some(Op::Sleep) if tokio::time::Instant::now() < deadline => {}
                Some(Op::Sleep) => {
                    tracing::warn!(%project_id, "dormancy: gave up waking after deploy while a sleep held the environment");
                    return;
                }
                _ => {
                    tracing::info!(%project_id, "dormancy: a wake took over; skipping deploy wake");
                    return;
                }
            }
        }
    });
}

/// Parses `dormant-<full uuid>.yml` back into the project id; `None` for any
/// other file name.
pub fn parse_dormant_file_name(name: &str) -> Option<Uuid> {
    let id = name.strip_prefix("dormant-")?.strip_suffix(".yml")?;
    let parsed = Uuid::parse_str(id).ok()?;
    (dormant_file_name(parsed) == name).then_some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dormant_file_name_uses_the_full_id() {
        let id = Uuid::parse_str("0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7").unwrap();
        assert_eq!(dormant_file_name(id), "dormant-0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7.yml");
    }

    #[test]
    fn ids_sharing_a_prefix_get_different_files() {
        let a = Uuid::parse_str("0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7").unwrap();
        let b = Uuid::parse_str("0193a1b2-ffff-7e5f-8071-000000000001").unwrap();
        assert_ne!(dormant_file_name(a), dormant_file_name(b));
    }

    #[tokio::test]
    async fn remove_dormant_file_deletes_and_tolerates_missing() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::now_v7();
        let path = dir.path().join(dormant_file_name(id));
        std::fs::write(&path, "http: {}\n").unwrap();
        let d = dir.path().to_str().unwrap();
        remove_dormant_file(d, id).await.unwrap();
        assert!(!path.exists());
        remove_dormant_file(d, id).await.unwrap();
    }

    #[test]
    fn parses_dormant_file_names() {
        let id = Uuid::now_v7();
        assert_eq!(parse_dormant_file_name(&dormant_file_name(id)), Some(id));
        assert_eq!(parse_dormant_file_name("dormant-0193a1b2.yml"), None);
        assert_eq!(parse_dormant_file_name("efg-0193a1b2.yml"), None);
        assert_eq!(parse_dormant_file_name(&format!("dormant-{id}.yaml")), None);
        assert_eq!(parse_dormant_file_name(&format!("dormant-{}.yml", id.simple())), None);
    }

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
    fn deploy_act_covers_all_holder_and_dormancy_combinations() {
        assert_eq!(deploy_act(None, true), Act::WakeNow);
        assert_eq!(deploy_act(None, false), Act::Skip);
        assert_eq!(deploy_act(Some(Op::Sleep), true), Act::WaitForSleep);
        assert_eq!(deploy_act(Some(Op::Sleep), false), Act::WaitForSleep);
        assert_eq!(deploy_act(Some(Op::Wake), true), Act::Skip);
        assert_eq!(deploy_act(Some(Op::Wake), false), Act::Skip);
    }

    #[test]
    fn holder_reports_the_claiming_op() {
        let id = Uuid::now_v7();
        assert_eq!(holder(id), None);
        let g = claim(id, Op::Sleep).unwrap();
        assert_eq!(holder(id), Some(Op::Sleep));
        drop(g);
        let _g = claim(id, Op::Wake).unwrap();
        assert_eq!(holder(id), Some(Op::Wake));
    }

    #[test]
    fn is_waking_only_for_wakes() {
        let id = Uuid::now_v7();
        assert!(!is_waking(id));
        {
            let _g = claim(id, Op::Sleep).unwrap();
            assert!(!is_waking(id));
        }
        let _g = claim(id, Op::Wake).unwrap();
        assert!(is_waking(id));
    }

    fn svc(kind: &str, routed: bool) -> Svc {
        Svc { id: Uuid::now_v7(), kind: kind.into(), directory_path: String::new(), replicas: 1, child: false, routed }
    }

    #[test]
    fn compose_wake_prefers_the_engines_rewritten_file() {
        let all = |_: &str| true;
        assert_eq!(compose_wake_file("/d", all).as_deref(), Some("/d/.shipyard-compose.yml"));
        let only_original = |p: &str| p == "/d/docker-compose.yml";
        assert_eq!(compose_wake_file("/d", only_original).as_deref(), Some("/d/docker-compose.yml"));
        let only_short = |p: &str| p == "/d/compose.yaml";
        assert_eq!(compose_wake_file("/d", only_short).as_deref(), Some("/d/compose.yaml"));
        assert_eq!(compose_wake_file("/d", |_: &str| false), None);
    }

    #[test]
    fn only_a_routed_start_failure_keeps_the_env_asleep() {
        let web = svc("git", true);
        let worker = svc("docker", false);
        let db = svc("database", false);
        let all = vec![web.clone(), worker.clone(), db.clone()];
        assert!(!routed_start_failed(&all, &[]));
        assert!(!routed_start_failed(&all, &[worker.id, db.id]));
        assert!(routed_start_failed(&all, &[web.id]));
        assert!(routed_start_failed(&all, &[db.id, web.id]));
    }

    #[test]
    fn config_images_output_gives_the_refs() {
        let out = "postgres:16\nmy_app-web\n\nghcr.io/acme/api@sha256:abc123\n";
        let mut refs = parse_config_images(out).unwrap();
        refs.sort();
        assert_eq!(refs, ["ghcr.io/acme/api@sha256:abc123", "my_app-web", "postgres:16"]);
    }

    #[test]
    fn config_images_empty_or_garbage_fails_closed() {
        assert!(parse_config_images("").is_err());
        assert!(parse_config_images("  \n\n").is_err());
        assert!(parse_config_images("WARN[0000] The \"TAG\" variable is not set\n").is_err());
        // An unset variable interpolates to nothing.
        assert!(parse_config_images("/app:\n").is_err());
        assert!(parse_config_images("registry.example.com/app:\n").is_err());
        assert!(parse_config_images("${REGISTRY}/app:1\n").is_err());
    }

    #[test]
    fn fallback_refs_cover_pulled_and_built_images() {
        let yaml = "services:\n  web:\n    build: .\n  db:\n    image: postgres:16\n  api:\n    build: ./api\n    image: acme/api:1\n";
        let mut refs = compose_image_refs(yaml, "/data/projects/My_App.v2/").unwrap();
        refs.sort();
        assert_eq!(refs, ["acme/api:1", "my_appv2-web", "my_appv2_web", "postgres:16"]);
    }

    #[test]
    fn fallback_refs_use_the_top_level_name() {
        let yaml = "name: shop\nservices:\n  web:\n    build: .\n";
        let mut refs = compose_image_refs(yaml, "/x/whatever").unwrap();
        refs.sort();
        assert_eq!(refs, ["shop-web", "shop_web"]);
    }

    #[test]
    fn fallback_refs_fail_closed_when_unsure() {
        // Unparseable, or no services at all.
        assert!(compose_image_refs("not: [valid", "/x").is_err());
        assert!(compose_image_refs("version: '3'\n", "/x").is_err());
        // Interpolation the fallback can't resolve.
        assert!(compose_image_refs("services:\n  a:\n    image: ${REGISTRY}/app:${TAG}\n", "/x").is_err());
        assert!(compose_image_refs("services:\n  a:\n    image: app:$TAG\n", "/x").is_err());
        // extends / merge keys / neither image nor build: image unknown.
        assert!(compose_image_refs("services:\n  a:\n    extends:\n      file: base.yml\n      service: web\n", "/x").is_err());
        assert!(compose_image_refs(
            "x-base: &base\n  image: app:1\nservices:\n  a:\n    <<: *base\n",
            "/x"
        )
        .is_err());
        assert!(compose_image_refs("services:\n  a: {}\n", "/x").is_err());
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
