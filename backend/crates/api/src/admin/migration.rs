use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Multipart, Path as AxumPath, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use shipyard_common::crypto::{
    decrypt_bytes_with_passphrase, decrypt_or_passthrough, encrypt_bytes_with_passphrase,
    encrypt_or_passthrough, secret_fingerprint, sha256_hex, MIN_PASSPHRASE_LEN,
};
use shipyard_common::error::{AppError, AppResult};
use shipyard_common::types::{ApiResponse, LogLevel, MqttPayload};
use shipyard_engine::{
    resolve_volume_host_path, DeploymentEngine, ReconcileServiceReport, SourceRegistrySync,
};
use shipyard_mqtt::topics;
use shipyard_registry::gc::extract_manifest_refs;
use shipyard_registry::push::ArtifactPusher;
use shipyard_registry::storage::blob_key;
use shipyard_registry::storage::s3::S3Storage;
use shipyard_registry::storage::StorageBackend;
use tokio::process::Command;
use uuid::Uuid;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::admin::require_superadmin;
use crate::auth::AuthUser;
use crate::dormancy::traefik::write_dormant_route;
use crate::error::ApiAppError;
use crate::resources::{sync_static_nginx_conf, sync_traefik_dynamic_config};
use crate::AppState;

const BUNDLE_FORMAT_VERSION: u32 = 1;
const PROJECT_BUNDLE_FORMAT_VERSION: u32 = 1;

// ─── Routers ──────────────────────────────────────────────────────────────────

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(migration_status))
        .route("/maintenance", post(set_maintenance_mode))
        .route("/jobs", get(list_jobs))
        .route("/jobs/:id", get(get_job).delete(delete_job))
        .route("/jobs/:id/download", get(download_job_bundle))
        .route("/jobs/:id/token", post(create_pull_token))
        .route("/export", post(start_export))
        .route(
            "/upload",
            post(upload_bundle).layer(DefaultBodyLimit::disable()),
        )
        .route("/import", post(start_import))
        .route("/reconcile", post(reconcile_cluster))
        .route("/verify", post(verify_migration))
        .route("/decommission", post(decommission_origin))
        .route("/projects/:project_id/export", post(export_project_bundle))
        .route("/projects/import", post(import_project_bundle))
}

pub fn public_pull_routes() -> Router<AppState> {
    Router::new().route("/pull/:token", get(pull_migration_bundle))
}

// ─── Models ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationCounts {
    pub users: i64,
    pub organizations: i64,
    pub projects: i64,
    pub services: i64,
    pub dormant_projects: i64,
    pub domains: i64,
    pub volumes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationIncluded {
    pub database: bool,
    pub volumes: bool,
    pub registry: bool,
    pub dev_db: bool,
    pub static_sites: bool,
    pub edge_functions: bool,
    pub traefik: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationManifest {
    pub format_version: u32,
    pub created_at: DateTime<Utc>,
    pub shipyard_version: String,
    pub secret_key_fingerprint: String,
    pub registry_storage: String,
    #[serde(default)]
    pub registry_hostname: String,
    pub counts: MigrationCounts,
    pub included: MigrationIncluded,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportedDockerImage {
    service_id: Uuid,
    org_id: Uuid,
    project_id: Uuid,
    repo: String,
    tag: String,
    image_ref: String,
    tar_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationLogEntry {
    pub ts: DateTime<Utc>,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationJobRecord {
    pub id: Uuid,
    pub direction: String,
    pub transport: String,
    pub status: String,
    pub scope_project_id: Option<Uuid>,
    pub storage_key: Option<String>,
    pub size_bytes: i64,
    pub checksum_sha256: Option<String>,
    pub manifest: serde_json::Value,
    pub logs: serde_json::Value,
    pub error_message: Option<String>,
    pub created_by: Option<Uuid>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct MigrationStatusResponse {
    pub maintenance_mode: bool,
    pub maintenance_reason: Option<String>,
    pub secret_key_fingerprint: String,
    pub registry_backend: String,
    pub s3_configured: bool,
    pub data_dir: String,
    pub swarm_ready: bool,
    pub swarm_nodes: usize,
    pub counts: MigrationCounts,
    pub migrations_dir_size_bytes: u64,
    pub active_job: Option<MigrationJobRecord>,
}

#[derive(Debug, Deserialize)]
pub struct MaintenanceRequest {
    pub enabled: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct S3OverrideConfig {
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    #[serde(default = "default_s3_region")]
    pub region: String,
    pub path_style: Option<bool>,
}

fn default_s3_region() -> String {
    "us-east-1".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct ExportRequest {
    pub passphrase: String,
    #[serde(default = "default_true")]
    pub include_volumes: bool,
    #[serde(default = "default_true")]
    pub include_registry: bool,
    #[serde(default = "default_true")]
    pub include_dev_db: bool,
    #[serde(default = "default_true")]
    pub include_static: bool,
    #[serde(default = "default_true")]
    pub include_edge: bool,
    #[serde(default = "default_true")]
    pub include_traefik: bool,
    #[serde(default = "default_true")]
    pub enable_maintenance: bool,
    #[serde(default)]
    pub upload_to_s3: bool,
    pub s3: Option<S3OverrideConfig>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTokenRequest {
    pub ttl_minutes: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct CreateTokenResponse {
    pub token: String,
    pub expires_at: DateTime<Utc>,
    pub pull_path: String,
}

#[derive(Debug, Deserialize)]
pub struct ImportRequest {
    pub source: String, // "local" | "http_pull" | "s3"
    pub passphrase: String,
    pub storage_key: Option<String>,
    pub migration_id: Option<Uuid>,
    pub pull_url: Option<String>,
    pub s3: Option<S3OverrideConfig>,
    pub s3_key: Option<String>,
    pub expected_sha256: Option<String>,
    #[serde(default = "default_true")]
    pub restore_db: bool,
    #[serde(default = "default_true")]
    pub restore_files: bool,
    #[serde(default = "default_true")]
    pub restore_dev_db: bool,
    #[serde(default)]
    pub allow_secret_key_mismatch: bool,
    #[serde(default = "default_true")]
    pub auto_reconcile: bool,
    #[serde(default)]
    pub rebuild_missing_git_images: bool,
    #[serde(default)]
    pub overwrite_platform_config: bool,
    #[serde(default)]
    pub source_registry_url: Option<String>,
    #[serde(default)]
    pub source_registry_username: Option<String>,
    #[serde(default)]
    pub source_registry_password: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetupRestoreRequest {
    pub source: String, // "http_pull" | "s3"
    pub passphrase: String,
    pub pull_url: Option<String>,
    pub s3: Option<S3OverrideConfig>,
    pub s3_key: Option<String>,
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub allow_secret_key_mismatch: bool,
    #[serde(default = "default_true")]
    pub auto_reconcile: bool,
    #[serde(default)]
    pub rebuild_missing_git_images: bool,
    #[serde(default)]
    pub overwrite_platform_config: bool,
    #[serde(default)]
    pub source_registry_url: Option<String>,
    #[serde(default)]
    pub source_registry_username: Option<String>,
    #[serde(default)]
    pub source_registry_password: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SetupRestoreResponse {
    pub migration_id: Uuid,
    pub status: String,
    pub counts: Option<MigrationCounts>,
    pub reconcile: Option<ReconcileResponse>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReconcileRequest {
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub rebuild_missing_git_images: bool,
    pub project_id: Option<Uuid>,
    #[serde(default)]
    pub source_registry_url: Option<String>,
    #[serde(default)]
    pub source_registry_username: Option<String>,
    #[serde(default)]
    pub source_registry_password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconcileResponse {
    pub migration_id: Uuid,
    pub dry_run: bool,
    pub total: usize,
    pub reconciled: usize,
    pub skipped_dormant: usize,
    pub skipped_stopped: usize,
    pub missing_images: usize,
    pub failed: usize,
    pub services: Vec<ReconcileServiceReport>,
}

#[derive(Debug, Serialize)]
pub struct VerifyCheck {
    pub name: String,
    pub status: String, // "pass" | "warn" | "fail"
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct VerifyResponse {
    pub ok: bool,
    pub maintenance_mode: bool,
    pub secret_key_fingerprint: String,
    pub counts: MigrationCounts,
    pub swarm_nodes: usize,
    pub swarm_services: usize,
    pub checks: Vec<VerifyCheck>,
}

#[derive(Debug, Deserialize)]
pub struct DecommissionRequest {
    pub confirm_phrase: String,
    #[serde(default = "default_true")]
    pub stop_workloads: bool,
    #[serde(default = "default_true")]
    pub revoke_pull_tokens: bool,
    #[serde(default)]
    pub cleanup_migration_bundles: bool,
}

#[derive(Debug, Serialize)]
pub struct DecommissionResponse {
    pub migration_id: Uuid,
    pub maintenance_mode: bool,
    pub services_stopped: usize,
    pub tokens_revoked: u64,
    pub bundles_removed: usize,
    pub data_preserved: bool,
    pub cli_teardown_command: String,
}

#[derive(Debug, Deserialize)]
pub struct ExportProjectRequest {
    pub passphrase: String,
    #[serde(default = "default_true")]
    pub include_volumes: bool,
}

#[derive(Debug, Deserialize)]
pub struct ImportProjectRequest {
    pub storage_key: String,
    pub passphrase: String,
    pub target_org_id: Uuid,
    pub new_project_slug: Option<String>,
    pub new_project_name: Option<String>,
    #[serde(default = "default_true")]
    pub include_volumes: bool,
    #[serde(default)]
    pub reconcile: bool,
}

#[derive(Debug, Serialize)]
pub struct ImportProjectResponse {
    pub migration_id: Uuid,
    pub project_id: Uuid,
    pub project_name: String,
    pub project_slug: String,
    pub services_imported: usize,
    pub envs_reencrypted: usize,
    pub volumes_restored: usize,
    pub domains_created: usize,
    pub domains_skipped: Vec<String>,
    pub warnings: Vec<String>,
    pub reconcile: Option<ReconcileResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableEnv {
    pub key: String,
    pub plaintext_value: String,
    pub is_secret: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableVolume {
    pub name: String,
    pub mount_path: String,
    pub driver: String,
    pub size_mb: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableDomain {
    pub hostname: String,
    pub tls_enabled: bool,
    pub cert_provider: String,
    pub port: Option<i32>,
    pub integration_managed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableStaticConfig {
    pub source: String,
    pub build_command: String,
    pub output_dir: String,
    pub node_version: String,
    pub install_command: String,
    pub framework: String,
    pub deploy_config: Option<serde_json::Value>,
    pub git_deploy_strategy: String,
    pub git_deploy_branch: Option<String>,
    pub git_deploy_tag_pattern: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableService {
    pub name: String,
    pub slug: String,
    pub service_type: String,
    pub status: String,
    pub replicas: i32,
    pub image: String,
    pub ports: serde_json::Value,
    pub git_repo_url: Option<String>,
    pub git_branch: String,
    pub parent_slug: Option<String>,
    pub cpu_limit: Option<f64>,
    pub memory_limit_mb: Option<i64>,
    pub auto_deploy: bool,
    pub git_deploy_strategy: String,
    pub git_deploy_branch: Option<String>,
    pub git_deploy_tag_pattern: Option<String>,
    pub icon: Option<String>,
    pub labels: serde_json::Value,
    pub envs: Vec<PortableEnv>,
    pub volumes: Vec<PortableVolume>,
    pub network_names: Vec<String>,
    pub domains: Vec<PortableDomain>,
    pub static_config: Option<PortableStaticConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableNetwork {
    pub name: String,
    pub driver: String,
    pub subnet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PortableProjectBundle {
    pub format_version: u32,
    pub created_at: DateTime<Utc>,
    pub source_project_id: Uuid,
    pub project_name: String,
    pub project_slug: String,
    pub node_positions: Option<serde_json::Value>,
    pub labels: serde_json::Value,
    pub networks: Vec<PortableNetwork>,
    pub services: Vec<PortableService>,
}

// ─── Security & Path Helpers ──────────────────────────────────────────────────

pub(crate) fn safe_extract_path(base: &Path, entry_name: &str) -> AppResult<PathBuf> {
    if entry_name.is_empty() || entry_name.contains('\0') {
        return Err(AppError::BadRequest("Invalid empty or NUL archive entry name".into()));
    }
    let normalized = entry_name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(AppError::BadRequest(format!(
            "Unsafe absolute archive path rejected: {entry_name}"
        )));
    }
    let rel = Path::new(&normalized);
    let mut clean_parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(p) => clean_parts.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::BadRequest(format!(
                    "Unsafe path traversal entry rejected: {entry_name}"
                )));
            }
        }
    }
    if clean_parts.is_empty() {
        return Err(AppError::BadRequest(format!(
            "Invalid archive path: {entry_name}"
        )));
    }
    let mut out = base.to_path_buf();
    for p in clean_parts {
        out.push(p);
    }
    Ok(out)
}

pub(crate) fn safe_storage_filename(name: &str) -> AppResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('\0')
    {
        return Err(AppError::BadRequest(
            "Invalid bundle filename: must be a flat single filename".into(),
        ));
    }
    Ok(trimmed.to_string())
}

const HOST_PLATFORM_CONFIG_KEYS: &[&str] = &[
    "main_domain",
    "traefik_network",
    "traefik_entrypoint_http",
    "traefik_entrypoint_https",
    "traefik_cert_resolver",
];

pub(crate) fn is_platform_traefik_file(rel: &str) -> bool {
    let trimmed = rel.trim_matches('/');
    trimmed.eq_ignore_ascii_case("shipyard.yml") || trimmed.eq_ignore_ascii_case("shipyard.yaml")
}

pub(crate) fn generate_pull_token() -> (String, String) {
    let token = format!("ship_mig_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let hash = sha256_hex(token.as_bytes());
    (token, hash)
}

fn redact_db_url(input: &str) -> String {
    // Replace any `://user:pass@` substring cleanly without touching host/db details.
    let mut out = input.to_string();
    while let Some(scheme_pos) = out.find("://") {
        let after_scheme = scheme_pos + 3;
        if let Some(at_rel) = out[after_scheme..].find('@') {
            let at_abs = after_scheme + at_rel;
            let creds = &out[after_scheme..at_abs];
            if creds != "[REDACTED]" {
                out.replace_range(after_scheme..at_abs, "[REDACTED]");
                continue;
            }
        }
        break;
    }
    out
}

fn extract_pg_server_major(stderr: &str) -> Option<u32> {
    let idx = stderr.find("server version:")?;
    let tail = stderr[idx + "server version:".len()..].trim_start();
    let major_str: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    major_str.parse::<u32>().ok().filter(|&v| v >= 9 && v <= 99)
}

fn pg_mismatch_major(stderr: &str) -> Option<u32> {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("server version mismatch") || lower.contains("unsupported version") {
        Some(extract_pg_server_major(stderr).unwrap_or(17))
    } else {
        None
    }
}

fn docker_network_candidates() -> Vec<String> {
    let mut nets = Vec::new();
    if let Ok(host) = std::env::var("HOSTNAME") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            nets.push(format!("container:{trimmed}"));
        }
    }
    nets.push("host".to_string());
    nets
}

async fn run_docker_pg_dump(db_url: &str, out_path: &Path, major: u32) -> Result<(), String> {
    use std::process::Stdio;
    let image = format!("postgres:{major}-alpine");
    let mut last_err = String::new();

    for net in docker_network_candidates() {
        let mut child = match Command::new("docker")
            .args([
                "run",
                "--rm",
                "--network",
                &net,
                &image,
                "pg_dump",
                "--format=custom",
                "--no-owner",
                "--no-acl",
                "--dbname",
                db_url,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                last_err = format!("Failed to spawn docker pg_dump fallback: {e}");
                continue;
            }
        };

        let mut stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                last_err = "Missing stdout pipe from docker pg_dump".into();
                continue;
            }
        };

        let mut file = match tokio::fs::File::create(out_path).await {
            Ok(f) => f,
            Err(e) => return Err(format!("Create pg_dump output file: {e}")),
        };

        let copy_res = tokio::io::copy(&mut stdout, &mut file).await;
        let output = child.wait_with_output().await;

        match (copy_res, output) {
            (Ok(bytes), Ok(out)) if out.status.success() && bytes > 0 => return Ok(()),
            (Ok(_), Ok(out)) => {
                let err_txt = redact_db_url(&String::from_utf8_lossy(&out.stderr));
                last_err = format!("docker ({net}) pg_dump failed: {err_txt}");
            }
            (Err(e), _) => {
                last_err = format!("Streaming docker pg_dump output failed: {e}");
            }
            (_, Err(e)) => {
                last_err = format!("Waiting for docker pg_dump failed: {e}");
            }
        }
        let _ = tokio::fs::remove_file(out_path).await;
    }

    Err(last_err)
}

async fn run_docker_pg_restore(db_url: &str, dump_path: &Path, major: u32) -> Result<(), String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let image = format!("postgres:{major}-alpine");
    let mut last_err = String::new();

    for net in docker_network_candidates() {
        let mut child = match Command::new("docker")
            .args([
                "run",
                "--rm",
                "-i",
                "--network",
                &net,
                &image,
                "pg_restore",
                "--clean",
                "--if-exists",
                "--no-owner",
                "--no-acl",
                "--dbname",
                db_url,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                last_err = format!("Failed to spawn docker pg_restore fallback: {e}");
                continue;
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let mut file = match tokio::fs::File::open(dump_path).await {
                Ok(f) => f,
                Err(e) => return Err(format!("Open dump for docker pg_restore: {e}")),
            };
            if let Err(e) = tokio::io::copy(&mut file, &mut stdin).await {
                last_err = format!("Streaming dump to docker pg_restore failed: {e}");
                let _ = child.kill().await;
                continue;
            }
            let _ = stdin.shutdown().await;
        }

        match child.wait_with_output().await {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let err_txt = redact_db_url(&String::from_utf8_lossy(&out.stderr));
                last_err = format!("docker ({net}) pg_restore failed: {err_txt}");
            }
            Err(e) => {
                last_err = format!("Waiting for docker pg_restore failed: {e}");
            }
        }
    }

    Err(last_err)
}

async fn run_pg_dump_custom(db_url: &str, out_path: &Path) -> Result<(), String> {
    let pg_out = Command::new("pg_dump")
        .arg("--format=custom")
        .arg("--no-owner")
        .arg("--no-acl")
        .arg("--file")
        .arg(out_path)
        .arg("--dbname")
        .arg(db_url)
        .output()
        .await
        .map_err(|e| {
            format!("Failed to spawn pg_dump (ensure postgresql-client is installed): {e}")
        })?;

    if pg_out.status.success() {
        return Ok(());
    }

    let stderr = redact_db_url(&String::from_utf8_lossy(&pg_out.stderr));
    if let Some(major) = pg_mismatch_major(&stderr) {
        let _ = tokio::fs::remove_file(out_path).await;
        return run_docker_pg_dump(db_url, out_path, major)
            .await
            .map_err(|fb_err| format!("{stderr} (docker fallback also failed: {fb_err})"));
    }

    Err(stderr)
}

async fn run_pg_restore_custom(db_url: &str, dump_path: &Path) -> Result<(), String> {
    let out = Command::new("pg_restore")
        .arg("--clean")
        .arg("--if-exists")
        .arg("--no-owner")
        .arg("--no-acl")
        .arg("--dbname")
        .arg(db_url)
        .arg(dump_path)
        .output()
        .await
        .map_err(|e| format!("Failed to spawn pg_restore: {e}"))?;

    if out.status.success() {
        return Ok(());
    }

    let stderr = redact_db_url(&String::from_utf8_lossy(&out.stderr));
    if let Some(major) = pg_mismatch_major(&stderr) {
        return run_docker_pg_restore(db_url, dump_path, major)
            .await
            .map_err(|fb_err| format!("{stderr} (docker fallback also failed: {fb_err})"));
    }

    Err(stderr)
}

fn validate_passphrase(passphrase: &str) -> Result<(), ApiAppError> {
    if passphrase.chars().count() < MIN_PASSPHRASE_LEN {
        return Err(ApiAppError(AppError::BadRequest(format!(
            "Passphrase must be at least {MIN_PASSPHRASE_LEN} characters long."
        ))));
    }
    Ok(())
}

/// Clean surrounding quotes and whitespace from a pasted Pull URL, then verify it is
/// an absolute `http(s)://.../migration/pull/ship_mig_...` URL before calling `reqwest`.
fn normalize_and_validate_pull_url(raw: &str) -> AppResult<reqwest::Url> {
    let mut cleaned = raw.trim().to_string();
    loop {
        let stripped = cleaned
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| cleaned.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .or_else(|| cleaned.strip_prefix('`').and_then(|s| s.strip_suffix('`')));
        match stripped {
            Some(inner) => cleaned = inner.trim().to_string(),
            None => break,
        }
    }
    cleaned.retain(|c| !matches!(c, '\r' | '\n' | '\t' | ' '));

    if cleaned.is_empty() {
        return Err(AppError::BadRequest("One-time Pull URL is required".into()));
    }

    if cleaned.starts_with('/') || cleaned.starts_with("ship_mig_") {
        return Err(AppError::BadRequest(
            "Invalid Pull URL: missing source server host. Paste the full URL (e.g. https://old-server.example.com/api/migration/pull/ship_mig_...).".into(),
        ));
    }

    if !cleaned.starts_with("http://") && !cleaned.starts_with("https://") {
        if !cleaned.contains("://") {
            return Err(AppError::BadRequest(format!(
                "Invalid Pull URL: missing 'https://' or 'http://' prefix. Try 'https://{cleaned}' (or 'http://{cleaned}' if the source server does not use HTTPS)."
            )));
        }
        return Err(AppError::BadRequest(
            "Invalid Pull URL: scheme must be 'https://' or 'http://'.".into(),
        ));
    }

    let parsed = reqwest::Url::parse(&cleaned)
        .map_err(|e| AppError::BadRequest(format!("Invalid Pull URL: {e}")))?;

    if parsed.host_str().filter(|h| !h.is_empty()).is_none() {
        return Err(AppError::BadRequest(
            "Invalid Pull URL: missing source server hostname or IP address.".into(),
        ));
    }

    if !parsed.path().contains("/migration/pull/ship_mig_") {
        return Err(AppError::BadRequest(
            "Invalid Pull URL: URL path must point to '/api/migration/pull/ship_mig_...'. Generate a One-Time Pull URL on the source server in Admin -> Migration.".into(),
        ));
    }

    Ok(parsed)
}

fn format_http_error(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut out = err.to_string();
    let mut cur: Option<&(dyn std::error::Error + 'static)> = err.source();
    while let Some(src) = cur {
        let s = src.to_string();
        if !out.contains(&s) {
            out.push_str(": ");
            out.push_str(&s);
        }
        cur = src.source();
    }
    out
}

fn migrations_dir(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("migrations")
}

fn dir_size_bytes(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

fn build_source_registry_sync(
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
) -> Option<SourceRegistrySync> {
    let trimmed = url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())?;
    Some(SourceRegistrySync {
        registry_url: trimmed,
        username: username.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        password: password.filter(|s| !s.is_empty()),
    })
}

fn normalize_registry_host(host: &str) -> String {
    host.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

fn build_engine(state: &AppState) -> DeploymentEngine {
    DeploymentEngine::new(
        Arc::clone(&state.docker),
        state.db.clone(),
        Arc::clone(&state.mqtt),
        state.config.docker.label_prefix.clone(),
        state.config.traefik.network.clone(),
        state.config.auth.secret_key.clone(),
        state.config.docker.port_proxy,
        state.config.data_dir.clone(),
        state.config.static_server.retention_versions,
    )
    .with_registry(ArtifactPusher::new(
        state.db.clone(),
        Arc::clone(&state.registry_storage),
    ))
    .with_registry_hostname(state.config.registry.hostname.clone())
}

async fn resolve_s3_storage(
    state: &AppState,
    override_cfg: Option<&S3OverrideConfig>,
) -> Result<Arc<dyn StorageBackend>, ApiAppError> {
    if let Some(cfg) = override_cfg {
        if cfg.endpoint.trim().is_empty() || cfg.bucket.trim().is_empty() {
            return Err(ApiAppError(AppError::BadRequest(
                "S3 endpoint and bucket are required".into(),
            )));
        }
        let s3 = S3Storage::new(
            cfg.endpoint.trim(),
            cfg.bucket.trim(),
            cfg.access_key.trim(),
            cfg.secret_key.trim(),
            cfg.region.trim(),
            cfg.path_style,
        )
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("S3 configuration error: {e}"))))?;
        return Ok(Arc::new(s3));
    }

    if state.config.registry.storage == "s3" {
        return Ok(Arc::clone(&state.registry_storage));
    }

    Err(ApiAppError(AppError::BadRequest(
        "No S3 backend configured on this server; provide S3 credentials or enable REGISTRY_STORAGE=s3."
            .into(),
    )))
}

// ─── DB Queries & Logging Helpers ─────────────────────────────────────────────

async fn collect_counts(db: &sqlx::PgPool) -> Result<MigrationCounts, AppError> {
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;
    let organizations: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organizations")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;
    let projects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;
    let services: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM services")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;
    let dormant_projects: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE dormant_at IS NOT NULL")
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
    let domains: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM domains")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;
    let volumes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM volumes")
        .fetch_one(db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

    Ok(MigrationCounts {
        users,
        organizations,
        projects,
        services,
        dormant_projects,
        domains,
        volumes,
    })
}

#[derive(sqlx::FromRow)]
struct JobRow {
    id: Uuid,
    direction: String,
    transport: String,
    status: String,
    scope_project_id: Option<Uuid>,
    storage_key: Option<String>,
    size_bytes: i64,
    checksum_sha256: Option<String>,
    manifest: serde_json::Value,
    logs: serde_json::Value,
    error_message: Option<String>,
    created_by: Option<Uuid>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl From<JobRow> for MigrationJobRecord {
    fn from(r: JobRow) -> Self {
        Self {
            id: r.id,
            direction: r.direction,
            transport: r.transport,
            status: r.status,
            scope_project_id: r.scope_project_id,
            storage_key: r.storage_key,
            size_bytes: r.size_bytes,
            checksum_sha256: r.checksum_sha256,
            manifest: r.manifest,
            logs: r.logs,
            error_message: r.error_message,
            created_by: r.created_by,
            started_at: r.started_at,
            finished_at: r.finished_at,
            created_at: r.created_at,
        }
    }
}

async fn append_job_log(
    state: &AppState,
    job_id: Uuid,
    logs_buf: &mut Vec<MigrationLogEntry>,
    level: &str,
    message: &str,
) {
    let entry = MigrationLogEntry {
        ts: Utc::now(),
        level: level.to_string(),
        message: message.to_string(),
    };
    logs_buf.push(entry.clone());

    let val = serde_json::to_value(&entry).unwrap_or_else(|_| serde_json::json!({}));
    let _ = sqlx::query(
        "UPDATE server_migrations SET logs = logs || jsonb_build_array($2) WHERE id = $1",
    )
    .bind(job_id)
    .bind(val)
    .execute(&state.db)
    .await;

    let mqtt_level = match level {
        "error" => LogLevel::Error,
        "warn" => LogLevel::Warn,
        _ => LogLevel::Info,
    };
    let topic = topics::migration_progress(job_id);
    let payload = MqttPayload::new("migration.log")
        .with_message(mqtt_level, message)
        .with_meta(serde_json::json!({ "migration_id": job_id, "level": level }));
    let _ = state.mqtt.publish_status(&topic, &payload).await;
}

async fn set_maintenance_persisted(
    state: &AppState,
    enabled: bool,
    reason: Option<&str>,
) -> Result<(), AppError> {
    let val = serde_json::json!({
        "enabled": enabled,
        "reason": reason,
        "updated_at": Utc::now(),
    });
    sqlx::query(
        "INSERT INTO system_config (key, value, updated_at)
         VALUES ('maintenance_mode', $1, NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(val)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Database(e.to_string()))?;

    state.maintenance_mode.store(enabled, Ordering::Relaxed);
    Ok(())
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn migration_status(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<MigrationStatusResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let maintenance_mode = state.maintenance_mode.load(Ordering::Relaxed);
    let maintenance_reason: Option<String> = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT value FROM system_config WHERE key = 'maintenance_mode'",
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .and_then(|v| {
        v.get("reason")
            .and_then(|r| r.as_str())
            .map(|s| s.to_string())
    });

    let counts = collect_counts(&state.db).await.map_err(ApiAppError)?;
    let nodes = state.docker.list_nodes().await.unwrap_or_default();
    let swarm_ready = state.docker.swarm_info().await.is_ok();
    let active_job = sqlx::query_as::<_, JobRow>(
        "SELECT id, direction, transport, status, scope_project_id, storage_key,
                size_bytes, checksum_sha256, manifest, logs, error_message,
                created_by, started_at, finished_at, created_at
         FROM server_migrations
         WHERE status = 'running'
         ORDER BY created_at DESC
         LIMIT 1",
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .map(MigrationJobRecord::from);

    let mig_dir = migrations_dir(&state.config.data_dir);
    let migrations_dir_size_bytes =
        tokio::task::spawn_blocking(move || dir_size_bytes(&mig_dir))
            .await
            .unwrap_or(0);

    Ok(Json(ApiResponse::ok(MigrationStatusResponse {
        maintenance_mode,
        maintenance_reason,
        secret_key_fingerprint: secret_fingerprint(&state.config.auth.secret_key),
        registry_backend: state.config.registry.storage.clone(),
        s3_configured: state.config.registry.storage == "s3",
        data_dir: state.config.data_dir.clone(),
        swarm_ready,
        swarm_nodes: nodes.len(),
        counts,
        migrations_dir_size_bytes,
        active_job,
    })))
}

async fn set_maintenance_mode(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<MaintenanceRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    set_maintenance_persisted(&state, req.enabled, req.reason.as_deref())
        .await
        .map_err(ApiAppError)?;

    tracing::info!(enabled = req.enabled, user_id = %auth.user_id, "maintenance mode updated");
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "maintenance_mode": req.enabled,
        "reason": req.reason,
    }))))
}

async fn list_jobs(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<Vec<MigrationJobRecord>>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let rows = sqlx::query_as::<_, JobRow>(
        "SELECT id, direction, transport, status, scope_project_id, storage_key,
                size_bytes, checksum_sha256, manifest, logs, error_message,
                created_by, started_at, finished_at, created_at
         FROM server_migrations
         ORDER BY created_at DESC
         LIMIT 50",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(
        rows.into_iter().map(MigrationJobRecord::from).collect(),
    )))
}

async fn get_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<MigrationJobRecord>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let row = sqlx::query_as::<_, JobRow>(
        "SELECT id, direction, transport, status, scope_project_id, storage_key,
                size_bytes, checksum_sha256, manifest, logs, error_message,
                created_by, started_at, finished_at, created_at
         FROM server_migrations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Migration job '{id}' not found"))))?;

    Ok(Json(ApiResponse::ok(MigrationJobRecord::from(row))))
}

async fn delete_job(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let row = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT status, storage_key FROM server_migrations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Migration job '{id}' not found"))))?;

    if row.0 == "running" {
        return Err(ApiAppError(AppError::Conflict(
            "Cannot delete a running migration job".into(),
        )));
    }

    if let Some(key) = row.1 {
        if let Ok(safe_name) = safe_storage_filename(&key) {
            let p = migrations_dir(&state.config.data_dir).join(safe_name);
            let _ = tokio::fs::remove_file(p).await;
        }
    }

    sqlx::query("DELETE FROM server_migrations WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "deleted": id }))))
}

// ─── Full Server Export ───────────────────────────────────────────────────────

async fn start_export(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<ExportRequest>,
) -> Result<(StatusCode, Json<ApiResponse<MigrationJobRecord>>), ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    validate_passphrase(&req.passphrase)?;

    let s3_backend = if req.upload_to_s3 {
        Some(resolve_s3_storage(&state, req.s3.as_ref()).await?)
    } else {
        None
    };

    let job_id = Uuid::now_v7();
    let transport = if req.upload_to_s3 { "s3" } else { "local" };
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, created_by, started_at, created_at
         ) VALUES ($1, 'export', $2, 'running', $3, $4, $4)",
    )
    .bind(job_id)
    .bind(transport)
    .bind(auth.user_id)
    .bind(now)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let prev_maintenance = state.maintenance_mode.load(Ordering::Relaxed);
    let toggled_maint = req.enable_maintenance && !prev_maintenance;
    let state_bg = state.clone();
    tokio::spawn(async move {
        if let Err(e) = run_export_task(state_bg.clone(), job_id, req, s3_backend).await {
            tracing::error!(%job_id, error = %e, "server export job failed");
            let msg = e.to_string();
            if toggled_maint {
                let _ = set_maintenance_persisted(&state_bg, false, None).await;
            }
            let revert_note = if toggled_maint {
                " Export failed cleanly; origin maintenance mode was automatically reverted and all origin data remains intact."
            } else {
                " Origin server data remains intact."
            };
            let full_msg = format!("{msg}.{revert_note}");
            let _ = sqlx::query(
                "UPDATE server_migrations
                 SET status = 'failed',
                     error_message = $2,
                     logs = logs || jsonb_build_array(jsonb_build_object('ts', NOW(), 'level', 'error', 'message', $2)),
                     finished_at = NOW()
                 WHERE id = $1",
            )
            .bind(job_id)
            .bind(&full_msg)
            .execute(&state_bg.db)
            .await;
            let topic = topics::migration_progress(job_id);
            let _ = state_bg
                .mqtt
                .publish_status(
                    &topic,
                    &MqttPayload::new("migration.failed")
                        .with_message(LogLevel::Error, &full_msg),
                )
                .await;
        }
    });

    let job = sqlx::query_as::<_, JobRow>(
        "SELECT id, direction, transport, status, scope_project_id, storage_key,
                size_bytes, checksum_sha256, manifest, logs, error_message,
                created_by, started_at, finished_at, created_at
         FROM server_migrations WHERE id = $1",
    )
    .bind(job_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok((
        StatusCode::ACCEPTED,
        Json(ApiResponse::ok(MigrationJobRecord::from(job))),
    ))
}

async fn run_export_task(
    state: AppState,
    job_id: Uuid,
    req: ExportRequest,
    s3_backend: Option<Arc<dyn StorageBackend>>,
) -> AppResult<()> {
    let mut logs = Vec::new();
    let mut warnings = Vec::new();

    append_job_log(&state, job_id, &mut logs, "info", "Starting server migration export").await;

    if req.enable_maintenance {
        set_maintenance_persisted(
            &state,
            true,
            Some("Server migration export in progress"),
        )
        .await?;
        append_job_log(
            &state,
            job_id,
            &mut logs,
            "info",
            "Read-only maintenance mode enabled",
        )
        .await;
    }

    let tmp_dir = tempfile::tempdir()
        .map_err(|e| AppError::Internal(format!("Create temp export dir: {e}")))?;
    let pg_dump_path = tmp_dir.path().join("shipyard.dump");
    let devdb_dump_path = tmp_dir.path().join("devdb.sql");

    // 1. Dump primary Postgres database (uses Docker postgres:<major>-alpine fallback on version mismatch)
    append_job_log(&state, job_id, &mut logs, "info", "Running pg_dump on primary Shipyard database").await;
    if let Err(err_msg) = run_pg_dump_custom(&state.config.database.url, &pg_dump_path).await {
        return Err(AppError::Internal(format!("pg_dump failed: {err_msg}")).into());
    }

    // 2. Optional dev database dump
    let mut dev_db_included = false;
    if req.include_dev_db {
        if let Some(dev_url) = state.config.integration.dev_db_admin_url.as_deref() {
            if !dev_url.trim().is_empty() {
                append_job_log(
                    &state,
                    job_id,
                    &mut logs,
                    "info",
                    "Dumping tenant development databases via pg_dumpall",
                )
                .await;
                match Command::new("pg_dumpall")
                    .arg("--clean")
                    .arg("--if-exists")
                    .arg("--no-owner")
                    .arg("--no-acl")
                    .arg("--dbname")
                    .arg(dev_url)
                    .arg("--file")
                    .arg(&devdb_dump_path)
                    .output()
                    .await
                {
                    Ok(out) if out.status.success() => {
                        dev_db_included = true;
                    }
                    Ok(out) => {
                        let msg = format!(
                            "dev-db dump skipped due to warning: {}",
                            redact_db_url(&String::from_utf8_lossy(&out.stderr))
                        );
                        warnings.push(msg.clone());
                        append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                    }
                    Err(e) => {
                        let msg = format!("dev-db pg_dumpall error (skipped): {e}");
                        warnings.push(msg.clone());
                        append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                    }
                }
            }
        }
    }

    // 3. Stage reachable registry blobs & local-only Docker images (when requested)
    let reg_stage_dir = tmp_dir.path().join("registry_blobs");
    let docker_img_dir = tmp_dir.path().join("docker_images");
    if req.include_registry {
        append_job_log(
            &state,
            job_id,
            &mut logs,
            "info",
            "Staging reachable registry blobs from active artifacts",
        )
        .await;

        let manifest_rows: Vec<(String, String)> =
            sqlx::query_as("SELECT digest, content FROM registry_manifests")
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
        let all_manifests: HashMap<String, String> = manifest_rows.into_iter().collect();

        let root_digests: Vec<(String,)> =
            sqlx::query_as("SELECT DISTINCT manifest_digest FROM artifacts")
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();

        let mut live_manifests: HashSet<String> = HashSet::new();
        let mut live_blobs: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = root_digests.into_iter().map(|(d,)| d).collect();

        while let Some(digest) = queue.pop_front() {
            if !live_manifests.insert(digest.clone()) {
                continue;
            }
            if let Some(content) = all_manifests.get(&digest) {
                let refs = extract_manifest_refs(content);
                for b in refs.blob_digests {
                    live_blobs.insert(b);
                }
                for child in refs.child_manifest_digests {
                    if !live_manifests.contains(&child) {
                        queue.push_back(child);
                    }
                }
            }
        }

        if !live_blobs.is_empty() {
            let live_vec: Vec<String> = live_blobs.into_iter().collect();
            let blob_rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT digest, storage_key FROM registry_blobs WHERE digest = ANY($1)",
            )
            .bind(&live_vec)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
            let key_map: HashMap<String, String> = blob_rows.into_iter().collect();

            let mut exported_blobs = 0usize;
            for digest in &live_vec {
                let storage_key = key_map
                    .get(digest)
                    .cloned()
                    .unwrap_or_else(|| blob_key(digest));
                match state.registry_storage.get_bytes(&storage_key).await {
                    Ok(bytes) => {
                        if let Ok(dst) = safe_extract_path(&reg_stage_dir, &storage_key) {
                            if let Some(parent) = dst.parent() {
                                let _ = tokio::fs::create_dir_all(parent).await;
                            }
                            if let Err(e) = tokio::fs::write(&dst, &bytes).await {
                                let msg = format!("Failed staging blob {storage_key}: {e}");
                                warnings.push(msg.clone());
                                append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                            } else {
                                exported_blobs += 1;
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!(
                            "Skipped missing registry blob {digest} ({storage_key}): {e}"
                        );
                        warnings.push(msg.clone());
                        append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                    }
                }
            }
            append_job_log(
                &state,
                job_id,
                &mut logs,
                "info",
                &format!("Staged {exported_blobs}/{} registry blob(s)", live_vec.len()),
            )
            .await;
        }

        // Snapshot local-only Docker daemon images for active git/manual services
        // that aren't already stored in Shipyard's OCI registry (`shipyard-*`).
        let local_candidates: Vec<(Uuid, Uuid, Uuid, String, Option<String>)> = sqlx::query_as(
            "SELECT s.id, p.org_id, s.project_id, s.slug,
                    COALESCE(
                        NULLIF((
                            SELECT d.deployed_image
                            FROM deployments d
                            WHERE d.service_id = s.id
                              AND d.status = 'success'
                              AND d.deployed_image IS NOT NULL
                              AND d.deployed_image <> ''
                            ORDER BY d.created_at DESC
                            LIMIT 1
                        ), ''),
                        NULLIF(s.image, '')
                    )
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE s.service_parent_id IS NULL
               AND s.type::text IN ('git', 'docker', 'manual')
               AND p.dormant_at IS NULL
               AND NOT (s.status = 'stopped' AND s.replicas = 0)
               AND NOT EXISTS (
                   SELECT 1 FROM service_artifact_sources sas WHERE sas.service_id = s.id
               )",
        )
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        if !local_candidates.is_empty() {
            let local_imgs = state.docker.list_all_images().await.unwrap_or_default();
            let mut exported_images: Vec<ExportedDockerImage> = Vec::new();
            for (svc_id, org_id, project_id, slug, img_opt) in local_candidates {
                let Some(image_ref) = img_opt.filter(|s| s.starts_with("shipyard-")) else {
                    continue;
                };
                let exists_in_docker = local_imgs
                    .iter()
                    .any(|i| i.tags.iter().any(|t| t == &image_ref));
                if !exists_in_docker {
                    continue;
                }
                let _ = tokio::fs::create_dir_all(&docker_img_dir).await;
                let tar_file = format!("{svc_id}.tar");
                let tar_path = docker_img_dir.join(&tar_file);
                match Command::new("docker")
                    .args(["save", "-o"])
                    .arg(&tar_path)
                    .arg(&image_ref)
                    .output()
                    .await
                {
                    Ok(out) if out.status.success() => {
                        let tag = image_ref
                            .rfind(':')
                            .map(|p| image_ref[p + 1..].to_string())
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| "latest".to_string());
                        exported_images.push(ExportedDockerImage {
                            service_id: svc_id,
                            org_id,
                            project_id,
                            repo: slug,
                            tag,
                            image_ref,
                            tar_file,
                        });
                    }
                    Ok(out) => {
                        let msg = format!(
                            "Failed saving local Docker image {image_ref}: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        );
                        warnings.push(msg.clone());
                        append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                    }
                    Err(e) => {
                        let msg = format!("docker save spawn error for {image_ref}: {e}");
                        warnings.push(msg.clone());
                        append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                    }
                }
            }

            if !exported_images.is_empty() {
                if let Ok(manifest_bytes) = serde_json::to_vec_pretty(&exported_images) {
                    let _ = tokio::fs::write(
                        docker_img_dir.join("manifest.json"),
                        manifest_bytes,
                    )
                    .await;
                }
                append_job_log(
                    &state,
                    job_id,
                    &mut logs,
                    "info",
                    &format!("Saved {} local Docker image(s) for migration", exported_images.len()),
                )
                .await;
            }
        }
    }

    // 4. Collect metadata counts and build ZIP + encrypt
    let counts = collect_counts(&state.db).await?;
    let manifest = MigrationManifest {
        format_version: BUNDLE_FORMAT_VERSION,
        created_at: Utc::now(),
        shipyard_version: env!("CARGO_PKG_VERSION").to_string(),
        secret_key_fingerprint: secret_fingerprint(&state.config.auth.secret_key),
        registry_storage: state.config.registry.storage.clone(),
        registry_hostname: state.config.registry.hostname.clone(),
        counts: counts.clone(),
        included: MigrationIncluded {
            database: true,
            volumes: req.include_volumes,
            registry: req.include_registry,
            dev_db: dev_db_included,
            static_sites: req.include_static,
            edge_functions: req.include_edge,
            traefik: req.include_traefik,
        },
        warnings: warnings.clone(),
    };

    append_job_log(&state, job_id, &mut logs, "info", "Archiving files and encrypting migration bundle").await;

    let data_dir = state.config.data_dir.clone();
    let traefik_dir = state.config.traefik.dynamic_config_dir.clone();
    let manifest_clone = manifest.clone();
    let pg_dump_clone = pg_dump_path.clone();
    let devdb_clone = devdb_dump_path.clone();
    let passphrase = req.passphrase.clone();
    let include_volumes = req.include_volumes;
    let include_static = req.include_static;
    let include_edge = req.include_edge;
    let include_registry = req.include_registry;
    let include_traefik = req.include_traefik;
    let reg_stage_clone = reg_stage_dir.clone();
    let docker_img_clone = docker_img_dir.clone();

    let (bundle_filename, size_bytes, sha256) = tokio::task::spawn_blocking(move || -> AppResult<(String, i64, String)> {
        let mut zip_buf: Vec<u8> = Vec::new();
        {
            let cursor = Cursor::new(&mut zip_buf);
            let mut zip = ZipWriter::new(cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

            // manifest.json
            let manifest_bytes = serde_json::to_vec_pretty(&manifest_clone)
                .map_err(|e| AppError::Internal(format!("Serialize manifest: {e}")))?;
            zip.start_file("manifest.json", opts)
                .map_err(|e| AppError::Internal(format!("ZIP write manifest: {e}")))?;
            zip.write_all(&manifest_bytes)
                .map_err(|e| AppError::Internal(format!("ZIP write manifest bytes: {e}")))?;

            // shipyard.dump
            zip.start_file("shipyard.dump", opts)
                .map_err(|e| AppError::Internal(format!("ZIP write dump: {e}")))?;
            let mut f = std::fs::File::open(&pg_dump_clone)
                .map_err(|e| AppError::Internal(format!("Open pg_dump: {e}")))?;
            std::io::copy(&mut f, &mut zip)
                .map_err(|e| AppError::Internal(format!("Copy pg_dump: {e}")))?;

            // optional devdb.sql
            if dev_db_included && devdb_clone.exists() {
                zip.start_file("devdb.sql", opts)
                    .map_err(|e| AppError::Internal(format!("ZIP write devdb: {e}")))?;
                let mut df = std::fs::File::open(&devdb_clone)
                    .map_err(|e| AppError::Internal(format!("Open devdb.sql: {e}")))?;
                std::io::copy(&mut df, &mut zip)
                    .map_err(|e| AppError::Internal(format!("Copy devdb.sql: {e}")))?;
            }

            let data_root = Path::new(&data_dir);
            let mut unix_ownership: std::collections::BTreeMap<String, UnixPathOwnership> =
                std::collections::BTreeMap::new();
            if include_volumes && data_root.exists() {
                // Org/project volume directories (UUID-named folders) and managed git sources
                if let Ok(entries) = std::fs::read_dir(data_root) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if !p.is_dir() {
                            continue;
                        }
                        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                            if Uuid::parse_str(name).is_ok() || name == "sources" {
                                add_dir_to_zip_with_ownership(
                                    &mut zip,
                                    &p,
                                    &format!("data/{name}"),
                                    opts,
                                    Some(&mut unix_ownership),
                                )?;
                            }
                        }
                    }
                }
            }

            if include_static {
                let p = data_root.join("static");
                if p.exists() {
                    add_dir_to_zip_with_ownership(
                        &mut zip,
                        &p,
                        "data/static",
                        opts,
                        Some(&mut unix_ownership),
                    )?;
                }
            }

            if include_edge {
                let p = data_root.join("edge");
                if p.exists() {
                    add_dir_to_zip_with_ownership(
                        &mut zip,
                        &p,
                        "data/edge",
                        opts,
                        Some(&mut unix_ownership),
                    )?;
                }
            }

            if include_registry {
                let stored_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
                if reg_stage_clone.exists() {
                    add_dir_to_zip(&mut zip, &reg_stage_clone, "registry_blobs", stored_opts)?;
                }
                if docker_img_clone.exists() {
                    add_dir_to_zip(&mut zip, &docker_img_clone, "docker_images", stored_opts)?;
                }
            }

            if include_traefik {
                if let Some(tdir) = traefik_dir.as_deref() {
                    let tp = Path::new(tdir);
                    if tp.exists() {
                        add_dir_to_zip_with_ownership(
                            &mut zip,
                            tp,
                            "traefik",
                            opts,
                            Some(&mut unix_ownership),
                        )?;
                    }
                }
            }

            write_unix_ownership_entry(&mut zip, &unix_ownership, opts)?;

            zip.finish()
                .map_err(|e| AppError::Internal(format!("Finalize ZIP: {e}")))?;
        }

        let encrypted = encrypt_bytes_with_passphrase(&passphrase, &zip_buf)?;
        let sha256 = sha256_hex(&encrypted);
        let size_bytes = encrypted.len() as i64;

        let out_dir = migrations_dir(&data_dir);
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| AppError::Internal(format!("Create migrations dir: {e}")))?;
        let filename = format!("{job_id}.shpmig");
        let out_path = out_dir.join(&filename);
        std::fs::write(&out_path, &encrypted)
            .map_err(|e| AppError::Internal(format!("Write migration bundle: {e}")))?;

        Ok((filename, size_bytes, sha256))
    })
    .await
    .map_err(|e| AppError::Internal(format!("Export compression task failed: {e}")))??;

    // 4. Optional upload to S3
    let mut final_storage_key = bundle_filename.clone();
    if let Some(s3) = s3_backend {
        let s3_key = format!("migrations/{bundle_filename}");
        append_job_log(
            &state,
            job_id,
            &mut logs,
            "info",
            &format!("Uploading encrypted bundle to S3 ({s3_key})"),
        )
        .await;
        let bundle_path = migrations_dir(&state.config.data_dir).join(&bundle_filename);
        let bytes = tokio::fs::read(&bundle_path)
            .await
            .map_err(|e| AppError::Internal(format!("Read bundle for S3 upload: {e}")))?;
        s3.put(&s3_key, Bytes::from(bytes))
            .await
            .map_err(|e| AppError::Internal(format!("S3 upload failed: {e}")))?;
        final_storage_key = s3_key;
    }

    append_job_log(
        &state,
        job_id,
        &mut logs,
        "info",
        &format!("Export completed ({size_bytes} bytes, sha256={sha256})"),
    )
    .await;

    let manifest_val = serde_json::to_value(&manifest).unwrap_or_else(|_| serde_json::json!({}));
    sqlx::query(
        "UPDATE server_migrations
         SET status = 'completed',
             storage_key = $2,
             size_bytes = $3,
             checksum_sha256 = $4,
             manifest = $5,
             finished_at = NOW()
         WHERE id = $1",
    )
    .bind(job_id)
    .bind(&final_storage_key)
    .bind(size_bytes)
    .bind(&sha256)
    .bind(manifest_val)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Database(e.to_string()))?;

    let topic = topics::migration_progress(job_id);
    let _ = state
        .mqtt
        .publish_status(
            &topic,
            &MqttPayload::new("migration.completed")
                .with_message(LogLevel::Info, "Export completed")
                .with_meta(serde_json::json!({
                    "migration_id": job_id,
                    "size_bytes": size_bytes,
                    "checksum_sha256": sha256,
                })),
        )
        .await;

    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UnixPathOwnership {
    uid: u32,
    gid: u32,
    mode: u32,
}

fn read_unix_ownership_map<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
) -> std::collections::BTreeMap<String, UnixPathOwnership> {
    let Ok(mut entry) = archive.by_name("unix_ownership.json") else {
        return std::collections::BTreeMap::new();
    };
    let mut raw = Vec::new();
    if entry.read_to_end(&mut raw).is_err() {
        return std::collections::BTreeMap::new();
    }
    serde_json::from_slice(&raw).unwrap_or_default()
}

fn write_unix_ownership_entry<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    ownership_map: &std::collections::BTreeMap<String, UnixPathOwnership>,
    opts: SimpleFileOptions,
) -> AppResult<()> {
    if ownership_map.is_empty() {
        return Ok(());
    }
    let bytes = serde_json::to_vec(ownership_map)
        .map_err(|e| AppError::Internal(format!("Serialize unix_ownership.json: {e}")))?;
    zip.start_file("unix_ownership.json", opts)
        .map_err(|e| AppError::Internal(format!("ZIP start unix_ownership.json: {e}")))?;
    zip.write_all(&bytes)
        .map_err(|e| AppError::Internal(format!("ZIP write unix_ownership.json: {e}")))?;
    Ok(())
}

fn apply_unix_metadata_restored(
    extracted: &mut [(String, PathBuf, Option<u32>)],
    ownership_map: &std::collections::BTreeMap<String, UnixPathOwnership>,
) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Apply deepest children first so restrictive directory modes/ownership don't
        // impede updating descendants.
        extracted.sort_by(|a, b| b.1.components().count().cmp(&a.1.components().count()));
        for (key, dst, zip_mode) in extracted.iter() {
            if dst
                .symlink_metadata()
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(true)
            {
                continue;
            }
            let own = ownership_map.get(key.as_str());
            if let Some(mode) = own.map(|o| o.mode).or(*zip_mode) {
                let perm_bits = mode & 0o7777;
                if perm_bits != 0 {
                    let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(perm_bits));
                }
            }
            if let Some(o) = own {
                let _ = std::os::unix::fs::chown(dst, Some(o.uid), Some(o.gid));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (extracted, ownership_map);
    }
}

fn add_dir_to_zip<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    src_dir: &Path,
    zip_prefix: &str,
    opts: SimpleFileOptions,
) -> AppResult<()> {
    add_dir_to_zip_with_ownership(zip, src_dir, zip_prefix, opts, None)
}

fn add_dir_to_zip_with_ownership<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    src_dir: &Path,
    zip_prefix: &str,
    opts: SimpleFileOptions,
    mut ownership_map: Option<&mut std::collections::BTreeMap<String, UnixPathOwnership>>,
) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(src_dir) {
            if let Some(map) = ownership_map.as_deref_mut() {
                map.insert(
                    zip_prefix.trim_end_matches('/').to_string(),
                    UnixPathOwnership {
                        uid: meta.uid(),
                        gid: meta.gid(),
                        mode: meta.mode(),
                    },
                );
            }
        }
    }
    for entry in WalkDir::new(src_dir).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("Skipping unreadable entry during export: {e}");
                continue;
            }
        };
        let path = entry.path();
        if path == src_dir {
            continue;
        }
        let rel = match path.strip_prefix(src_dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            continue;
        }
        let archive_name = format!("{zip_prefix}/{rel_str}");
        let mut entry_opts = opts;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                entry_opts = entry_opts.unix_permissions(meta.mode());
                if let Some(map) = ownership_map.as_deref_mut() {
                    map.insert(
                        archive_name.trim_end_matches('/').to_string(),
                        UnixPathOwnership {
                            uid: meta.uid(),
                            gid: meta.gid(),
                            mode: meta.mode(),
                        },
                    );
                }
            }
        }
        if entry.file_type().is_dir() {
            zip.add_directory(format!("{archive_name}/"), entry_opts)
                .map_err(|e| AppError::Internal(format!("ZIP add dir {archive_name}: {e}")))?;
        } else if entry.file_type().is_file() {
            zip.start_file(&archive_name, entry_opts)
                .map_err(|e| AppError::Internal(format!("ZIP start file {archive_name}: {e}")))?;
            let mut f = std::fs::File::open(path)
                .map_err(|e| AppError::Internal(format!("Open file {}: {e}", path.display())))?;
            std::io::copy(&mut f, zip)
                .map_err(|e| AppError::Internal(format!("Copy file {}: {e}", path.display())))?;
        }
    }
    Ok(())
}

// ─── Download & One-Time Pull Token ───────────────────────────────────────────

async fn download_job_bundle(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    auth: AuthUser,
) -> Result<Response, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let row = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
        "SELECT status, storage_key, checksum_sha256 FROM server_migrations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Migration job '{id}' not found"))))?;

    if row.0 != "completed" {
        return Err(ApiAppError(AppError::BadRequest(
            "Migration bundle is not yet completed".into(),
        )));
    }

    let local_name = format!("{id}.shpmig");
    let local_path = migrations_dir(&state.config.data_dir).join(&local_name);
    let data = if local_path.exists() {
        tokio::fs::read(&local_path)
            .await
            .map_err(|e| ApiAppError(AppError::Internal(format!("Read bundle: {e}"))))?
    } else if let Some(key) = row.1.as_deref() {
        if let Ok(safe) = safe_storage_filename(key) {
            let alt = migrations_dir(&state.config.data_dir).join(safe);
            tokio::fs::read(&alt)
                .await
                .map_err(|e| ApiAppError(AppError::NotFound(format!("Bundle not on local disk: {e}"))))?
        } else {
            return Err(ApiAppError(AppError::NotFound(
                "Bundle is stored remotely in S3; download directly from your S3 bucket.".into(),
            )));
        }
    } else {
        return Err(ApiAppError(AppError::NotFound("Bundle file not found".into())));
    };

    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(val) = header::HeaderValue::from_str(&format!(
        "attachment; filename=\"shipyard-migration-{id}.shpmig\""
    )) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }
    if let Some(sha) = row.2 {
        if let Ok(val) = header::HeaderValue::from_str(&sha) {
            headers.insert(header::HeaderName::from_static("x-shipyard-sha256"), val);
        }
    }

    Ok((StatusCode::OK, headers, Body::from(data)).into_response())
}

async fn create_pull_token(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<Uuid>,
    auth: AuthUser,
    Json(req): Json<CreateTokenRequest>,
) -> Result<Json<ApiResponse<CreateTokenResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM server_migrations WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    match status.as_deref() {
        Some("completed") => {}
        Some(other) => {
            return Err(ApiAppError(AppError::BadRequest(format!(
                "Migration job must be 'completed' before issuing a pull token (currently '{other}')"
            ))));
        }
        None => {
            return Err(ApiAppError(AppError::NotFound(format!(
                "Migration job '{id}' not found"
            ))));
        }
    }

    let local_path = migrations_dir(&state.config.data_dir).join(format!("{id}.shpmig"));
    if !local_path.exists() {
        return Err(ApiAppError(AppError::NotFound(
            "Local encrypted bundle file not found for this job".into(),
        )));
    }

    let ttl_mins = req.ttl_minutes.unwrap_or(30).clamp(5, 1440);
    let expires_at = Utc::now() + ChronoDuration::minutes(ttl_mins);
    let (raw_token, token_hash) = generate_pull_token();

    sqlx::query(
        "INSERT INTO migration_tokens (id, migration_id, token_hash, expires_at, created_by)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(id)
    .bind(&token_hash)
    .bind(expires_at)
    .bind(auth.user_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let pull_path = format!("/api/migration/pull/{raw_token}");
    Ok(Json(ApiResponse::ok(CreateTokenResponse {
        token: raw_token,
        expires_at,
        pull_path,
    })))
}

async fn pull_migration_bundle(
    State(state): State<AppState>,
    AxumPath(token): AxumPath<String>,
) -> Result<Response, ApiAppError> {
    if !token.starts_with("ship_mig_") {
        return Err(ApiAppError(AppError::NotFound(
            "Invalid or expired migration pull token".into(),
        )));
    }
    let token_hash = sha256_hex(token.as_bytes());

    let consumed: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "UPDATE migration_tokens
         SET used_at = NOW()
         WHERE token_hash = $1 AND used_at IS NULL AND expires_at > NOW()
         RETURNING migration_id, (SELECT checksum_sha256 FROM server_migrations WHERE id = migration_id)",
    )
    .bind(&token_hash)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let Some((migration_id, checksum)) = consumed else {
        return Err(ApiAppError(AppError::NotFound(
            "Migration pull token is invalid, expired, or has already been used".into(),
        )));
    };

    let bundle_path = migrations_dir(&state.config.data_dir).join(format!("{migration_id}.shpmig"));
    let data = tokio::fs::read(&bundle_path)
        .await
        .map_err(|e| ApiAppError(AppError::NotFound(format!("Migration bundle missing: {e}"))))?;

    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(val) = header::HeaderValue::from_str(&format!(
        "attachment; filename=\"shipyard-migration-{migration_id}.shpmig\""
    )) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }
    if let Some(sha) = checksum {
        if let Ok(val) = header::HeaderValue::from_str(&sha) {
            headers.insert(header::HeaderName::from_static("x-shipyard-sha256"), val);
        }
    }

    Ok((StatusCode::OK, headers, Body::from(data)).into_response())
}

// ─── Upload & Full Server Import / Setup Restore ──────────────────────────────

async fn upload_bundle(
    State(state): State<AppState>,
    auth: AuthUser,
    mut multipart: Multipart,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let out_dir = migrations_dir(&state.config.data_dir);
    tokio::fs::create_dir_all(&out_dir)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Create migrations dir: {e}"))))?;

    let mut uploaded_bytes: Option<Vec<u8>> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("Multipart error: {e}"))))?
    {
        if field.name() == Some("file") || uploaded_bytes.is_none() {
            let bytes = field
                .bytes()
                .await
                .map_err(|e| ApiAppError(AppError::BadRequest(format!("Read upload field: {e}"))))?;
            uploaded_bytes = Some(bytes.to_vec());
            break;
        }
    }

    let bytes = uploaded_bytes.ok_or_else(|| {
        ApiAppError(AppError::BadRequest(
            "Missing multipart 'file' field".into(),
        ))
    })?;

    let upload_id = Uuid::now_v7();
    let filename = format!("upload-{upload_id}.shpmig");
    let dest = out_dir.join(&filename);
    let size_bytes = bytes.len() as i64;
    let sha256 = sha256_hex(&bytes);

    tokio::fs::write(&dest, &bytes)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Write uploaded bundle: {e}"))))?;

    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, storage_key, size_bytes, checksum_sha256,
            created_by, started_at, created_at
         ) VALUES ($1, 'import', 'local', 'pending', $2, $3, $4, $5, NOW(), NOW())",
    )
    .bind(upload_id)
    .bind(&filename)
    .bind(size_bytes)
    .bind(&sha256)
    .bind(auth.user_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "migration_id": upload_id,
        "storage_key": filename,
        "size_bytes": size_bytes,
        "checksum_sha256": sha256,
    }))))
}

async fn start_import(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(mut req): Json<ImportRequest>,
) -> Result<(StatusCode, Json<ApiResponse<MigrationJobRecord>>), ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    validate_passphrase(&req.passphrase)?;

    let s3_backend = if req.source == "s3" {
        Some(resolve_s3_storage(&state, req.s3.as_ref()).await?)
    } else {
        None
    };

    if req.source == "http_pull" {
        let raw = req.pull_url.as_deref().unwrap_or("");
        let validated = normalize_and_validate_pull_url(raw).map_err(ApiAppError)?;
        req.pull_url = Some(validated.to_string());
    }
    if req.source == "local"
        && req.storage_key.as_deref().unwrap_or("").trim().is_empty()
        && req.migration_id.is_none()
    {
        return Err(ApiAppError(AppError::BadRequest(
            "storage_key or migration_id is required when source is 'local'".into(),
        )));
    }
    if req.source == "s3" && req.s3_key.as_deref().unwrap_or("").trim().is_empty() {
        return Err(ApiAppError(AppError::BadRequest(
            "s3_key is required when source is 's3'".into(),
        )));
    }

    let job_id = req.migration_id.unwrap_or_else(Uuid::now_v7);
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, storage_key, created_by, started_at, created_at
         ) VALUES ($1, 'import', $2, 'running', $3, $4, $5, $5)
         ON CONFLICT (id) DO UPDATE SET
            direction = 'import',
            transport = EXCLUDED.transport,
            status = 'running',
            error_message = NULL,
            finished_at = NULL,
            started_at = EXCLUDED.started_at",
    )
    .bind(job_id)
    .bind(&req.source)
    .bind(req.storage_key.as_deref().or(req.s3_key.as_deref()))
    .bind(auth.user_id)
    .bind(now)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let state_bg = state.clone();
    let actor = Some(auth.user_id);
    tokio::spawn(async move {
        if let Err(e) =
            run_import_pipeline(state_bg.clone(), job_id, now, actor, req, s3_backend, true).await
        {
            tracing::error!(%job_id, error = %e, "server import job failed");
            let msg = e.to_string();
            let _ = sqlx::query(
                "UPDATE server_migrations
                 SET status = 'failed', error_message = $2, finished_at = NOW()
                 WHERE id = $1",
            )
            .bind(job_id)
            .bind(&msg)
            .execute(&state_bg.db)
            .await;
            let topic = topics::migration_progress(job_id);
            let _ = state_bg
                .mqtt
                .publish_status(
                    &topic,
                    &MqttPayload::new("migration.failed")
                        .with_message(LogLevel::Error, &msg),
                )
                .await;
        }
    });

    let job = sqlx::query_as::<_, JobRow>(
        "SELECT id, direction, transport, status, scope_project_id, storage_key,
                size_bytes, checksum_sha256, manifest, logs, error_message,
                created_by, started_at, finished_at, created_at
         FROM server_migrations WHERE id = $1",
    )
    .bind(job_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok((
        StatusCode::ACCEPTED,
        Json(ApiResponse::ok(MigrationJobRecord::from(job))),
    ))
}

pub async fn setup_restore(
    State(state): State<AppState>,
    Json(mut req): Json<SetupRestoreRequest>,
) -> Result<Json<ApiResponse<SetupRestoreResponse>>, ApiAppError> {
    if crate::setup::is_initialized(&state.db).await {
        return Err(ApiAppError(AppError::Conflict(
            "Platform is already initialized. Sign in as superadmin and use Admin -> Migration."
                .into(),
        )));
    }
    validate_passphrase(&req.passphrase)?;

    let s3_backend = if req.source == "s3" {
        Some(resolve_s3_storage(&state, req.s3.as_ref()).await?)
    } else if req.source == "http_pull" {
        let raw = req.pull_url.as_deref().unwrap_or("");
        let validated = normalize_and_validate_pull_url(raw).map_err(ApiAppError)?;
        req.pull_url = Some(validated.to_string());
        None
    } else {
        return Err(ApiAppError(AppError::BadRequest(
            "source must be 'http_pull' or 's3' during initial setup restore".into(),
        )));
    };

    let job_id = Uuid::now_v7();
    let now = Utc::now();
    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, storage_key, started_at, created_at
         ) VALUES ($1, 'import', $2, 'running', $3, $4, $4)",
    )
    .bind(job_id)
    .bind(&req.source)
    .bind(req.s3_key.as_deref())
    .bind(now)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let import_req = ImportRequest {
        source: req.source,
        passphrase: req.passphrase,
        storage_key: None,
        migration_id: Some(job_id),
        pull_url: req.pull_url,
        s3: req.s3,
        s3_key: req.s3_key,
        expected_sha256: req.expected_sha256,
        restore_db: true,
        restore_files: true,
        restore_dev_db: true,
        allow_secret_key_mismatch: req.allow_secret_key_mismatch,
        auto_reconcile: req.auto_reconcile,
        rebuild_missing_git_images: req.rebuild_missing_git_images,
        overwrite_platform_config: req.overwrite_platform_config,
        source_registry_url: req.source_registry_url,
        source_registry_username: req.source_registry_username,
        source_registry_password: req.source_registry_password,
    };

    // During /setup/restore, disable maintenance mode after completion so the operator can sign in immediately.
    let summary =
        run_import_pipeline(state.clone(), job_id, now, None, import_req, s3_backend, false)
            .await
            .map_err(ApiAppError)?;

    Ok(Json(ApiResponse::ok(summary)))
}

async fn run_import_pipeline(
    state: AppState,
    job_id: Uuid,
    started_at: DateTime<Utc>,
    created_by: Option<Uuid>,
    req: ImportRequest,
    s3_backend: Option<Arc<dyn StorageBackend>>,
    keep_maintenance_after: bool,
) -> AppResult<SetupRestoreResponse> {
    let mut logs = Vec::new();
    let mut warnings = Vec::new();
    let prev_maintenance = state.maintenance_mode.load(Ordering::Relaxed);

    set_maintenance_persisted(&state, true, Some("Server migration restore in progress")).await?;
    append_job_log(&state, job_id, &mut logs, "info", "Acquiring encrypted migration bundle").await;

    // 1. Fetch encrypted bytes (read-only: zero DB or disk mutations yet)
    let fetch_result: AppResult<(Vec<u8>, Option<String>)> = match req.source.as_str() {
        "local" => {
            if let Some(k) = req.storage_key.as_deref().filter(|s| !s.is_empty()) {
                safe_storage_filename(k).and_then(|filename| {
                    let p = migrations_dir(&state.config.data_dir).join(&filename);
                    std::fs::read(&p)
                        .map(|b| (b, Some(filename.clone())))
                        .map_err(|e| AppError::NotFound(format!("Failed to read local bundle '{filename}': {e}")))
                })
            } else if let Some(mid) = req.migration_id {
                let filename = format!("upload-{mid}.shpmig");
                let p = migrations_dir(&state.config.data_dir).join(&filename);
                tokio::fs::read(&p)
                    .await
                    .map(|b| (b, Some(filename.clone())))
                    .map_err(|e| AppError::NotFound(format!("Failed to read local bundle '{filename}': {e}")))
            } else {
                Err(AppError::BadRequest("Missing local bundle reference".into()))
            }
        }
        "http_pull" => match req.pull_url.as_deref() {
            None => Err(AppError::BadRequest("Missing pull_url".into())),
            Some(raw) => match normalize_and_validate_pull_url(raw) {
                Err(e) => Err(e),
                Ok(parsed_url) => match state.http_client.get(parsed_url).send().await {
                    Err(e) => Err(AppError::Internal(format!(
                        "HTTP pull failed: {}",
                        format_http_error(&e)
                    ))),
                    Ok(resp) if !resp.status().is_success() => Err(AppError::BadRequest(format!(
                        "Source server returned HTTP {} on pull URL (token may be expired or already used)",
                        resp.status()
                    ))),
                    Ok(resp) => resp
                        .bytes()
                        .await
                        .map(|b| (b.to_vec(), None))
                        .map_err(|e| {
                            AppError::Internal(format!(
                                "Read HTTP pull body: {}",
                                format_http_error(&e)
                            ))
                        }),
                },
            },
        },
        "s3" => match s3_backend {
            None => Err(AppError::BadRequest("S3 backend missing".into())),
            Some(s3) => match req.s3_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => Err(AppError::BadRequest("Missing s3_key".into())),
                Some(key) => s3
                    .get_bytes(key)
                    .await
                    .map(|b| (b.to_vec(), Some(key.to_string())))
                    .map_err(|e| AppError::Internal(format!("S3 fetch failed: {e}"))),
            },
        },
        other => Err(AppError::BadRequest(format!(
            "Unsupported import source '{other}'"
        ))),
    };

    let (enc_bytes, resolved_key) = match fetch_result {
        Ok(v) => v,
        Err(e) => {
            if !prev_maintenance {
                let _ = set_maintenance_persisted(&state, false, None).await;
            }
            return Err(e);
        }
    };

    let size_bytes = enc_bytes.len() as i64;
    let actual_sha256 = sha256_hex(&enc_bytes);
    if let Some(expected) = req.expected_sha256.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        if !expected.eq_ignore_ascii_case(&actual_sha256) {
            if !prev_maintenance {
                let _ = set_maintenance_persisted(&state, false, None).await;
            }
            return Err(AppError::BadRequest(format!(
                "SHA-256 checksum mismatch: expected {expected}, got {actual_sha256}"
            )));
        }
    }

    append_job_log(
        &state,
        job_id,
        &mut logs,
        "info",
        &format!("Decrypting & pre-validating bundle ({size_bytes} bytes, sha256={actual_sha256})"),
    )
    .await;

    let passphrase = req.passphrase.clone();
    let zip_bytes = match tokio::task::spawn_blocking(move || decrypt_bytes_with_passphrase(&passphrase, &enc_bytes))
        .await
        .map_err(|e| AppError::Internal(format!("Decrypt task error: {e}")))
        .and_then(|r| r)
    {
        Ok(z) => z,
        Err(e) => {
            if !prev_maintenance {
                let _ = set_maintenance_persisted(&state, false, None).await;
            }
            return Err(e);
        }
    };

    // 2. Two-phase pre-flight validation + extraction into temp/target dirs
    let tmp_dir = tempfile::tempdir()
        .map_err(|e| AppError::Internal(format!("Create temp import dir: {e}")))?;
    let extract_root = tmp_dir.path().to_path_buf();

    let target_fp = secret_fingerprint(&state.config.auth.secret_key);
    let data_dir = state.config.data_dir.clone();
    let traefik_dir = state.config.traefik.dynamic_config_dir.clone();
    let restore_files = req.restore_files;
    let restore_db = req.restore_db;
    let allow_mismatch = req.allow_secret_key_mismatch;
    let overwrite_platform_config = req.overwrite_platform_config;

    let extract_result: AppResult<(MigrationManifest, bool, bool)> = tokio::task::spawn_blocking(move || -> AppResult<(MigrationManifest, bool, bool)> {
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
            .map_err(|e| AppError::BadRequest(format!("Invalid ZIP payload inside bundle: {e}")))?;

        let manifest: MigrationManifest = {
            let mut mf = archive
                .by_name("manifest.json")
                .map_err(|_| AppError::BadRequest("Migration archive is missing manifest.json".into()))?;
            let mut raw = Vec::new();
            mf.read_to_end(&mut raw)
                .map_err(|e| AppError::Internal(format!("Read manifest.json: {e}")))?;
            serde_json::from_slice(&raw)
                .map_err(|e| AppError::BadRequest(format!("Malformed manifest.json: {e}")))?
        };

        if manifest.secret_key_fingerprint != target_fp && !allow_mismatch {
            return Err(AppError::BadRequest(format!(
                "SECRET_KEY fingerprint mismatch (source={}, target={}). \
                 Copy the source SECRET_KEY to this server before importing encrypted env vars & git tokens, \
                 or explicitly set allow_secret_key_mismatch=true.",
                manifest.secret_key_fingerprint, target_fp
            )));
        }

        // Pass 1 (read-only pre-flight): validate EVERY archive entry path and dump presence BEFORE any file writes.
        let mut has_db_dump = false;
        let mut preserved_platform_traefik = false;
        let mut overwrote_platform_traefik = false;
        for i in 0..archive.len() {
            let file = archive
                .by_index(i)
                .map_err(|e| AppError::Internal(format!("Read ZIP entry {i}: {e}")))?;
            let entry_name = file.name().to_string();
            if entry_name == "shipyard.dump" {
                has_db_dump = true;
                let _ = safe_extract_path(&extract_root, &entry_name)?;
            } else if entry_name == "devdb.sql" {
                let _ = safe_extract_path(&extract_root, &entry_name)?;
            } else if let Some(rel) = entry_name.strip_prefix("data/") {
                if !rel.trim_matches('/').is_empty() && !rel.trim_start_matches('/').starts_with("migrations") {
                    let _ = safe_extract_path(Path::new(&data_dir), rel)?;
                }
            } else if let Some(rel) = entry_name.strip_prefix("registry_blobs/") {
                if !rel.trim_matches('/').is_empty() {
                    let _ = safe_extract_path(&extract_root.join("registry_blobs"), rel)?;
                }
            } else if let Some(rel) = entry_name.strip_prefix("docker_images/") {
                if !rel.trim_matches('/').is_empty() {
                    let _ = safe_extract_path(&extract_root.join("docker_images"), rel)?;
                }
            } else if let Some(rel) = entry_name.strip_prefix("traefik/") {
                if let Some(tdir) = traefik_dir.as_deref() {
                    if !rel.trim_matches('/').is_empty() {
                        let _ = safe_extract_path(Path::new(tdir), rel)?;
                    }
                }
            }
        }
        if restore_db && !has_db_dump {
            return Err(AppError::BadRequest(
                "Migration archive does not contain shipyard.dump".into(),
            ));
        }

        let unix_ownership = read_unix_ownership_map(&mut archive);

        // Pass 2: Extract validated entries cleanly.
        let mut restored_entries: Vec<(String, PathBuf, Option<u32>)> = Vec::new();
        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| AppError::Internal(format!("Read ZIP entry {i}: {e}")))?;
            let entry_name = file.name().to_string();

            if entry_name == "manifest.json" || entry_name == "unix_ownership.json" {
                continue;
            }
            if entry_name == "shipyard.dump" || entry_name == "devdb.sql" {
                let dst = safe_extract_path(&extract_root, &entry_name)?;
                let mut out = std::fs::File::create(&dst)
                    .map_err(|e| AppError::Internal(format!("Create temp dump file: {e}")))?;
                std::io::copy(&mut file, &mut out)
                    .map_err(|e| AppError::Internal(format!("Extract temp dump file: {e}")))?;
                continue;
            }

            if !restore_files {
                continue;
            }

            let zip_mode = file.unix_mode();
            if let Some(rel) = entry_name.strip_prefix("data/") {
                if rel.trim_start_matches('/').starts_with("migrations") {
                    continue;
                }
                if rel.trim_matches('/').is_empty() {
                    continue;
                }
                let dst = safe_extract_path(Path::new(&data_dir), rel)?;
                if file.is_dir() {
                    std::fs::create_dir_all(&dst)
                        .map_err(|e| AppError::Internal(format!("Mkdir {}: {e}", dst.display())))?;
                } else {
                    if let Some(parent) = dst.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| {
                            AppError::Internal(format!("Mkdir {}: {e}", parent.display()))
                        })?;
                    }
                    let mut out = std::fs::File::create(&dst).map_err(|e| {
                        AppError::Internal(format!("Write file {}: {e}", dst.display()))
                    })?;
                    std::io::copy(&mut file, &mut out).map_err(|e| {
                        AppError::Internal(format!("Copy file {}: {e}", dst.display()))
                    })?;
                }
                restored_entries.push((entry_name.trim_end_matches('/').to_string(), dst, zip_mode));
            } else if let Some(rel) = entry_name.strip_prefix("registry_blobs/") {
                if !rel.trim_matches('/').is_empty() {
                    let dst = safe_extract_path(&extract_root.join("registry_blobs"), rel)?;
                    if file.is_dir() {
                        std::fs::create_dir_all(&dst).map_err(|e| {
                            AppError::Internal(format!("Mkdir {}: {e}", dst.display()))
                        })?;
                    } else {
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                AppError::Internal(format!("Mkdir {}: {e}", parent.display()))
                            })?;
                        }
                        let mut out = std::fs::File::create(&dst).map_err(|e| {
                            AppError::Internal(format!("Write staged blob {}: {e}", dst.display()))
                        })?;
                        std::io::copy(&mut file, &mut out).map_err(|e| {
                            AppError::Internal(format!("Copy staged blob {}: {e}", dst.display()))
                        })?;
                    }
                }
            } else if let Some(rel) = entry_name.strip_prefix("docker_images/") {
                if !rel.trim_matches('/').is_empty() {
                    let dst = safe_extract_path(&extract_root.join("docker_images"), rel)?;
                    if file.is_dir() {
                        std::fs::create_dir_all(&dst).map_err(|e| {
                            AppError::Internal(format!("Mkdir {}: {e}", dst.display()))
                        })?;
                    } else {
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                AppError::Internal(format!("Mkdir {}: {e}", parent.display()))
                            })?;
                        }
                        let mut out = std::fs::File::create(&dst).map_err(|e| {
                            AppError::Internal(format!("Write staged image {}: {e}", dst.display()))
                        })?;
                        std::io::copy(&mut file, &mut out).map_err(|e| {
                            AppError::Internal(format!("Copy staged image {}: {e}", dst.display()))
                        })?;
                    }
                }
            } else if let Some(rel) = entry_name.strip_prefix("traefik/") {
                if let Some(tdir) = traefik_dir.as_deref() {
                    if rel.trim_matches('/').is_empty() {
                        continue;
                    }
                    let dst = safe_extract_path(Path::new(tdir), rel)?;
                    if is_platform_traefik_file(rel) {
                        if !overwrite_platform_config {
                            preserved_platform_traefik = true;
                            continue;
                        }
                        if dst.exists() {
                            let _ = std::fs::copy(&dst, dst.with_file_name("shipyard.yml.pre-migration.bak"));
                        }
                        overwrote_platform_traefik = true;
                    }
                    if file.is_dir() {
                        std::fs::create_dir_all(&dst).map_err(|e| {
                            AppError::Internal(format!("Mkdir {}: {e}", dst.display()))
                        })?;
                    } else {
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                AppError::Internal(format!("Mkdir {}: {e}", parent.display()))
                            })?;
                        }
                        let mut out = std::fs::File::create(&dst).map_err(|e| {
                            AppError::Internal(format!("Write traefik file {}: {e}", dst.display()))
                        })?;
                        std::io::copy(&mut file, &mut out).map_err(|e| {
                            AppError::Internal(format!("Copy traefik file {}: {e}", dst.display()))
                        })?;
                    }
                    restored_entries.push((entry_name.trim_end_matches('/').to_string(), dst, zip_mode));
                }
            }
        }

        if restore_files {
            // Also include directory root entries recorded in unix_ownership.json
            // (e.g. data/<org_id>, data/static, traefik) which may only have been created via create_dir_all.
            for key in unix_ownership.keys() {
                if let Some(rel) = key.strip_prefix("data/") {
                    if !rel.trim_matches('/').is_empty()
                        && !rel.trim_start_matches('/').starts_with("migrations")
                    {
                        if let Ok(dst) = safe_extract_path(Path::new(&data_dir), rel) {
                            if dst.exists() {
                                restored_entries.push((key.clone(), dst, None));
                            }
                        }
                    }
                } else if let Some(rel) = key.strip_prefix("traefik/") {
                    if let Some(tdir) = traefik_dir.as_deref() {
                        if !rel.trim_matches('/').is_empty()
                            && (!is_platform_traefik_file(rel) || overwrote_platform_traefik)
                        {
                            if let Ok(dst) = safe_extract_path(Path::new(tdir), rel) {
                                if dst.exists() {
                                    restored_entries.push((key.clone(), dst, None));
                                }
                            }
                        }
                    }
                }
            }
            apply_unix_metadata_restored(&mut restored_entries, &unix_ownership);
        }

        Ok((manifest, preserved_platform_traefik, overwrote_platform_traefik))
    })
    .await
    .map_err(|e| AppError::Internal(format!("Archive extract task error: {e}")))
    .and_then(|r| r);

    let (manifest, preserved_platform_traefik, overwrote_platform_traefik) = match extract_result {
        Ok(v) => v,
        Err(e) => {
            if !prev_maintenance {
                let _ = set_maintenance_persisted(&state, false, None).await;
            }
            return Err(e);
        }
    };

    if preserved_platform_traefik {
        append_job_log(
            &state,
            job_id,
            &mut logs,
            "info",
            "Preserved target server's platform Traefik config (shipyard.yml)",
        )
        .await;
    }
    if overwrote_platform_traefik {
        append_job_log(
            &state,
            job_id,
            &mut logs,
            "info",
            "Replaced platform Traefik config (shipyard.yml) with source bundle version (backup saved to shipyard.yml.pre-migration.bak)",
        )
        .await;
    }

    if manifest.secret_key_fingerprint != secret_fingerprint(&state.config.auth.secret_key) {
        warnings.push(
            "Imported with allow_secret_key_mismatch=true; existing encrypted service_envs & git tokens may need re-saving."
                .into(),
        );
    }

    // 2b. Restore staged registry blobs (for both S3 and local disk backends)
    if req.restore_files {
        let mut blob_dirs: Vec<PathBuf> = Vec::new();
        let staged_blobs_dir = tmp_dir.path().join("registry_blobs");
        if staged_blobs_dir.exists() {
            blob_dirs.push(staged_blobs_dir);
        }
        let legacy_blobs_dir = Path::new(&state.config.data_dir).join("registry");
        if legacy_blobs_dir.join("blobs").exists() {
            blob_dirs.push(legacy_blobs_dir);
        }

        let mut restored_blobs = 0usize;
        let mut skipped_existing = 0usize;
        for root in blob_dirs {
            let mut file_paths: Vec<(PathBuf, String)> = Vec::new();
            for entry in WalkDir::new(&root).follow_links(false).into_iter().flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                if let Ok(rel) = entry.path().strip_prefix(&root) {
                    let key = rel.to_string_lossy().replace('\\', "/");
                    if key.starts_with("blobs/") {
                        file_paths.push((entry.path().to_path_buf(), key));
                    }
                }
            }
            for (path, storage_key) in file_paths {
                if state.registry_storage.exists(&storage_key).await.unwrap_or(false) {
                    skipped_existing += 1;
                    continue;
                }
                match tokio::fs::read(&path).await {
                    Ok(bytes) => {
                        if let Err(e) = state.registry_storage.put(&storage_key, Bytes::from(bytes)).await {
                            let msg = format!("Failed restoring registry blob {storage_key}: {e}");
                            warnings.push(msg.clone());
                            append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                        } else {
                            restored_blobs += 1;
                        }
                    }
                    Err(e) => {
                        let msg = format!("Failed reading staged blob {}: {e}", path.display());
                        warnings.push(msg.clone());
                        append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                    }
                }
            }
        }
        if restored_blobs > 0 || skipped_existing > 0 {
            append_job_log(
                &state,
                job_id,
                &mut logs,
                "info",
                &format!(
                    "Registry storage sync: uploaded {restored_blobs} blob(s), skipped {skipped_existing} already present"
                ),
            )
            .await;
        }
    }

    // 3. Take pre-import safety dump & Restore Postgres
    if req.restore_db {
        let dump_file = tmp_dir.path().join("shipyard.dump");
        if !dump_file.exists() {
            return Err(AppError::BadRequest(
                "Migration archive does not contain shipyard.dump".into(),
            ));
        }

        let safety_dir = migrations_dir(&state.config.data_dir);
        if tokio::fs::create_dir_all(&safety_dir).await.is_ok() {
            let safety_name = format!("pre-import-safety-{job_id}.dump");
            let safety_path = safety_dir.join(&safety_name);
            match run_pg_dump_custom(&state.config.database.url, &safety_path).await {
                Ok(()) => {
                    append_job_log(
                        &state,
                        job_id,
                        &mut logs,
                        "info",
                        &format!("Saved pre-import DB safety backup ({safety_name})"),
                    )
                    .await;
                }
                Err(_) => {
                    append_job_log(
                        &state,
                        job_id,
                        &mut logs,
                        "warn",
                        "Skipped pre-import DB safety dump (target database may be fresh)",
                    )
                    .await;
                }
            }
        }

        let saved_host_settings: Vec<(String, serde_json::Value)> = if !req.overwrite_platform_config {
            sqlx::query_as("SELECT key, value FROM system_config WHERE key = ANY($1)")
                .bind(HOST_PLATFORM_CONFIG_KEYS)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        append_job_log(&state, job_id, &mut logs, "info", "Restoring PostgreSQL database via pg_restore").await;
        if let Err(err_msg) = run_pg_restore_custom(&state.config.database.url, &dump_file).await {
            return Err(AppError::Internal(format!("pg_restore failed: {err_msg}")).into());
        }

        append_job_log(&state, job_id, &mut logs, "info", "Running SQL migrations on restored database").await;
        shipyard_db::run_migrations(&state.db)
            .await
            .map_err(|e| AppError::Database(format!("Post-restore sqlx migrate: {e}")))?;

        if !req.overwrite_platform_config {
            sqlx::query("DELETE FROM system_config WHERE key = ANY($1)")
                .bind(HOST_PLATFORM_CONFIG_KEYS)
                .execute(&state.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;

            for (k, v) in &saved_host_settings {
                sqlx::query(
                    "INSERT INTO system_config (key, value, updated_at) VALUES ($1, $2, NOW())
                     ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
                )
                .bind(k)
                .bind(v)
                .execute(&state.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;
            }
        }
        crate::cache::del(&state.redis, "settings").await;

        // Clear stale container rows from the source server and mark Swarm-managed services
        // stopped until reconcile_cluster starts them on this host.
        let _ = sqlx::query("DELETE FROM containers").execute(&state.db).await;
        let _ = sqlx::query(
            "UPDATE services
             SET status = 'stopped', updated_at = NOW()
             WHERE status <> 'stopped'
               AND type::text IN ('git', 'docker', 'database', 'manual')
               AND service_parent_id IS NULL",
        )
        .execute(&state.db)
        .await;

        // Rewrite internal registry hostnames from source server to target server so pulls
        // and redeploys target this server's registry domain.
        let old_reg = normalize_registry_host(&manifest.registry_hostname);
        let new_reg = normalize_registry_host(&state.config.registry.hostname);
        if !old_reg.is_empty() && !new_reg.is_empty() && old_reg != new_reg {
            let old_prefix = format!("{old_reg}/");
            let new_prefix = format!("{new_reg}/");
            let like_pattern = format!("{old_prefix}%");

            let svc_upd = sqlx::query(
                "UPDATE services
                 SET image = $2 || SUBSTRING(image FROM LENGTH($1) + 1),
                     updated_at = NOW()
                 WHERE image LIKE $3",
            )
            .bind(&old_prefix)
            .bind(&new_prefix)
            .bind(&like_pattern)
            .execute(&state.db)
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);

            let dep_upd = sqlx::query(
                "UPDATE deployments
                 SET deployed_image = $2 || SUBSTRING(deployed_image FROM LENGTH($1) + 1)
                 WHERE deployed_image LIKE $3",
            )
            .bind(&old_prefix)
            .bind(&new_prefix)
            .bind(&like_pattern)
            .execute(&state.db)
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);

            let art_upd = sqlx::query(
                "UPDATE artifacts
                 SET metadata = jsonb_set(
                     metadata,
                     '{image_ref}',
                     to_jsonb($2 || SUBSTRING((metadata->>'image_ref') FROM LENGTH($1) + 1))
                 )
                 WHERE (metadata->>'image_ref') LIKE $3",
            )
            .bind(&old_prefix)
            .bind(&new_prefix)
            .bind(&like_pattern)
            .execute(&state.db)
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);

            append_job_log(
                &state,
                job_id,
                &mut logs,
                "info",
                &format!(
                    "Rewrote internal registry host {old_reg} -> {new_reg} (services={svc_upd}, deployments={dep_upd}, artifacts={art_upd})"
                ),
            )
            .await;
        }

        // Restore any local-only Docker daemon tarballs and register them in this server's registry.
        if req.restore_files {
            let docker_img_manifest = tmp_dir.path().join("docker_images").join("manifest.json");
            if docker_img_manifest.exists() {
                if let Ok(raw) = tokio::fs::read(&docker_img_manifest).await {
                    if let Ok(items) = serde_json::from_slice::<Vec<ExportedDockerImage>>(&raw) {
                        let pusher = ArtifactPusher::new(
                            state.db.clone(),
                            Arc::clone(&state.registry_storage),
                        );
                        let mut loaded = 0usize;
                        for item in items {
                            let tar_path = tmp_dir.path().join("docker_images").join(&item.tar_file);
                            if !tar_path.exists() {
                                continue;
                            }
                            match Command::new("docker")
                                .args(["load", "-i"])
                                .arg(&tar_path)
                                .output()
                                .await
                            {
                                Ok(out) if out.status.success() => {
                                    loaded += 1;
                                    if !state.config.registry.hostname.is_empty() {
                                        if let Err(e) = pusher
                                            .push_docker_image(
                                                item.org_id,
                                                item.project_id,
                                                &item.repo,
                                                &item.tag,
                                                &item.image_ref,
                                            )
                                            .await
                                        {
                                            let msg = format!(
                                                "Loaded {} locally but failed pushing to internal registry: {e}",
                                                item.image_ref
                                            );
                                            warnings.push(msg.clone());
                                            append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                                        }
                                    }
                                }
                                Ok(out) => {
                                    let msg = format!(
                                        "Failed loading Docker image {}: {}",
                                        item.image_ref,
                                        String::from_utf8_lossy(&out.stderr).trim()
                                    );
                                    warnings.push(msg.clone());
                                    append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                                }
                                Err(e) => {
                                    let msg = format!("docker load spawn error for {}: {e}", item.image_ref);
                                    warnings.push(msg.clone());
                                    append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                                }
                            }
                        }
                        if loaded > 0 {
                            append_job_log(
                                &state,
                                job_id,
                                &mut logs,
                                "info",
                                &format!("Loaded {loaded} local Docker image tarball(s)"),
                            )
                            .await;
                        }
                    }
                }
            }
        }

        // Re-upsert active import job & maintenance state because pg_restore replaced DB tables.
        let logs_json = serde_json::to_value(&logs).unwrap_or_else(|_| serde_json::json!([]));
        let manifest_json =
            serde_json::to_value(&manifest).unwrap_or_else(|_| serde_json::json!({}));
        sqlx::query(
            "INSERT INTO server_migrations (
                id, direction, transport, status, storage_key, size_bytes, checksum_sha256,
                manifest, logs, created_by, started_at, created_at
             ) VALUES (
                $1, 'import', $2, 'running', $3, $4, $5, $6, $7,
                (SELECT id FROM users WHERE id = $8),
                $9, $9
             )
             ON CONFLICT (id) DO UPDATE SET
                direction = 'import',
                transport = EXCLUDED.transport,
                status = 'running',
                storage_key = EXCLUDED.storage_key,
                size_bytes = EXCLUDED.size_bytes,
                checksum_sha256 = EXCLUDED.checksum_sha256,
                manifest = EXCLUDED.manifest,
                logs = EXCLUDED.logs",
        )
        .bind(job_id)
        .bind(&req.source)
        .bind(&resolved_key)
        .bind(size_bytes)
        .bind(&actual_sha256)
        .bind(manifest_json)
        .bind(logs_json)
        .bind(created_by)
        .bind(started_at)
        .execute(&state.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        set_maintenance_persisted(&state, true, Some("Server migration restore in progress")).await?;
    }

    // 4. Restore optional devdb
    if req.restore_dev_db {
        let devdb_file = tmp_dir.path().join("devdb.sql");
        if devdb_file.exists() {
            if let Some(dev_url) = state.config.integration.dev_db_admin_url.as_deref() {
                if !dev_url.trim().is_empty() {
                    append_job_log(&state, job_id, &mut logs, "info", "Restoring tenant dev databases").await;
                    let out = Command::new("psql")
                        .arg("--dbname")
                        .arg(dev_url)
                        .arg("--file")
                        .arg(&devdb_file)
                        .output()
                        .await;
                    if let Ok(o) = out {
                        if !o.status.success() {
                            let msg = format!(
                                "dev-db restore warnings: {}",
                                redact_db_url(&String::from_utf8_lossy(&o.stderr))
                            );
                            warnings.push(msg.clone());
                            append_job_log(&state, job_id, &mut logs, "warn", &msg).await;
                        }
                    }
                }
            }
        }
    }

    // 5. Optional auto reconcile
    let source_registry_sync = build_source_registry_sync(
        req.source_registry_url,
        req.source_registry_username,
        req.source_registry_password,
    );
    let reconcile = if req.auto_reconcile {
        append_job_log(&state, job_id, &mut logs, "info", "Reconciling restored workloads with Docker Swarm").await;
        let report = run_reconcile_internal(
            &state,
            created_by,
            false,
            req.rebuild_missing_git_images,
            None,
            source_registry_sync,
        )
        .await?;
        append_job_log(
            &state,
            job_id,
            &mut logs,
            "info",
            &format!(
                "Reconcile finished: total={}, reconciled={}, dormant={}, failed={}",
                report.total, report.reconciled, report.skipped_dormant, report.failed
            ),
        )
        .await;
        Some(report)
    } else {
        None
    };

    if !keep_maintenance_after {
        set_maintenance_persisted(&state, false, None).await?;
    }

    append_job_log(&state, job_id, &mut logs, "info", "Server migration import completed").await;
    let final_counts = collect_counts(&state.db).await.ok();
    let final_manifest = serde_json::json!({
        "source_manifest": manifest,
        "warnings": warnings,
        "reconcile": reconcile,
    });

    sqlx::query(
        "UPDATE server_migrations
         SET status = 'completed',
             storage_key = COALESCE($2, storage_key),
             size_bytes = $3,
             checksum_sha256 = $4,
             manifest = $5,
             finished_at = NOW()
         WHERE id = $1",
    )
    .bind(job_id)
    .bind(&resolved_key)
    .bind(size_bytes)
    .bind(&actual_sha256)
    .bind(final_manifest)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Database(e.to_string()))?;

    let topic = topics::migration_progress(job_id);
    let _ = state
        .mqtt
        .publish_status(
            &topic,
            &MqttPayload::new("migration.completed")
                .with_message(LogLevel::Info, "Import completed"),
        )
        .await;

    Ok(SetupRestoreResponse {
        migration_id: job_id,
        status: "completed".into(),
        counts: final_counts,
        reconcile,
        warnings,
    })
}

// ─── Cluster Reconcile ────────────────────────────────────────────────────────

async fn reconcile_cluster(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<ReconcileRequest>,
) -> Result<Json<ApiResponse<ReconcileResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    let source_registry_sync = build_source_registry_sync(
        req.source_registry_url,
        req.source_registry_username,
        req.source_registry_password,
    );
    let report = run_reconcile_internal(
        &state,
        Some(auth.user_id),
        req.dry_run,
        req.rebuild_missing_git_images,
        req.project_id,
        source_registry_sync,
    )
    .await
    .map_err(ApiAppError)?;

    Ok(Json(ApiResponse::ok(report)))
}

async fn run_reconcile_internal(
    state: &AppState,
    created_by: Option<Uuid>,
    dry_run: bool,
    rebuild_missing_git_images: bool,
    project_filter: Option<Uuid>,
    source_registry: Option<SourceRegistrySync>,
) -> AppResult<ReconcileResponse> {
    let job_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, scope_project_id, created_by, started_at, created_at
         ) VALUES ($1, 'reconcile', 'in_place', 'running', $2, (SELECT id FROM users WHERE id = $3), NOW(), NOW())",
    )
    .bind(job_id)
    .bind(project_filter)
    .bind(created_by)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Database(e.to_string()))?;

    let projects: Vec<(Uuid, Option<DateTime<Utc>>)> = if let Some(pid) = project_filter {
        sqlx::query_as("SELECT id, dormant_at FROM projects WHERE id = $1")
            .bind(pid)
            .fetch_all(&state.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?
    } else {
        sqlx::query_as("SELECT id, dormant_at FROM projects ORDER BY created_at ASC")
            .fetch_all(&state.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?
    };

    // Bundles from older servers restore slug-named route files. Before the
    // loop, whose per-service syncs would write default confs over them.
    if !dry_run {
        crate::resources::route_repair::repair_route_files(&state.db, &state.config).await;
    }

    let engine = build_engine(state);
    let mut reports: Vec<ReconcileServiceReport> = Vec::new();

    for (pid, dormant_at) in projects {
        let services = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id, type::text
             FROM services
             WHERE project_id = $1
             ORDER BY CASE WHEN type::text = 'database' THEN 0 ELSE 1 END, created_at ASC",
        )
        .bind(pid)
        .fetch_all(&state.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        if dormant_at.is_some() && !dry_run {
            match write_dormant_route(state, pid).await {
                Ok(()) | Err(AppError::Conflict(_)) => {}
                Err(e) => {
                    tracing::warn!(project_id = %pid, "dormant route write failed during reconcile: {e}");
                }
            }
        }

        for (sid, svc_type) in services {
            let r = match engine
                .reconcile_service_with_source(
                    sid,
                    dry_run,
                    rebuild_missing_git_images,
                    source_registry.as_ref(),
                )
                .await
            {
                Ok(rep) => rep,
                Err(e) => ReconcileServiceReport {
                    service_id: sid,
                    project_id: pid,
                    service_name: sid.to_string(),
                    service_type: svc_type.clone(),
                    action: "failed".into(),
                    image: None,
                    message: Some(e.to_string()),
                },
            };

            if !dry_run && dormant_at.is_none() {
                if svc_type == "static" {
                    sync_static_nginx_conf(&state.db, sid, &state.config.data_dir).await;
                }
                sync_traefik_dynamic_config(
                    &state.db,
                    sid,
                    &state.config.docker.label_prefix,
                    &state.config.traefik.entrypoint_http,
                    &state.config.traefik.entrypoint_https,
                    state.config.traefik.dynamic_config_dir.as_deref(),
                    None,
                    true,
                    None,
                )
                .await;
            }

            reports.push(r);
        }
    }

    let total = reports.len();
    let reconciled = reports
        .iter()
        .filter(|r| {
            matches!(
                r.action.as_str(),
                "reconciled"
                    | "reconciled_compose"
                    | "rebuilt_git"
                    | "static_synced"
                    | "mirrored_from_source"
            )
        })
        .count();
    let skipped_dormant = reports.iter().filter(|r| r.action == "skipped_dormant").count();
    let skipped_stopped = reports
        .iter()
        .filter(|r| matches!(r.action.as_str(), "skipped_stopped" | "skipped_child"))
        .count();
    let missing_images = reports.iter().filter(|r| r.action == "missing_image").count();
    let failed = reports.iter().filter(|r| r.action == "failed").count();

    let resp = ReconcileResponse {
        migration_id: job_id,
        dry_run,
        total,
        reconciled,
        skipped_dormant,
        skipped_stopped,
        missing_images,
        failed,
        services: reports,
    };

    let manifest_val = serde_json::to_value(&resp).unwrap_or_else(|_| serde_json::json!({}));
    sqlx::query(
        "UPDATE server_migrations
         SET status = 'completed', manifest = $2, finished_at = NOW()
         WHERE id = $1",
    )
    .bind(job_id)
    .bind(manifest_val)
    .execute(&state.db)
    .await
    .map_err(|e| AppError::Database(e.to_string()))?;

    Ok(resp)
}

// ─── Verification Checks ──────────────────────────────────────────────────────

async fn verify_migration(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<VerifyResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let mut checks = Vec::new();

    // 1. Postgres connectivity & counts
    let counts = match collect_counts(&state.db).await {
        Ok(c) => {
            checks.push(VerifyCheck {
                name: "PostgreSQL Database".into(),
                status: "pass".into(),
                detail: format!(
                    "Connected: {} users, {} orgs, {} projects ({} dormant), {} services, {} domains",
                    c.users, c.organizations, c.projects, c.dormant_projects, c.services, c.domains
                ),
            });
            c
        }
        Err(e) => {
            return Err(ApiAppError(e));
        }
    };

    // 2. Docker & Swarm health
    let nodes = state.docker.list_nodes().await.unwrap_or_default();
    let swarm_services = state.docker.list_all_services().await.unwrap_or_default();
    match state.docker.swarm_info().await {
        Ok(info) => checks.push(VerifyCheck {
            name: "Docker Swarm".into(),
            status: "pass".into(),
            detail: format!(
                "Swarm active (node={}, {} nodes total, {} managers, {} running services)",
                info.node_id,
                nodes.len(),
                info.managers,
                swarm_services.len()
            ),
        }),
        Err(e) => checks.push(VerifyCheck {
            name: "Docker Swarm".into(),
            status: "fail".into(),
            detail: format!("Swarm unreachable: {e}"),
        }),
    }

    // 3. Active services running on Swarm vs DB expectation
    let expected_running: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT s.id, s.name, s.type::text
         FROM services s
         JOIN projects p ON p.id = s.project_id
         WHERE p.dormant_at IS NULL
           AND s.status = 'running'
           AND s.service_parent_id IS NULL
           AND s.type::text IN ('git', 'docker', 'database', 'manual')",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let swarm_map: HashMap<String, (u64, u64)> = swarm_services
        .iter()
        .map(|s| (s.name.clone(), (s.replicas_running, s.replicas_desired)))
        .collect();
    let mut missing_svcs = Vec::new();
    let mut zero_rep_svcs = Vec::new();
    for (sid, name, _) in &expected_running {
        let docker_name = format!("{}-{sid}", state.config.docker.label_prefix);
        match swarm_map.get(&docker_name) {
            None => missing_svcs.push(name.clone()),
            Some((running, desired)) if *desired > 0 && *running == 0 => {
                zero_rep_svcs.push(name.clone())
            }
            _ => {}
        }
    }
    if expected_running.is_empty() {
        checks.push(VerifyCheck {
            name: "Workload Reconciliation".into(),
            status: "pass".into(),
            detail: "No active Swarm workloads expected".into(),
        });
    } else if missing_svcs.is_empty() && zero_rep_svcs.is_empty() {
        checks.push(VerifyCheck {
            name: "Workload Reconciliation".into(),
            status: "pass".into(),
            detail: format!("All {} expected Swarm services have running replicas", expected_running.len()),
        });
    } else {
        checks.push(VerifyCheck {
            name: "Workload Reconciliation".into(),
            status: "warn".into(),
            detail: format!(
                "{} missing from Swarm [{}]; {} with 0 running replicas [{}]",
                missing_svcs.len(),
                missing_svcs.join(", "),
                zero_rep_svcs.len(),
                zero_rep_svcs.join(", ")
            ),
        });
    }

    // 4. Dormant projects remain stopped with dormant Traefik files
    let dormant_running_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM services s JOIN projects p ON p.id = s.project_id
         WHERE p.dormant_at IS NOT NULL AND s.status = 'running'",
    )
    .fetch_one(&state.db)
    .await
    .unwrap_or(0);
    checks.push(VerifyCheck {
        name: "Dormant Projects".into(),
        status: if dormant_running_count == 0 { "pass".into() } else { "warn".into() },
        detail: if dormant_running_count == 0 {
            format!("All {} dormant project(s) remain asleep cleanly", counts.dormant_projects)
        } else {
            format!("{dormant_running_count} services inside dormant projects still marked running")
        },
    });

    // 5. Data directory writable + registry backend
    let data_dir_ok = Path::new(&state.config.data_dir).exists();
    checks.push(VerifyCheck {
        name: "Data Directory & Registry".into(),
        status: if data_dir_ok { "pass".into() } else { "fail".into() },
        detail: format!(
            "data_dir='{}' (exists={}), registry_storage='{}'",
            state.config.data_dir, data_dir_ok, state.config.registry.storage
        ),
    });

    let maintenance_mode = state.maintenance_mode.load(Ordering::Relaxed);
    checks.push(VerifyCheck {
        name: "Maintenance Mode".into(),
        status: if maintenance_mode { "warn".into() } else { "pass".into() },
        detail: if maintenance_mode {
            "Maintenance mode is ENABLED (disable once cutover DNS points here)".into()
        } else {
            "Maintenance mode is disabled (accepting writes normally)".into()
        },
    });

    let ok = !checks.iter().any(|c| c.status == "fail");
    Ok(Json(ApiResponse::ok(VerifyResponse {
        ok,
        maintenance_mode,
        secret_key_fingerprint: secret_fingerprint(&state.config.auth.secret_key),
        counts,
        swarm_nodes: nodes.len(),
        swarm_services: swarm_services.len(),
        checks,
    })))
}

// ─── Portable Per-Project Export & Import ─────────────────────────────────────

async fn export_project_bundle(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<Uuid>,
    auth: AuthUser,
    Json(req): Json<ExportProjectRequest>,
) -> Result<Json<ApiResponse<MigrationJobRecord>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    validate_passphrase(&req.passphrase)?;

    let proj = sqlx::query_as::<
        _,
        (Uuid, String, String, Option<serde_json::Value>, serde_json::Value),
    >(
        "SELECT org_id, name, slug, node_positions, COALESCE(labels, '{}'::jsonb)
         FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Project '{project_id}' not found"))))?;

    let (org_id, project_name, project_slug, node_positions, proj_labels) = proj;

    let net_rows = sqlx::query_as::<_, (Uuid, String, String, String)>(
        "SELECT id, name, driver, subnet FROM networks WHERE project_id = $1 ORDER BY created_at ASC",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let net_id_to_name: HashMap<Uuid, String> =
        net_rows.iter().map(|(id, name, _, _)| (*id, name.clone())).collect();
    let networks: Vec<PortableNetwork> = net_rows
        .into_iter()
        .map(|(_, name, driver, subnet)| PortableNetwork {
            name,
            driver,
            subnet,
        })
        .collect();

    #[derive(sqlx::FromRow)]
    struct SvcExportRow {
        id: Uuid,
        name: String,
        slug: String,
        service_type: String,
        status: String,
        replicas: i32,
        image: String,
        ports: serde_json::Value,
        git_repo_url: Option<String>,
        git_branch: String,
        service_parent_id: Option<Uuid>,
        cpu_limit: Option<f64>,
        memory_limit_mb: Option<i64>,
        auto_deploy: bool,
        git_deploy_strategy: String,
        git_deploy_branch: Option<String>,
        git_deploy_tag_pattern: Option<String>,
        icon: Option<String>,
        labels: serde_json::Value,
    }

    let svc_rows = sqlx::query_as::<_, SvcExportRow>(
        "SELECT id, name, slug, type::text AS service_type, status, replicas,
                COALESCE(image, '') AS image, COALESCE(ports, '[]'::jsonb) AS ports,
                git_repo_url, COALESCE(git_branch, 'main') AS git_branch,
                service_parent_id, cpu_limit, memory_limit_mb, auto_deploy,
                COALESCE(git_deploy_strategy, 'push') AS git_deploy_strategy,
                git_deploy_branch, git_deploy_tag_pattern, icon,
                COALESCE(labels, '{}'::jsonb) AS labels
         FROM services
         WHERE project_id = $1
         ORDER BY (service_parent_id IS NOT NULL)::int ASC, created_at ASC",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let id_to_slug: HashMap<Uuid, String> =
        svc_rows.iter().map(|s| (s.id, s.slug.clone())).collect();

    let mut volume_dirs_to_pack: Vec<(PathBuf, String)> = Vec::new();
    let mut static_dirs_to_pack: Vec<(PathBuf, String)> = Vec::new();
    let mut portable_services = Vec::with_capacity(svc_rows.len());

    for s in svc_rows {
        let env_rows = sqlx::query_as::<_, (String, String, bool)>(
            "SELECT key, value_encrypted, is_secret FROM service_envs WHERE service_id = $1 ORDER BY key ASC",
        )
        .bind(s.id)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        let envs = env_rows
            .into_iter()
            .map(|(k, v_enc, is_secret)| PortableEnv {
                key: k,
                plaintext_value: decrypt_or_passthrough(&state.config.auth.secret_key, &v_enc),
                is_secret,
            })
            .collect();

        let vol_rows = sqlx::query_as::<_, (String, String, String, i32)>(
            "SELECT name, mount_path, driver, size_mb FROM volumes WHERE service_id = $1 ORDER BY created_at ASC",
        )
        .bind(s.id)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        let mut volumes = Vec::with_capacity(vol_rows.len());
        for (vname, mount_path, driver, size_mb) in vol_rows {
            if req.include_volumes && !vname.starts_with('/') && !vname.starts_with('.') {
                let host_dir =
                    resolve_volume_host_path(&state.config.data_dir, org_id, project_id, s.id, &vname);
                if host_dir.exists() {
                    volume_dirs_to_pack
                        .push((host_dir, format!("volumes/{}/{}", s.slug, vname)));
                }
            }
            volumes.push(PortableVolume {
                name: vname,
                mount_path,
                driver,
                size_mb,
            });
        }

        if s.service_type == "static" {
            let static_dir = Path::new(&state.config.data_dir)
                .join("static")
                .join(s.id.to_string());
            if static_dir.exists() {
                static_dirs_to_pack.push((static_dir, format!("static/{}", s.slug)));
            }
        }

        let net_links: Vec<Uuid> = sqlx::query_scalar(
            "SELECT network_id FROM service_networks WHERE service_id = $1",
        )
        .bind(s.id)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        let network_names: Vec<String> = net_links
            .into_iter()
            .filter_map(|nid| net_id_to_name.get(&nid).cloned())
            .collect();

        let dom_rows = sqlx::query_as::<_, (String, bool, String, Option<i32>, bool)>(
            "SELECT hostname, tls_enabled, COALESCE(cert_provider, 'letsencrypt'), port, integration_managed
             FROM domains WHERE service_id = $1 ORDER BY created_at ASC",
        )
        .bind(s.id)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        let domains = dom_rows
            .into_iter()
            .map(|(hostname, tls_enabled, cert_provider, port, integration_managed)| {
                PortableDomain {
                    hostname,
                    tls_enabled,
                    cert_provider,
                    port,
                    integration_managed,
                }
            })
            .collect();

        let static_row = sqlx::query_as::<
            _,
            (
                String,
                String,
                String,
                String,
                String,
                String,
                Option<serde_json::Value>,
                String,
                Option<String>,
                Option<String>,
            ),
        >(
            "SELECT source, build_command, output_dir, node_version, install_command,
                    framework, deploy_config, git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern
             FROM static_site_configs WHERE service_id = $1",
        )
        .bind(s.id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        let static_config = static_row.map(|st| PortableStaticConfig {
            source: st.0,
            build_command: st.1,
            output_dir: st.2,
            node_version: st.3,
            install_command: st.4,
            framework: st.5,
            deploy_config: st.6,
            git_deploy_strategy: st.7,
            git_deploy_branch: st.8,
            git_deploy_tag_pattern: st.9,
        });

        portable_services.push(PortableService {
            name: s.name,
            slug: s.slug,
            service_type: s.service_type,
            status: s.status,
            replicas: s.replicas,
            image: s.image,
            ports: s.ports,
            git_repo_url: s.git_repo_url,
            git_branch: s.git_branch,
            parent_slug: s.service_parent_id.and_then(|pid| id_to_slug.get(&pid).cloned()),
            cpu_limit: s.cpu_limit,
            memory_limit_mb: s.memory_limit_mb,
            auto_deploy: s.auto_deploy,
            git_deploy_strategy: s.git_deploy_strategy,
            git_deploy_branch: s.git_deploy_branch,
            git_deploy_tag_pattern: s.git_deploy_tag_pattern,
            icon: s.icon,
            labels: s.labels,
            envs,
            volumes,
            network_names,
            domains,
            static_config,
        });
    }

    let bundle = PortableProjectBundle {
        format_version: PROJECT_BUNDLE_FORMAT_VERSION,
        created_at: Utc::now(),
        source_project_id: project_id,
        project_name: project_name.clone(),
        project_slug: project_slug.clone(),
        node_positions,
        labels: proj_labels,
        networks,
        services: portable_services,
    };

    let job_id = Uuid::now_v7();
    let filename = format!("project-{job_id}.shpmig");
    let data_dir = state.config.data_dir.clone();
    let passphrase = req.passphrase.clone();
    let fname_clone = filename.clone();
    let bundle_clone = bundle.clone();

    let (size_bytes, sha256) = tokio::task::spawn_blocking(move || -> AppResult<(i64, String)> {
        let encrypted = pack_and_encrypt_portable_project(
            &bundle_clone,
            &volume_dirs_to_pack,
            &static_dirs_to_pack,
            &passphrase,
        )?;
        let sha = sha256_hex(&encrypted);
        let sz = encrypted.len() as i64;
        let out_dir = migrations_dir(&data_dir);
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| AppError::Internal(format!("Create migrations dir: {e}")))?;
        std::fs::write(out_dir.join(&fname_clone), &encrypted)
            .map_err(|e| AppError::Internal(format!("Write project bundle: {e}")))?;
        Ok((sz, sha))
    })
    .await
    .map_err(|e| ApiAppError(AppError::Internal(format!("Pack project bundle error: {e}"))))?
    .map_err(ApiAppError)?;

    let manifest_val = serde_json::json!({
        "format_version": PROJECT_BUNDLE_FORMAT_VERSION,
        "project_name": project_name,
        "project_slug": project_slug,
        "services": bundle.services.len(),
        "networks": bundle.networks.len(),
    });

    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, scope_project_id, storage_key,
            size_bytes, checksum_sha256, manifest, created_by, started_at, finished_at, created_at
         ) VALUES ($1, 'project_export', 'local', 'completed', $2, $3, $4, $5, $6, $7, NOW(), NOW(), NOW())",
    )
    .bind(job_id)
    .bind(project_id)
    .bind(&filename)
    .bind(size_bytes)
    .bind(&sha256)
    .bind(manifest_val)
    .bind(auth.user_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let job = sqlx::query_as::<_, JobRow>(
        "SELECT id, direction, transport, status, scope_project_id, storage_key,
                size_bytes, checksum_sha256, manifest, logs, error_message,
                created_by, started_at, finished_at, created_at
         FROM server_migrations WHERE id = $1",
    )
    .bind(job_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(MigrationJobRecord::from(job))))
}

async fn import_project_bundle(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<ImportProjectRequest>,
) -> Result<Json<ApiResponse<ImportProjectResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    validate_passphrase(&req.passphrase)?;

    let org_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizations WHERE id = $1)")
            .bind(req.target_org_id)
            .fetch_one(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    if !org_exists {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Target organization '{}' not found",
            req.target_org_id
        ))));
    }

    let safe_name = safe_storage_filename(&req.storage_key).map_err(ApiAppError)?;
    let bundle_path = migrations_dir(&state.config.data_dir).join(&safe_name);
    let enc_bytes = tokio::fs::read(&bundle_path)
        .await
        .map_err(|e| ApiAppError(AppError::NotFound(format!("Bundle not found: {e}"))))?;

    let passphrase = req.passphrase.clone();
    let new_project_id = Uuid::now_v7();
    let base_slug = req
        .new_project_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (bundle, staging_dir) = tokio::task::spawn_blocking(move || -> AppResult<(PortableProjectBundle, tempfile::TempDir)> {
        let zip_bytes = decrypt_bytes_with_passphrase(&passphrase, &enc_bytes)?;
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
            .map_err(|e| AppError::BadRequest(format!("Invalid ZIP archive: {e}")))?;

        let bundle: PortableProjectBundle = {
            let mut mf = archive
                .by_name("project_bundle.json")
                .map_err(|_| AppError::BadRequest("Archive is missing project_bundle.json".into()))?;
            let mut raw = Vec::new();
            mf.read_to_end(&mut raw)
                .map_err(|e| AppError::Internal(format!("Read project_bundle.json: {e}")))?;
            serde_json::from_slice(&raw)
                .map_err(|e| AppError::BadRequest(format!("Malformed project_bundle.json: {e}")))?
        };

        let unix_ownership = read_unix_ownership_map(&mut archive);
        let tmp = tempfile::tempdir()
            .map_err(|e| AppError::Internal(format!("Create temp staging dir: {e}")))?;

        let mut staged_entries: Vec<(String, PathBuf, Option<u32>)> = Vec::new();
        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| AppError::Internal(format!("Read ZIP entry: {e}")))?;
            let name = file.name().to_string();
            if name == "project_bundle.json" || name == "unix_ownership.json" {
                continue;
            }
            let zip_mode = file.unix_mode();
            let dst = safe_extract_path(tmp.path(), &name)?;
            if file.is_dir() {
                std::fs::create_dir_all(&dst)
                    .map_err(|e| AppError::Internal(format!("Mkdir staging: {e}")))?;
            } else {
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| AppError::Internal(format!("Mkdir staging: {e}")))?;
                }
                let mut out = std::fs::File::create(&dst)
                    .map_err(|e| AppError::Internal(format!("Write staging file: {e}")))?;
                std::io::copy(&mut file, &mut out)
                    .map_err(|e| AppError::Internal(format!("Copy staging file: {e}")))?;
            }
            staged_entries.push((name.trim_end_matches('/').to_string(), dst, zip_mode));
        }
        for key in unix_ownership.keys() {
            if let Ok(dst) = safe_extract_path(tmp.path(), key) {
                if dst.exists() {
                    staged_entries.push((key.clone(), dst, None));
                }
            }
        }
        apply_unix_metadata_restored(&mut staged_entries, &unix_ownership);
        Ok((bundle, tmp))
    })
    .await
    .map_err(|e| ApiAppError(AppError::Internal(format!("Decrypt project bundle error: {e}"))))?
    .map_err(ApiAppError)?;

    // Ensure unique slug in target org
    let desired_slug = base_slug.unwrap_or_else(|| bundle.project_slug.clone());
    let slug_taken: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE org_id = $1 AND slug = $2)",
    )
    .bind(req.target_org_id)
    .bind(&desired_slug)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let final_slug = if slug_taken {
        format!("{desired_slug}-{}", &new_project_id.simple().to_string()[..6])
    } else {
        desired_slug
    };
    let final_name = req
        .new_project_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| bundle.project_name.clone());

    let proj_dir = Path::new(&state.config.data_dir)
        .join(req.target_org_id.to_string())
        .join(new_project_id.to_string());
    tokio::fs::create_dir_all(&proj_dir)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Create project dir: {e}"))))?;

    sqlx::query(
        "INSERT INTO projects (id, org_id, name, slug, directory_path, node_positions, labels)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(new_project_id)
    .bind(req.target_org_id)
    .bind(&final_name)
    .bind(&final_slug)
    .bind(proj_dir.to_string_lossy().as_ref())
    .bind(&bundle.node_positions)
    .bind(&bundle.labels)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    // Recreate project networks
    let mut net_name_to_id: HashMap<String, Uuid> = HashMap::new();
    for n in &bundle.networks {
        let nid = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO networks (id, project_id, name, driver, subnet)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (project_id, name) DO NOTHING",
        )
        .bind(nid)
        .bind(new_project_id)
        .bind(&n.name)
        .bind(&n.driver)
        .bind(&n.subnet)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        net_name_to_id.insert(n.name.clone(), nid);
    }

    let mut slug_to_new_svc_id: HashMap<String, Uuid> = HashMap::new();
    let mut envs_reencrypted = 0usize;
    let mut volumes_restored = 0usize;
    let mut domains_created = 0usize;
    let mut domains_skipped = Vec::new();
    let mut warnings = Vec::new();

    for svc in &bundle.services {
        let new_svc_id = Uuid::now_v7();
        let parent_id = svc
            .parent_slug
            .as_ref()
            .and_then(|ps| slug_to_new_svc_id.get(ps).copied());
        let svc_dir = if svc.service_type == "docker_compose" {
            proj_dir.join(&svc.slug).to_string_lossy().to_string()
        } else {
            String::new()
        };

        sqlx::query(
            "INSERT INTO services (
                id, project_id, name, slug, type, directory_path, status, replicas,
                image, ports, git_repo_url, git_branch, service_parent_id, cpu_limit,
                memory_limit_mb, auto_deploy, git_deploy_strategy, git_deploy_branch,
                git_deploy_tag_pattern, icon, labels
             ) VALUES (
                $1, $2, $3, $4, $5::service_type, $6, $7, $8,
                $9, $10, $11, $12, $13, $14,
                $15, $16, $17, $18,
                $19, $20, $21
             )",
        )
        .bind(new_svc_id)
        .bind(new_project_id)
        .bind(&svc.name)
        .bind(&svc.slug)
        .bind(&svc.service_type)
        .bind(&svc_dir)
        .bind(&svc.status)
        .bind(svc.replicas)
        .bind(&svc.image)
        .bind(&svc.ports)
        .bind(&svc.git_repo_url)
        .bind(&svc.git_branch)
        .bind(parent_id)
        .bind(svc.cpu_limit)
        .bind(svc.memory_limit_mb)
        .bind(svc.auto_deploy)
        .bind(&svc.git_deploy_strategy)
        .bind(&svc.git_deploy_branch)
        .bind(&svc.git_deploy_tag_pattern)
        .bind(&svc.icon)
        .bind(&svc.labels)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        slug_to_new_svc_id.insert(svc.slug.clone(), new_svc_id);

        // Re-encrypt environment variables under THIS server's SECRET_KEY
        for env in &svc.envs {
            let enc = encrypt_or_passthrough(&state.config.auth.secret_key, &env.plaintext_value);
            sqlx::query(
                "INSERT INTO service_envs (id, service_id, key, value_encrypted, is_secret)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(Uuid::now_v7())
            .bind(new_svc_id)
            .bind(&env.key)
            .bind(&enc)
            .bind(env.is_secret)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
            envs_reencrypted += 1;
        }

        // Volumes
        for vol in &svc.volumes {
            sqlx::query(
                "INSERT INTO volumes (id, service_id, project_id, name, mount_path, driver, size_mb)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(Uuid::now_v7())
            .bind(new_svc_id)
            .bind(new_project_id)
            .bind(&vol.name)
            .bind(&vol.mount_path)
            .bind(&vol.driver)
            .bind(vol.size_mb)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

            if req.include_volumes && !vol.name.starts_with('/') && !vol.name.starts_with('.') {
                let staged_vol = staging_dir
                    .path()
                    .join("volumes")
                    .join(&svc.slug)
                    .join(&vol.name);
                if staged_vol.exists() {
                    let target_dir = resolve_volume_host_path(
                        &state.config.data_dir,
                        req.target_org_id,
                        new_project_id,
                        new_svc_id,
                        &vol.name,
                    );
                    let src_c = staged_vol.clone();
                    let dst_c = target_dir.clone();
                    tokio::task::spawn_blocking(move || {
                        shipyard_engine::copy_dir_all_sync(&src_c, &dst_c)
                    })
                    .await
                    .map_err(|e| ApiAppError(AppError::Internal(format!("Copy volume: {e}"))))?
                    .map_err(|e| ApiAppError(AppError::Internal(format!("Copy volume: {e}"))))?;
                    volumes_restored += 1;
                }
            }
        }

        // Network links
        for nname in &svc.network_names {
            if let Some(nid) = net_name_to_id.get(nname) {
                let _ = sqlx::query(
                    "INSERT INTO service_networks (service_id, network_id)
                     VALUES ($1, $2) ON CONFLICT DO NOTHING",
                )
                .bind(new_svc_id)
                .bind(nid)
                .execute(&state.db)
                .await;
            }
        }

        // Domains (skip on hostname collision)
        for (idx, dom) in svc.domains.iter().enumerate() {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM domains WHERE hostname = $1)")
                    .bind(&dom.hostname)
                    .fetch_one(&state.db)
                    .await
                    .unwrap_or(false);
            if exists {
                domains_skipped.push(dom.hostname.clone());
                warnings.push(format!(
                    "Domain '{}' already exists on this server and was skipped",
                    dom.hostname
                ));
                continue;
            }
            let router_name = format!("mig-{}-{idx}", new_svc_id.simple());
            sqlx::query(
                "INSERT INTO domains (
                    id, service_id, hostname, tls_enabled, traefik_router_name,
                    cert_provider, port, integration_managed
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(Uuid::now_v7())
            .bind(new_svc_id)
            .bind(&dom.hostname)
            .bind(dom.tls_enabled)
            .bind(&router_name)
            .bind(&dom.cert_provider)
            .bind(dom.port)
            .bind(dom.integration_managed)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
            domains_created += 1;
        }

        // Static site config + files
        if let Some(st) = &svc.static_config {
            sqlx::query(
                "INSERT INTO static_site_configs (
                    service_id, source, build_command, output_dir, node_version,
                    install_command, framework, deploy_config, git_deploy_strategy,
                    git_deploy_branch, git_deploy_tag_pattern
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            )
            .bind(new_svc_id)
            .bind(&st.source)
            .bind(&st.build_command)
            .bind(&st.output_dir)
            .bind(&st.node_version)
            .bind(&st.install_command)
            .bind(&st.framework)
            .bind(&st.deploy_config)
            .bind(&st.git_deploy_strategy)
            .bind(&st.git_deploy_branch)
            .bind(&st.git_deploy_tag_pattern)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

            let staged_static = staging_dir.path().join("static").join(&svc.slug);
            if staged_static.exists() {
                let target_static = Path::new(&state.config.data_dir)
                    .join("static")
                    .join(new_svc_id.to_string());
                let src_c = staged_static.clone();
                let dst_c = target_static.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    shipyard_engine::copy_dir_all_sync(&src_c, &dst_c)
                })
                .await;
            }
        }
    }

    let reconcile = if req.reconcile {
        Some(
            run_reconcile_internal(
                &state,
                Some(auth.user_id),
                false,
                false,
                Some(new_project_id),
                None,
            )
            .await
            .map_err(ApiAppError)?,
        )
    } else {
        None
    };

    let job_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, scope_project_id, storage_key,
            manifest, created_by, started_at, finished_at, created_at
         ) VALUES ($1, 'project_import', 'local', 'completed', $2, $3, $4, $5, NOW(), NOW(), NOW())",
    )
    .bind(job_id)
    .bind(new_project_id)
    .bind(&safe_name)
    .bind(serde_json::json!({
        "source_project_id": bundle.source_project_id,
        "services_imported": bundle.services.len(),
        "envs_reencrypted": envs_reencrypted,
        "volumes_restored": volumes_restored,
        "domains_created": domains_created,
        "domains_skipped": domains_skipped,
    }))
    .bind(auth.user_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(ImportProjectResponse {
        migration_id: job_id,
        project_id: new_project_id,
        project_name: final_name,
        project_slug: final_slug,
        services_imported: bundle.services.len(),
        envs_reencrypted,
        volumes_restored,
        domains_created,
        domains_skipped,
        warnings,
        reconcile,
    })))
}

pub(crate) fn pack_and_encrypt_portable_project(
    bundle: &PortableProjectBundle,
    volume_dirs: &[(PathBuf, String)],
    static_dirs: &[(PathBuf, String)],
    passphrase: &str,
) -> AppResult<Vec<u8>> {
    let mut zip_buf: Vec<u8> = Vec::new();
    {
        let mut zip = ZipWriter::new(Cursor::new(&mut zip_buf));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let json_bytes = serde_json::to_vec_pretty(bundle)
            .map_err(|e| AppError::Internal(format!("Serialize project bundle: {e}")))?;
        zip.start_file("project_bundle.json", opts)
            .map_err(|e| AppError::Internal(format!("ZIP start project_bundle.json: {e}")))?;
        zip.write_all(&json_bytes)
            .map_err(|e| AppError::Internal(format!("ZIP write project_bundle.json: {e}")))?;

        let mut unix_ownership: std::collections::BTreeMap<String, UnixPathOwnership> =
            std::collections::BTreeMap::new();
        for (host_dir, zip_prefix) in volume_dirs {
            if host_dir.exists() {
                add_dir_to_zip_with_ownership(
                    &mut zip,
                    host_dir,
                    zip_prefix,
                    opts,
                    Some(&mut unix_ownership),
                )?;
            }
        }
        for (host_dir, zip_prefix) in static_dirs {
            if host_dir.exists() {
                add_dir_to_zip_with_ownership(
                    &mut zip,
                    host_dir,
                    zip_prefix,
                    opts,
                    Some(&mut unix_ownership),
                )?;
            }
        }
        write_unix_ownership_entry(&mut zip, &unix_ownership, opts)?;

        zip.finish()
            .map_err(|e| AppError::Internal(format!("Finish project ZIP: {e}")))?;
    }
    encrypt_bytes_with_passphrase(passphrase, &zip_buf)
}

// ─── Graceful Origin Decommission ─────────────────────────────────────────────

pub(crate) fn validate_decommission_phrase(phrase: &str) -> AppResult<()> {
    if phrase.trim() != "DECOMMISSION" {
        return Err(AppError::BadRequest(
            "Confirmation phrase must equal 'DECOMMISSION' to decommission origin server.".into(),
        ));
    }
    Ok(())
}

async fn decommission_origin(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<DecommissionRequest>,
) -> Result<Json<ApiResponse<DecommissionResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    validate_decommission_phrase(&req.confirm_phrase).map_err(ApiAppError)?;

    set_maintenance_persisted(
        &state,
        true,
        Some("Origin server gracefully decommissioned after migration"),
    )
    .await
    .map_err(ApiAppError)?;

    let mut tokens_revoked: u64 = 0;
    if req.revoke_pull_tokens {
        let res = sqlx::query(
            "UPDATE migration_tokens
             SET expires_at = NOW()
             WHERE used_at IS NULL AND expires_at > NOW()",
        )
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        tokens_revoked = res.rows_affected();
    }

    let mut services_stopped: usize = 0;
    if req.stop_workloads {
        let running_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id
             FROM services
             WHERE status = 'running'
               AND service_parent_id IS NULL
               AND type::text IN ('git', 'docker', 'database', 'manual')",
        )
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        for sid in running_ids {
            let docker_svc_name = format!("{}-{}", state.config.docker.label_prefix, sid);
            if let Err(e) = state.docker.scale_service(&docker_svc_name, 0).await {
                tracing::debug!(%sid, "scale_service(0) during decommission ignored: {e}");
            }
            let _ = sqlx::query(
                "UPDATE services SET status = 'stopped', updated_at = NOW() WHERE id = $1",
            )
            .bind(sid)
            .execute(&state.db)
            .await;
            services_stopped += 1;
        }
    }

    let mut bundles_removed: usize = 0;
    if req.cleanup_migration_bundles {
        let mig_dir = migrations_dir(&state.config.data_dir);
        if mig_dir.exists() {
            if let Ok(mut entries) = tokio::fs::read_dir(&mig_dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    if path.is_file()
                        && path.extension().and_then(|s| s.to_str()) == Some("shpmig")
                        && tokio::fs::remove_file(&path).await.is_ok()
                    {
                        bundles_removed += 1;
                    }
                }
            }
        }
    }

    let job_id = Uuid::now_v7();
    let manifest = serde_json::json!({
        "services_stopped": services_stopped,
        "tokens_revoked": tokens_revoked,
        "bundles_removed": bundles_removed,
        "data_preserved": true,
    });
    sqlx::query(
        "INSERT INTO server_migrations (
            id, direction, transport, status, manifest, created_by, started_at, finished_at, created_at
         ) VALUES ($1, 'decommission', 'in_place', 'completed', $2, $3, NOW(), NOW(), NOW())",
    )
    .bind(job_id)
    .bind(&manifest)
    .bind(auth.user_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(DecommissionResponse {
        migration_id: job_id,
        maintenance_mode: true,
        services_stopped,
        tokens_revoked,
        bundles_removed,
        data_preserved: true,
        cli_teardown_command: "sudo ./scripts/migrate.sh decommission --dir /opt/shipyard".into(),
    })))
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_extract_path_blocks_zip_slip() {
        let base = Path::new("/tmp/shipyard-test-base");
        assert!(safe_extract_path(base, "../etc/passwd").is_err());
        assert!(safe_extract_path(base, "/etc/passwd").is_err());
        assert!(safe_extract_path(base, "org/../../root/.ssh/authorized_keys").is_err());
        assert!(safe_extract_path(base, "").is_err());
        assert!(safe_extract_path(base, "bad\0name").is_err());

        let ok = safe_extract_path(base, "org-1/proj-2/data/postgres.db").unwrap();
        assert_eq!(
            ok,
            PathBuf::from("/tmp/shipyard-test-base/org-1/proj-2/data/postgres.db")
        );
    }

    #[test]
    fn token_hash_and_prefix_format() {
        let (token, hash) = generate_pull_token();
        assert!(token.starts_with("ship_mig_"));
        assert_eq!(token.len(), "ship_mig_".len() + 64);
        assert_eq!(hash, sha256_hex(token.as_bytes()));
    }

    #[test]
    fn manifest_roundtrip_serde() {
        let manifest = MigrationManifest {
            format_version: BUNDLE_FORMAT_VERSION,
            created_at: Utc::now(),
            shipyard_version: "0.0.38".into(),
            secret_key_fingerprint: "deadbeef12345678".into(),
            registry_storage: "s3".into(),
            registry_hostname: "registry.example.com".into(),
            counts: MigrationCounts {
                users: 4,
                organizations: 2,
                projects: 5,
                services: 12,
                dormant_projects: 3,
                domains: 8,
                volumes: 6,
            },
            included: MigrationIncluded {
                database: true,
                volumes: true,
                registry: false,
                dev_db: true,
                static_sites: true,
                edge_functions: true,
                traefik: true,
            },
            warnings: vec!["none".into()],
        };
        let encoded = serde_json::to_string(&manifest).unwrap();
        let decoded: MigrationManifest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.format_version, 1);
        assert_eq!(decoded.counts.dormant_projects, 3);
        assert_eq!(decoded.secret_key_fingerprint, "deadbeef12345678");
        assert_eq!(decoded.registry_hostname, "registry.example.com");

        // Legacy bundles exported before registry_hostname existed must deserialize cleanly.
        let legacy_json = serde_json::json!({
            "format_version": 1,
            "created_at": Utc::now(),
            "shipyard_version": "0.0.46",
            "secret_key_fingerprint": "deadbeef12345678",
            "registry_storage": "local",
            "counts": {
                "users": 1, "organizations": 1, "projects": 1, "services": 1,
                "dormant_projects": 0, "domains": 1, "volumes": 0
            },
            "included": {
                "database": true, "volumes": true, "registry": false,
                "dev_db": false, "static_sites": false, "edge_functions": false, "traefik": true
            }
        });
        let legacy: MigrationManifest = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(legacy.registry_hostname, "");
    }

    #[test]
    fn builds_and_normalizes_source_registry_sync() {
        assert!(build_source_registry_sync(None, None, None).is_none());
        assert!(build_source_registry_sync(Some("   ".into()), None, None).is_none());
        let sync = build_source_registry_sync(
            Some(" https://registry.old.com ".into()),
            Some(" user ".into()),
            Some("secret".into()),
        )
        .unwrap();
        assert_eq!(sync.registry_url, "https://registry.old.com");
        assert_eq!(sync.username.as_deref(), Some("user"));
        assert_eq!(sync.password.as_deref(), Some("secret"));
    }

    #[test]
    fn portable_project_bundle_reencrypts_secrets_across_keys() {
        let key_source = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let key_target = "ff0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1eff";
        let secret_plain = "postgres://app:super-secret@db:5432/prod";
        let encrypted_on_source = encrypt_or_passthrough(key_source, secret_plain);
        assert_ne!(encrypted_on_source, secret_plain);

        // Export step decrypts using source key
        let exported_plain = decrypt_or_passthrough(key_source, &encrypted_on_source);
        assert_eq!(exported_plain, secret_plain);

        let bundle = PortableProjectBundle {
            format_version: PROJECT_BUNDLE_FORMAT_VERSION,
            created_at: Utc::now(),
            source_project_id: Uuid::now_v7(),
            project_name: "Demo".into(),
            project_slug: "demo".into(),
            node_positions: None,
            labels: serde_json::json!({}),
            networks: vec![],
            services: vec![PortableService {
                name: "api".into(),
                slug: "api".into(),
                service_type: "docker".into(),
                status: "running".into(),
                replicas: 1,
                image: "nginx:alpine".into(),
                ports: serde_json::json!([]),
                git_repo_url: None,
                git_branch: "main".into(),
                parent_slug: None,
                cpu_limit: None,
                memory_limit_mb: None,
                auto_deploy: true,
                git_deploy_strategy: "push".into(),
                git_deploy_branch: None,
                git_deploy_tag_pattern: None,
                icon: None,
                labels: serde_json::json!({}),
                envs: vec![PortableEnv {
                    key: "DATABASE_URL".into(),
                    plaintext_value: exported_plain,
                    is_secret: true,
                }],
                volumes: vec![],
                network_names: vec![],
                domains: vec![],
                static_config: None,
            }],
        };

        let passphrase = "transfer-bundle-passphrase-123";
        let packed = pack_and_encrypt_portable_project(&bundle, &[], &[], passphrase).unwrap();
        let decrypted_zip = decrypt_bytes_with_passphrase(passphrase, &packed).unwrap();

        let mut archive = ZipArchive::new(Cursor::new(decrypted_zip)).unwrap();
        let mut entry = archive.by_name("project_bundle.json").unwrap();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).unwrap();
        let unpacked: PortableProjectBundle = serde_json::from_slice(&buf).unwrap();

        // Target server re-encrypts with target key
        let reencrypted_on_target =
            encrypt_or_passthrough(key_target, &unpacked.services[0].envs[0].plaintext_value);
        assert_eq!(
            decrypt_or_passthrough(key_target, &reencrypted_on_target),
            secret_plain
        );
        // Source key cannot decrypt target ciphertext cleanly
        assert_ne!(
            decrypt_or_passthrough(key_source, &reencrypted_on_target),
            secret_plain
        );
    }

    #[test]
    fn decommission_requires_exact_confirm_phrase() {
        assert!(validate_decommission_phrase("DECOMMISSION").is_ok());
        assert!(validate_decommission_phrase("  DECOMMISSION  ").is_ok());
        assert!(validate_decommission_phrase("").is_err());
        assert!(validate_decommission_phrase("decommission").is_err());
        assert!(validate_decommission_phrase("yes").is_err());
        assert!(validate_decommission_phrase("DESTROY").is_err());
    }

    #[test]
    fn parses_postgres_server_major_on_version_mismatch() {
        let stderr = "pg_dump: error: aborting because of server version mismatch\n\
                      pg_dump: detail: server version: 16.16; pg_dump version: 15.20 (Debian 15.20-0+deb12u1)\n";
        assert_eq!(extract_pg_server_major(stderr), Some(16));
        assert_eq!(pg_mismatch_major(stderr), Some(16));
        assert_eq!(pg_mismatch_major("connection refused"), None);
    }

    #[test]
    fn validates_and_normalizes_pull_urls() {
        let valid_https = normalize_and_validate_pull_url(
            "https://old.example.com/api/migration/pull/ship_mig_abcdef1234",
        )
        .unwrap();
        assert_eq!(
            valid_https.as_str(),
            "https://old.example.com/api/migration/pull/ship_mig_abcdef1234"
        );

        let valid_http = normalize_and_validate_pull_url(
            "http://192.168.1.10:3000/api/migration/pull/ship_mig_abcdef1234",
        )
        .unwrap();
        assert_eq!(
            valid_http.as_str(),
            "http://192.168.1.10:3000/api/migration/pull/ship_mig_abcdef1234"
        );

        let wrapped = normalize_and_validate_pull_url(
            "  \"https://old.example.com/api/migration/pull/\nship_mig_abcdef1234\"  ",
        )
        .unwrap();
        assert_eq!(
            wrapped.as_str(),
            "https://old.example.com/api/migration/pull/ship_mig_abcdef1234"
        );

        let err_ip = normalize_and_validate_pull_url(
            "1.2.3.4:3000/api/migration/pull/ship_mig_abc",
        )
        .unwrap_err();
        assert!(err_ip.to_string().contains("missing 'https://' or 'http://' prefix"));

        let err_domain = normalize_and_validate_pull_url(
            "old.example.com/api/migration/pull/ship_mig_abc",
        )
        .unwrap_err();
        assert!(err_domain.to_string().contains("missing 'https://' or 'http://' prefix"));

        let err_rel = normalize_and_validate_pull_url("/api/migration/pull/ship_mig_abc").unwrap_err();
        assert!(err_rel.to_string().contains("missing source server host"));

        let err_tok = normalize_and_validate_pull_url("ship_mig_abc").unwrap_err();
        assert!(err_tok.to_string().contains("missing source server host"));

        let err_path =
            normalize_and_validate_pull_url("https://old.example.com/admin/migration").unwrap_err();
        assert!(err_path.to_string().contains("/api/migration/pull/ship_mig_"));
    }

    #[test]
    fn identifies_platform_traefik_config_files() {
        assert!(is_platform_traefik_file("shipyard.yml"));
        assert!(is_platform_traefik_file("/shipyard.yml"));
        assert!(is_platform_traefik_file("SHIPYARD.YAML"));
        assert!(!is_platform_traefik_file("my-app.yml"));
        assert!(!is_platform_traefik_file("dormant-0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7.yml"));
        assert!(!is_platform_traefik_file("sub/shipyard.yml"));
    }

    #[cfg(unix)]
    #[test]
    fn pack_portable_project_preserves_unix_ownership_and_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let vol_dir = tmp.path().join("vol");
        let configs_dir = vol_dir.join("configs");
        std::fs::create_dir_all(&configs_dir).unwrap();
        let cfg_file = configs_dir.join("app.2026.config");
        std::fs::write(&cfg_file, b"node.name = emqx").unwrap();
        std::fs::set_permissions(&configs_dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::set_permissions(&cfg_file, std::fs::Permissions::from_mode(0o640)).unwrap();

        let bundle = PortableProjectBundle {
            format_version: 1,
            created_at: Utc::now(),
            source_project_id: Uuid::now_v7(),
            project_name: "Test".into(),
            project_slug: "test".into(),
            node_positions: Some(serde_json::json!({})),
            labels: serde_json::json!([]),
            networks: vec![],
            services: vec![],
        };

        let encrypted = pack_and_encrypt_portable_project(
            &bundle,
            &[(vol_dir.clone(), "volumes/mqtt/data".into())],
            &[],
            "secret-passphrase-123",
        )
        .unwrap();

        let zip_bytes = decrypt_bytes_with_passphrase("secret-passphrase-123", &encrypted).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        let ownership = read_unix_ownership_map(&mut archive);
        let file_meta = ownership
            .get("volumes/mqtt/data/configs/app.2026.config")
            .expect("missing file ownership entry");
        assert_eq!(file_meta.mode & 0o777, 0o640);
        let dir_meta = ownership
            .get("volumes/mqtt/data/configs")
            .expect("missing dir ownership entry");
        assert_eq!(dir_meta.mode & 0o777, 0o750);

        let entry = archive
            .by_name("volumes/mqtt/data/configs/app.2026.config")
            .unwrap();
        assert_eq!(entry.unix_mode().unwrap() & 0o777, 0o640);
    }
}
