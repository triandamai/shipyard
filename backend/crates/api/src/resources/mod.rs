use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use std::fmt::Write as FmtWrite;
use uuid::Uuid;

use shipyard_common::error::AppError;
use shipyard_common::types::{ApiResponse, MqttPayload};
use shipyard_db::events;
use shipyard_db::models::{Domain, Network, Volume};
use shipyard_engine::route_files::{find_route_file, remove_route_files, route_file_stem};

use crate::auth::AuthUser;
use crate::error::ApiAppError;
use crate::middleware::rbac::{require_project_access, require_project_permission, require_service_access, require_service_permission};
use crate::AppState;

pub mod route_repair;

// ─── Traefik dynamic config writer ───────────────────────────────────────────

/// nip.io and traefik.me are wildcard DNS convenience domains.
/// They must never use certResolver — each unique subdomain would consume a LE
/// certificate slot, exhausting the rate limit very quickly.
/// These domains are served over plain HTTP instead.
pub(crate) fn is_convenience_domain(hostname: &str) -> bool {
    hostname.ends_with(".nip.io") || hostname.ends_with(".traefik.me")
}

/// Converts a hostname into a safe Traefik router/service name.
/// Each domain gets a unique name, avoiding duplicate YAML keys when a service
/// has multiple domains attached.
pub(crate) fn hostname_to_router_name(hostname: &str) -> String {
    hostname
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Finds the zone (if any) that covers `hostname` — the longest zone name
/// that is either exactly `hostname` or a dot-separated suffix of it (e.g.
/// zone "example.com" covers "api.example.com" but not "notexample.com").
/// Longest match wins so a more specific zone (e.g. "staging.example.com")
/// is preferred over a broader one (e.g. "example.com") when an org has
/// both connected.
pub(crate) fn longest_matching_zone<'a>(hostname: &str, zones: &'a [shipyard_cloudflare::Zone]) -> Option<&'a shipyard_cloudflare::Zone> {
    let hostname = hostname.trim_end_matches('.').to_lowercase();
    zones
        .iter()
        .filter(|z| {
            let zone_name = z.name.to_lowercase();
            hostname == zone_name || hostname.ends_with(&format!(".{zone_name}"))
        })
        .max_by_key(|z| z.name.len())
}

/// Regenerates the Traefik file-provider dynamic config for a service's domains.
///
/// Reads all current domains for `service_id` from the DB and writes a YAML
/// file to `dynamic_config_dir`. If no domains remain the file is deleted.
/// Silently skips if `dynamic_config_dir` is not configured. Returns `false`
/// when the file could not be brought up to date (the reason is logged).
///
/// * `upstream_override` — when `Some`, bypasses the service-derived upstream
///   host (use for edge functions: `"shipyard-edge-{short}"`).
/// * `include_error_pages` — set `false` for services whose gateway error responses
///   must not be intercepted by the branded error-page middleware (e.g. edge fns).
/// * `filename_override` — when `Some(name)`, writes `{dir}/{name}.yml`
///   instead of the default (see `shipyard_engine::route_files`; edge function
///   services use their `efg-{group_id[..8]}` slug).
pub async fn sync_traefik_dynamic_config(
    db: &sqlx::PgPool,
    service_id: Uuid,
    label_prefix: &str,
    entrypoint_http: &str,
    entrypoint_https: &str,
    dynamic_config_dir: Option<&str>,
    upstream_override: Option<&str>,
    include_error_pages: bool,
    filename_override: Option<&str>,
) -> bool {
    let Some(dir) = dynamic_config_dir else { return true };

    // Held from reading the domains to replacing the file: otherwise an
    // overlapping sync could write an older domain list last and drop a route.
    static SYNC_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = SYNC_LOCK.lock().await;

    // Resolve slugs and type for file name / upstream selection
    let service: Option<(String, String, String)> = match sqlx::query_as(
        "SELECT p.slug, s.slug, s.type::text
         FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(db)
    .await
    {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("sync_traefik_dynamic_config: DB error: {e}");
            return false;
        }
    };
    let (project_slug, slug, svc_type) = service.unwrap_or_default();

    let file_name = match filename_override {
        Some(name) => format!("{name}.yml"),
        None if svc_type == "edge_functions" => format!("{slug}.yml"),
        None => format!("{}.yml", route_file_stem(&project_slug, &slug, service_id)),
    };
    let path = std::path::Path::new(dir).join(&file_name);

    // Fetch all current domains for this service
    let rows: Vec<(String, bool, String, Option<i32>, String)> = match sqlx::query_as(
        "SELECT hostname, tls_enabled, cert_provider, port, traefik_router_name
         FROM domains WHERE service_id = $1 ORDER BY created_at ASC",
    )
    .bind(service_id)
    .fetch_all(db)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("sync_traefik_dynamic_config: DB error: {e}");
            return false;
        }
    };

    if rows.is_empty() {
        let _ = tokio::fs::remove_file(&path).await;
        remove_stale_route_files(dir, service_id, "yml", None).await;
        tracing::info!("Removed Traefik dynamic config (no domains): {path:?}");
        return true;
    }

    let upstream_host = if let Some(ov) = upstream_override {
        ov.to_string()
    } else if svc_type == "static" {
        "shipyard-nginx-static".to_string()
    } else {
        format!("{label_prefix}-{service_id}")
    };

    let mut out = String::from("# Auto-generated by Shipyard — do not edit manually\n");
    out.push_str("http:\n");
    out.push_str("  routers:\n");

    for (hostname, tls_enabled, cert_provider, _port, _stored_router_name) in &rows {
        // Derive a unique router name from the hostname so multiple domains on the
        // same service never produce duplicate YAML keys (which silently drop entries).
        let rn = hostname_to_router_name(hostname);
        let convenience = is_convenience_domain(hostname);

        // HTTP router (global entryPoint redirect sends plain-HTTP requests to HTTPS)
        let _ = write!(out, "    {rn}-http:\n");
        let _ = write!(out, "      rule: \"Host(`{hostname}`)\"\n");
        let _ = write!(out, "      entryPoints:\n");
        let _ = write!(out, "        - {entrypoint_http}\n");
        let _ = write!(out, "      service: {rn}\n");

        // Always create an HTTPS router so the domain is reachable when the global
        // HTTP→HTTPS redirect is active. Convenience and tls_enabled=false domains
        // use a self-signed fallback cert; real custom domains use certResolver.
        let _ = write!(out, "    {rn}-https:\n");
        let _ = write!(out, "      rule: \"Host(`{hostname}`)\"\n");
        let _ = write!(out, "      entryPoints:\n");
        let _ = write!(out, "        - {entrypoint_https}\n");
        if include_error_pages {
            let _ = write!(out, "      middlewares:\n");
            let _ = write!(out, "        - shipyard-error-pages@file\n");
        }
        if convenience || !*tls_enabled {
            // nip.io / traefik.me / tls_enabled=false: self-signed cert (no LE slot consumed).
            let _ = write!(out, "      tls: {{}}\n");
        } else {
            // Real custom domain with TLS: Let's Encrypt via certResolver.
            let _ = write!(out, "      tls:\n");
            let _ = write!(out, "        certResolver: {cert_provider}\n");
        }
        let _ = write!(out, "      service: {rn}\n");
    }

    out.push_str("  services:\n");

    for (hostname, _, _, port, _) in &rows {
        let rn = hostname_to_router_name(hostname);
        let backend_port = port.unwrap_or(80);
        let _ = write!(out, "    {rn}:\n");
        let _ = write!(out, "      loadBalancer:\n");
        let _ = write!(out, "        servers:\n");
        let _ = write!(out, "          - url: \"http://{upstream_host}:{backend_port}\"\n");
    }

    // Renamed into place, so Traefik never loads a half-written file.
    if let Err(e) = crate::dormancy::traefik::write_file(&path, &out).await {
        tracing::warn!("sync_traefik_dynamic_config: could not write '{path:?}': {e}");
        return false;
    }
    tracing::info!("Wrote Traefik dynamic config: {path:?}");
    if filename_override.is_none() {
        // Drop files left under earlier slugs (service or project was moved).
        remove_stale_route_files(dir, service_id, "yml", Some(&file_name)).await;
    }
    true
}

async fn remove_stale_route_files(dir: &str, service_id: Uuid, ext: &str, keep: Option<&str>) {
    if let Err(e) = remove_route_files(std::path::Path::new(dir), service_id, ext, keep).await {
        tracing::warn!(%service_id, "could not remove old .{ext} route files in '{dir}': {e}");
    }
}

/// Deletes a service's Traefik route file, for service and project teardown.
pub(crate) async fn remove_traefik_route(dir: &str, service_id: Uuid, svc_type: &str, slug: &str) {
    if svc_type == "edge_functions" {
        let _ = tokio::fs::remove_file(std::path::Path::new(dir).join(format!("{slug}.yml"))).await;
    }
    remove_stale_route_files(dir, service_id, "yml", None).await;
}

/// Regenerates the nginx `server_name` line in the static site's conf file.
///
/// Called whenever domains are added or removed so nginx knows which hostnames to
/// accept for this site without waiting for the next deployment.
pub async fn sync_static_nginx_conf(db: &sqlx::PgPool, service_id: Uuid, data_dir: &str) {
    // Only applies to static services
    let svc_type: Option<String> = sqlx::query_scalar("SELECT type::text FROM services WHERE id = $1")
        .bind(service_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    if svc_type.as_deref() != Some("static") {
        return;
    }

    let slugs: Option<(String, String)> = sqlx::query_as(
        "SELECT p.slug, s.slug FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    let Some((project_slug, slug)) = slugs else { return };

    let sites_base = format!("{data_dir}/static");
    let conf_name = format!("{}.conf", route_file_stem(&project_slug, &slug, service_id));
    let conf_path = format!("{sites_base}/conf.d/{conf_name}");

    // After a move the conf is still under the old slugs: keep its settings.
    let existing = match tokio::fs::read_to_string(&conf_path).await {
        Ok(c) => Some(c),
        Err(_) => match find_route_file(std::path::Path::new(&format!("{sites_base}/conf.d")), service_id, "conf").await {
            Some(old) => tokio::fs::read_to_string(old).await.ok(),
            None => None,
        },
    };

    // Fetch the current full domain list (after the DB mutation that triggered this call)
    let domains: Vec<String> = sqlx::query_scalar(
        "SELECT hostname FROM domains WHERE service_id = $1 ORDER BY created_at ASC",
    )
    .bind(service_id)
    .fetch_all(db)
    .await
    .unwrap_or_default();

    if domains.is_empty() {
        // All domains removed — delete the conf so the app is no longer served on a wildcard.
        // The default_server block will return 404 for requests without a known hostname.
        if let Err(e) = tokio::fs::remove_file(&conf_path).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("sync_static_nginx_conf: could not remove '{conf_path}': {e}");
            }
        }
    } else {
        let updated = match existing {
            Some(ref existing_conf) => {
                // Splice new server_name into existing conf, preserving all other directives
                let server_name_value = domains.join(" ");
                existing_conf
                    .lines()
                    .map(|line| {
                        if line.trim_start().starts_with("server_name ") {
                            format!("    server_name {server_name_value};")
                        } else {
                            line.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            None => {
                // Conf missing — generate from scratch using the canonical serve root.
                // nginx handles a not-yet-existing root gracefully (returns 404) so we
                // don't gate on whether the deployment directory exists yet.
                let serve_root = format!("{sites_base}/{service_id}/current/public");
                shipyard_engine::static_site::render_nginx_site_conf(
                    &service_id.to_string(),
                    &domains,
                    &serve_root,
                    &sites_base,
                    &Default::default(),
                )
            }
        };

        // Ensure conf.d exists (may not exist if nginx container hasn't been started yet).
        let conf_dir = std::path::Path::new(&conf_path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !conf_dir.is_empty() {
            if let Err(e) = tokio::fs::create_dir_all(&conf_dir).await {
                tracing::warn!("sync_static_nginx_conf: could not create conf dir '{conf_dir}': {e}");
                return;
            }
        }

        if let Err(e) = tokio::fs::write(&conf_path, updated.as_bytes()).await {
            tracing::warn!("sync_static_nginx_conf: could not write '{conf_path}': {e}");
            return;
        }
        tracing::info!("sync_static_nginx_conf: wrote {conf_path}");
    }
    let keep = (!domains.is_empty()).then_some(conf_name.as_str());
    remove_stale_route_files(&format!("{sites_base}/conf.d"), service_id, "conf", keep).await;

    let reload = tokio::process::Command::new("docker")
        .args(["exec", "shipyard-nginx-static", "nginx", "-s", "reload"])
        .output()
        .await;
    match reload {
        Ok(o) if o.status.success() => {
            tracing::info!("sync_static_nginx_conf: nginx reloaded for service {service_id}");
        }
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            tracing::warn!("sync_static_nginx_conf: nginx reload non-zero: {stderr}");
        }
        Err(e) => {
            tracing::warn!("sync_static_nginx_conf: docker not in PATH: {e}");
        }
    }
}

/// `reqwest::Client::new()` (used inside `shipyard_cloudflare::CloudflareClient`)
/// has no default timeout, so every Cloudflare HTTP call made from this file
/// is wrapped in `tokio::time::timeout` with this bound — a dropped
/// connection (egress firewall change, blackhole route, etc.) must never
/// hang `create_domain`/`delete_domain` indefinitely. 10s mirrors the
/// pattern `crate::settings::resolve_host_ip`'s `fetch_public_ip` call uses
/// (3s there, since that's a fast public-IP ping rather than a real API op).
const CLOUDFLARE_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) async fn try_create_cloudflare_record_for_org(db: &sqlx::PgPool, org_id: Uuid, hostname: &str) -> Option<(String, String)> {
    let connection = sqlx::query_as::<_, shipyard_db::models::CloudflareConnection>(
        "SELECT id, org_id, api_token, account_id, account_name, created_at FROM cloudflare_connections WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()?;

    let client = shipyard_cloudflare::CloudflareClient::new(connection.api_token);
    let zones = match tokio::time::timeout(CLOUDFLARE_CALL_TIMEOUT, client.list_zones()).await {
        Ok(Ok(z)) => z,
        Ok(Err(e)) => {
            tracing::warn!(hostname, "Cloudflare list_zones failed while creating domain: {e}");
            return None;
        }
        Err(_) => {
            tracing::warn!(hostname, "Cloudflare list_zones timed out while creating domain");
            return None;
        }
    };

    let zone = longest_matching_zone(hostname, &zones)?;
    let ip = crate::settings::resolve_host_ip().await;
    if crate::settings::is_loopback_or_private(&ip) {
        tracing::warn!(
            hostname,
            zone = %zone.name,
            %ip,
            "resolved host IP is loopback/private; refusing to create a Cloudflare DNS record pointing a public domain at it"
        );
        return None;
    }

    // Per-service domains are always DNS-only (never proxied) — a proxied
    // record here would break Traefik's own ACME HTTP-01 issuance for that
    // domain. Unlike the sandbox preview wildcard, this isn't operator-
    // configurable.
    match tokio::time::timeout(CLOUDFLARE_CALL_TIMEOUT, client.create_dns_record(&zone.id, hostname, &ip, false)).await {
        Ok(Ok(record)) => Some((zone.id.clone(), record.id)),
        Ok(Err(e)) => {
            tracing::warn!(hostname, zone = %zone.name, "Cloudflare create_dns_record failed: {e}");
            None
        }
        Err(_) => {
            tracing::warn!(hostname, zone = %zone.name, "Cloudflare create_dns_record timed out");
            None
        }
    }
}

pub(crate) async fn try_delete_cloudflare_record_for_org(db: &sqlx::PgPool, org_id: Uuid, zone_id: &str, record_id: &str) {
    let token: Option<String> = sqlx::query_scalar("SELECT api_token FROM cloudflare_connections WHERE org_id = $1")
        .bind(org_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();

    let Some(token) = token else { return };

    let client = shipyard_cloudflare::CloudflareClient::new(token);
    match tokio::time::timeout(CLOUDFLARE_CALL_TIMEOUT, client.delete_dns_record(zone_id, record_id)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(zone_id, record_id, "Cloudflare delete_dns_record failed: {e}"),
        Err(_) => tracing::warn!(zone_id, record_id, "Cloudflare delete_dns_record timed out"),
    }
}

/// Best-effort: if the domain's org has a Cloudflare connection whose zones
/// cover `hostname`, creates a DNS-only A record pointed at this server and
/// returns its (zone_id, record_id). Returns None for every "nothing to do
/// or something went wrong" case — no connection, no matching zone, or any
/// Cloudflare API failure (including a timeout) — logging a warning but
/// never returning an `Err`, since a Cloudflare hiccup must never block
/// domain creation (see the plan's Global Constraints).
async fn try_create_cloudflare_record(db: &sqlx::PgPool, service_id: Uuid, hostname: &str) -> Option<(String, String)> {
    let org_id: Uuid = sqlx::query_scalar(
        "SELECT p.org_id FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()?;

    try_create_cloudflare_record_for_org(db, org_id, hostname).await
}

/// Best-effort: deletes the given Cloudflare DNS record if the domain's org
/// still has a connection (an org that disconnected simply has none to
/// authenticate the delete with — same code path as never having connected
/// at all, per the spec). Never returns an error; a failure here (including
/// a timeout) must never block deleting the domain from Shipyard.
pub(crate) async fn try_delete_cloudflare_record(db: &sqlx::PgPool, service_id: Uuid, zone_id: &str, record_id: &str) {
    let org_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT p.org_id FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    if let Some(org_id) = org_id {
        try_delete_cloudflare_record_for_org(db, org_id, zone_id, record_id).await;
    }
}

// ─── Request types ────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateDomainRequest {
    pub hostname: String,
    #[serde(default = "default_true")]
    pub tls_enabled: bool,
    #[serde(default = "default_cert_provider")]
    pub cert_provider: String,
    pub port: Option<i32>,
}

fn default_cert_provider() -> String {
    "letsencrypt".to_string()
}

#[derive(Debug, Deserialize)]
pub struct CreateVolumeRequest {
    pub name: String,
    pub mount_path: String,
    pub driver: Option<String>,
    pub size_mb: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct CreateNetworkRequest {
    pub name: String,
    pub driver: Option<String>,
    pub subnet: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AttachServiceRequest {
    pub service_id: Uuid,
}

fn default_true() -> bool {
    true
}

// ─── Router ───────────────────────────────────────────────────────────────────

pub fn routes() -> Router<AppState> {
    Router::new()
        // Domains
        .route(
            "/services/:service_id/domains",
            get(list_domains).post(create_domain),
        )
        .route(
            "/services/:service_id/domains/:domain_id",
            delete(delete_domain),
        )
        .route(
            "/services/:service_id/domains/:domain_id/check-dns",
            get(check_domain_dns),
        )
        // Service-scoped volumes (attach to a specific service)
        .route(
            "/services/:service_id/volumes",
            get(list_volumes).post(create_volume),
        )
        .route(
            "/services/:service_id/volumes/:volume_id",
            delete(delete_volume),
        )
        .route(
            "/services/:service_id/volumes/advice",
            get(get_volume_advice),
        )
        // Project-scoped standalone volumes
        .route(
            "/projects/:project_id/volumes",
            get(list_project_volumes).post(create_project_volume),
        )
        .route(
            "/projects/:project_id/volumes/:volume_id",
            get(get_project_volume).delete(delete_project_volume),
        )
        .route(
            "/projects/:project_id/volumes/:volume_id/attach",
            post(attach_volume_to_service),
        )
        // Networks
        .route(
            "/projects/:project_id/networks",
            get(list_networks).post(create_network),
        )
        .route(
            "/projects/:project_id/networks/:network_id",
            get(get_network).delete(delete_network),
        )
        .route(
            "/projects/:project_id/networks/:network_id/attach",
            post(attach_service),
        )
        .route(
            "/projects/:project_id/networks/:network_id/services/:service_id",
            delete(detach_service),
        )
        .route(
            "/services/:service_id/networks",
            get(list_service_networks),
        )
}

// ─── Domain Handlers ──────────────────────────────────────────────────────────

/// GET /services/:service_id/domains
async fn list_domains(
    auth_user: AuthUser,
    Path(service_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Domain>>>, ApiAppError> {
    require_service_access(&state.db, auth_user.user_id, service_id).await.map_err(ApiAppError)?;
    let domains = sqlx::query_as::<_, Domain>(
        "SELECT id, service_id, hostname, tls_enabled, traefik_router_name, cert_provider, port, created_at, cloudflare_zone_id, cloudflare_record_id
         FROM domains
         WHERE service_id = $1
         ORDER BY created_at ASC",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(domains)))
}

/// Attach a hostname to a service: domain row, Cloudflare DNS record when a
/// connection covers the zone, Traefik route, static-site server name,
/// topology and `domain.attached` events. Used by the dashboard and by
/// integration publish.
pub(crate) async fn attach_domain(
    state: &AppState,
    service_id: Uuid,
    hostname: &str,
    tls_enabled: bool,
    cert_provider: &str,
    port: Option<i32>,
) -> Result<Domain, ApiAppError> {
    // Verify service exists
    let service_exists: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if service_exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Service '{}' not found",
            service_id
        ))));
    }

    let domain_id = Uuid::now_v7();
    // Router name is hostname-derived (unique per domain) so multiple domains on
    // the same service never collide in the Traefik YAML file.
    let traefik_router_name = hostname_to_router_name(&hostname);

    // Convenience wildcard-DNS domains must never request LE certs.
    let tls_enabled = tls_enabled && !is_convenience_domain(&hostname);

    let mut domain = sqlx::query_as::<_, Domain>(
        "INSERT INTO domains (id, service_id, hostname, tls_enabled, traefik_router_name, cert_provider, port, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, NOW())
         RETURNING id, service_id, hostname, tls_enabled, traefik_router_name, cert_provider, port, created_at, cloudflare_zone_id, cloudflare_record_id",
    )
    .bind(domain_id)
    .bind(service_id)
    .bind(&hostname)
    .bind(tls_enabled)
    .bind(&traefik_router_name)
    .bind(cert_provider)
    .bind(port)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("unique") || msg.contains("duplicate") {
            ApiAppError(AppError::Conflict(format!(
                "Domain '{}' already exists",
                hostname
            )))
        } else {
            ApiAppError(AppError::Database(msg))
        }
    })?;

    // Best-effort Cloudflare DNS record — never blocks domain creation on failure.
    if let Some((zone_id, record_id)) = try_create_cloudflare_record(&state.db, service_id, &hostname).await {
        if let Err(e) = sqlx::query("UPDATE domains SET cloudflare_zone_id = $1, cloudflare_record_id = $2 WHERE id = $3")
            .bind(&zone_id)
            .bind(&record_id)
            .bind(domain.id)
            .execute(&state.db)
            .await
        {
            tracing::warn!(
                hostname = %hostname,
                %zone_id,
                %record_id,
                "created Cloudflare DNS record but failed to persist its ids: {e}"
            );
        }
        // Reflect the synchronous Cloudflare result in the response so the
        // frontend's Cloudflare badge (which appends this response directly
        // to local state, no refetch) shows up immediately on first create.
        domain.cloudflare_zone_id = Some(zone_id);
        domain.cloudflare_record_id = Some(record_id);
    }

    // Write Traefik file-provider config (no-op when dynamic_config_dir is unset)
    sync_traefik_dynamic_config(
        &state.db,
        service_id,
        &state.config.docker.label_prefix,
        &state.config.traefik.entrypoint_http,
        &state.config.traefik.entrypoint_https,
        state.config.traefik.dynamic_config_dir.as_deref(),
        None,
        true,
        None,
    ).await;

    // For static sites: update the nginx server_name so the site responds on the new domain immediately.
    sync_static_nginx_conf(&state.db, service_id, &state.config.data_dir).await;
    // A dormant env's sleeping page must cover the new domain too.
    crate::dormancy::traefik::refresh_if_dormant(state, service_id).await;

    // Publish MQTT topology event so the canvas adds the new domain node.
    if let Ok(Some((project_id, org_id))) = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT p.id, p.org_id
         FROM services s
         JOIN projects p ON p.id = s.project_id
         WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    {
        let topic = shipyard_mqtt::topics::topology(org_id, project_id);
        let payload = MqttPayload::new("topology.changed")
            .with_meta(serde_json::json!({ "resource": "domain", "domain_id": domain.id }));
        state.mqtt.publish_status(&topic, &payload).await.ok();
    }
    events::emit_for_service(
        &state.db,
        service_id,
        "domain.attached",
        serde_json::json!({ "domain_id": domain.id, "hostname": domain.hostname, "tls": domain.tls_enabled }),
    )
    .await;

    Ok(domain)
}

/// POST /services/:service_id/domains
async fn create_domain(
    auth_user: AuthUser,
    Path(service_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(body): Json<CreateDomainRequest>,
) -> Result<(StatusCode, Json<ApiResponse<Domain>>), ApiAppError> {
    require_service_permission(&state.db, auth_user.user_id, service_id, "domain:write").await.map_err(ApiAppError)?;
    if body.hostname.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("hostname is required".to_string())));
    }

    let domain = attach_domain(&state, service_id, &body.hostname, body.tls_enabled, &body.cert_provider, body.port).await?;

    Ok((StatusCode::CREATED, Json(ApiResponse::ok(domain))))
}

/// Remove a hostname from a service: domain row, Cloudflare DNS record, Traefik
/// route, static-site server name, topology and `domain.removed` events. Used
/// by the dashboard and the integration domain-change endpoint.
pub(crate) async fn detach_domain(
    state: &AppState,
    service_id: Uuid,
    domain_id: Uuid,
) -> Result<(), ApiAppError> {
    let deleted: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "DELETE FROM domains WHERE id = $1 AND service_id = $2 RETURNING cloudflare_zone_id, cloudflare_record_id",
    )
    .bind(domain_id)
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let Some((cloudflare_zone_id, cloudflare_record_id)) = deleted else {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Domain '{}' not found",
            domain_id
        ))));
    };

    if let (Some(zone_id), Some(record_id)) = (cloudflare_zone_id, cloudflare_record_id) {
        try_delete_cloudflare_record(&state.db, service_id, &zone_id, &record_id).await;
    }

    // Regenerate Traefik file-provider config after removal
    sync_traefik_dynamic_config(
        &state.db,
        service_id,
        &state.config.docker.label_prefix,
        &state.config.traefik.entrypoint_http,
        &state.config.traefik.entrypoint_https,
        state.config.traefik.dynamic_config_dir.as_deref(),
        None,
        true,
        None,
    ).await;

    // For static sites: update nginx server_name after the domain is removed.
    sync_static_nginx_conf(&state.db, service_id, &state.config.data_dir).await;
    // ...and stop the sleeping page claiming the removed domain.
    crate::dormancy::traefik::refresh_if_dormant(state, service_id).await;

    if let Ok(Some((project_id, org_id))) = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT p.id, p.org_id FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    {
        let topic = shipyard_mqtt::topics::topology(org_id, project_id);
        let payload = MqttPayload::new("topology.changed")
            .with_meta(serde_json::json!({ "resource": "domain", "domain_id": domain_id, "reason": "deleted" }));
        state.mqtt.publish_status(&topic, &payload).await.ok();
    }
    events::emit_for_service(&state.db, service_id, "domain.removed", serde_json::json!({ "domain_id": domain_id })).await;

    Ok(())
}

/// DELETE /services/:service_id/domains/:domain_id
async fn delete_domain(
    auth_user: AuthUser,
    Path((service_id, domain_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_service_permission(&state.db, auth_user.user_id, service_id, "domain:write").await.map_err(ApiAppError)?;
    detach_domain(&state, service_id, domain_id).await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Domain deleted successfully"
    }))))
}

/// GET /services/:service_id/domains/:domain_id/check-dns
async fn check_domain_dns(
    auth_user: AuthUser,
    Path((service_id, domain_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_service_access(&state.db, auth_user.user_id, service_id).await.map_err(ApiAppError)?;
    let row = sqlx::query_as::<_, (String,)>(
        "SELECT hostname FROM domains WHERE id = $1 AND service_id = $2",
    )
    .bind(domain_id)
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let hostname = match row {
        Some((h,)) => h,
        None => return Err(ApiAppError(AppError::NotFound(format!("Domain '{}' not found", domain_id)))),
    };

    let lookup_target = format!("{}:80", hostname);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::lookup_host(&lookup_target),
    )
    .await;

    let (resolves, addresses) = match result {
        Ok(Ok(addrs)) => {
            let ips: Vec<String> = addrs.map(|a| a.ip().to_string()).collect();
            (!ips.is_empty(), ips)
        }
        _ => (false, vec![]),
    };

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "hostname": hostname,
        "resolves": resolves,
        "addresses": addresses,
    }))))
}

// ─── Volume Handlers ──────────────────────────────────────────────────────────

/// GET /services/:service_id/volumes
async fn list_volumes(
    auth_user: AuthUser,
    Path(service_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Volume>>>, ApiAppError> {
    require_service_access(&state.db, auth_user.user_id, service_id).await.map_err(ApiAppError)?;
    let volumes = sqlx::query_as::<_, Volume>(
        "SELECT id, project_id, service_id, name, mount_path, driver, size_mb, created_at
         FROM volumes
         WHERE service_id = $1
         ORDER BY created_at ASC",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(volumes)))
}

/// POST /services/:service_id/volumes
async fn create_volume(
    auth_user: AuthUser,
    Path(service_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(body): Json<CreateVolumeRequest>,
) -> Result<(StatusCode, Json<ApiResponse<Volume>>), ApiAppError> {
    require_service_permission(&state.db, auth_user.user_id, service_id, "volume:write").await.map_err(ApiAppError)?;
    if body.name.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("name is required".to_string())));
    }
    if body.mount_path.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("mount_path is required".to_string())));
    }

    let service_exists: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if service_exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Service '{}' not found",
            service_id
        ))));
    }

    let project_row: Option<(Uuid, Uuid)> = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT s.project_id, p.org_id FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (project_id, org_id) = match project_row {
        Some((pid, oid)) => (Some(pid), Some(oid)),
        None => (None, None),
    };
    let driver = body.driver.unwrap_or_else(|| "local".to_string());
    let size_mb = body.size_mb.unwrap_or(1024);

    if let (Some(pid), Some(oid)) = (project_id, org_id) {
        let host_dir = shipyard_engine::resolve_volume_host_path(
            &state.config.data_dir,
            oid,
            pid,
            service_id,
            &body.name,
        );
        let _ = tokio::fs::create_dir_all(&host_dir).await;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&host_dir, std::fs::Permissions::from_mode(0o777)).await;
        }
    }

    // Create Docker volume first; abort if Docker is unavailable.
    state.docker.create_volume(&body.name, &driver).await
        .map_err(|e| ApiAppError(AppError::Docker(e.to_string())))?;

    let volume = sqlx::query_as::<_, Volume>(
        "INSERT INTO volumes (id, project_id, service_id, name, mount_path, driver, size_mb, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, NOW())
         RETURNING id, project_id, service_id, name, mount_path, driver, size_mb, created_at",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(service_id)
    .bind(&body.name)
    .bind(&body.mount_path)
    .bind(&driver)
    .bind(size_mb)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        // Docker volume was created but DB insert failed — clean up best-effort.
        let name = body.name.clone();
        let docker = state.docker.clone();
        tokio::spawn(async move {
            if let Err(re) = docker.remove_volume(&name).await {
                tracing::warn!("Failed to remove orphaned Docker volume '{name}': {re}");
            }
        });
        ApiAppError(AppError::Database(e.to_string()))
    })?;

    events::emit_for_service(
        &state.db,
        service_id,
        "volume.created",
        serde_json::json!({ "volume_id": volume.id, "volume": volume.name, "mount_path": volume.mount_path }),
    )
    .await;

    Ok((StatusCode::CREATED, Json(ApiResponse::ok(volume))))
}

/// DELETE /services/:service_id/volumes/:volume_id
async fn delete_volume(
    auth_user: AuthUser,
    Path((service_id, volume_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_service_permission(&state.db, auth_user.user_id, service_id, "volume:write").await.map_err(ApiAppError)?;
    // Fetch first to get the volume name for Docker removal.
    let row: Option<(String, Uuid, Uuid)> = sqlx::query_as::<_, (String, Uuid, Uuid)>(
        "SELECT v.name, p.id, p.org_id
         FROM volumes v
         JOIN services s ON s.id = v.service_id
         JOIN projects p ON p.id = s.project_id
         WHERE v.id = $1 AND v.service_id = $2",
    )
    .bind(volume_id)
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (volume_name, project_id, org_id) = row.ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!("Volume '{}' not found", volume_id)))
    })?;

    let host_dir = shipyard_engine::resolve_volume_host_path(
        &state.config.data_dir,
        org_id,
        project_id,
        service_id,
        &volume_name,
    );
    let _ = tokio::fs::remove_dir_all(&host_dir).await;

    // Remove from Docker. A 404 means it's already gone — skip and clean up DB.
    match state.docker.remove_volume(&volume_name).await {
        Ok(_) => {}
        Err(AppError::Docker(ref msg)) if msg.contains("404") => {
            tracing::warn!("Volume '{volume_name}' not found in Docker (already removed), cleaning up DB");
        }
        Err(e) => return Err(ApiAppError(e)),
    }

    sqlx::query("DELETE FROM volumes WHERE id = $1 AND service_id = $2")
        .bind(volume_id)
        .bind(service_id)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    events::emit_for_service(
        &state.db,
        service_id,
        "volume.deleted",
        serde_json::json!({ "volume_id": volume_id, "volume": volume_name }),
    )
    .await;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "Volume deleted successfully" }))))
}

/// GET /projects/:project_id/volumes — list standalone (project-level) volumes.
async fn list_project_volumes(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Volume>>>, ApiAppError> {
    require_project_access(&state.db, auth_user.user_id, project_id).await.map_err(ApiAppError)?;
    let volumes = sqlx::query_as::<_, Volume>(
        "SELECT id, project_id, service_id, name, mount_path, driver, size_mb, created_at
         FROM volumes
         WHERE project_id = $1 AND service_id IS NULL
         ORDER BY created_at ASC",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(volumes)))
}

/// POST /projects/:project_id/volumes/:volume_id/attach — link a standalone volume to a service.
async fn attach_volume_to_service(
    auth_user: AuthUser,
    Path((project_id, volume_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "volume:write").await.map_err(ApiAppError)?;
    let service_id: Uuid = body["service_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ApiAppError(AppError::BadRequest("service_id is required".to_string())))?;

    let updated = sqlx::query(
        "UPDATE volumes
         SET service_id = $1, project_id = NULL
         WHERE id = $2 AND project_id = $3 AND service_id IS NULL",
    )
    .bind(service_id)
    .bind(volume_id)
    .bind(project_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if updated.rows_affected() == 0 {
        return Err(ApiAppError(AppError::NotFound(
            format!("Volume '{volume_id}' not found or already attached to a service"),
        )));
    }

    events::emit_for_service(&state.db, service_id, "volume.attached", serde_json::json!({ "volume_id": volume_id })).await;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "Volume attached to service" }))))
}

/// GET /projects/:project_id/volumes/:volume_id — fetch a single volume by ID.
async fn get_project_volume(
    auth_user: AuthUser,
    Path((project_id, volume_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Volume>>, ApiAppError> {
    require_project_access(&state.db, auth_user.user_id, project_id).await.map_err(ApiAppError)?;
    let volume = sqlx::query_as::<_, Volume>(
        "SELECT id, project_id, service_id, name, mount_path, driver, size_mb, created_at
         FROM volumes
         WHERE id = $1 AND (project_id = $2 OR service_id IN (
             SELECT id FROM services WHERE project_id = $2
         ))",
    )
    .bind(volume_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Volume '{}' not found", volume_id))))?;

    Ok(Json(ApiResponse::ok(volume)))
}

/// POST /projects/:project_id/volumes — create a standalone (project-level)volume
async fn create_project_volume(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(body): Json<CreateVolumeRequest>,
) -> Result<(StatusCode, Json<ApiResponse<Volume>>), ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "volume:write").await.map_err(ApiAppError)?;
    if body.name.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("name is required".to_string())));
    }
    if body.mount_path.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("mount_path is required".to_string())));
    }

    let org_row: Option<(Uuid,)> = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (org_id,) = org_row.ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!("Project '{}' not found", project_id)))
    })?;

    let driver = body.driver.unwrap_or_else(|| "local".to_string());
    let size_mb = body.size_mb.unwrap_or(0);

    let host_dir = std::path::PathBuf::from(&state.config.data_dir)
        .join(org_id.to_string())
        .join(project_id.to_string())
        .join(&body.name);
    let _ = tokio::fs::create_dir_all(&host_dir).await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&host_dir, std::fs::Permissions::from_mode(0o777)).await;
    }

    // Create the Docker volume before touching the DB.
    state.docker.create_volume(&body.name, &driver).await
        .map_err(|e| ApiAppError(AppError::Docker(e.to_string())))?;

    let volume = sqlx::query_as::<_, Volume>(
        "INSERT INTO volumes (id, project_id, service_id, name, mount_path, driver, size_mb, created_at)
         VALUES ($1, $2, NULL, $3, $4, $5, $6, NOW())
         RETURNING id, project_id, service_id, name, mount_path, driver, size_mb, created_at",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(&body.name)
    .bind(&body.mount_path)
    .bind(&driver)
    .bind(size_mb)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        let name = body.name.clone();
        let docker = state.docker.clone();
        tokio::spawn(async move {
            if let Err(re) = docker.remove_volume(&name).await {
                tracing::warn!("Failed to remove orphaned Docker volume '{name}': {re}");
            }
        });
        ApiAppError(AppError::Database(e.to_string()))
    })?;

    let topic = shipyard_mqtt::topics::topology(org_id, project_id);
    let payload = MqttPayload::new("topology.changed")
        .with_meta(serde_json::json!({ "resource": "volume", "volume_id": volume.id }));
    state.mqtt.publish_status(&topic, &payload).await.ok();
    events::emit(
        &state.db,
        events::Scope::project(org_id, project_id),
        "volume.created",
        serde_json::json!({ "volume_id": volume.id, "volume": volume.name, "mount_path": volume.mount_path }),
    )
    .await;

    Ok((StatusCode::CREATED, Json(ApiResponse::ok(volume))))
}

/// DELETE /projects/:project_id/volumes/:volume_id — delete a standalone project-level volume
async fn delete_project_volume(
    auth_user: AuthUser,
    Path((project_id, volume_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "volume:write").await.map_err(ApiAppError)?;
    let row: Option<(String, Uuid)> = sqlx::query_as::<_, (String, Uuid)>(
        "SELECT v.name, p.org_id
         FROM volumes v
         JOIN projects p ON p.id = v.project_id
         WHERE v.id = $1 AND v.project_id = $2 AND v.service_id IS NULL",
    )
    .bind(volume_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (volume_name, org_id) = row.ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!("Volume '{}' not found", volume_id)))
    })?;

    let host_dir = std::path::PathBuf::from(&state.config.data_dir)
        .join(org_id.to_string())
        .join(project_id.to_string())
        .join(&volume_name);
    let _ = tokio::fs::remove_dir_all(&host_dir).await;

    match state.docker.remove_volume(&volume_name).await {
        Ok(_) => {}
        Err(AppError::Docker(ref msg)) if msg.contains("404") => {
            tracing::warn!("Volume '{volume_name}' not found in Docker (already removed), cleaning up DB");
        }
        Err(e) => return Err(ApiAppError(e)),
    }

    sqlx::query("DELETE FROM volumes WHERE id = $1 AND project_id = $2 AND service_id IS NULL")
        .bind(volume_id)
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let topic = shipyard_mqtt::topics::topology(org_id, project_id);
    let payload = MqttPayload::new("topology.changed")
        .with_meta(serde_json::json!({ "resource": "volume", "action": "deleted", "volume_id": volume_id }));
    state.mqtt.publish_status(&topic, &payload).await.ok();
    events::emit(
        &state.db,
        events::Scope::project(org_id, project_id),
        "volume.deleted",
        serde_json::json!({ "volume_id": volume_id, "volume": volume_name }),
    )
    .await;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "Volume deleted successfully" }))))
}

// ─── Network Handlers ─────────────────────────────────────────────────────────

/// GET /projects/:project_id/networks
async fn list_networks(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Network>>>, ApiAppError> {
    require_project_access(&state.db, auth_user.user_id, project_id).await.map_err(ApiAppError)?;
    let networks = sqlx::query_as::<_, Network>(
        "SELECT id, project_id, name, driver, subnet, docker_network_id, created_at
         FROM networks
         WHERE project_id = $1
         ORDER BY created_at ASC",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(networks)))
}

/// GET /projects/:project_id/networks/:network_id
async fn get_network(
    auth_user: AuthUser,
    Path((project_id, network_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Network>>, ApiAppError> {
    require_project_access(&state.db, auth_user.user_id, project_id).await.map_err(ApiAppError)?;
    let network = sqlx::query_as::<_, Network>(
        "SELECT id, project_id, name, driver, subnet, docker_network_id, created_at
         FROM networks
         WHERE id = $1 AND project_id = $2",
    )
    .bind(network_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Network '{}' not found", network_id))))?;

    Ok(Json(ApiResponse::ok(network)))
}

/// POST /projects/:project_id/networks
async fn create_network(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(body): Json<CreateNetworkRequest>,
) -> Result<(StatusCode, Json<ApiResponse<Network>>), ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "network:write").await.map_err(ApiAppError)?;
    if body.name.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("name is required".to_string())));
    }

    let org_row: Option<(Uuid,)> = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (org_id,) = org_row.ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!("Project '{}' not found", project_id)))
    })?;

    let driver = body.driver.unwrap_or_else(|| "overlay".to_string());
    let subnet = body.subnet.unwrap_or_default();

    // Create the Docker network first; this returns the Docker-assigned network ID.
    let docker_network_id = state.docker.create_network(&body.name, &driver).await
        .map_err(|e| ApiAppError(AppError::Docker(e.to_string())))?;

    let network = sqlx::query_as::<_, Network>(
        "INSERT INTO networks (id, project_id, name, driver, subnet, docker_network_id, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, NOW())
         RETURNING id, project_id, name, driver, subnet, docker_network_id, created_at",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(&body.name)
    .bind(&driver)
    .bind(&subnet)
    .bind(&docker_network_id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        let msg = e.to_string();
        // Best-effort cleanup of the Docker network on DB failure.
        let docker_id = docker_network_id.clone();
        let docker = state.docker.clone();
        tokio::spawn(async move {
            if let Err(re) = docker.remove_network(&docker_id).await {
                tracing::warn!("Failed to remove orphaned Docker network '{docker_id}': {re}");
            }
        });
        if msg.contains("unique") || msg.contains("duplicate") {
            ApiAppError(AppError::Conflict(format!(
                "A network named '{}' already exists in this project",
                body.name
            )))
        } else {
            ApiAppError(AppError::Database(msg))
        }
    })?;

    let topic = shipyard_mqtt::topics::topology(org_id, project_id);
    let payload = MqttPayload::new("topology.changed")
        .with_meta(serde_json::json!({ "resource": "network", "network_id": network.id }));
    state.mqtt.publish_status(&topic, &payload).await.ok();
    events::emit(
        &state.db,
        events::Scope::project(org_id, project_id),
        "network.created",
        serde_json::json!({ "network_id": network.id, "network": network.name }),
    )
    .await;

    Ok((StatusCode::CREATED, Json(ApiResponse::ok(network))))
}

/// POST /projects/:project_id/networks/:network_id/attach
async fn attach_service(
    auth_user: AuthUser,
    Path((project_id, network_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(body): Json<AttachServiceRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "network:write").await.map_err(ApiAppError)?;
    // Verify network belongs to this project
    let network_exists: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM networks WHERE id = $1 AND project_id = $2",
    )
    .bind(network_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if network_exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Network '{}' not found in project '{}'",
            network_id, project_id
        ))));
    }

    // Verify service exists
    let service_exists: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM services WHERE id = $1",
    )
    .bind(body.service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if service_exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Service '{}' not found",
            body.service_id
        ))));
    }

    sqlx::query(
        "INSERT INTO service_networks (service_id, network_id) VALUES ($1, $2)
         ON CONFLICT (service_id, network_id) DO NOTHING",
    )
    .bind(body.service_id)
    .bind(network_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    events::emit_for_service(&state.db, body.service_id, "network.attached", serde_json::json!({ "network_id": network_id })).await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Service attached to network successfully",
        "service_id": body.service_id,
        "network_id": network_id,
    }))))
}

/// GET /services/:service_id/networks — list networks a service is attached to
async fn list_service_networks(
    auth_user: AuthUser,
    Path(service_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Network>>>, ApiAppError> {
    require_service_access(&state.db, auth_user.user_id, service_id).await.map_err(ApiAppError)?;
    let networks = sqlx::query_as::<_, Network>(
        "SELECT n.id, n.project_id, n.name, n.driver, n.subnet, n.docker_network_id, n.created_at
         FROM networks n
         JOIN service_networks sn ON sn.network_id = n.id
         WHERE sn.service_id = $1
         ORDER BY n.created_at ASC",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(networks)))
}

/// DELETE /projects/:project_id/networks/:network_id/services/:service_id
/// Detaches a service from a network without deleting the network itself.
async fn detach_service(
    auth_user: AuthUser,
    Path((project_id, network_id, service_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "network:write").await.map_err(ApiAppError)?;

    let rows = sqlx::query(
        "DELETE FROM service_networks WHERE network_id = $1 AND service_id = $2",
    )
    .bind(network_id)
    .bind(service_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .rows_affected();

    if rows == 0 {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Service '{}' is not attached to network '{}'",
            service_id, network_id
        ))));
    }

    events::emit_for_service(&state.db, service_id, "network.detached", serde_json::json!({ "network_id": network_id })).await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Service detached from network",
        "service_id": service_id,
        "network_id": network_id,
    }))))
}

/// DELETE /projects/:project_id/networks/:network_id
async fn delete_network(
    auth_user: AuthUser,
    Path((project_id, network_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_project_permission(&state.db, auth_user.user_id, project_id, "network:write").await.map_err(ApiAppError)?;
    // Fetch the docker_network_id before deleting so we can remove it from Docker.
    let row: Option<(Option<String>,)> = sqlx::query_as::<_, (Option<String>,)>(
        "SELECT docker_network_id FROM networks WHERE id = $1 AND project_id = $2",
    )
    .bind(network_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (docker_network_id,) = row.ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!("Network '{}' not found", network_id)))
    })?;

    // Remove from Docker. A 404 means it's already gone — skip and clean up DB.
    // Other errors (e.g., active endpoints) are still surfaced to the caller.
    if let Some(docker_id) = &docker_network_id {
        match state.docker.remove_network(docker_id).await {
            Ok(_) => {}
            Err(AppError::Docker(ref msg)) if msg.contains("404") => {
                tracing::warn!("Network '{docker_id}' not found in Docker (already removed), cleaning up DB");
            }
            Err(e) => return Err(ApiAppError(e)),
        }
    }

    sqlx::query("DELETE FROM networks WHERE id = $1 AND project_id = $2")
        .bind(network_id)
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if let Ok(Some(org_id)) = sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&state.db)
        .await
    {
        events::emit(
            &state.db,
            events::Scope::project(org_id, project_id),
            "network.deleted",
            serde_json::json!({ "network_id": network_id }),
        )
        .await;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "Network deleted successfully" }))))
}

// ─── Anonymous-volume advice ─────────────────────────────────────────────────

#[derive(serde::Serialize)]
struct VolumeAdviceResponse {
    /// False when the image isn't present locally yet (never deployed) — the
    /// caller can't warn accurately until after the first deploy.
    image_present: bool,
    image_ref: String,
    /// Image-declared VOLUME paths with no named volume or bind mount configured.
    unmounted_volume_paths: Vec<String>,
}

/// Normalize a container path for comparison: drop a trailing slash unless the
/// path is just `/`.
fn normalize_mount_path(p: &str) -> &str {
    let t = p.trim();
    if t.len() > 1 { t.trim_end_matches('/') } else { t }
}

/// GET /services/:service_id/volumes/advice
///
/// Reports image-declared `VOLUME` paths that aren't backed by a named volume or
/// bind mount — Docker gives those a fresh anonymous volume on every redeploy, so
/// data written there is lost. Returns an empty list (and `image_present: false`)
/// when the image can't be inspected locally.
async fn get_volume_advice(
    auth_user: AuthUser,
    Path(service_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<VolumeAdviceResponse>>, ApiAppError> {
    require_service_access(&state.db, auth_user.user_id, service_id).await.map_err(ApiAppError)?;

    // Resolve the image the service deploys: `services.image`, else the `__IMAGE__`
    // env var written by some creation flows.
    let image: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT NULLIF(image, '') FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .flatten();

    let image = match image {
        Some(i) => i,
        None => sqlx::query_scalar::<_, String>(
            "SELECT value_encrypted FROM service_envs WHERE service_id = $1 AND key = '__IMAGE__'",
        )
        .bind(service_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
        .map(|v| shipyard_common::crypto::decrypt_or_passthrough(&state.config.auth.secret_key, &v))
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_default(),
    };

    if image.trim().is_empty() {
        return Ok(Json(ApiResponse::ok(VolumeAdviceResponse {
            image_present: false,
            image_ref: String::new(),
            unmounted_volume_paths: vec![],
        })));
    }

    // Declared VOLUME paths — absent/uninspectable image is not an error here.
    let declared = match state.docker.image_declared_volumes(&image).await {
        Ok(paths) => paths,
        Err(_) => {
            return Ok(Json(ApiResponse::ok(VolumeAdviceResponse {
                image_present: false,
                image_ref: image,
                unmounted_volume_paths: vec![],
            })));
        }
    };

    // Covered targets = named volumes (`volumes` table) ∪ `__VOLUME_MOUNTS__` entries.
    let mut covered: Vec<String> = sqlx::query_scalar::<_, String>(
        "SELECT mount_path FROM volumes WHERE service_id = $1",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if let Some(raw) = sqlx::query_scalar::<_, String>(
        "SELECT value_encrypted FROM service_envs WHERE service_id = $1 AND key = '__VOLUME_MOUNTS__'",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    {
        let decrypted =
            shipyard_common::crypto::decrypt_or_passthrough(&state.config.auth.secret_key, &raw);
        if let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&decrypted) {
            for e in entries {
                if let Some(t) = e.get("target").and_then(|v| v.as_str()) {
                    if !t.trim().is_empty() {
                        covered.push(t.to_string());
                    }
                }
            }
        }
    }

    Ok(Json(ApiResponse::ok(VolumeAdviceResponse {
        image_present: true,
        unmounted_volume_paths: unmounted_volume_paths(&declared, &covered),
        image_ref: image,
    })))
}

/// Image-declared VOLUME paths (`declared`) that are not covered by any
/// configured mount target (`covered`). Order follows `declared`.
fn unmounted_volume_paths(declared: &[String], covered: &[String]) -> Vec<String> {
    let covered_norm: std::collections::HashSet<&str> =
        covered.iter().map(|c| normalize_mount_path(c)).collect();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    declared
        .iter()
        .filter_map(|d| {
            let n = normalize_mount_path(d);
            (!n.is_empty() && !covered_norm.contains(n) && seen.insert(n)).then(|| n.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_declared_volume_with_no_mount() {
        assert_eq!(
            unmounted_volume_paths(&v(&["/var/lib/postgresql/data"]), &v(&[])),
            v(&["/var/lib/postgresql/data"]),
        );
    }

    #[test]
    fn trailing_slash_differences_still_match() {
        assert_eq!(
            unmounted_volume_paths(&v(&["/data/"]), &v(&["/data"])),
            Vec::<String>::new(),
        );
        assert_eq!(
            unmounted_volume_paths(&v(&["/data"]), &v(&["/data/"])),
            Vec::<String>::new(),
        );
    }

    #[test]
    fn returns_only_the_uncovered_paths() {
        assert_eq!(
            unmounted_volume_paths(&v(&["/a", "/b", "/c"]), &v(&["/b"])),
            v(&["/a", "/c"]),
        );
    }

    #[test]
    fn empty_declared_is_empty() {
        assert_eq!(unmounted_volume_paths(&v(&[]), &v(&["/x"])), Vec::<String>::new());
    }

    #[test]
    fn deduplicates_repeated_declarations() {
        assert_eq!(
            unmounted_volume_paths(&v(&["/data", "/data/"]), &v(&[])),
            v(&["/data"]),
        );
    }

    // ─── Cloudflare zone matching ────────────────────────────────────────────

    use shipyard_cloudflare::{Zone, ZoneAccount};

    fn zone(id: &str, name: &str) -> Zone {
        Zone {
            id: id.to_string(),
            name: name.to_string(),
            account: ZoneAccount { id: "acct-test".to_string(), name: "Test Account".to_string() },
        }
    }

    #[test]
    fn matches_the_longest_zone_name_that_is_a_suffix_of_the_hostname() {
        let zones = vec![zone("1", "example.com"), zone("2", "staging.example.com")];
        let m = longest_matching_zone("api.staging.example.com", &zones).unwrap();
        assert_eq!(m.id, "2", "the more specific zone must win");
    }

    #[test]
    fn matches_an_exact_hostname_equal_to_the_zone_apex() {
        let zones = vec![zone("1", "example.com")];
        let m = longest_matching_zone("example.com", &zones).unwrap();
        assert_eq!(m.id, "1");
    }

    #[test]
    fn returns_none_when_no_zone_covers_the_hostname() {
        let zones = vec![zone("1", "example.com")];
        assert!(longest_matching_zone("totally-different.org", &zones).is_none());
    }

    #[test]
    fn does_not_match_a_different_domain_that_merely_shares_a_suffix_string() {
        // "notexample.com" ends with "example.com" as a raw string, but is a
        // completely different domain — must not match.
        let zones = vec![zone("1", "example.com")];
        assert!(longest_matching_zone("notexample.com", &zones).is_none());
    }

    #[test]
    fn matching_is_case_insensitive() {
        let zones = vec![zone("1", "Example.com")];
        let m = longest_matching_zone("API.EXAMPLE.COM", &zones).unwrap();
        assert_eq!(m.id, "1");
    }
}
