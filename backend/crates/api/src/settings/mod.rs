use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    routing::{delete, get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::sync::OnceLock;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Mutex;
use tokio_stream::wrappers::ReceiverStream;

use shipyard_cloudflare::CloudflareClient;
use shipyard_common::error::AppError;
use shipyard_common::types::ApiResponse;
use shipyard_docker::{ContainerSummary, ImageSummary, NetworkSummary, NodeInfo, ServiceSummary, SwarmJoinTokens, VolumeSummary};
use crate::auth::AuthUser;
use crate::cache;
use crate::error::ApiAppError;
use crate::AppState;

/// Query param for admin routes that need per-org permission checks.
#[derive(Debug, Deserialize)]
struct OrgPermQuery {
    org_id: Option<uuid::Uuid>,
}

const SETTINGS_KEYS: &[&str] = &[
    "main_domain",
    "traefik_network",
    "traefik_entrypoint_http",
    "traefik_entrypoint_https",
    "traefik_cert_resolver",
    "git_github_token",
    "git_gitlab_token",
    "git_bitbucket_token",
    "git_webhook_secret",
    "max_parallel_deployments",
    "smtp_enabled",
    "smtp_host",
    "smtp_port",
    "smtp_username",
    "smtp_password",
    "smtp_from_address",
    "smtp_from_name",
    "smtp_security",
];

const TRAEFIK_CONTAINER: &str = "shipyard-traefik";
const TRAEFIK_STATIC_PATH: &str = "/etc/traefik/traefik.yml";
const TRAEFIK_DYNAMIC_DIR: &str = "/etc/traefik/dynamic";

const NGINX_STATIC_CONTAINER: &str = "shipyard-nginx-static";
const NGINX_CONF_DIR: &str = "/etc/nginx/conf.d";

#[derive(Debug, Serialize, Deserialize)]
pub struct PlatformSettings {
    pub main_domain: Option<String>,
    pub traefik_network: Option<String>,
    pub traefik_entrypoint_http: Option<String>,
    pub traefik_entrypoint_https: Option<String>,
    pub traefik_cert_resolver: Option<String>,
    pub git_github_token: Option<String>,
    pub git_gitlab_token: Option<String>,
    pub git_bitbucket_token: Option<String>,
    pub git_webhook_secret: Option<String>,
    pub max_parallel_deployments: Option<u32>,
    // SMTP
    pub smtp_enabled: Option<bool>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<String>,
    pub smtp_from_address: Option<String>,
    pub smtp_from_name: Option<String>,
    /// "starttls" | "tls" | "none"
    pub smtp_security: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TraefikFileResponse {
    pub path: String,
    pub content: Option<String>,
    pub exists: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TraefikDirEntry {
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct TraefikDynamicResponse {
    pub dir: String,
    pub files: Vec<TraefikDirEntry>,
    pub error: Option<String>,
}

/// Build info baked in at image build time via Docker build-args.
static BUILD_INFO: OnceLock<(String, String, String)> = OnceLock::new();

fn get_build_info() -> &'static (String, String, String) {
    BUILD_INFO.get_or_init(|| {
        let sha  = std::env::var("SHIPYARD_GIT_SHA").unwrap_or_else(|_| "dev".to_string());
        let date = std::env::var("SHIPYARD_BUILD_DATE").unwrap_or_else(|_| "unknown".to_string());
        let repo = std::env::var("SHIPYARD_DOCKER_REPO").unwrap_or_default();
        (sha, date, repo)
    })
}

/// In-memory cache for the Docker Hub update check (TTL: 1 hour).
static VERSION_CACHE: OnceLock<Mutex<Option<(Instant, VersionInfo)>>> = OnceLock::new();

fn version_cache() -> &'static Mutex<Option<(Instant, VersionInfo)>> {
    VERSION_CACHE.get_or_init(|| Mutex::new(None))
}

#[derive(Debug, Clone, Serialize)]
pub struct VersionInfo {
    pub current: String,
    pub git_sha: String,
    pub build_date: String,
    pub update_available: bool,
    /// Newest stable release published to the registry (`1.4.2`).
    pub latest: Option<String>,
    pub release_url: Option<String>,
    /// Changelog of every stable release newer than the running version,
    /// newest first, from the GitHub Releases of the Shipyard repo.
    pub changelog: Vec<ReleaseNote>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReleaseNote {
    pub version: String,
    pub name: String,
    pub published_at: Option<String>,
    pub body: String,
    pub url: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings", get(get_settings).put(update_settings))
        .route("/settings/smtp", get(get_smtp_settings).put(update_smtp_settings))
        .route("/settings/deployments", get(get_deployments_settings).put(update_deployments_settings))
        .route("/settings/traefik/static", get(get_traefik_static).put(update_traefik_static))
        .route("/settings/traefik/dynamic", get(list_traefik_dynamic))
        .route("/settings/traefik/dynamic/:filename", get(get_traefik_dynamic_file).put(update_traefik_dynamic_file))
        .route("/settings/traefik/logs/stream", get(traefik_log_stream))
        .route("/admin/version", get(get_version))
        .route("/admin/update", post(trigger_update))
        .route("/admin/update/stream", get(update_stream))
        .route("/admin/mqtt/clients", get(mqtt_clients))
        .route("/admin/mqtt/subscriptions", get(mqtt_subscriptions))
        .route("/admin/mqtt/topics", get(mqtt_topics))
        .route("/admin/system", get(system_info))
        .route("/admin/system/stream", get(system_info_stream))
        .route("/admin/system/resource-breakdown", get(system_resource_breakdown))
        .route("/admin/system/metrics-agent/reconcile", post(reconcile_metrics_agent))
        .route("/admin/docker/containers", get(docker_containers))
        .route("/admin/docker/containers/prune", post(docker_prune_containers))
        .route("/admin/docker/services", get(docker_services))
        .route("/admin/docker/volumes", get(docker_volumes))
        .route("/admin/docker/volumes/prune", post(docker_prune_volumes))
        .route("/admin/docker/containers/resource-stats", get(docker_container_resource_stats))
        .route("/admin/docker/networks", get(docker_networks))
        .route("/admin/docker/images", get(docker_images))
        .route("/admin/docker/images/prune", post(docker_prune_images))
        .route("/admin/docker/nodes", get(docker_nodes))
        .route("/admin/docker/swarm/join-tokens", get(docker_swarm_join_tokens))
        .route("/admin/nginx-static/confs", get(list_nginx_static_confs))
        .route("/admin/nginx-static/confs/:name", get(get_nginx_static_conf).put(update_nginx_static_conf))
        .route("/admin/nginx-static/logs/stream", get(nginx_static_log_stream))
        .route("/admin/host-ip", get(get_host_ip))
        .route("/admin/api-keys", get(list_api_keys).post(create_api_key))
        .route("/admin/api-keys/:key_id", delete(revoke_api_key))
        .route("/admin/deployments", get(list_all_deployments))
        .route("/admin/smtp/test", post(test_smtp))
        .route("/admin/db/tables", get(list_db_tables))
        .route("/admin/db/tables/:table_name", delete(drop_db_table))
        .route("/admin/db/tables/:table_name/columns", get(list_table_columns))
        .route("/admin/db/tables/:table_name/rows", get(list_table_rows))
        .route("/admin/db/tables/:table_name/rows/:pk_value", axum::routing::patch(update_table_row).delete(delete_table_row))
        .route("/admin/db/logs/clear", post(clear_db_logs))
        .route("/admin/db/users", get(list_db_users))
        .route("/admin/db/query", post(run_admin_db_query))
        .route("/admin/sandbox/preview-dns", get(get_sandbox_preview_dns).put(set_sandbox_preview_dns_owner))
        .route("/admin/sandbox/preview-dns/sync", post(sync_sandbox_preview_dns))
}

// ── Helpers ─────────────────────────────────────────────────────────────────

async fn load_settings(state: &AppState) -> Result<PlatformSettings, ApiAppError> {
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT key, value FROM system_config WHERE key = ANY($1)",
    )
    .bind(SETTINGS_KEYS)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let mut map: std::collections::HashMap<String, String> = rows
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
        .collect();

    Ok(PlatformSettings {
        main_domain:              map.remove("main_domain").or_else(|| std::env::var("DOMAIN").ok()),
        traefik_network:          map.remove("traefik_network").or_else(|| Some(state.config.traefik.network.clone())),
        traefik_entrypoint_http:  map.remove("traefik_entrypoint_http").or_else(|| Some(state.config.traefik.entrypoint_http.clone())),
        traefik_entrypoint_https: map.remove("traefik_entrypoint_https").or_else(|| Some(state.config.traefik.entrypoint_https.clone())),
        traefik_cert_resolver:    map.remove("traefik_cert_resolver").or_else(|| Some(state.config.traefik.cert_resolver.clone())),
        git_github_token:         map.remove("git_github_token"),
        git_gitlab_token:         map.remove("git_gitlab_token"),
        git_bitbucket_token:      map.remove("git_bitbucket_token"),
        git_webhook_secret:       map.remove("git_webhook_secret"),
        max_parallel_deployments: map.remove("max_parallel_deployments")
            .and_then(|v| v.parse::<u32>().ok()),
        smtp_enabled:      map.remove("smtp_enabled").map(|v| v == "true")
                              .or(Some(state.config.smtp.enabled)),
        smtp_host:         map.remove("smtp_host").or_else(|| Some(state.config.smtp.host.clone()).filter(|s| !s.is_empty())),
        smtp_port:         map.remove("smtp_port").and_then(|v| v.parse::<u16>().ok())
                              .or(Some(state.config.smtp.port)),
        smtp_username:     map.remove("smtp_username").or_else(|| Some(state.config.smtp.username.clone()).filter(|s| !s.is_empty())),
        smtp_password:     map.remove("smtp_password"),
        smtp_from_address: map.remove("smtp_from_address").or_else(|| Some(state.config.smtp.from_address.clone()).filter(|s| !s.is_empty())),
        smtp_from_name:    map.remove("smtp_from_name").or_else(|| Some(state.config.smtp.from_name.clone()).filter(|s| !s.is_empty())),
        smtp_security:     map.remove("smtp_security").or_else(|| Some(state.config.smtp.security.clone())),
    })
}

fn is_yaml(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".yml") || lower.ends_with(".yaml")
}

fn validate_traefik_dynamic_filename(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.starts_with('.') {
        return Err("Invalid filename");
    }
    if !is_yaml(name) {
        return Err("Only .yml and .yaml files are accessible");
    }
    Ok(())
}

fn validate_nginx_static_filename(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.starts_with('.') {
        return Err("Invalid filename");
    }
    if !name.to_ascii_lowercase().ends_with(".conf") {
        return Err("Only .conf files are accessible");
    }
    Ok(())
}

/// Run a command inside a named container via `docker exec`.
async fn docker_exec_container(container: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd_args = vec!["exec", container];
    cmd_args.extend_from_slice(args);
    let out = tokio::process::Command::new("docker")
        .args(&cmd_args)
        .output()
        .await
        .map_err(|e| format!("failed to spawn docker: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Write data into a file inside a named container via `docker exec -i <container> sh -c "cat > <path>"`.
async fn docker_write_container_file(container: &str, path: &str, content: &str) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let sh_cmd = format!("cat > '{}'", path.replace('\'', "'\\''"));
    let mut child = tokio::process::Command::new("docker")
        .args(["exec", "-i", container, "sh", "-c", &sh_cmd])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn docker: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(content.as_bytes())
            .await
            .map_err(|e| format!("failed to write stdin to docker: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("failed to flush stdin to docker: {e}"))?;
    }

    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("docker exec wait failed: {e}"))?;

    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(stderr.trim().to_string())
    }
}

/// Run a command inside the Traefik container via `docker exec`.
/// Returns stdout on success, or an error string on failure.
async fn docker_exec(args: &[&str]) -> Result<String, String> {
    let mut cmd_args = vec!["exec", TRAEFIK_CONTAINER];
    cmd_args.extend_from_slice(args);

    let out = tokio::process::Command::new("docker")
        .args(&cmd_args)
        .output()
        .await
        .map_err(|e| format!("failed to spawn docker: {e}"))?;

    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(stderr.trim().to_string())
    }
}

// ── Handlers ─────────────────────────────────────────────────────────────────

async fn get_settings(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<PlatformSettings>>, ApiAppError> {
    const CACHE_KEY: &str = "settings";
    const CACHE_TTL: u64 = 60;

    if let Some(cached) = cache::get(&state.redis, CACHE_KEY).await {
        if let Ok(settings) = serde_json::from_str::<PlatformSettings>(&cached) {
            return Ok(Json(ApiResponse::ok(settings)));
        }
    }

    let settings = load_settings(&state).await?;

    if let Ok(json) = serde_json::to_string(&settings) {
        cache::set(&state.redis, CACHE_KEY, &json, CACHE_TTL).await;
    }

    Ok(Json(ApiResponse::ok(settings)))
}

async fn update_settings(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PlatformSettings>,
) -> Result<Json<ApiResponse<PlatformSettings>>, ApiAppError> {
    if !superadmin_bypass(&state.db, auth.user_id).await {
        let is_owner: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
            "SELECT TRUE FROM org_members WHERE user_id = $1 AND role = 'owner' LIMIT 1",
        )
        .bind(auth.user_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        if is_owner.is_none() {
            return Err(ApiAppError(AppError::Forbidden(
                "Only platform owners or superadmins can update settings".to_string(),
            )));
        }
    }

    let pairs: Vec<(&str, Option<String>)> = vec![
        ("main_domain",              body.main_domain.clone()),
        ("traefik_network",          body.traefik_network.clone()),
        ("traefik_entrypoint_http",  body.traefik_entrypoint_http.clone()),
        ("traefik_entrypoint_https", body.traefik_entrypoint_https.clone()),
        ("traefik_cert_resolver",    body.traefik_cert_resolver.clone()),
        ("git_github_token",         body.git_github_token.clone()),
        ("git_gitlab_token",         body.git_gitlab_token.clone()),
        ("git_bitbucket_token",      body.git_bitbucket_token.clone()),
        ("git_webhook_secret",       body.git_webhook_secret.clone()),
        ("max_parallel_deployments", body.max_parallel_deployments.map(|v| v.to_string())),
        ("smtp_enabled",             body.smtp_enabled.map(|v| v.to_string())),
        ("smtp_host",                body.smtp_host.clone()),
        ("smtp_port",                body.smtp_port.map(|v| v.to_string())),
        ("smtp_username",            body.smtp_username.clone()),
        ("smtp_password",            body.smtp_password.clone()),
        ("smtp_from_address",        body.smtp_from_address.clone()),
        ("smtp_from_name",           body.smtp_from_name.clone()),
    ];

    for (key, val) in pairs {
        if let Some(v) = val {
            sqlx::query(
                "INSERT INTO system_config (key, value, updated_at) VALUES ($1, $2, NOW())
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
            )
            .bind(key)
            .bind(Value::String(v))
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        }
    }

    cache::del(&state.redis, "settings").await;

    let mqtt_payload = shipyard_common::types::MqttPayload::new("settings.traefik.updated");
    state.mqtt.publish_status("settings/traefik", &mqtt_payload).await.ok();

    get_settings(auth, State(state)).await
}

async fn require_keys_perm(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>, write: bool) -> Result<uuid::Uuid, ApiAppError> {
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let suffix = if write { "keys:write" } else { "keys:read" };
    let perm = format!("shipyard:{org_id}:{suffix}");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &perm)
        .await
        .map_err(ApiAppError)?;
    Ok(org_id)
}

async fn require_deployments_perm(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>, write: bool) -> Result<(), ApiAppError> {
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let suffix = if write { "deployments:write" } else { "deployments:read" };
    let perm = format!("shipyard:{org_id}:{suffix}");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &perm)
        .await
        .map_err(ApiAppError)
}

async fn require_smtp_perm(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>, write: bool) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let suffix = if write { "smtp:write" } else { "smtp:read" };
    let perm = format!("shipyard:{org_id}:{suffix}");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &perm)
        .await
        .map_err(ApiAppError)
}

async fn get_smtp_settings(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<PlatformSettings>>, ApiAppError> {
    require_smtp_perm(&state.db, &auth, q.org_id, false).await?;
    let settings = load_settings(&state).await?;
    Ok(Json(ApiResponse::ok(settings)))
}

async fn update_smtp_settings(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
    Json(body): Json<PlatformSettings>,
) -> Result<Json<ApiResponse<PlatformSettings>>, ApiAppError> {
    require_smtp_perm(&state.db, &auth, q.org_id, true).await?;

    let pairs: Vec<(&str, Option<String>)> = vec![
        ("smtp_enabled",      body.smtp_enabled.map(|v| v.to_string())),
        ("smtp_host",         body.smtp_host.clone()),
        ("smtp_port",         body.smtp_port.map(|v| v.to_string())),
        ("smtp_username",     body.smtp_username.clone()),
        ("smtp_password",     body.smtp_password.clone()),
        ("smtp_from_address", body.smtp_from_address.clone()),
        ("smtp_from_name",    body.smtp_from_name.clone()),
        ("smtp_security",     body.smtp_security.clone()),
    ];

    for (key, val) in pairs {
        if let Some(v) = val {
            sqlx::query(
                "INSERT INTO system_config (key, value, updated_at) VALUES ($1, $2, NOW())
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
            )
            .bind(key)
            .bind(Value::String(v))
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        }
    }

    cache::del(&state.redis, "settings").await;

    let settings = load_settings(&state).await?;
    Ok(Json(ApiResponse::ok(settings)))
}

/// GET /settings/traefik/static
async fn get_traefik_static(
    _auth: AuthUser,
    _state: State<AppState>,
) -> Result<Json<ApiResponse<TraefikFileResponse>>, ApiAppError> {
    let resp = match docker_exec(&["cat", TRAEFIK_STATIC_PATH]).await {
        Ok(content) => TraefikFileResponse {
            path: TRAEFIK_STATIC_PATH.to_string(),
            content: Some(content),
            exists: true,
            error: None,
        },
        Err(e) => {
            let exists = !e.contains("No such file") && !e.contains("no such file");
            TraefikFileResponse {
                path: TRAEFIK_STATIC_PATH.to_string(),
                content: None,
                exists,
                error: Some(e),
            }
        }
    };
    Ok(Json(ApiResponse::ok(resp)))
}

/// GET /settings/traefik/dynamic — list .yml files from inside the container
async fn list_traefik_dynamic(
    _auth: AuthUser,
    _state: State<AppState>,
) -> Result<Json<ApiResponse<TraefikDynamicResponse>>, ApiAppError> {
    let mut resp = TraefikDynamicResponse {
        dir: TRAEFIK_DYNAMIC_DIR.to_string(),
        files: vec![],
        error: None,
    };

    match docker_exec(&["ls", "-1", TRAEFIK_DYNAMIC_DIR]).await {
        Err(e) => { resp.error = Some(e); }
        Ok(output) => {
            let mut files: Vec<TraefikDirEntry> = output
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && is_yaml(l))
                .map(|l| TraefikDirEntry { name: l.to_string() })
                .collect();
            files.sort_by(|a, b| a.name.cmp(&b.name));
            resp.files = files;
        }
    }

    Ok(Json(ApiResponse::ok(resp)))
}

/// GET /settings/traefik/dynamic/:filename — read one dynamic config file from the container
async fn get_traefik_dynamic_file(
    _auth: AuthUser,
    _state: State<AppState>,
    Path(filename): Path<String>,
) -> Result<Json<ApiResponse<TraefikFileResponse>>, ApiAppError> {
    validate_traefik_dynamic_filename(&filename)
        .map_err(|e| ApiAppError(AppError::BadRequest(e.to_string())))?;

    let path = format!("{}/{}", TRAEFIK_DYNAMIC_DIR, filename);

    let resp = match docker_exec(&["cat", &path]).await {
        Ok(content) => TraefikFileResponse {
            path,
            content: Some(content),
            exists: true,
            error: None,
        },
        Err(e) => {
            let exists = !e.contains("No such file") && !e.contains("no such file");
            TraefikFileResponse { path, content: None, exists, error: Some(e) }
        }
    };
    Ok(Json(ApiResponse::ok(resp)))
}

#[derive(Debug, Deserialize)]
pub struct UpdateConfigFileRequest {
    pub content: String,
}

/// PUT /settings/traefik/static
async fn update_traefik_static(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<UpdateConfigFileRequest>,
) -> Result<Json<ApiResponse<TraefikFileResponse>>, ApiAppError> {
    require_traefik_manage(&state.db, &auth).await?;

    // Validate YAML syntax before writing
    let _: serde_yaml::Value = serde_yaml::from_str(&body.content)
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("Invalid YAML syntax: {e}"))))?;

    docker_write_container_file(TRAEFIK_CONTAINER, TRAEFIK_STATIC_PATH, &body.content)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to write {TRAEFIK_STATIC_PATH}: {e}"))))?;

    Ok(Json(ApiResponse::ok(TraefikFileResponse {
        path: TRAEFIK_STATIC_PATH.to_string(),
        content: Some(body.content),
        exists: true,
        error: None,
    })))
}

/// PUT /settings/traefik/dynamic/:filename
async fn update_traefik_dynamic_file(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(filename): Path<String>,
    Json(body): Json<UpdateConfigFileRequest>,
) -> Result<Json<ApiResponse<TraefikFileResponse>>, ApiAppError> {
    require_traefik_manage(&state.db, &auth).await?;

    validate_traefik_dynamic_filename(&filename)
        .map_err(|e| ApiAppError(AppError::BadRequest(e.to_string())))?;

    // Validate YAML syntax before writing
    let _: serde_yaml::Value = serde_yaml::from_str(&body.content)
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("Invalid YAML syntax: {e}"))))?;

    let path = format!("{}/{}", TRAEFIK_DYNAMIC_DIR, filename);

    docker_write_container_file(TRAEFIK_CONTAINER, &path, &body.content)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to write {path}: {e}"))))?;

    Ok(Json(ApiResponse::ok(TraefikFileResponse {
        path,
        content: Some(body.content),
        exists: true,
        error: None,
    })))
}

/// GET /settings/traefik/logs/stream — real-time SSE stream of Traefik container logs
async fn traefik_log_stream(
    _auth: AuthUser,
    _state: State<AppState>,
) -> Sse<ReceiverStream<Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(128);

    tokio::spawn(async move {
        let mut child = match tokio::process::Command::new("docker")
            .args(["logs", "-f", "--tail=200", TRAEFIK_CONTAINER])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                let _ = tx
                    .send(Ok(Event::default()
                        .event("error")
                        .data(format!("Failed to start docker logs: {e}"))))
                    .await;
                return;
            }
        };

        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");

        // Stream both stdout and stderr into the same channel.
        // Traefik process logs go to stderr; access logs go to stdout.
        let tx_out = tx.clone();
        let tx_err = tx.clone();
        let tx_closed = tx.clone();
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            tx_closed.closed().await;
            let _ = cancel_tx.send(());
        });

        let mut h_out = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_out.send(Ok(Event::default().data(line))).await.is_err() {
                    break;
                }
            }
        });

        let mut h_err = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_err.send(Ok(Event::default().data(line))).await.is_err() {
                    break;
                }
            }
        });

        tokio::select! {
            _ = async { tokio::join!(&mut h_out, &mut h_err) } => {}
            _ = &mut cancel_rx => {
                h_out.abort();
                h_err.abort();
            }
        }
        let _ = child.kill().await;
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default())
}

// ── Version check ────────────────────────────────────────────────────────────

/// GET /admin/version[?force=true]
///
/// Returns the running git SHA, build date, and whether a newer image exists
/// on Docker Hub. Result is cached for 1 hour; pass ?force=true to bypass.
async fn get_version(
    _auth: AuthUser,
    State(_state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<VersionInfo>>, ApiAppError> {
    let (git_sha, build_date, docker_repo) = get_build_info();
    let current = env!("CARGO_PKG_VERSION").to_string();
    let force = params.get("force").map(|v| v == "true" || v == "1").unwrap_or(false);

    let cache = version_cache();
    let mut guard = cache.lock().await;

    if !force {
        if let Some((fetched_at, info)) = guard.as_ref() {
            if fetched_at.elapsed() < std::time::Duration::from_secs(3600) {
                return Ok(Json(ApiResponse::ok(info.clone())));
            }
        }
    }

    let latest = fetch_latest_release(docker_repo).await;
    let changelog = fetch_changelog(&current).await;
    let update_available = latest
        .as_ref()
        .map(|l| shipyard_common::version::update_available(&current, l))
        .unwrap_or(false);

    let info = VersionInfo {
        current,
        git_sha: git_sha.clone(),
        build_date: build_date.clone(),
        update_available,
        release_url: latest
            .as_ref()
            .map(|l| format!("https://github.com/triandamai/shipyard/releases/tag/v{l}")),
        latest: latest.map(|l| l.to_string()),
        changelog,
    };

    *guard = Some((Instant::now(), info.clone()));
    Ok(Json(ApiResponse::ok(info)))
}

/// Newest stable release tag (`MAJOR.MINOR.PATCH`) in the platform's registry
/// repository. Non-version tags (`latest`, `edge`, commit SHAs) are ignored, so
/// the updater compares versions, never hashes.
async fn fetch_latest_release(repo: &str) -> Option<shipyard_common::version::Version> {
    if repo.is_empty() {
        return None;
    }
    let url = format!(
        "https://hub.docker.com/v2/repositories/{repo}/tags/?page_size=100&ordering=last_updated"
    );
    let client = reqwest::Client::builder()
        .user_agent(format!("shipyard/{}", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .ok()?;
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    latest_from_hub_tags(&body)
}

/// Release notes come from the GitHub Releases of the Shipyard repository
/// (`SHIPYARD_RELEASES_REPO` overrides `owner/name` for forks).
async fn fetch_changelog(current: &str) -> Vec<ReleaseNote> {
    let repo = std::env::var("SHIPYARD_RELEASES_REPO")
        .ok()
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| "triandamai/shipyard".to_string());
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
    let Ok(client) = reqwest::Client::builder()
        .user_agent(format!("shipyard/{}", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(8))
        .build()
    else {
        return Vec::new();
    };
    let Ok(resp) = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    match resp.json::<serde_json::Value>().await {
        Ok(body) => releases_since(&body, current),
        Err(_) => Vec::new(),
    }
}

/// Stable, published releases newer than `current`, newest first. When the
/// running build has no parseable version (a dev build) only the five newest
/// are returned so the page doesn't dump the whole history.
fn releases_since(body: &serde_json::Value, current: &str) -> Vec<ReleaseNote> {
    use shipyard_common::version::Version;
    let cur = Version::parse(current);
    let mut notes: Vec<(Version, ReleaseNote)> = body
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or(&[])
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            let v = Version::parse(tag)?;
            if !v.is_stable() || cur.as_ref().is_some_and(|c| &v <= c) {
                return None;
            }
            Some((
                v.clone(),
                ReleaseNote {
                    version: v.to_string(),
                    name: r["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(tag).to_string(),
                    published_at: r["published_at"].as_str().map(str::to_string),
                    body: r["body"].as_str().unwrap_or("").to_string(),
                    url: r["html_url"].as_str().unwrap_or("").to_string(),
                },
            ))
        })
        .collect();
    notes.sort_by(|a, b| b.0.cmp(&a.0));
    let limit = if cur.is_some() { usize::MAX } else { 5 };
    notes.into_iter().take(limit).map(|(_, n)| n).collect()
}

fn latest_from_hub_tags(body: &serde_json::Value) -> Option<shipyard_common::version::Version> {
    let names = body["results"]
        .as_array()?
        .iter()
        .filter_map(|t| t["name"].as_str());
    shipyard_common::version::latest_release(names, false)
}

/// Rewrite `KEY=image:tag` lines for `keys` so each image is pinned to `tag`.
/// Other lines are untouched; a key that is not present is not added.
fn pin_dotenv_images(content: &str, keys: &[&str], tag: &str) -> String {
    let mut out: Vec<String> = content
        .lines()
        .map(|line| {
            for k in keys {
                if let Some(val) = line.strip_prefix(&format!("{k}=")) {
                    return format!("{k}={}", shipyard_common::version::with_tag(val.trim(), tag));
                }
            }
            line.to_string()
        })
        .collect();
    if content.ends_with('\n') {
        out.push(String::new());
    }
    out.join("\n")
}

// ── Self-update ───────────────────────────────────────────────────────────────

const COMPOSE_DIR: &str = "/opt/shipyard";
const DOTENV_PATH: &str = "/opt/shipyard/.env";

/// Parse an `image:tag` string into `(image, tag)`.
fn parse_image_ref(val: &str) -> Option<(String, String)> {
    let val = val.trim();
    if val.is_empty() { return None; }
    // rfind so we split on the last colon (handles registry:port/image:tag)
    if let Some(pos) = val.rfind(':') {
        Some((val[..pos].to_string(), val[pos + 1..].to_string()))
    } else {
        Some((val.to_string(), "latest".to_string()))
    }
}

/// Resolve images to pull.
///
/// Tries two sources in order:
/// 1. Reads `/opt/shipyard/.env` directly — the file is always mounted and is the
///    authoritative source, updated when pinning releases.
/// 2. Process env vars `BACKEND_IMAGE` / `FRONTEND_IMAGE` (fallback if .env is missing).
fn read_dotenv_key(content: &str, key: &str) -> String {
    let prefix = format!("{key}=");
    content
        .lines()
        .find(|l| l.starts_with(prefix.as_str()))
        .and_then(|l| l.strip_prefix(prefix.as_str()))
        .unwrap_or("")
        .trim()
        .to_string()
}

fn resolve_image_key(content: &str, key: &str) -> Option<(String, String)> {
    // .env file takes priority as it reflects pinned release updates; fall back to process env var.
    let val = read_dotenv_key(content, key);
    let val = if val.is_empty() {
        std::env::var(key).unwrap_or_default().trim().to_string()
    } else {
        val
    };
    parse_image_ref(&val)
}

const IMAGE_KEYS: &[&str] = &["BACKEND_IMAGE", "FRONTEND_IMAGE", "EDGE_RUNTIME_IMAGE"];

fn images_to_pull() -> Vec<(String, String)> {
    const KEYS: &[&str] = IMAGE_KEYS;
    let content = std::fs::read_to_string(DOTENV_PATH).unwrap_or_default();
    KEYS.iter().filter_map(|k| resolve_image_key(&content, k)).collect()
}

fn edge_runtime_image() -> Option<String> {
    let content = std::fs::read_to_string(DOTENV_PATH).unwrap_or_default();
    resolve_image_key(&content, "EDGE_RUNTIME_IMAGE").map(|(img, tag)| format!("{img}:{tag}"))
}

/// Before restarting the platform, make every running project service's
/// image-declared data paths (e.g. Postgres' `/var/lib/postgresql/data`)
/// persistent, so project data survives if the update causes Swarm to replace
/// their containers. The update only restarts Shipyard's own compose stack,
/// but a container replaced without a persistent volume starts empty.
///
/// Returns progress lines, or an error naming the services that could not be
/// secured — the update must not proceed in that case.
async fn secure_project_data(state: &AppState) -> Result<Vec<String>, String> {
    // Swarm-backed service types only; compose, static, edge and sandbox
    // services don't run as `<prefix>-<id>` Swarm services.
    let service_ids: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM services
         WHERE type::text IN ('git', 'docker', 'manual', 'database')
           AND service_parent_id IS NULL",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| format!("Could not list project services: {e}"))?;

    let engine = shipyard_engine::DeploymentEngine::new(
        std::sync::Arc::clone(&state.docker),
        state.db.clone(),
        std::sync::Arc::clone(&state.mqtt),
        state.config.docker.label_prefix.clone(),
        state.config.traefik.network.clone(),
        state.config.auth.secret_key.clone(),
        state.config.docker.port_proxy,
        state.config.data_dir.clone(),
        state.config.static_server.retention_versions,
    );

    let mut lines = Vec::new();
    let mut failed = Vec::new();
    for (id, name) in service_ids {
        match engine.secure_service_storage(id).await {
            Ok(0) => {}
            Ok(n) => lines.push(format!(
                "[shipyard] ✓ {name}: attached {n} persistent volume(s) to keep its data"
            )),
            Err(e) => {
                tracing::error!(service_id = %id, "secure_service_storage failed: {e}");
                failed.push(format!("{name} ({e})"));
            }
        }
    }

    if !failed.is_empty() {
        return Err(format!(
            "Update aborted: could not make data persistent for: {}. \
             Add a volume for these services' data paths, then retry.",
            failed.join(", ")
        ));
    }
    Ok(lines)
}

/// Pin the platform images in `.env` to the newest stable release so installs
/// run an exact version (`repo:1.4.2`) instead of a moving tag or a commit
/// hash. Returns `None` when no release is published (or the registry is
/// unreachable); the caller must then refuse to update rather than pull a
/// moving tag, which would never look different from what is running.
async fn pin_to_latest_release() -> Option<String> {
    let (_, _, repo) = get_build_info();
    let latest = fetch_latest_release(repo).await?.to_string();
    let content = std::fs::read_to_string(DOTENV_PATH).ok()?;
    let pinned = pin_dotenv_images(&content, IMAGE_KEYS, &latest);
    if pinned != content {
        if let Err(e) = std::fs::write(DOTENV_PATH, &pinned) {
            tracing::warn!("Could not pin images to {latest} in {DOTENV_PATH}: {e}");
            return None;
        }
    }
    // Update process environment variables so any caller in the current process also sees the updated pinned tag.
    for &key in IMAGE_KEYS {
        let val = read_dotenv_key(&pinned, key);
        if !val.is_empty() {
            std::env::set_var(key, val);
        }
    }
    Some(latest)
}

/// Core update logic shared by the streaming and one-shot handlers.
/// Pulls all platform images via the Docker API (no docker CLI required),
/// then spawns a detached `docker:cli` container to run `docker compose up -d`.
async fn run_platform_update(
    state: &AppState,
    tx: &tokio::sync::mpsc::Sender<Result<Event, Infallible>>,
) -> bool {
    match pin_to_latest_release().await {
        Some(v) => {
            let _ = tx.send(Ok(Event::default().data(format!("[shipyard] Updating to release {v}")))).await;
        }
        None => {
            let _ = tx.send(Ok(Event::default().event("error").data(
                "No published release found (registry unreachable or no X.Y.Z tags). Nothing was changed."
            ))).await;
            return false;
        }
    }
    let images = images_to_pull();
    if images.is_empty() {
        let _ = tx.send(Ok(Event::default().event("error").data(
            "No images configured — BACKEND_IMAGE or FRONTEND_IMAGE env vars are not set."
        ))).await;
        return false;
    }

    for (image, tag) in &images {
        let msg = format!("[shipyard] Pulling {image}:{tag}…");
        if tx.send(Ok(Event::default().data(msg))).await.is_err() { return false; }

        let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<String>(256);
        let pull_fut = state.docker.pull_image_stream(image, tag, line_tx);

        let tx_fwd = tx.clone();
        let forward = tokio::spawn(async move {
            while let Some(line) = line_rx.recv().await {
                if tx_fwd.send(Ok(Event::default().data(line))).await.is_err() { break; }
            }
        });

        let pull_result = pull_fut.await;
        let _ = forward.await;

        match pull_result {
            Ok(_) => {
                let ok_msg = format!("[shipyard] ✓ {image}:{tag} up to date");
                if tx.send(Ok(Event::default().data(ok_msg))).await.is_err() { return false; }
            }
            Err(e) => {
                let _ = tx.send(Ok(Event::default().event("error").data(
                    format!("Failed to pull {image}:{tag}: {e}")
                ))).await;
                return false;
            }
        }
    }

    if tx.send(Ok(Event::default().data(
        "[shipyard] Checking project services for unpersisted data…"
    ))).await.is_err() {
        return false;
    }
    match secure_project_data(state).await {
        Ok(lines) => {
            for line in lines {
                if tx.send(Ok(Event::default().data(line))).await.is_err() { return false; }
            }
        }
        Err(e) => {
            let _ = tx.send(Ok(Event::default().event("error").data(e))).await;
            return false;
        }
    }

    if tx.send(Ok(Event::default().data(
        "[shipyard] All images pulled. Spawning detached updater to restart services…"
    ))).await.is_err() {
        return false;
    }

    match state.docker.spawn_compose_restart(COMPOSE_DIR).await {
        Ok(_) => {}
        Err(e) => {
            let _ = tx.send(Ok(Event::default().event("error").data(
                format!("Failed to start updater container: {e}")
            ))).await;
            return false;
        }
    }

    // Roll-update any running shipyard-edge-* Swarm services to the new image.
    if let Some(edge_image) = edge_runtime_image() {
        match state.docker.list_services().await {
            Ok(services) => {
                // list_services() stores the service name in the .id field.
                let edge_svcs: Vec<String> = services
                    .into_iter()
                    .filter(|s| s.id.starts_with("shipyard-edge-"))
                    .map(|s| s.id)
                    .collect();

                for svc in &edge_svcs {
                    let msg = format!("[shipyard] Updating edge runtime {svc}…");
                    if tx.send(Ok(Event::default().data(msg))).await.is_err() {
                        return false;
                    }
                    if let Err(e) = state.docker.update_service_image(svc, &edge_image).await {
                        tracing::warn!("Failed to update edge service {svc}: {e}");
                    }
                }

                if !edge_svcs.is_empty() {
                    let _ = tx.send(Ok(Event::default().data(
                        format!("[shipyard] ✓ {} edge runtime(s) updated", edge_svcs.len())
                    ))).await;
                }
            }
            Err(e) => {
                tracing::warn!("Could not list services for edge runtime update: {e}");
            }
        }
    }

    let _ = tx.send(Ok(Event::default().event("done").data(
        "Update complete. Services will restart in ~5 seconds."
    ))).await;
    *version_cache().lock().await = None;
    true
}

/// POST /admin/update — one-shot update (kept for backwards compat).
async fn trigger_update(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_update_perm(&state, &auth).await?;
    tracing::info!(user_id = %auth.user_id, "Platform update triggered (one-shot)");

    if pin_to_latest_release().await.is_none() {
        return Err(ApiAppError(AppError::Internal(
            "No published release found (registry unreachable or no X.Y.Z tags). Nothing was changed.".to_string(),
        )));
    }
    let images = images_to_pull();
    if images.is_empty() {
        return Err(ApiAppError(AppError::Internal(
            "No images configured — BACKEND_IMAGE or FRONTEND_IMAGE env vars are not set.".to_string(),
        )));
    }

    let mut output: Vec<String> = Vec::new();

    for (image, tag) in &images {
        output.push(format!("[shipyard] Pulling {image}:{tag}…"));
        match state.docker.pull_image(image, tag, None).await {
            Ok(lines) => {
                output.extend(lines);
                output.push(format!("[shipyard] ✓ {image}:{tag} up to date"));
            }
            Err(e) => {
                return Err(ApiAppError(AppError::Internal(format!(
                    "Failed to pull {image}:{tag}: {e}"
                ))));
            }
        }
    }

    output.extend(
        secure_project_data(&state)
            .await
            .map_err(|e| ApiAppError(AppError::Internal(e)))?,
    );

    output.push("[shipyard] Spawning detached updater to restart services…".to_string());

    state
        .docker
        .spawn_compose_restart(COMPOSE_DIR)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to start updater: {e}"))))?;

    *version_cache().lock().await = None;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Update complete. Services will restart in ~5 seconds.",
        "output": output.join("\n"),
    }))))
}

/// GET /admin/update/stream — SSE stream of update progress.
///
/// Pulls platform images via the Docker API and streams progress line-by-line.
/// Sends `event: done` or `event: error` when finished, then spawns a detached
/// container to run `docker compose up -d` so the restart happens after this
/// process exits.
async fn update_stream(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Sse<ReceiverStream<Result<Event, Infallible>>>, ApiAppError> {
    require_update_perm(&state, &auth).await?;

    tracing::info!(user_id = %auth.user_id, "Platform update stream started");

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);

    tokio::spawn(async move {
        run_platform_update(&state, &tx).await;
    });

    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

async fn require_update_perm(state: &AppState, auth: &AuthUser) -> Result<(), ApiAppError> {
    let allowed: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM (
             SELECT 1 FROM org_members
             WHERE user_id = $1 AND role IN ('owner', 'admin')
             UNION ALL
             SELECT 1 FROM org_member_permissions
             WHERE user_id = $1 AND permission LIKE 'shipyard:%:system:update'
         ) t LIMIT 1",
    )
    .bind(auth.user_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if allowed.is_none() {
        return Err(ApiAppError(AppError::Forbidden(
            "Only admins or members with the system:update permission can trigger updates".to_string()
        )));
    }
    Ok(())
}

// ── MQTT proxy ───────────────────────────────────────────────────────────────

fn mqtt_base_url() -> String {
    std::env::var("RMQTT_HTTP_API_URL")
        .unwrap_or_else(|_| "http://shipyard-mqtt:6060".to_string())
}

async fn mqtt_proxy(path: &str) -> Result<Json<ApiResponse<Value>>, ApiAppError> {
    let url = format!("{}/api/v1/{}", mqtt_base_url(), path);
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("MQTT API unreachable: {e}"))))?;

    let status = resp.status();
    if !status.is_success() {
        return Ok(Json(ApiResponse::ok(serde_json::json!([]))));
    }

    let text = resp
        .text()
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("MQTT API read error: {e}"))))?;

    let body: Value = serde_json::from_str(&text).unwrap_or_else(|_| {
        serde_json::json!([])
    });

    Ok(Json(ApiResponse::ok(body)))
}

async fn mqtt_clients(
    _auth: AuthUser,
) -> Result<Json<ApiResponse<Value>>, ApiAppError> {
    mqtt_proxy("clients").await
}

async fn mqtt_subscriptions(
    _auth: AuthUser,
) -> Result<Json<ApiResponse<Value>>, ApiAppError> {
    mqtt_proxy("subscriptions").await
}

async fn mqtt_topics(
    _auth: AuthUser,
) -> Result<Json<ApiResponse<Value>>, ApiAppError> {
    mqtt_proxy("topics").await
}

// ── System metrics ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskInfo {
    pub mount: String,
    pub total_gb: f64,
    pub used_gb: f64,
    pub used_pct: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawDiskStat {
    pub mount: String,
    pub is_file: bool,
    pub total_bytes: u64,
    pub avail_bytes: u64,
}

pub(crate) fn filter_raw_disks(raw: &[RawDiskStat]) -> Vec<DiskInfo> {
    // 1. Filter out files, zero total space, and container config/virtual mounts
    let candidates: Vec<&RawDiskStat> = raw
        .iter()
        .filter(|d| {
            if d.is_file || d.total_bytes == 0 {
                return false;
            }
            let m = d.mount.as_str();
            // In Linux / Docker containers, ignore system configuration / pseudo mounts
            if m.starts_with("/etc")
                || m.starts_with("/proc")
                || m.starts_with("/sys")
                || m.starts_with("/dev")
            {
                return false;
            }
            true
        })
        .collect();

    // 2. Identify root mount "/" if present
    let root_opt = candidates.iter().find(|d| d.mount == "/").copied();

    let mut result: Vec<DiskInfo> = Vec::new();
    let mut seen_sizes: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();

    if let Some(root) = root_opt {
        let total = root.total_bytes;
        let avail = root.avail_bytes;
        let used = total.saturating_sub(avail);
        result.push(DiskInfo {
            mount: "/".to_string(),
            total_gb: total as f64 / 1_073_741_824.0,
            used_gb: used as f64 / 1_073_741_824.0,
            used_pct: if total > 0 { used as f64 / total as f64 * 100.0 } else { 0.0 },
        });
        seen_sizes.insert((total, avail));
    }

    // 3. Add other non-root mounts only if they represent distinct storage (different total or available space)
    for d in candidates {
        if d.mount == "/" {
            continue;
        }
        if seen_sizes.contains(&(d.total_bytes, d.avail_bytes)) {
            continue;
        }
        seen_sizes.insert((d.total_bytes, d.avail_bytes));
        let total = d.total_bytes;
        let avail = d.avail_bytes;
        let used = total.saturating_sub(avail);
        result.push(DiskInfo {
            mount: d.mount.clone(),
            total_gb: total as f64 / 1_073_741_824.0,
            used_gb: used as f64 / 1_073_741_824.0,
            used_pct: if total > 0 { used as f64 / total as f64 * 100.0 } else { 0.0 },
        });
    }

    if result.is_empty() {
        for d in raw.iter().filter(|d| !d.is_file && d.total_bytes > 0) {
            let total = d.total_bytes;
            let avail = d.avail_bytes;
            let used = total.saturating_sub(avail);
            result.push(DiskInfo {
                mount: d.mount.clone(),
                total_gb: total as f64 / 1_073_741_824.0,
                used_gb: used as f64 / 1_073_741_824.0,
                used_pct: if total > 0 { used as f64 / total as f64 * 100.0 } else { 0.0 },
            });
            break;
        }
    }

    result
}

pub(crate) fn collect_system_disks() -> Vec<DiskInfo> {
    use sysinfo::Disks;
    let disks = Disks::new_with_refreshed_list();
    let raw: Vec<RawDiskStat> = disks
        .iter()
        .map(|d| {
            let p = d.mount_point();
            RawDiskStat {
                mount: p.to_string_lossy().into_owned(),
                is_file: p.is_file(),
                total_bytes: d.total_space(),
                avail_bytes: d.available_space(),
            }
        })
        .collect();
    filter_raw_disks(&raw)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetInfo {
    pub iface: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Serialize)]
struct SystemInfo {
    cpu_usage_pct: f64,
    memory_total_mb: u64,
    memory_used_mb: u64,
    memory_used_pct: f64,
    swap_total_mb: u64,
    swap_used_mb: u64,
    uptime_secs: u64,
    disks: Vec<DiskInfo>,
    networks: Vec<NetInfo>,
    container_stats: std::collections::HashMap<String, shipyard_docker::ContainerResourceStats>,
    cluster: crate::node_metrics::ClusterMetricsSummary,
    nodes: Vec<crate::node_metrics::NodeMetricsSnapshot>,
}

async fn system_info(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<SystemInfo>>, ApiAppError> {
    let local_report = tokio::task::spawn_blocking(|| {
        let mut sys = sysinfo::System::new();
        let hostname = sysinfo::System::host_name().unwrap_or_else(|| "manager".to_string());
        crate::node_metrics::collect_local_metrics(&mut sys, hostname.clone(), hostname)
    })
    .await
    .map_err(|e| ApiAppError(AppError::Internal(format!("system info error: {e}"))))?;

    let swarm_nodes = state.docker.list_nodes().await.unwrap_or_default();
    let (cluster, mut nodes) = crate::node_metrics::build_cluster_and_node_metrics(
        &swarm_nodes,
        &local_report,
        &state.node_metrics,
        std::time::Instant::now(),
    );
    if !swarm_nodes.is_empty() {
        if let Ok(task_states) = state
            .docker
            .list_service_node_tasks(crate::node_metrics::METRICS_AGENT_SERVICE_NAME)
            .await
        {
            crate::node_metrics::attach_agent_task_states(&mut nodes, &task_states);
        }
    }

    let info = SystemInfo {
        cpu_usage_pct: local_report.cpu_usage_pct,
        memory_total_mb: local_report.memory_total_mb,
        memory_used_mb: local_report.memory_used_mb,
        memory_used_pct: local_report.memory_used_pct,
        swap_total_mb: local_report.swap_total_mb,
        swap_used_mb: local_report.swap_used_mb,
        uptime_secs: local_report.uptime_secs,
        disks: local_report.disks,
        networks: local_report.networks,
        container_stats: std::collections::HashMap::new(),
        cluster,
        nodes,
    };

    Ok(Json(ApiResponse::ok(info)))
}

async fn reconcile_metrics_agent(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    if !superadmin_bypass(&state.db, auth.user_id).await {
        return Err(ApiAppError(AppError::Forbidden("Superadmin access required".into())));
    }
    let deployed = crate::node_metrics::reconcile_global_metrics_service(&state.docker, &state.config, true)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to reconcile metrics agent: {e}"))))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "service": crate::node_metrics::METRICS_AGENT_SERVICE_NAME,
        "updated": deployed,
    }))))
}

/// GET /admin/system/stream — SSE stream of system metrics, emitted every 5 s.
///
/// The background task exits as soon as the client disconnects: `tx.send()` returns
/// `Err` when the `ReceiverStream` (held by the Axum response body) is dropped,
/// which Axum does when the TCP connection closes.
async fn system_info_stream(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Sse<ReceiverStream<Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(2);
    let docker = state.docker.clone();
    let node_metrics = state.node_metrics.clone();

    tokio::spawn(async move {
        let mut sys = sysinfo::System::new();
        let local_hostname = sysinfo::System::host_name().unwrap_or_else(|| "manager".to_string());

        loop {
            let hname = local_hostname.clone();
            let (new_sys, snapshot) = match tokio::task::spawn_blocking(move || {
                let mut sys = sys;
                let report = crate::node_metrics::collect_local_metrics(&mut sys, hname.clone(), hname);
                (sys, report)
            })
            .await
            {
                Ok((ns, report)) => (ns, Ok(report)),
                Err(e) => {
                    tracing::warn!("system_info_stream: spawn_blocking panicked: {e}");
                    (sysinfo::System::new(), Err(e))
                }
            };

            sys = new_sys;

            match snapshot {
                Ok(local_report) => {
                    let swarm_nodes = docker.list_nodes().await.unwrap_or_default();
                    let (cluster, mut nodes) = crate::node_metrics::build_cluster_and_node_metrics(
                        &swarm_nodes,
                        &local_report,
                        &node_metrics,
                        std::time::Instant::now(),
                    );
                    if !swarm_nodes.is_empty() {
                        if let Ok(task_states) = docker
                            .list_service_node_tasks(crate::node_metrics::METRICS_AGENT_SERVICE_NAME)
                            .await
                        {
                            crate::node_metrics::attach_agent_task_states(&mut nodes, &task_states);
                        }
                    }

                    let mut info = SystemInfo {
                        cpu_usage_pct: local_report.cpu_usage_pct,
                        memory_total_mb: local_report.memory_total_mb,
                        memory_used_mb: local_report.memory_used_mb,
                        memory_used_pct: local_report.memory_used_pct,
                        swap_total_mb: local_report.swap_total_mb,
                        swap_used_mb: local_report.swap_used_mb,
                        uptime_secs: local_report.uptime_secs,
                        disks: local_report.disks,
                        networks: local_report.networks,
                        container_stats: std::collections::HashMap::new(),
                        cluster,
                        nodes,
                    };

                    // Collect per-container resource stats for running core services.
                    if let Ok(containers) = docker.list_all_containers().await {
                        use futures::stream::{self, StreamExt};

                        let core_containers: Vec<(String, String)> = containers.into_iter()
                            .filter(|c| c.state.eq_ignore_ascii_case("running"))
                            .filter_map(|c| {
                                let name = c.names.into_iter().next()?;
                                let clean = name.trim_start_matches('/').to_string();
                                let lower = clean.to_lowercase();
                                if lower.starts_with("shipyard-") || lower.starts_with("shipyard_") {
                                    Some((c.id, clean))
                                } else {
                                    None
                                }
                            })
                            .collect();

                        let results: Vec<(String, _)> = stream::iter(core_containers.into_iter().map(|(id, name)| {
                            let docker = docker.clone();
                            async move {
                                let stats = docker.container_resource_stats(&id).await;
                                (name, stats)
                            }
                        }))
                        .buffer_unordered(12)
                        .collect()
                        .await;

                        for (name, result) in results {
                            if let Ok(Some(s)) = result {
                                info.container_stats.insert(name, s);
                            }
                        }
                    }

                    let data = serde_json::to_string(&info).unwrap_or_default();
                    if tx.send(Ok(Event::default().data(data))).await.is_err() {
                        break;
                    }
                }
                Err(_) => {}
            }

            // Wait before the next sample. If the channel closes during the
            // sleep the next send will detect it and break.
            tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
        }

        tracing::debug!("system_info_stream: client disconnected, task exiting");
    });

    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(tokio::time::Duration::from_secs(15)))
}

// ── Resource breakdown (per project, per app/service, core Shipyard) ─────────

#[derive(Debug, Clone, Serialize)]
pub struct CoreContainerUsage {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub cpu_pct: f64,
    pub cpu_host_pct: f64,
    pub mem_used_mb: f64,
    pub mem_limit_mb: f64,
    pub mem_pct: f64,
    pub blkio_read_bytes: u64,
    pub blkio_write_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceResourceUsage {
    pub service_id: uuid::Uuid,
    pub service_name: String,
    pub service_slug: String,
    pub service_type: String,
    pub project_id: uuid::Uuid,
    pub project_name: String,
    pub project_slug: String,
    pub org_id: uuid::Uuid,
    pub org_name: String,
    pub org_slug: String,
    pub container_count: usize,
    pub cpu_limit: Option<f64>,
    pub cpu_pct: f64,
    pub cpu_host_pct: f64,
    pub mem_used_mb: f64,
    pub mem_limit_mb: f64,
    pub mem_pct: f64,
    pub blkio_read_bytes: u64,
    pub blkio_write_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectResourceUsage {
    pub project_id: uuid::Uuid,
    pub project_name: String,
    pub project_slug: String,
    pub org_id: uuid::Uuid,
    pub org_name: String,
    pub org_slug: String,
    pub service_count: usize,
    pub container_count: usize,
    pub cpu_pct: f64,
    pub cpu_host_pct: f64,
    pub mem_used_mb: f64,
    pub top_service_name: Option<String>,
    pub services: Vec<ServiceResourceUsage>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ResourceBreakdownTotals {
    pub apps_cpu_pct: f64,
    pub apps_cpu_host_pct: f64,
    pub apps_mem_used_mb: f64,
    pub apps_container_count: usize,
    pub core_cpu_pct: f64,
    pub core_cpu_host_pct: f64,
    pub core_mem_used_mb: f64,
    pub core_container_count: usize,
    pub other_cpu_pct: f64,
    pub other_cpu_host_pct: f64,
    pub other_mem_used_mb: f64,
    pub other_container_count: usize,
    pub total_cpu_pct: f64,
    pub total_cpu_host_pct: f64,
    pub total_mem_used_mb: f64,
    pub total_container_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceBreakdownResponse {
    pub sampled_at: DateTime<Utc>,
    pub host_cpu_cores: usize,
    pub totals: ResourceBreakdownTotals,
    pub core_services: Vec<CoreContainerUsage>,
    pub projects: Vec<ProjectResourceUsage>,
    pub services: Vec<ServiceResourceUsage>,
    pub other_containers: Vec<CoreContainerUsage>,
}

#[derive(Debug, Clone)]
pub(crate) struct BreakdownServiceMeta {
    pub service_id: uuid::Uuid,
    pub service_name: String,
    pub service_slug: String,
    pub service_type: String,
    pub project_id: uuid::Uuid,
    pub project_name: String,
    pub project_slug: String,
    pub org_id: uuid::Uuid,
    pub org_name: String,
    pub org_slug: String,
    pub cpu_limit: Option<f64>,
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

fn resolve_container_service_id(
    c: &ContainerSummary,
    label_prefix: &str,
    container_to_service: &std::collections::HashMap<String, uuid::Uuid>,
    services_by_id: &std::collections::HashMap<uuid::Uuid, BreakdownServiceMeta>,
) -> Option<uuid::Uuid> {
    if let Some(&sid) = container_to_service.get(&c.id) {
        if services_by_id.contains_key(&sid) {
            return Some(sid);
        }
    }

    let prefix_key = format!("{label_prefix}.service_id");
    for key in [prefix_key.as_str(), "shipyard.service_id", "service_id"] {
        if let Some(raw) = c.labels.get(key) {
            if let Ok(sid) = uuid::Uuid::parse_str(raw.trim()) {
                if services_by_id.contains_key(&sid) {
                    return Some(sid);
                }
            }
        }
    }

    let swarm_prefix = format!("{label_prefix}-");
    if let Some(svc_name) = c.labels.get("com.docker.swarm.service.name") {
        let candidate = svc_name
            .strip_prefix(&swarm_prefix)
            .or_else(|| svc_name.strip_prefix("shipyard-"));
        if let Some(raw_uuid) = candidate {
            if let Ok(sid) = uuid::Uuid::parse_str(raw_uuid.trim()) {
                if services_by_id.contains_key(&sid) {
                    return Some(sid);
                }
            }
        }
    }

    if let Some(compose_proj) = c.labels.get("com.docker.compose.project") {
        let candidate = compose_proj
            .strip_prefix("shipyard-")
            .or_else(|| compose_proj.strip_prefix(&swarm_prefix));
        if let Some(raw_uuid) = candidate {
            if let Ok(sid) = uuid::Uuid::parse_str(raw_uuid.trim()) {
                if services_by_id.contains_key(&sid) {
                    return Some(sid);
                }
            }
        }
    }

    None
}

pub(crate) fn aggregate_resource_breakdown(
    containers: Vec<(ContainerSummary, Option<shipyard_docker::ContainerResourceStats>)>,
    services_by_id: &std::collections::HashMap<uuid::Uuid, BreakdownServiceMeta>,
    container_to_service: &std::collections::HashMap<String, uuid::Uuid>,
    label_prefix: &str,
    host_cpu_cores: usize,
) -> ResourceBreakdownResponse {
    use std::collections::HashMap;

    let cores = host_cpu_cores.max(1) as f64;
    let mut service_acc: HashMap<uuid::Uuid, ServiceResourceUsage> = HashMap::new();
    let mut core_services: Vec<CoreContainerUsage> = Vec::new();
    let mut other_containers: Vec<CoreContainerUsage> = Vec::new();

    let mut totals = ResourceBreakdownTotals::default();

    for (c, stats_opt) in containers {
        let stats = stats_opt.unwrap_or(shipyard_docker::ContainerResourceStats {
            cpu_pct: 0.0,
            mem_used_mb: 0.0,
            mem_limit_mb: 0.0,
            mem_pct: 0.0,
            blkio_read_bytes: 0,
            blkio_write_bytes: 0,
        });
        let cpu_pct = stats.cpu_pct.max(0.0);
        let cpu_host_pct = (cpu_pct / cores).clamp(0.0, 100.0);
        let mem_used_mb = stats.mem_used_mb.max(0.0);
        let mem_limit_mb = stats.mem_limit_mb.max(0.0);
        let clean_name = c
            .names
            .first()
            .map(|n| n.trim_start_matches('/').to_string())
            .unwrap_or_else(|| c.id.chars().take(12).collect());

        totals.total_cpu_pct += cpu_pct;
        totals.total_mem_used_mb += mem_used_mb;
        totals.total_container_count += 1;

        if let Some(sid) =
            resolve_container_service_id(&c, label_prefix, container_to_service, services_by_id)
        {
            if let Some(meta) = services_by_id.get(&sid) {
                totals.apps_cpu_pct += cpu_pct;
                totals.apps_mem_used_mb += mem_used_mb;
                totals.apps_container_count += 1;

                let entry = service_acc.entry(sid).or_insert_with(|| ServiceResourceUsage {
                    service_id: meta.service_id,
                    service_name: meta.service_name.clone(),
                    service_slug: meta.service_slug.clone(),
                    service_type: meta.service_type.clone(),
                    project_id: meta.project_id,
                    project_name: meta.project_name.clone(),
                    project_slug: meta.project_slug.clone(),
                    org_id: meta.org_id,
                    org_name: meta.org_name.clone(),
                    org_slug: meta.org_slug.clone(),
                    container_count: 0,
                    cpu_limit: meta.cpu_limit,
                    cpu_pct: 0.0,
                    cpu_host_pct: 0.0,
                    mem_used_mb: 0.0,
                    mem_limit_mb: 0.0,
                    mem_pct: 0.0,
                    blkio_read_bytes: 0,
                    blkio_write_bytes: 0,
                });
                entry.container_count += 1;
                entry.cpu_pct += cpu_pct;
                entry.mem_used_mb += mem_used_mb;
                entry.mem_limit_mb += mem_limit_mb;
                entry.blkio_read_bytes += stats.blkio_read_bytes;
                entry.blkio_write_bytes += stats.blkio_write_bytes;
                continue;
            }
        }

        let item = CoreContainerUsage {
            id: c.id,
            name: clean_name.clone(),
            image: c.image,
            state: c.state,
            status: c.status,
            cpu_pct: round2(cpu_pct),
            cpu_host_pct: round2(cpu_host_pct),
            mem_used_mb: round2(mem_used_mb),
            mem_limit_mb: round2(mem_limit_mb),
            mem_pct: round2(stats.mem_pct.clamp(0.0, 100.0)),
            blkio_read_bytes: stats.blkio_read_bytes,
            blkio_write_bytes: stats.blkio_write_bytes,
        };

        let lower = clean_name.to_lowercase();
        if lower.starts_with("shipyard-") || lower.starts_with("shipyard_") {
            totals.core_cpu_pct += cpu_pct;
            totals.core_mem_used_mb += mem_used_mb;
            totals.core_container_count += 1;
            core_services.push(item);
        } else {
            totals.other_cpu_pct += cpu_pct;
            totals.other_mem_used_mb += mem_used_mb;
            totals.other_container_count += 1;
            other_containers.push(item);
        }
    }

    let mut services: Vec<ServiceResourceUsage> = service_acc
        .into_values()
        .map(|mut s| {
            s.cpu_host_pct = round2((s.cpu_pct / cores).clamp(0.0, 100.0));
            s.cpu_pct = round2(s.cpu_pct);
            s.mem_pct = if s.mem_limit_mb > 0.0 {
                round2((s.mem_used_mb / s.mem_limit_mb * 100.0).clamp(0.0, 100.0))
            } else {
                0.0
            };
            s.mem_used_mb = round2(s.mem_used_mb);
            s.mem_limit_mb = round2(s.mem_limit_mb);
            s
        })
        .collect();

    services.sort_by(|a, b| {
        b.cpu_pct
            .partial_cmp(&a.cpu_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.mem_used_mb
                    .partial_cmp(&a.mem_used_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut project_map: HashMap<uuid::Uuid, ProjectResourceUsage> = HashMap::new();
    for svc in &services {
        let p = project_map
            .entry(svc.project_id)
            .or_insert_with(|| ProjectResourceUsage {
                project_id: svc.project_id,
                project_name: svc.project_name.clone(),
                project_slug: svc.project_slug.clone(),
                org_id: svc.org_id,
                org_name: svc.org_name.clone(),
                org_slug: svc.org_slug.clone(),
                service_count: 0,
                container_count: 0,
                cpu_pct: 0.0,
                cpu_host_pct: 0.0,
                mem_used_mb: 0.0,
                top_service_name: None,
                services: Vec::new(),
            });
        p.service_count += 1;
        p.container_count += svc.container_count;
        p.cpu_pct += svc.cpu_pct;
        p.mem_used_mb += svc.mem_used_mb;
        p.services.push(svc.clone());
    }

    let mut projects: Vec<ProjectResourceUsage> = project_map
        .into_values()
        .map(|mut p| {
            p.services.sort_by(|a, b| {
                b.cpu_pct
                    .partial_cmp(&a.cpu_pct)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| {
                        b.mem_used_mb
                            .partial_cmp(&a.mem_used_mb)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
            });
            p.top_service_name = p.services.first().map(|s| s.service_name.clone());
            p.cpu_host_pct = round2((p.cpu_pct / cores).clamp(0.0, 100.0));
            p.cpu_pct = round2(p.cpu_pct);
            p.mem_used_mb = round2(p.mem_used_mb);
            p
        })
        .collect();

    projects.sort_by(|a, b| {
        b.cpu_pct
            .partial_cmp(&a.cpu_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.mem_used_mb
                    .partial_cmp(&a.mem_used_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let sort_containers = |list: &mut Vec<CoreContainerUsage>| {
        list.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.mem_used_mb
                        .partial_cmp(&a.mem_used_mb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
    };
    sort_containers(&mut core_services);
    sort_containers(&mut other_containers);

    totals.apps_cpu_host_pct = round2((totals.apps_cpu_pct / cores).clamp(0.0, 100.0));
    totals.apps_cpu_pct = round2(totals.apps_cpu_pct);
    totals.apps_mem_used_mb = round2(totals.apps_mem_used_mb);

    totals.core_cpu_host_pct = round2((totals.core_cpu_pct / cores).clamp(0.0, 100.0));
    totals.core_cpu_pct = round2(totals.core_cpu_pct);
    totals.core_mem_used_mb = round2(totals.core_mem_used_mb);

    totals.other_cpu_host_pct = round2((totals.other_cpu_pct / cores).clamp(0.0, 100.0));
    totals.other_cpu_pct = round2(totals.other_cpu_pct);
    totals.other_mem_used_mb = round2(totals.other_mem_used_mb);

    totals.total_cpu_host_pct = round2((totals.total_cpu_pct / cores).clamp(0.0, 100.0));
    totals.total_cpu_pct = round2(totals.total_cpu_pct);
    totals.total_mem_used_mb = round2(totals.total_mem_used_mb);

    ResourceBreakdownResponse {
        sampled_at: Utc::now(),
        host_cpu_cores: host_cpu_cores.max(1),
        totals,
        core_services,
        projects,
        services,
        other_containers,
    }
}

/// GET /admin/system/resource-breakdown
///
/// Samples live CPU/RAM/I/O stats for all running containers on the manager host
/// and attributes them to Shipyard Projects/Apps, Core Shipyard services, and
/// any unmanaged containers so admins can pinpoint what is driving high CPU.
async fn system_resource_breakdown(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<ResourceBreakdownResponse>>, ApiAppError> {
    use futures::stream::{self, StreamExt};
    use std::collections::HashMap;

    crate::admin::require_admin_access(&state.db, auth.user_id, "shipyard:admin:infra:view")
        .await?;

    let all_containers = state
        .docker
        .list_all_containers()
        .await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

    let running_containers: Vec<ContainerSummary> = all_containers
        .into_iter()
        .filter(|c| c.state.eq_ignore_ascii_case("running"))
        .collect();

    #[derive(sqlx::FromRow)]
    struct ServiceMetaRow {
        service_id: uuid::Uuid,
        service_name: String,
        service_slug: String,
        service_type: String,
        project_id: uuid::Uuid,
        project_name: String,
        project_slug: String,
        org_id: uuid::Uuid,
        org_name: String,
        org_slug: String,
        cpu_limit: Option<f64>,
    }

    let svc_rows: Vec<ServiceMetaRow> = sqlx::query_as(
        "SELECT s.id AS service_id, s.name AS service_name, s.slug AS service_slug, s.type::text AS service_type,
                p.id AS project_id, p.name AS project_name, p.slug AS project_slug,
                o.id AS org_id, o.name AS org_name, o.slug AS org_slug,
                s.cpu_limit
         FROM services s
         JOIN projects p ON s.project_id = p.id
         JOIN organizations o ON p.org_id = o.id",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let services_by_id: HashMap<uuid::Uuid, BreakdownServiceMeta> = svc_rows
        .into_iter()
        .map(|r| {
            (
                r.service_id,
                BreakdownServiceMeta {
                    service_id: r.service_id,
                    service_name: r.service_name,
                    service_slug: r.service_slug,
                    service_type: r.service_type,
                    project_id: r.project_id,
                    project_name: r.project_name,
                    project_slug: r.project_slug,
                    org_id: r.org_id,
                    org_name: r.org_name,
                    org_slug: r.org_slug,
                    cpu_limit: r.cpu_limit,
                },
            )
        })
        .collect();

    let container_rows: Vec<(String, uuid::Uuid)> =
        sqlx::query_as("SELECT docker_container_id, service_id FROM containers")
            .fetch_all(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let container_to_service: HashMap<String, uuid::Uuid> = container_rows.into_iter().collect();

    let sampled: Vec<(ContainerSummary, Option<shipyard_docker::ContainerResourceStats>)> =
        stream::iter(running_containers.into_iter().map(|c| {
            let docker = state.docker.clone();
            async move {
                let stats = docker.container_resource_stats(&c.id).await.ok().flatten();
                (c, stats)
            }
        }))
        .buffer_unordered(16)
        .collect()
        .await;

    let host_cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .max(1);

    let breakdown = aggregate_resource_breakdown(
        sampled,
        &services_by_id,
        &container_to_service,
        &state.config.docker.label_prefix,
        host_cpu_cores,
    );

    Ok(Json(ApiResponse::ok(breakdown)))
}

// ── Docker engine routes ──────────────────────────────────────────────────────

async fn superadmin_bypass(db: &sqlx::PgPool, user_id: uuid::Uuid) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT is_superadmin FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

async fn require_docker_read(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let perm = format!("shipyard:{org_id}:docker:read");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &perm)
        .await
        .map_err(ApiAppError)
}

async fn require_docker_write(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let perm = format!("shipyard:{org_id}:docker:write");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &perm)
        .await
        .map_err(ApiAppError)
}

async fn require_infra_read(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let perm = format!("shipyard:{org_id}:infra:read");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &perm)
        .await
        .map_err(ApiAppError)
}

/// Accepts `static:read` (dedicated permission) or falls back to `infra:read`.
async fn require_static_read(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    if crate::admin::require_admin_access(db, auth.user_id, "shipyard:admin:infra:static:view").await.is_ok() {
        return Ok(());
    }
    let org_id = org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id query parameter is required".to_string())))?;
    let static_perm = format!("shipyard:{org_id}:static:read");
    if crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &static_perm).await.is_ok() {
        return Ok(());
    }
    let infra_perm = format!("shipyard:{org_id}:infra:read");
    crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &infra_perm)
        .await
        .map_err(ApiAppError)
}

/// Requires `shipyard:admin:infra:static:manage` or org `static:write`/`infra:write` or superadmin.
async fn require_static_manage(db: &sqlx::PgPool, auth: &AuthUser, org_id: Option<uuid::Uuid>) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    if crate::admin::require_admin_access(db, auth.user_id, "shipyard:admin:infra:static:manage").await.is_ok() {
        return Ok(());
    }
    if let Some(org_id) = org_id {
        let static_perm = format!("shipyard:{org_id}:static:write");
        if crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &static_perm).await.is_ok() {
            return Ok(());
        }
        let infra_perm = format!("shipyard:{org_id}:infra:write");
        if crate::middleware::rbac::require_permission(db, auth.user_id, org_id, &infra_perm).await.is_ok() {
            return Ok(());
        }
    }
    Err(ApiAppError(AppError::Forbidden("Permission denied: cannot manage static config".to_string())))
}

/// Requires `shipyard:admin:infra:traefik:manage` or superadmin.
async fn require_traefik_manage(db: &sqlx::PgPool, auth: &AuthUser) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, auth.user_id).await { return Ok(()); }
    crate::admin::require_admin_access(db, auth.user_id, "shipyard:admin:infra:traefik:manage").await
}

async fn docker_containers(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<ContainerSummary>>>, ApiAppError> {
    require_docker_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.list_all_containers().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

async fn docker_prune_containers(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_docker_write(&state.db, &auth, q.org_id).await?;
    let removed = state.docker.prune_containers().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "removed": removed }))))
}

async fn docker_services(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<ServiceSummary>>>, ApiAppError> {
    require_docker_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.list_all_services().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

async fn docker_volumes(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<VolumeSummary>>>, ApiAppError> {
    require_docker_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.list_all_volumes().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

async fn docker_networks(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<NetworkSummary>>>, ApiAppError> {
    require_docker_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.list_all_networks().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

async fn docker_images(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<ImageSummary>>>, ApiAppError> {
    require_docker_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.list_all_images().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

async fn docker_prune_images(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_docker_write(&state.db, &auth, q.org_id).await?;
    let removed = shipyard_docker_worker::orphans::prune_images_keeping_referenced(&state.db, state.docker.as_ref()).await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    let _ = shipyard_docker_worker::orphans::record_docker_image_prune(&state.db).await;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "removed": removed }))))
}

async fn docker_prune_volumes(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_docker_write(&state.db, &auth, q.org_id).await?;
    let removed = state.docker.prune_volumes().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "removed": removed }))))
}

#[derive(Debug, Deserialize)]
struct ResourceStatsQuery {
    org_id: Option<uuid::Uuid>,
    names: Option<String>, // comma-separated container names
}

async fn docker_container_resource_stats(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ResourceStatsQuery>,
) -> Result<Json<ApiResponse<std::collections::HashMap<String, shipyard_docker::ContainerResourceStats>>>, ApiAppError> {
    require_infra_read(&state.db, &auth, q.org_id).await?;

    let names: Vec<String> = q.names
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();

    let mut result = std::collections::HashMap::new();

    let futs: Vec<_> = names.iter().map(|name| {
        let docker = state.docker.clone();
        let name = name.clone();
        async move {
            let stats = docker.container_resource_stats(&name).await;
            (name, stats)
        }
    }).collect();

    for (name, stats_result) in futures::future::join_all(futs).await {
        if let Ok(Some(s)) = stats_result {
            result.insert(name, s);
        }
    }

    Ok(Json(ApiResponse::ok(result)))
}

async fn docker_nodes(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<NodeInfo>>>, ApiAppError> {
    require_infra_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.list_nodes().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

async fn docker_swarm_join_tokens(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<SwarmJoinTokens>>, ApiAppError> {
    require_infra_read(&state.db, &auth, q.org_id).await?;
    let data = state.docker.get_join_tokens().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
    Ok(Json(ApiResponse::ok(data)))
}

#[derive(Debug, Serialize)]
struct HostIpResponse {
    ip: String,
    is_public: bool,
}

/// The same 3-tier IP resolution `get_host_ip` exposes over HTTP, factored
/// out so the Cloudflare DNS-record creation path (resources/mod.rs,
/// Task 5/6 of the Cloudflare DNS plan) can resolve the same address
/// without duplicating this logic or making an HTTP round-trip to itself.
pub(crate) async fn resolve_host_ip() -> String {
    // 1. Prefer the DOMAIN env var if it looks like an IPv4 address
    if let Ok(domain) = std::env::var("DOMAIN") {
        let trimmed = domain.trim().to_string();
        if trimmed.parse::<std::net::IpAddr>().is_ok() {
            return trimmed;
        }
    }

    // 2. Try to detect the public IP via external service (3 s timeout)
    let detected = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        fetch_public_ip(),
    )
    .await
    .ok()
    .flatten();

    if let Some(ip) = detected {
        return ip;
    }

    // 3. Fall back to localhost
    "127.0.0.1".to_string()
}

/// Returns the server's detected public IP so the frontend can generate
/// appropriate wildcard domains (nip.io for VPS, traefik.me for localhost).
async fn get_host_ip(
    _auth: AuthUser,
) -> Json<ApiResponse<HostIpResponse>> {
    let ip = resolve_host_ip().await;
    let is_public = !is_loopback_or_private(&ip);
    Json(ApiResponse::ok(HostIpResponse { ip, is_public }))
}

async fn fetch_public_ip() -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .ok()?;
    // api4.ipify.org returns only IPv4
    let text = client
        .get("https://api4.ipify.org")
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    let ip = text.trim().to_string();
    if ip.parse::<std::net::Ipv4Addr>().is_ok() { Some(ip) } else { None }
}

/// Also used by `resources::mod.rs::try_create_cloudflare_record` to refuse
/// writing a loopback/private address into a real public DNS record when
/// `resolve_host_ip`'s last-resort fallback kicks in.
pub(crate) fn is_loopback_or_private(ip: &str) -> bool {
    match ip.parse::<std::net::IpAddr>() {
        Ok(addr) => addr.is_loopback() || is_private_ip(&addr),
        Err(_) => true,
    }
}

fn is_private_ip(addr: &std::net::IpAddr) -> bool {
    match addr {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 10
                || (o[0] == 172 && o[1] >= 16 && o[1] <= 31)
                || (o[0] == 192 && o[1] == 168)
        }
        std::net::IpAddr::V6(_) => false,
    }
}

// ── Sandbox preview DNS (Cloudflare) ───────────────────────────────────────────

/// `reqwest::Client::new()` (used inside `shipyard_cloudflare::CloudflareClient`)
/// has no default timeout, so every Cloudflare HTTP call below is wrapped in
/// `tokio::time::timeout` with this bound — mirrors
/// `resources::mod.rs::CLOUDFLARE_CALL_TIMEOUT`. Unlike that file's
/// best-effort domain-creation path, `sync_sandbox_preview_dns` is a
/// foreground, user-triggered action, so a timeout here is surfaced to the
/// caller as an error rather than swallowed.
const CLOUDFLARE_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, Serialize)]
struct SandboxPreviewDnsStatus {
    preview_base_domain: String,
    owner_org_id: Option<uuid::Uuid>,
    cloudflare_zone_id: Option<String>,
    cloudflare_record_id: Option<String>,
    /// Whether the wildcard record is proxied ("orange cloud") through
    /// Cloudflare. Defaults to `false` (DNS-only) — enabling this is an
    /// explicit operator opt-in that breaks Traefik's per-preview Let's
    /// Encrypt HTTP-01 issuance, since Cloudflare's edge would intercept the
    /// ACME challenge instead of passing it through.
    proxied: bool,
}

#[derive(Debug, Deserialize)]
struct SetPreviewDnsOwnerRequest {
    org_id: uuid::Uuid,
    #[serde(default)]
    proxied: bool,
}

async fn require_owner_or_superadmin(db: &sqlx::PgPool, user_id: uuid::Uuid) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, user_id).await {
        return Ok(());
    }
    let is_owner: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM org_members WHERE user_id = $1 AND role = 'owner' LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    if is_owner.is_none() {
        return Err(ApiAppError(AppError::Forbidden(
            "Only platform owners or superadmins can manage sandbox preview DNS".to_string(),
        )));
    }
    Ok(())
}

/// GET /admin/sandbox/preview-dns
async fn get_sandbox_preview_dns(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<SandboxPreviewDnsStatus>>, ApiAppError> {
    require_owner_or_superadmin(&state.db, auth.user_id).await?;

    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT key, value FROM system_config WHERE key = ANY($1)",
    )
    .bind([
        "sandbox_preview_cloudflare_org_id",
        "sandbox_preview_cloudflare_zone_id",
        "sandbox_preview_cloudflare_record_id",
        "sandbox_preview_cloudflare_proxied",
    ].as_slice())
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let mut map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut proxied = false;
    for (k, v) in rows {
        if k == "sandbox_preview_cloudflare_proxied" {
            proxied = v.as_bool().unwrap_or(false);
        } else if let Some(s) = v.as_str() {
            map.insert(k, s.to_string());
        }
    }

    Ok(Json(ApiResponse::ok(SandboxPreviewDnsStatus {
        preview_base_domain: state.config.sandbox.preview_base_domain.clone(),
        owner_org_id: map.remove("sandbox_preview_cloudflare_org_id").and_then(|s| s.parse().ok()),
        cloudflare_zone_id: map.remove("sandbox_preview_cloudflare_zone_id"),
        cloudflare_record_id: map.remove("sandbox_preview_cloudflare_record_id"),
        proxied,
    })))
}

/// PUT /admin/sandbox/preview-dns — designates which org's Cloudflare
/// connection owns the sandbox preview base domain's zone.
async fn set_sandbox_preview_dns_owner(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SetPreviewDnsOwnerRequest>,
) -> Result<Json<ApiResponse<()>>, ApiAppError> {
    require_owner_or_superadmin(&state.db, auth.user_id).await?;

    sqlx::query(
        "INSERT INTO system_config (key, value, updated_at) VALUES ('sandbox_preview_cloudflare_org_id', $1, NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(Value::String(body.org_id.to_string()))
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    sqlx::query(
        "INSERT INTO system_config (key, value, updated_at) VALUES ('sandbox_preview_cloudflare_proxied', $1, NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(Value::Bool(body.proxied))
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(())))
}

/// POST /admin/sandbox/preview-dns/sync — creates the wildcard record on
/// the first sync, updates it (in case the server's IP changed) on every
/// sync after that. Manually triggered only — no background polling.
async fn sync_sandbox_preview_dns(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<SandboxPreviewDnsStatus>>, ApiAppError> {
    require_owner_or_superadmin(&state.db, auth.user_id).await?;

    let owner_org_id: Option<String> = sqlx::query_scalar(
        "SELECT value #>> '{}' FROM system_config WHERE key = 'sandbox_preview_cloudflare_org_id'",
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let owner_org_id: uuid::Uuid = owner_org_id
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ApiAppError(AppError::BadRequest("No DNS-owner org set yet — call PUT /admin/sandbox/preview-dns first".to_string())))?;

    let token: String = sqlx::query_scalar("SELECT api_token FROM cloudflare_connections WHERE org_id = $1")
        .bind(owner_org_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
        .ok_or_else(|| ApiAppError(AppError::BadRequest("The DNS-owner org has no Cloudflare connection".to_string())))?;

    let client = CloudflareClient::new(token);

    let zones = match tokio::time::timeout(CLOUDFLARE_CALL_TIMEOUT, client.list_zones()).await {
        Ok(Ok(zones)) => zones,
        Ok(Err(e)) => return Err(ApiAppError(e)),
        Err(_) => return Err(ApiAppError(AppError::Cloudflare(
            "Cloudflare list_zones timed out".to_string(),
        ))),
    };

    let preview_base_domain = state.config.sandbox.preview_base_domain.clone();
    let zone = crate::resources::longest_matching_zone(&preview_base_domain, &zones)
        .ok_or_else(|| ApiAppError(AppError::BadRequest(format!(
            "No zone in the DNS-owner org's Cloudflare account covers '{preview_base_domain}'"
        ))))?
        .clone();

    let wildcard_name = format!("*.{preview_base_domain}");
    let ip = resolve_host_ip().await;
    if is_loopback_or_private(&ip) {
        return Err(ApiAppError(AppError::Cloudflare(format!(
            "Resolved host IP '{ip}' is loopback/private, not a usable public address — \
             fix the DOMAIN env var or network config before syncing sandbox preview DNS"
        ))));
    }

    let existing_record_id: Option<String> = sqlx::query_scalar(
        "SELECT value #>> '{}' FROM system_config WHERE key = 'sandbox_preview_cloudflare_record_id'",
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    // Operator-configurable (set via PUT alongside the DNS-owner org) — unlike
    // per-service domains, this is an explicit, informed opt-in the operator
    // makes knowing it breaks per-preview Let's Encrypt HTTP-01 issuance.
    let proxied: bool = sqlx::query_scalar::<_, Value>(
        "SELECT value FROM system_config WHERE key = 'sandbox_preview_cloudflare_proxied'",
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .and_then(|v| v.as_bool())
    .unwrap_or(false);

    let record_id = match existing_record_id {
        Some(id) => {
            match tokio::time::timeout(
                CLOUDFLARE_CALL_TIMEOUT,
                client.update_dns_record(&zone.id, &id, &wildcard_name, &ip, proxied),
            ).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return Err(ApiAppError(e)),
                Err(_) => return Err(ApiAppError(AppError::Cloudflare(
                    "Cloudflare update_dns_record timed out".to_string(),
                ))),
            }
            id
        }
        None => {
            match tokio::time::timeout(
                CLOUDFLARE_CALL_TIMEOUT,
                client.create_dns_record(&zone.id, &wildcard_name, &ip, proxied),
            ).await {
                Ok(Ok(record)) => record.id,
                Ok(Err(e)) => return Err(ApiAppError(e)),
                Err(_) => return Err(ApiAppError(AppError::Cloudflare(
                    "Cloudflare create_dns_record timed out".to_string(),
                ))),
            }
        }
    };

    for (key, value) in [
        ("sandbox_preview_cloudflare_zone_id", zone.id.clone()),
        ("sandbox_preview_cloudflare_record_id", record_id.clone()),
    ] {
        sqlx::query(
            "INSERT INTO system_config (key, value, updated_at) VALUES ($1, $2, NOW())
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
        )
        .bind(key)
        .bind(Value::String(value))
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }

    Ok(Json(ApiResponse::ok(SandboxPreviewDnsStatus {
        preview_base_domain,
        owner_org_id: Some(owner_org_id),
        cloudflare_zone_id: Some(zone.id),
        cloudflare_record_id: Some(record_id),
        proxied,
    })))
}

// ── All-deployments admin view ────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
pub struct DeploymentListQuery {
    pub org_id:   Option<uuid::Uuid>,
    pub status:   Option<String>,
    pub page:     Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AdminDeploymentRow {
    pub id:           uuid::Uuid,
    pub service_id:   uuid::Uuid,
    pub service_name: String,
    pub project_id:   uuid::Uuid,
    pub project_name: String,
    pub triggered_by: String,
    pub source_ref:   String,
    pub status:       String,
    pub created_at:   DateTime<Utc>,
    pub finished_at:  Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct AdminDeploymentStats {
    pub total:   i64,
    pub running: i64,
    pub queued:  i64,
    pub failed:  i64,
    pub success: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminDeploymentsResponse {
    pub data:     Vec<AdminDeploymentRow>,
    pub stats:    AdminDeploymentStats,
    pub page:     i64,
    pub per_page: i64,
    pub total:    i64,
}

async fn list_all_deployments(
    auth: AuthUser,
    Query(q): Query<DeploymentListQuery>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<AdminDeploymentsResponse>>, ApiAppError> {
    let org_id = q.org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id is required".to_string())))?;
    // Accept deployments:read or deployments:write — both grant view access.
    let can_read  = crate::middleware::rbac::require_permission(&state.db, auth.user_id, org_id, &format!("shipyard:{org_id}:deployments:read")).await.is_ok();
    let can_write = crate::middleware::rbac::require_permission(&state.db, auth.user_id, org_id, &format!("shipyard:{org_id}:deployments:write")).await.is_ok();
    if !can_read && !can_write {
        return Err(ApiAppError(AppError::Forbidden("deployments:read or deployments:write permission required".to_string())));
    }

    let page     = q.page.unwrap_or(1).max(1);
    let per_page = q.per_page.unwrap_or(50).clamp(1, 200);
    let offset   = (page - 1) * per_page;

    // Stats (always for the whole org, regardless of status filter)
    let stats_rows = sqlx::query_as::<_, (String, i64)>(
        "SELECT d.status::text, COUNT(*) FROM deployments d
         JOIN services s  ON s.id = d.service_id
         JOIN projects p  ON p.id = s.project_id
         WHERE p.org_id = $1
         GROUP BY d.status",
    )
    .bind(org_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let mut running = 0i64;
    let mut queued  = 0i64;
    let mut failed  = 0i64;
    let mut success = 0i64;
    let mut total_all = 0i64;
    for (st, cnt) in &stats_rows {
        total_all += cnt;
        match st.as_str() {
            "running"  => running  = *cnt,
            "queued"   => queued   = *cnt,
            "failed"   => failed   = *cnt,
            "success"  => success  = *cnt,
            _ => {}
        }
    }

    // Filtered count
    let total: i64 = if let Some(ref status_filter) = q.status {
        let row: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM deployments d
             JOIN services s ON s.id = d.service_id
             JOIN projects p ON p.id = s.project_id
             WHERE p.org_id = $1 AND d.status::text = $2",
        )
        .bind(org_id)
        .bind(status_filter)
        .fetch_one(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        row.0
    } else {
        total_all
    };

    // Row query
    let rows = if let Some(ref status_filter) = q.status {
        sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, String, uuid::Uuid, String, String, String, String, DateTime<Utc>, Option<DateTime<Utc>>)>(
            "SELECT d.id, s.id, s.name, p.id, p.name, d.triggered_by, d.source_ref,
                    d.status::text, d.created_at, d.finished_at
             FROM deployments d
             JOIN services s ON s.id = d.service_id
             JOIN projects p ON p.id = s.project_id
             WHERE p.org_id = $1 AND d.status::text = $2
             ORDER BY d.created_at DESC
             LIMIT $3 OFFSET $4",
        )
        .bind(org_id)
        .bind(status_filter)
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    } else {
        sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, String, uuid::Uuid, String, String, String, String, DateTime<Utc>, Option<DateTime<Utc>>)>(
            "SELECT d.id, s.id, s.name, p.id, p.name, d.triggered_by, d.source_ref,
                    d.status::text, d.created_at, d.finished_at
             FROM deployments d
             JOIN services s ON s.id = d.service_id
             JOIN projects p ON p.id = s.project_id
             WHERE p.org_id = $1
             ORDER BY d.created_at DESC
             LIMIT $2 OFFSET $3",
        )
        .bind(org_id)
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    };

    let data = rows
        .into_iter()
        .map(|(id, service_id, service_name, project_id, project_name, triggered_by, source_ref, status, created_at, finished_at)| {
            AdminDeploymentRow { id, service_id, service_name, project_id, project_name, triggered_by, source_ref, status, created_at, finished_at }
        })
        .collect();

    Ok(Json(ApiResponse::ok(AdminDeploymentsResponse {
        data,
        stats: AdminDeploymentStats { total: total_all, running, queued, failed, success },
        page,
        per_page,
        total,
    })))
}

// ── API Key Management (JWT-authenticated, for the settings UI) ───────────────

#[derive(Debug, Serialize)]
struct ApiKeyItem {
    id: uuid::Uuid,
    name: String,
    key_prefix: String,
    scopes: Vec<String>,
    last_used_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct CreatedApiKey {
    id: uuid::Uuid,
    name: String,
    key: String,
    key_prefix: String,
    scopes: Vec<String>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct CreateApiKeyRequest {
    name: String,
    scopes: Vec<String>,
    expires_at: Option<DateTime<Utc>>,
}

/// POST /admin/smtp/test
///
/// Sends a test email with custom to/subject/body fields.
async fn test_smtp(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
    Json(body): Json<SendTestEmailRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_smtp_perm(&state.db, &auth, q.org_id, true).await?;
    let smtp_cfg = crate::email::load_smtp_config(&state.db, &state.config.smtp).await;

    if !smtp_cfg.enabled {
        return Err(ApiAppError(AppError::BadRequest(
            "SMTP is not enabled. Enable it and save settings first.".to_string(),
        )));
    }

    crate::email::send_test_email(&smtp_cfg, &body.to, &body.subject, &body.body)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("SMTP test failed: {e}"))))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": format!("Test email sent to {}", body.to)
    }))))
}

#[derive(Debug, Deserialize)]
struct SendTestEmailRequest {
    to: String,
    subject: String,
    body: String,
}

fn generate_api_key() -> (String, String, String) {
    let raw = format!("{}{}", uuid::Uuid::now_v7().simple(), uuid::Uuid::now_v7().simple());
    let full_key = format!("ship_{}", raw);
    let prefix = format!("ship_{}", &raw[..8]);
    let hash = hex::encode(Sha256::digest(full_key.as_bytes()));
    (full_key, prefix, hash)
}


async fn get_deployments_settings(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<PlatformSettings>>, ApiAppError> {
    require_deployments_perm(&state.db, &auth, q.org_id, false).await?;
    let settings = load_settings(&state).await?;
    Ok(Json(ApiResponse::ok(settings)))
}

async fn update_deployments_settings(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
    Json(body): Json<PlatformSettings>,
) -> Result<Json<ApiResponse<PlatformSettings>>, ApiAppError> {
    require_deployments_perm(&state.db, &auth, q.org_id, true).await?;

    if let Some(v) = body.max_parallel_deployments {
        sqlx::query(
            "INSERT INTO system_config (key, value, updated_at) VALUES ($1, $2, NOW())
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
        )
        .bind("max_parallel_deployments")
        .bind(Value::String(v.to_string()))
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }

    cache::del(&state.redis, "settings").await;
    let settings = load_settings(&state).await?;
    Ok(Json(ApiResponse::ok(settings)))
}

async fn require_owner(user_id: uuid::Uuid, db: &sqlx::PgPool) -> Result<(), ApiAppError> {
    if superadmin_bypass(db, user_id).await { return Ok(()); }
    let is_owner: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM org_members WHERE user_id = $1 AND role = 'owner' LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    is_owner
        .map(|_| ())
        .ok_or_else(|| ApiAppError(AppError::Forbidden("Only owners can manage API keys".to_string())))
}

async fn list_api_keys(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<Vec<ApiKeyItem>>>, ApiAppError> {
    let org_id = q.org_id.ok_or_else(|| ApiAppError(AppError::BadRequest("org_id is required".to_string())))?;
    // Accept keys:read or keys:write — both grant view access.
    let can_read  = crate::middleware::rbac::require_permission(&state.db, auth.user_id, org_id, &format!("shipyard:{org_id}:keys:read")).await.is_ok();
    let can_write = crate::middleware::rbac::require_permission(&state.db, auth.user_id, org_id, &format!("shipyard:{org_id}:keys:write")).await.is_ok();
    if !can_read && !can_write {
        return Err(ApiAppError(AppError::Forbidden("keys:read or keys:write permission required".to_string())));
    }

    let rows = sqlx::query_as::<_, (uuid::Uuid, String, String, Vec<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>, DateTime<Utc>)>(
        "SELECT id, name, key_prefix, scopes, last_used_at, expires_at, created_at
         FROM api_keys
         WHERE org_id = $1
         ORDER BY created_at DESC",
    )
    .bind(org_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let keys = rows
        .into_iter()
        .map(|(id, name, key_prefix, scopes, last_used_at, expires_at, created_at)| ApiKeyItem {
            id,
            name,
            key_prefix,
            scopes,
            last_used_at,
            expires_at,
            created_at,
        })
        .collect();

    Ok(Json(ApiResponse::ok(keys)))
}

async fn create_api_key(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
    Json(body): Json<CreateApiKeyRequest>,
) -> Result<(StatusCode, Json<ApiResponse<CreatedApiKey>>), ApiAppError> {
    let org_id = require_keys_perm(&state.db, &auth, q.org_id, true).await?;

    if body.name.trim().is_empty() {
        return Err(ApiAppError(AppError::Validation("Key name must not be empty".to_string())));
    }

    let valid_scopes = ["read", "deploy", "write", "admin", "registry:view", "registry:manage"];
    for s in &body.scopes {
        if !valid_scopes.contains(&s.as_str()) {
            return Err(ApiAppError(AppError::Validation(format!(
                "Unknown scope '{}'. Valid: {}",
                s,
                valid_scopes.join(", ")
            ))));
        }
    }

    // Expand registry scopes to their full namespaced form before storage.
    let scopes: Vec<String> = body.scopes.iter().map(|s| match s.as_str() {
        "registry:view"   => format!("shipyard:{org_id}:registry:view"),
        "registry:manage" => format!("shipyard:{org_id}:registry:manage"),
        other             => other.to_string(),
    }).collect();

    let (full_key, prefix, hash) = generate_api_key();
    let key_id = uuid::Uuid::now_v7();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO api_keys (id, org_id, created_by, name, key_prefix, key_hash, scopes, expires_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(key_id)
    .bind(org_id)
    .bind(auth.user_id)
    .bind(&body.name)
    .bind(&prefix)
    .bind(&hash)
    .bind(&scopes)
    .bind(body.expires_at)
    .bind(now)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    tracing::info!(key_id = %key_id, org_id = %org_id, "API key created: {}", body.name);

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(CreatedApiKey {
            id: key_id,
            name: body.name,
            key: full_key,
            key_prefix: prefix,
            scopes,
            expires_at: body.expires_at,
            created_at: now,
        })),
    ))
}

async fn revoke_api_key(
    auth: AuthUser,
    Path(key_id): Path<uuid::Uuid>,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<StatusCode, ApiAppError> {
    let org_id = require_keys_perm(&state.db, &auth, q.org_id, true).await?;

    let result = sqlx::query(
        "DELETE FROM api_keys WHERE id = $1 AND org_id = $2",
    )
    .bind(key_id)
    .bind(org_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if result.rows_affected() == 0 {
        return Err(ApiAppError(AppError::NotFound(format!("API key '{}' not found", key_id))));
    }

    tracing::info!(key_id = %key_id, org_id = %org_id, user_id = %auth.user_id, "API key revoked");

    Ok(StatusCode::NO_CONTENT)
}

// ── DB table management ───────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
struct DbTableInfo {
    name: String,
    row_count: i64,
    #[serde(default)]
    is_partition: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_table: Option<String>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct DbColMeta {
    name: String,
    data_type: String,
    udt_name: String,
    is_nullable: bool,
    is_primary_key: bool,
}

#[derive(Debug, Serialize)]
struct DbTableRowsResponse {
    columns: Vec<DbColMeta>,
    rows: Vec<Vec<serde_json::Value>>,
    total: i64,
    page: u32,
    per_page: u32,
}

#[derive(Debug, Deserialize)]
struct TableRowsQuery {
    #[serde(default)]
    search: String,
    #[serde(default = "default_page")]
    page: u32,
    #[serde(default = "default_per_page_rows")]
    per_page: u32,
}
fn default_page() -> u32 { 1 }
fn default_per_page_rows() -> u32 { 50 }

#[derive(Debug, Deserialize)]
struct DbRowUpdateRequest {
    updates: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct DbRoleInfo {
    name: String,
    is_superuser: bool,
    can_login: bool,
    can_create_db: bool,
    can_create_role: bool,
    bypass_rls: bool,
    conn_limit: i32,
    valid_until: Option<String>,
    member_of: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AdminDbQueryRequest {
    sql: String,
}

#[derive(Debug, Serialize)]
struct AdminDbQueryResponse {
    columns: Vec<String>,
    rows: Vec<Vec<serde_json::Value>>,
    row_count: usize,
    truncated: bool,
    execution_time_ms: u128,
}

/// Validate that a table exists in the public schema; return an error if not.
async fn require_table(db: &sqlx::PgPool, table_name: &str) -> Result<(), ApiAppError> {
    let exists: Option<(bool,)> = sqlx::query_as(
        "SELECT TRUE FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE' AND table_name = $1",
    )
    .bind(table_name)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    exists.map(|_| ()).ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!("Table '{}' not found", table_name)))
    })
}

/// Fetch column metadata (name, type, nullable, pk flag) for a table.
async fn fetch_table_columns(db: &sqlx::PgPool, table_name: &str) -> Result<Vec<DbColMeta>, ApiAppError> {
    sqlx::query_as::<_, DbColMeta>(
        r#"
        SELECT
            c.column_name            AS name,
            c.data_type              AS data_type,
            c.udt_name               AS udt_name,
            (c.is_nullable = 'YES')  AS is_nullable,
            (pk.column_name IS NOT NULL) AS is_primary_key
        FROM information_schema.columns c
        LEFT JOIN (
            SELECT kcu.column_name
            FROM information_schema.table_constraints tc
            JOIN information_schema.key_column_usage kcu
                ON kcu.constraint_name = tc.constraint_name
               AND kcu.table_schema   = tc.table_schema
               AND kcu.table_name     = tc.table_name
            WHERE tc.constraint_type = 'PRIMARY KEY'
              AND tc.table_name      = $1
              AND tc.table_schema    = 'public'
        ) pk ON pk.column_name = c.column_name
        WHERE c.table_schema = 'public' AND c.table_name = $1
        ORDER BY c.ordinal_position
        "#,
    )
    .bind(table_name)
    .fetch_all(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))
}

/// GET /admin/db/tables/:table_name/columns
async fn list_table_columns(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(table_name): Path<String>,
) -> Result<Json<ApiResponse<Vec<DbColMeta>>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;
    require_table(&state.db, &table_name).await?;
    let cols = fetch_table_columns(&state.db, &table_name).await?;
    Ok(Json(ApiResponse::ok(cols)))
}

/// GET /admin/db/tables/:table_name/rows?search=&page=&per_page=
async fn list_table_rows(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(table_name): Path<String>,
    Query(q): Query<TableRowsQuery>,
) -> Result<Json<ApiResponse<DbTableRowsResponse>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;
    require_table(&state.db, &table_name).await?;

    let cols = fetch_table_columns(&state.db, &table_name).await?;

    let per_page = q.per_page.clamp(1, 200);
    let page = q.page.max(1);
    let offset = ((page - 1) * per_page) as i64;
    let search = q.search.trim().to_string();

    let quoted = table_name.replace('"', "\"\"");

    // Cast every column to TEXT in the SELECT so we avoid custom-type decode failures
    // (enums, uuid, timestamptz all cast cleanly to text). Column names come from
    // information_schema so they are trusted — not user input.
    let select_cols: String = cols
        .iter()
        .map(|c| {
            let qc = c.name.replace('"', "\"\"");
            format!("CAST(\"{}\" AS TEXT) AS \"{}\"", qc, qc)
        })
        .collect::<Vec<_>>()
        .join(", ");

    // Search: ILIKE against every column's already-text cast alias
    let search_clause = if search.is_empty() {
        "TRUE".to_string()
    } else {
        let parts: Vec<String> = cols
            .iter()
            .map(|c| format!("CAST(\"{}\" AS TEXT) ILIKE $1", c.name.replace('"', "\"\"")))
            .collect();
        format!("({})", parts.join(" OR "))
    };

    // Total count
    let count_sql = format!("SELECT COUNT(*) FROM \"{quoted}\" WHERE {search_clause}");
    let total: i64 = if search.is_empty() {
        sqlx::query_scalar(&count_sql)
            .fetch_one(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    } else {
        let pattern = format!("%{search}%");
        sqlx::query_scalar(&count_sql)
            .bind(&pattern)
            .fetch_one(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    };

    // Determine ORDER BY — prefer pk column, else first column
    let order_col = cols.iter().find(|c| c.is_primary_key).unwrap_or(&cols[0]);
    let row_sql = format!(
        "SELECT {select_cols} FROM \"{quoted}\" WHERE {search_clause} ORDER BY CAST(\"{}\" AS TEXT) LIMIT $2 OFFSET $3",
        order_col.name.replace('"', "\"\""),
    );

    let pg_rows = if search.is_empty() {
        sqlx::query(&row_sql)
            .bind("")
            .bind(per_page as i64)
            .bind(offset)
            .fetch_all(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    } else {
        let pattern = format!("%{search}%");
        sqlx::query(&row_sql)
            .bind(&pattern)
            .bind(per_page as i64)
            .bind(offset)
            .fetch_all(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    };

    // Every column is now TEXT — use Option<String> to handle NULLs
    let rows: Vec<Vec<serde_json::Value>> = pg_rows
        .iter()
        .map(|row| {
            (0..cols.len())
                .map(|i| {
                    use sqlx::Row;
                    match row.try_get::<Option<String>, _>(i) {
                        Ok(Some(s)) => serde_json::Value::String(s),
                        _ => serde_json::Value::Null,
                    }
                })
                .collect()
        })
        .collect();

    Ok(Json(ApiResponse::ok(DbTableRowsResponse { columns: cols, rows, total, page, per_page })))
}

/// PATCH /admin/db/tables/:table_name/rows/:pk_value
///
/// Updates a single row identified by the table's primary key.
/// Body: `{"updates": {"col_name": "new_value", ...}}`
async fn update_table_row(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((table_name, pk_value)): Path<(String, String)>,
    Json(body): Json<DbRowUpdateRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;
    require_table(&state.db, &table_name).await?;

    if body.updates.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("No columns to update".to_string())));
    }

    let cols = fetch_table_columns(&state.db, &table_name).await?;

    let pk_col = cols.iter().find(|c| c.is_primary_key).ok_or_else(|| {
        ApiAppError(AppError::BadRequest(format!("Table '{}' has no primary key", table_name)))
    })?;

    // Validate all update columns exist in the table.
    let col_map: std::collections::HashMap<&str, &DbColMeta> =
        cols.iter().map(|c| (c.name.as_str(), c)).collect();

    let mut update_cols: Vec<(&DbColMeta, String)> = Vec::new();
    for (col_name, new_val) in &body.updates {
        let meta = col_map.get(col_name.as_str()).ok_or_else(|| {
            ApiAppError(AppError::BadRequest(format!("Column '{}' does not exist in table '{}'", col_name, table_name)))
        })?;
        let val_str = match new_val {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Null => "".to_string(),
            other => other.to_string(),
        };
        update_cols.push((meta, val_str));
    }

    // Build SET clauses — $1 is pk_value, $2.. are update values.
    let quoted_table = table_name.replace('"', "\"\"");
    let set_clauses: Vec<String> = update_cols
        .iter()
        .enumerate()
        .map(|(i, (meta, _))| {
            let quoted_col = meta.name.replace('"', "\"\"");
            // Cast through text so string literals work for enums, uuids, etc.
            format!("\"{}\" = (${}::TEXT)::{}", quoted_col, i + 2, meta.udt_name)
        })
        .collect();

    let pk_quoted = pk_col.name.replace('"', "\"\"");
    let sql = format!(
        "UPDATE \"{}\" SET {} WHERE \"{}\" = ($1::TEXT)::{}",
        quoted_table,
        set_clauses.join(", "),
        pk_quoted,
        pk_col.udt_name,
    );

    let mut query = sqlx::query(&sql).bind(&pk_value);
    for (_, val) in &update_cols {
        query = query.bind(val);
    }

    let result = query.execute(&state.db).await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if result.rows_affected() == 0 {
        return Err(ApiAppError(AppError::NotFound(format!(
            "No row with pk '{}' in table '{}'", pk_value, table_name
        ))));
    }

    tracing::info!(
        user_id = %auth.user_id,
        table = %table_name,
        pk = %pk_value,
        cols = ?body.updates.keys().collect::<Vec<_>>(),
        "Admin DB row updated"
    );

    Ok(Json(ApiResponse::ok(serde_json::json!({ "rows_affected": result.rows_affected() }))))
}

/// DELETE /admin/db/tables/:table_name/rows/:pk_value
///
/// Deletes a single row identified by the table's primary key.
async fn delete_table_row(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((table_name, pk_value)): Path<(String, String)>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;
    require_table(&state.db, &table_name).await?;

    let cols = fetch_table_columns(&state.db, &table_name).await?;

    let pk_col = cols.iter().find(|c| c.is_primary_key).ok_or_else(|| {
        ApiAppError(AppError::BadRequest(format!("Table '{}' has no primary key", table_name)))
    })?;

    let quoted_table = table_name.replace('"', "\"\"");
    let pk_quoted = pk_col.name.replace('"', "\"\"");
    let sql = format!(
        "DELETE FROM \"{}\" WHERE \"{}\" = ($1::TEXT)::{}",
        quoted_table, pk_quoted, pk_col.udt_name,
    );

    let result = sqlx::query(&sql)
        .bind(&pk_value)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if result.rows_affected() == 0 {
        return Err(ApiAppError(AppError::NotFound(format!(
            "No row with pk '{}' in table '{}'", pk_value, table_name
        ))));
    }

    tracing::info!(
        user_id = %auth.user_id,
        table = %table_name,
        pk = %pk_value,
        "Admin DB row deleted"
    );

    Ok(Json(ApiResponse::ok(serde_json::json!({ "rows_affected": result.rows_affected() }))))
}

/// GET /admin/db/tables — list all user tables with live row counts.
async fn list_db_tables(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<DbTableInfo>>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;

    let rows: Vec<(String, i64, Option<String>)> = sqlx::query_as::<_, (String, i64, Option<String>)>(
        "SELECT
            t.table_name,
            COALESCE(s.n_live_tup, 0)::bigint AS row_count,
            c.relname::text AS parent_table
         FROM information_schema.tables t
         LEFT JOIN pg_stat_user_tables s ON s.relname = t.table_name
         LEFT JOIN (
             SELECT i.inhrelid, p.relname
             FROM pg_inherits i
             JOIN pg_class p ON p.oid = i.inhparent
         ) c ON c.inhrelid = (quote_ident(t.table_schema) || '.' || quote_ident(t.table_name))::regclass
         WHERE t.table_schema = 'public' AND t.table_type = 'BASE TABLE'
         ORDER BY t.table_name",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let tables = rows
        .into_iter()
        .map(|(name, row_count, parent_table)| {
            let is_partition = parent_table.is_some();
            DbTableInfo {
                name,
                row_count,
                is_partition,
                parent_table,
            }
        })
        .collect();

    Ok(Json(ApiResponse::ok(tables)))
}

/// DELETE /admin/db/tables/:table_name — drop a table (CASCADE).
async fn drop_db_table(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(table_name): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;

    // Validate the table actually exists to prevent any injection via the path segment.
    let exists: Option<(String,)> = sqlx::query_as::<_, (String,)>(
        "SELECT table_name FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE' AND table_name = $1",
    )
    .bind(&table_name)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Table '{}' not found",
            table_name
        ))));
    }

    // Double any embedded double-quotes so the identifier is always valid SQL.
    let quoted = table_name.replace('"', "\"\"");
    sqlx::query(&format!("DROP TABLE IF EXISTS \"{quoted}\" CASCADE"))
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    tracing::warn!(user_id = %auth.user_id, table = %table_name, "Platform DB table dropped");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": format!("Table '{}' dropped", table_name)
    }))))
}

/// GET /admin/db/users — list PostgreSQL roles and group memberships.
async fn list_db_users(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<DbRoleInfo>>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;

    let roles = sqlx::query_as::<_, DbRoleInfo>(
        r#"
        SELECT
            r.rolname::text AS name,
            r.rolsuper AS is_superuser,
            r.rolcanlogin AS can_login,
            r.rolcreatedb AS can_create_db,
            r.rolcreaterole AS can_create_role,
            r.rolbypassrls AS bypass_rls,
            r.rolconnlimit AS conn_limit,
            r.rolvaliduntil::text AS valid_until,
            COALESCE(
                ARRAY(
                    SELECT g.rolname::text
                    FROM pg_auth_members m
                    JOIN pg_roles g ON g.oid = m.roleid
                    WHERE m.member = r.oid
                    ORDER BY g.rolname
                ),
                ARRAY[]::text[]
            ) AS member_of
        FROM pg_roles r
        WHERE r.rolname NOT LIKE 'pg_%'
        ORDER BY r.rolsuper DESC, r.rolcanlogin DESC, r.rolname ASC
        "#,
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(roles)))
}

/// POST /admin/db/query — execute an ad-hoc SQL query against the platform PostgreSQL database.
async fn run_admin_db_query(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<AdminDbQueryRequest>,
) -> Result<Json<ApiResponse<AdminDbQueryResponse>>, ApiAppError> {
    use sqlx::{Column, Row, TypeInfo};
    use std::time::{Duration, Instant};

    require_owner(auth.user_id, &state.db).await?;

    let sql = body.sql.trim();
    if sql.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("Query cannot be empty".to_string())));
    }

    const ADMIN_QUERY_ROW_LIMIT: usize = 1000;
    let start = Instant::now();
    let rows = tokio::time::timeout(Duration::from_secs(30), sqlx::query(sql).fetch_all(&state.db))
        .await
        .map_err(|_| ApiAppError(AppError::BadRequest("Query timed out after 30 seconds".to_string())))?
        .map_err(|e| {
            let msg = e.to_string();
            let formatted_msg = if msg.contains("does not exist") && msg.contains("column \"") {
                format!("{msg}\n\nHint: In PostgreSQL, string and UUID values must use single quotes ('...'). Double quotes (\"...\") are reserved for column or table names.")
            } else {
                msg
            };
            ApiAppError(AppError::BadRequest(formatted_msg))
        })?;
    let elapsed_ms = start.elapsed().as_millis();

    let columns: Vec<String> = rows
        .first()
        .map(|r| r.columns().iter().map(|c| c.name().to_string()).collect())
        .unwrap_or_default();

    let truncated = rows.len() > ADMIN_QUERY_ROW_LIMIT;
    let take = rows.len().min(ADMIN_QUERY_ROW_LIMIT);

    let result_rows = rows[..take]
        .iter()
        .map(|row| {
            row.columns()
                .iter()
                .enumerate()
                .map(|(i, col)| crate::dbclient::pg_value_to_json(row, i, col.type_info().name()))
                .collect()
        })
        .collect();

    tracing::info!(
        user_id = %auth.user_id,
        elapsed_ms,
        row_count = take,
        "Admin DB SQL query executed"
    );

    Ok(Json(ApiResponse::ok(AdminDbQueryResponse {
        columns,
        rows: result_rows,
        row_count: take,
        truncated,
        execution_time_ms: elapsed_ms,
    })))
}

// ── Log entries range cleanup ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ClearLogsRequest {
    #[serde(default)]
    from: Option<DateTime<Utc>>,
    #[serde(default)]
    to: Option<DateTime<Utc>>,
    #[serde(default)]
    preset: Option<String>,
}

#[derive(Debug, Serialize, PartialEq)]
struct ClearLogsResponse {
    partitions_dropped: usize,
    rows_deleted: u64,
    message: String,
}

pub(crate) fn calculate_partitions_to_drop(
    partition_names: &[String],
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> Vec<String> {
    let mut to_drop = Vec::new();
    for name in partition_names {
        if let Some(date) = shipyard_observability::retention::parse_date_from_partition_name(name) {
            let (part_start, part_end) = shipyard_observability::retention::partition_bounds(date);
            let in_from = from.map_or(true, |f| part_start >= f);
            let in_to = to.map_or(true, |t| part_end <= t);
            if in_from && in_to {
                to_drop.push(name.clone());
            }
        }
    }
    to_drop
}

async fn execute_clear_logs(
    db: &sqlx::PgPool,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> Result<(usize, u64), sqlx::Error> {
    use sqlx::Row;

    // 1. Query child partition tables of log_entries
    let rows = sqlx::query(
        "SELECT inhrelid::regclass::text AS tablename \
         FROM pg_inherits \
         WHERE inhparent = 'log_entries'::regclass"
    )
    .fetch_all(db)
    .await?;

    let partition_names: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.try_get::<String, _>("tablename").ok())
        .collect();

    let to_drop = calculate_partitions_to_drop(&partition_names, from, to);
    let mut partitions_dropped = 0;
    for tablename in to_drop {
        let quoted = tablename.replace('"', "\"\"");
        let drop_sql = format!("DROP TABLE IF EXISTS \"{quoted}\" CASCADE");
        if sqlx::query(&drop_sql).execute(db).await.is_ok() {
            partitions_dropped += 1;
        }
    }

    // 2. Delete remaining records within [from, to] (handles partial days, log_entries_default)
    let del_res = sqlx::query(
        "DELETE FROM log_entries \
         WHERE ($1::timestamptz IS NULL OR ts >= $1) \
           AND ($2::timestamptz IS NULL OR ts <= $2)"
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await?;

    let rows_deleted = del_res.rows_affected();

    // 3. Delete matching aggregated hourly counts
    let _ = sqlx::query(
        "DELETE FROM log_counts_1h \
         WHERE ($1::timestamptz IS NULL OR bucket_start >= $1) \
           AND ($2::timestamptz IS NULL OR bucket_start <= $2)"
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await;

    // 4. Ensure current and next day partitions exist so ongoing log ingestion continues seamlessly
    let today = Utc::now().date_naive();
    let dates = shipyard_observability::retention::required_partition_dates(today, 1);
    for &d in &dates {
        let name = shipyard_observability::retention::partition_name_for_date(d);
        let (start, end) = shipyard_observability::retention::partition_bounds(d);
        let sql = format!(
            "CREATE TABLE IF NOT EXISTS {name} PARTITION OF log_entries \
             FOR VALUES FROM ('{}') TO ('{}')",
            start.to_rfc3339(),
            end.to_rfc3339()
        );
        let _ = sqlx::query(&sql).execute(db).await;
    }

    Ok((partitions_dropped, rows_deleted))
}

/// POST /admin/db/logs/clear — prune or clear logs within a time range.
async fn clear_db_logs(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(payload): Json<ClearLogsRequest>,
) -> Result<Json<ApiResponse<ClearLogsResponse>>, ApiAppError> {
    require_owner(auth.user_id, &state.db).await?;

    let now = Utc::now();
    let (from, to) = match payload.preset.as_deref() {
        Some("older_than_24h") => (None, Some(now - chrono::Duration::hours(24))),
        Some("older_than_7d")  => (None, Some(now - chrono::Duration::days(7))),
        Some("older_than_14d") => (None, Some(now - chrono::Duration::days(14))),
        Some("older_than_30d") => (None, Some(now - chrono::Duration::days(30))),
        Some("older_than_90d") => (None, Some(now - chrono::Duration::days(90))),
        Some("all")            => (None, Some(now + chrono::Duration::days(365))),
        _ => (payload.from, payload.to.or(Some(now))),
    };

    let (partitions_dropped, rows_deleted) = execute_clear_logs(&state.db, from, to).await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let message = format!(
        "Successfully cleared logs: {partitions_dropped} partition tables dropped, {rows_deleted} log entries deleted."
    );

    tracing::info!(
        user_id = %auth.user_id,
        partitions_dropped,
        rows_deleted,
        ?from,
        ?to,
        "Admin cleared logs with range"
    );

    Ok(Json(ApiResponse::ok(ClearLogsResponse {
        partitions_dropped,
        rows_deleted,
        message,
    })))
}

// ── Nginx-static conf endpoints ───────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct NginxConfEntry {
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct NginxConfList {
    pub dir: String,
    pub files: Vec<NginxConfEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NginxConfFile {
    pub name: String,
    pub content: Option<String>,
    pub exists: bool,
    pub error: Option<String>,
}

async fn list_nginx_static_confs(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Json<ApiResponse<NginxConfList>>, ApiAppError> {
    require_static_read(&state.db, &auth, q.org_id).await?;

    let mut resp = NginxConfList {
        dir: NGINX_CONF_DIR.to_string(),
        files: vec![],
        error: None,
    };

    match docker_exec_container(NGINX_STATIC_CONTAINER, &["ls", "-1", NGINX_CONF_DIR]).await {
        Err(e) => { resp.error = Some(e); }
        Ok(output) => {
            let mut files: Vec<NginxConfEntry> = output
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && l.ends_with(".conf"))
                .map(|l| NginxConfEntry { name: l.to_string() })
                .collect();
            files.sort_by(|a, b| a.name.cmp(&b.name));
            resp.files = files;
        }
    }

    Ok(Json(ApiResponse::ok(resp)))
}

async fn get_nginx_static_conf(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
    Path(name): Path<String>,
) -> Result<Json<ApiResponse<NginxConfFile>>, ApiAppError> {
    require_static_read(&state.db, &auth, q.org_id).await?;

    validate_nginx_static_filename(&name)
        .map_err(|e| ApiAppError(AppError::BadRequest(e.to_string())))?;

    let path = format!("{}/{}", NGINX_CONF_DIR, name);
    let resp = match docker_exec_container(NGINX_STATIC_CONTAINER, &["cat", &path]).await {
        Ok(content) => NginxConfFile { name, content: Some(content), exists: true, error: None },
        Err(e) => {
            let exists = !e.contains("No such file") && !e.contains("no such file");
            NginxConfFile { name, content: None, exists, error: Some(e) }
        }
    };
    Ok(Json(ApiResponse::ok(resp)))
}

async fn update_nginx_static_conf(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
    Path(name): Path<String>,
    Json(body): Json<UpdateConfigFileRequest>,
) -> Result<Json<ApiResponse<NginxConfFile>>, ApiAppError> {
    require_static_manage(&state.db, &auth, q.org_id).await?;

    validate_nginx_static_filename(&name)
        .map_err(|e| ApiAppError(AppError::BadRequest(e.to_string())))?;

    let path = format!("{}/{}", NGINX_CONF_DIR, name);
    docker_write_container_file(NGINX_STATIC_CONTAINER, &path, &body.content)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to write {path}: {e}"))))?;

    // Reload nginx inside the container so configuration changes take effect
    let _ = docker_exec_container(NGINX_STATIC_CONTAINER, &["nginx", "-s", "reload"]).await;

    Ok(Json(ApiResponse::ok(NginxConfFile {
        name,
        content: Some(body.content),
        exists: true,
        error: None,
    })))
}

async fn nginx_static_log_stream(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrgPermQuery>,
) -> Result<Sse<ReceiverStream<Result<Event, std::convert::Infallible>>>, ApiAppError> {
    require_static_read(&state.db, &auth, q.org_id).await?;

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, std::convert::Infallible>>(128);

    tokio::spawn(async move {
        let mut child = match tokio::process::Command::new("docker")
            .args(["logs", "-f", "--tail=200", NGINX_STATIC_CONTAINER])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                let _ = tx
                    .send(Ok(Event::default()
                        .event("error")
                        .data(format!("Failed to start docker logs: {e}"))))
                    .await;
                return;
            }
        };

        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");

        let tx_out = tx.clone();
        let tx_err = tx.clone();
        let tx_closed = tx.clone();
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            tx_closed.closed().await;
            let _ = cancel_tx.send(());
        });

        let mut h_out = tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt;
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_out.send(Ok(Event::default().data(line))).await.is_err() {
                    break;
                }
            }
        });

        let mut h_err = tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt;
            let mut lines = tokio::io::BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx_err.send(Ok(Event::default().data(line))).await.is_err() {
                    break;
                }
            }
        });

        tokio::select! {
            _ = async { tokio::join!(&mut h_out, &mut h_err) } => {}
            _ = &mut cancel_rx => {
                h_out.abort();
                h_err.abort();
            }
        }
        let _ = child.kill().await;
    });

    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_yaml_matches_yml_and_yaml_extensions() {
        assert!(is_yaml("docker-compose.yml"));
        assert!(is_yaml("config.yaml"));
        assert!(!is_yaml("config.json"));
        assert!(!is_yaml("readme.md"));
    }

    #[test]
    fn parse_image_ref_splits_on_last_colon() {
        assert_eq!(
            parse_image_ref("shipyard/backend:latest"),
            Some(("shipyard/backend".to_string(), "latest".to_string()))
        );
        assert_eq!(
            parse_image_ref("registry.example.com:5000/shipyard/backend:v1.2.3"),
            Some(("registry.example.com:5000/shipyard/backend".to_string(), "v1.2.3".to_string()))
        );
    }

    #[test]
    fn parse_image_ref_defaults_to_latest_without_tag() {
        assert_eq!(
            parse_image_ref("shipyard/backend"),
            Some(("shipyard/backend".to_string(), "latest".to_string()))
        );
    }

    #[test]
    fn parse_image_ref_rejects_empty_string() {
        assert_eq!(parse_image_ref(""), None);
        assert_eq!(parse_image_ref("   "), None);
    }

    #[test]
    fn read_dotenv_key_extracts_matching_line() {
        let content = "BACKEND_IMAGE=shipyard/backend:latest\nFRONTEND_IMAGE=shipyard/frontend:latest\n";
        assert_eq!(read_dotenv_key(content, "BACKEND_IMAGE"), "shipyard/backend:latest");
        assert_eq!(read_dotenv_key(content, "FRONTEND_IMAGE"), "shipyard/frontend:latest");
    }

    #[test]
    fn read_dotenv_key_returns_empty_when_missing() {
        let content = "OTHER_KEY=value\n";
        assert_eq!(read_dotenv_key(content, "BACKEND_IMAGE"), "");
    }

    #[test]
    fn read_dotenv_key_does_not_match_key_prefix_collisions() {
        // "BACKEND_IMAGE_EXTRA=foo" must not be picked up when looking for "BACKEND_IMAGE"
        let content = "BACKEND_IMAGE_EXTRA=foo\nBACKEND_IMAGE=real-value\n";
        assert_eq!(read_dotenv_key(content, "BACKEND_IMAGE"), "real-value");
    }

    #[test]
    fn resolve_image_key_prioritizes_dotenv_over_process_env() {
        let key = "TEST_BACKEND_IMAGE_RESOLVE";
        std::env::set_var(key, "triandamai827/shipyard-backend:0.0.2");
        let dotenv = format!("{key}=triandamai827/shipyard-backend:0.0.3\n");

        // .env file overrides the process's inherited environment variable.
        assert_eq!(
            resolve_image_key(&dotenv, key),
            Some(("triandamai827/shipyard-backend".to_string(), "0.0.3".to_string()))
        );

        // Fallback to process env when key is not in .env file.
        assert_eq!(
            resolve_image_key("", key),
            Some(("triandamai827/shipyard-backend".to_string(), "0.0.2".to_string()))
        );

        std::env::remove_var(key);
    }

    #[test]
    fn validate_traefik_dynamic_filename_accepts_valid_yaml() {
        assert!(validate_traefik_dynamic_filename("dynamic.yml").is_ok());
        assert!(validate_traefik_dynamic_filename("routes.yaml").is_ok());
        assert!(validate_traefik_dynamic_filename("01-custom_router.yml").is_ok());
    }

    #[test]
    fn validate_traefik_dynamic_filename_rejects_path_traversal_and_invalid_extensions() {
        assert!(validate_traefik_dynamic_filename("").is_err());
        assert!(validate_traefik_dynamic_filename("../traefik.yml").is_err());
        assert!(validate_traefik_dynamic_filename("sub/routes.yaml").is_err());
        assert!(validate_traefik_dynamic_filename("..\\routes.yml").is_err());
        assert!(validate_traefik_dynamic_filename(".hidden.yml").is_err());
        assert!(validate_traefik_dynamic_filename("traefik.toml").is_err());
        assert!(validate_traefik_dynamic_filename("routes.json").is_err());
        assert!(validate_traefik_dynamic_filename("dynamic.sh").is_err());
    }

    #[test]
    fn validate_nginx_static_filename_accepts_valid_conf() {
        assert!(validate_nginx_static_filename("default.conf").is_ok());
        assert!(validate_nginx_static_filename("site-app.conf").is_ok());
        assert!(validate_nginx_static_filename("001_domain.conf").is_ok());
    }

    #[test]
    fn validate_nginx_static_filename_rejects_path_traversal_and_invalid_extensions() {
        assert!(validate_nginx_static_filename("").is_err());
        assert!(validate_nginx_static_filename("../site.conf").is_err());
        assert!(validate_nginx_static_filename("dir/site.conf").is_err());
        assert!(validate_nginx_static_filename("..\\site.conf").is_err());
        assert!(validate_nginx_static_filename(".hidden.conf").is_err());
        assert!(validate_nginx_static_filename("site.conf.bak").is_err());
        assert!(validate_nginx_static_filename("site.yaml").is_err());
        assert!(validate_nginx_static_filename("nginx.conf.old").is_err());
    }

    #[test]
    fn traefik_config_yaml_syntax_validation() {
        let valid_yaml = "http:\n  routers:\n    my-router:\n      rule: \"Host(`app.example.com`)\"\n      service: app-service\n";
        assert!(serde_yaml::from_str::<serde_yaml::Value>(valid_yaml).is_ok());

        let invalid_yaml = "http:\n  routers:\n    my-router:\n      - [unclosed bracket";
        assert!(serde_yaml::from_str::<serde_yaml::Value>(invalid_yaml).is_err());
    }
}

#[cfg(test)]
mod sandbox_preview_dns_tests {
    use super::*;

    #[test]
    fn preview_dns_status_serializes_with_null_fields_when_never_configured() {
        let status = SandboxPreviewDnsStatus {
            preview_base_domain: "shipyard-apps.dev".to_string(),
            owner_org_id: None,
            cloudflare_zone_id: None,
            cloudflare_record_id: None,
            proxied: false,
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["preview_base_domain"], "shipyard-apps.dev");
        assert!(json["owner_org_id"].is_null());
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    #[test]
    fn hub_tags_pick_highest_stable_version_not_newest_push() {
        let body = serde_json::json!({"results": [
            {"name": "latest"}, {"name": "a1b2c3d"}, {"name": "1.9.0"},
            {"name": "1.10.0"}, {"name": "2.0.0-rc.1"}, {"name": "edge"}
        ]});
        assert_eq!(latest_from_hub_tags(&body).unwrap().to_string(), "1.10.0");
        assert!(latest_from_hub_tags(&serde_json::json!({"results": [{"name": "latest"}]})).is_none());
        assert!(latest_from_hub_tags(&serde_json::json!({})).is_none());
    }

    #[test]
    fn changelog_lists_newer_stable_releases_newest_first() {
        let body = serde_json::json!([
            {"tag_name": "v1.1.0", "name": "Shipyard 1.1.0", "body": "- a", "html_url": "u1", "published_at": "2026-01-02T00:00:00Z"},
            {"tag_name": "v1.3.0", "name": "", "body": "- c", "html_url": "u3"},
            {"tag_name": "v1.2.0", "name": "Shipyard 1.2.0", "body": "- b", "html_url": "u2"},
            {"tag_name": "v1.4.0-rc.1", "prerelease": true, "body": "x"},
            {"tag_name": "v1.5.0", "draft": true, "body": "x"},
            {"tag_name": "nightly", "body": "x"},
            {"tag_name": "v1.0.0", "body": "old"}
        ]);
        let notes = releases_since(&body, "1.1.0");
        let versions: Vec<_> = notes.iter().map(|n| n.version.as_str()).collect();
        assert_eq!(versions, ["1.3.0", "1.2.0"]);
        assert_eq!(notes[0].name, "v1.3.0");
        assert_eq!(notes[1].body, "- b");
        // Dev builds get a bounded list; garbage input gives an empty one.
        assert_eq!(releases_since(&body, "dev").len(), 4);
        assert!(releases_since(&serde_json::json!({}), "1.0.0").is_empty());
    }

    #[test]
    fn pinning_rewrites_only_image_keys() {
        let env = "FOO=bar\nBACKEND_IMAGE=me/shipyard-backend:abc1234\nFRONTEND_IMAGE=me/shipyard-frontend:latest\nOTHER_IMAGE=x:1\n";
        let out = pin_dotenv_images(env, &["BACKEND_IMAGE", "FRONTEND_IMAGE", "EDGE_RUNTIME_IMAGE"], "1.4.2");
        assert_eq!(
            out,
            "FOO=bar\nBACKEND_IMAGE=me/shipyard-backend:1.4.2\nFRONTEND_IMAGE=me/shipyard-frontend:1.4.2\nOTHER_IMAGE=x:1\n"
        );
        // Idempotent.
        assert_eq!(pin_dotenv_images(&out, &["BACKEND_IMAGE"], "1.4.2"), out);
    }

    #[test]
    fn filter_raw_disks_deduplicates_container_bind_mounts_and_filters_files() {
        let total = 63243911168; // 58.9 GB
        let avail = 16428236800; // 15.3 GB

        let raw = vec![
            RawDiskStat {
                mount: "/".to_string(),
                is_file: false,
                total_bytes: total,
                avail_bytes: avail,
            },
            RawDiskStat {
                mount: "/opt/shipyard".to_string(),
                is_file: false,
                total_bytes: total, // identical to root / -> duplicate bind mount
                avail_bytes: avail,
            },
            RawDiskStat {
                mount: "/etc/resolv.conf".to_string(),
                is_file: true, // single file bind mount
                total_bytes: total,
                avail_bytes: avail,
            },
            RawDiskStat {
                mount: "/etc/hostname".to_string(),
                is_file: true, // single file bind mount
                total_bytes: total,
                avail_bytes: avail,
            },
            RawDiskStat {
                mount: "/etc/hosts".to_string(),
                is_file: true, // single file bind mount
                total_bytes: total,
                avail_bytes: avail,
            },
            RawDiskStat {
                mount: "/etc/traefik/dynamic".to_string(),
                is_file: false,
                total_bytes: total,
                avail_bytes: avail,
            },
            RawDiskStat {
                mount: "/mnt/data".to_string(),
                is_file: false,
                total_bytes: 107374182400, // 100 GB -> distinct separate volume!
                avail_bytes: 53687091200,
            },
        ];

        let filtered = filter_raw_disks(&raw);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].mount, "/");
        assert!((filtered[0].used_pct - 74.0).abs() < 1.0);
        assert_eq!(filtered[1].mount, "/mnt/data");
        assert!((filtered[1].total_gb - 100.0).abs() < 0.1);
    }

    #[test]
    fn calculate_partitions_to_drop_matches_date_ranges() {
        use chrono::TimeZone;

        let partitions = vec![
            "log_entries_y2026m10d28".to_string(),
            "log_entries_y2026m10d29".to_string(),
            "log_entries_y2026m10d30".to_string(),
            "log_entries_y2026m10d31".to_string(),
            "log_entries_default".to_string(),
        ];

        // Case 1: Drop everything up to 2026-10-30 00:00:00 UTC (exclusive of 30th)
        let cutoff = Utc.with_ymd_and_hms(2026, 10, 30, 0, 0, 0).unwrap();
        let to_drop = calculate_partitions_to_drop(&partitions, None, Some(cutoff));
        assert_eq!(
            to_drop,
            vec![
                "log_entries_y2026m10d28".to_string(),
                "log_entries_y2026m10d29".to_string(),
            ]
        );

        // Case 2: Specific range [2026-10-29 00:00:00, 2026-10-31 00:00:00]
        let from = Utc.with_ymd_and_hms(2026, 10, 29, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 10, 31, 0, 0, 0).unwrap();
        let to_drop_range = calculate_partitions_to_drop(&partitions, Some(from), Some(to));
        assert_eq!(
            to_drop_range,
            vec![
                "log_entries_y2026m10d29".to_string(),
                "log_entries_y2026m10d30".to_string(),
            ]
        );

        // Case 3: Drop all
        let future = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();
        let to_drop_all = calculate_partitions_to_drop(&partitions, None, Some(future));
        assert_eq!(
            to_drop_all,
            vec![
                "log_entries_y2026m10d28".to_string(),
                "log_entries_y2026m10d29".to_string(),
                "log_entries_y2026m10d30".to_string(),
                "log_entries_y2026m10d31".to_string(),
            ]
        );
    }

    #[test]
    fn aggregate_resource_breakdown_classifies_and_ranks_correctly() {
        use std::collections::HashMap;
        use shipyard_docker::ContainerResourceStats;

        let org_id = uuid::Uuid::new_v4();
        let proj_a = uuid::Uuid::new_v4();
        let proj_b = uuid::Uuid::new_v4();
        let svc_web = uuid::Uuid::new_v4();
        let svc_worker = uuid::Uuid::new_v4();
        let svc_db = uuid::Uuid::new_v4();

        let mut services_by_id = HashMap::new();
        services_by_id.insert(
            svc_web,
            BreakdownServiceMeta {
                service_id: svc_web,
                service_name: "web-api".into(),
                service_slug: "web-api".into(),
                service_type: "docker".into(),
                project_id: proj_a,
                project_name: "Project Alpha".into(),
                project_slug: "alpha".into(),
                org_id,
                org_name: "Acme".into(),
                org_slug: "acme".into(),
                cpu_limit: None,
            },
        );
        services_by_id.insert(
            svc_worker,
            BreakdownServiceMeta {
                service_id: svc_worker,
                service_name: "queue-worker".into(),
                service_slug: "queue-worker".into(),
                service_type: "git".into(),
                project_id: proj_a,
                project_name: "Project Alpha".into(),
                project_slug: "alpha".into(),
                org_id,
                org_name: "Acme".into(),
                org_slug: "acme".into(),
                cpu_limit: None,
            },
        );
        services_by_id.insert(
            svc_db,
            BreakdownServiceMeta {
                service_id: svc_db,
                service_name: "postgres-db".into(),
                service_slug: "postgres-db".into(),
                service_type: "database".into(),
                project_id: proj_b,
                project_name: "Project Beta".into(),
                project_slug: "beta".into(),
                org_id,
                org_name: "Acme".into(),
                org_slug: "acme".into(),
                cpu_limit: None,
            },
        );

        let mut container_to_service = HashMap::new();
        container_to_service.insert("c-web-1".into(), svc_web);

        let make_container = |id: &str, name: &str, labels: HashMap<String, String>| ContainerSummary {
            id: id.into(),
            names: vec![format!("/{name}")],
            image: "img:latest".into(),
            status: "Up 2 hours".into(),
            state: "running".into(),
            created: 0,
            ports: vec![],
            labels,
        };
        let make_stats = |cpu: f64, mem: f64| Some(ContainerResourceStats {
            cpu_pct: cpu,
            mem_used_mb: mem,
            mem_limit_mb: 1024.0,
            mem_pct: mem / 1024.0 * 100.0,
            blkio_read_bytes: 10,
            blkio_write_bytes: 20,
        });

        let mut swarm_labels = HashMap::new();
        swarm_labels.insert(
            "com.docker.swarm.service.name".into(),
            format!("platform-{svc_worker}"),
        );
        let mut label_id = HashMap::new();
        label_id.insert("platform.service_id".into(), svc_db.to_string());

        let inputs = vec![
            (make_container("c-web-1", "platform-web.1.abc", HashMap::new()), make_stats(40.0, 200.0)),
            (make_container("c-web-2", "platform-web.2.def", {
                let mut m = HashMap::new();
                m.insert("shipyard.service_id".into(), svc_web.to_string());
                m
            }), make_stats(30.0, 150.0)),
            (make_container("c-wrk-1", "platform-wrk.1.xyz", swarm_labels), make_stats(90.0, 300.0)),
            (make_container("c-db-1", "platform-db.1.xyz", label_id), make_stats(20.0, 500.0)),
            (make_container("c-core-1", "shipyard-backend", HashMap::new()), make_stats(12.0, 180.0)),
            (make_container("c-core-2", "shipyard-traefik", HashMap::new()), make_stats(4.0, 64.0)),
            (make_container("c-other-1", "watchtower", HashMap::new()), make_stats(6.0, 32.0)),
        ];

        let res = aggregate_resource_breakdown(inputs, &services_by_id, &container_to_service, "platform", 4);

        assert_eq!(res.host_cpu_cores, 4);
        assert_eq!(res.core_services.len(), 2);
        assert_eq!(res.core_services[0].name, "shipyard-backend");
        assert!((res.core_services[0].cpu_host_pct - 3.0).abs() < 0.01);
        assert_eq!(res.other_containers.len(), 1);
        assert_eq!(res.other_containers[0].name, "watchtower");

        assert_eq!(res.services.len(), 3);
        assert_eq!(res.services[0].service_name, "queue-worker");
        assert_eq!(res.services[1].service_name, "web-api");
        assert_eq!(res.services[1].container_count, 2);
        assert!((res.services[1].cpu_pct - 70.0).abs() < 0.01);
        assert!((res.services[1].cpu_host_pct - 17.5).abs() < 0.01);

        assert_eq!(res.projects.len(), 2);
        assert_eq!(res.projects[0].project_name, "Project Alpha");
        assert_eq!(res.projects[0].service_count, 2);
        assert_eq!(res.projects[0].container_count, 3);
        assert!((res.projects[0].cpu_pct - 160.0).abs() < 0.01);
        assert!((res.projects[0].cpu_host_pct - 40.0).abs() < 0.01);
        assert_eq!(res.projects[0].top_service_name.as_deref(), Some("queue-worker"));

        assert!((res.totals.apps_cpu_pct - 180.0).abs() < 0.01);
        assert!((res.totals.apps_cpu_host_pct - 45.0).abs() < 0.01);
        assert!((res.totals.core_cpu_pct - 16.0).abs() < 0.01);
        assert!((res.totals.other_cpu_pct - 6.0).abs() < 0.01);
    }
}
