use axum::{
    extract::{Path, Query, State, WebSocketUpgrade},
    extract::ws::{Message, WebSocket},
    http::StatusCode,
    response::IntoResponse,
    routing::{delete, get, post},
    Json, Router,
};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use shipyard_common::error::AppError;
use shipyard_common::types::{ApiResponse, MqttPayload};
use shipyard_db::models::{Service, ServiceEnv};
use shipyard_mqtt::topics;

use crate::auth::{decode_token, AuthUser};
use crate::error::ApiAppError;
use crate::middleware::rbac;
use crate::AppState;

// ─── RBAC helper ──────────────────────────────────────────────────────────────

/// Verify the authenticated user is a member of the org that owns `project_id`.
async fn check_project_access(
    db: &sqlx::PgPool,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<(), ApiAppError> {
    let org_id: Option<(Uuid,)> = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (org_id,) = org_id.ok_or_else(|| ApiAppError(AppError::NotFound(
        format!("Project '{}' not found", project_id)
    )))?;

    let is_member: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM org_members WHERE org_id = $1 AND user_id = $2",
    )
    .bind(org_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if is_member.is_none() {
        if crate::admin::is_admin_or_superadmin(db, user_id).await {
            return Ok(());
        }
        return Err(ApiAppError(AppError::Forbidden(
            "You are not a member of this organization".to_string(),
        )));
    }
    Ok(())
}

// ─── Request / Response types ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateServiceRequest {
    pub name: String,
    pub slug: String,
    #[serde(rename = "type")]
    pub service_type: String,
    pub image: Option<String>,
    pub git_repo_url: Option<String>,
    #[serde(default = "default_branch")]
    pub git_branch: String,
    /// Port bindings in "hostPort:containerPort" format, e.g. ["5432:5432"]
    #[serde(default)]
    pub ports: Vec<String>,
    /// Number of replicas (default 1)
    #[serde(default = "default_replicas")]
    pub replicas: i32,
    pub cpu_limit: Option<f64>,
    pub memory_limit_mb: Option<i64>,
    pub git_provider_id: Option<Uuid>,
    pub icon: Option<String>,
}

fn default_branch() -> String { "main".to_string() }

fn default_replicas() -> i32 { 1 }

fn double_option<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
pub struct UpdateServiceRequest {
    pub name: Option<String>,
    pub status: Option<String>,
    pub replicas: Option<i32>,
    pub ports: Option<Vec<String>>,
    pub image: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub cpu_limit: Option<Option<f64>>,
    #[serde(default, deserialize_with = "double_option")]
    pub memory_limit_mb: Option<Option<i64>>,
    pub git_branch: Option<String>,
    pub auto_deploy: Option<bool>,
    pub git_deploy_strategy: Option<String>,
    pub git_deploy_branch: Option<Option<String>>,
    pub git_deploy_tag_pattern: Option<Option<String>>,
    pub git_provider_id: Option<Option<Uuid>>,
    pub icon: Option<Option<String>>,
    pub deploy_strategy: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub healthcheck_path: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub healthcheck_port: Option<Option<i32>>,
    pub healthcheck_interval_secs: Option<i32>,
    pub healthcheck_timeout_secs: Option<i32>,
    pub healthcheck_retries: Option<i32>,
    pub healthcheck_start_period_secs: Option<i32>,
    pub stop_grace_period_secs: Option<i32>,
}

fn validate_healthcheck_path(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 256 {
        return Err("healthcheck_path must be at most 256 characters".to_string());
    }
    if !trimmed.starts_with('/') {
        return Err("healthcheck_path must start with '/'".to_string());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._?&=%-".contains(&b))
    {
        return Err(
            "healthcheck_path may only contain letters, numbers, and /._?&=%-".to_string(),
        );
    }
    Ok(Some(trimmed.to_string()))
}

#[derive(Debug, Deserialize)]
pub struct EnvVarRequest {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub is_secret: bool,
}

/// ServiceEnv response that masks secrets.
#[derive(Debug, Serialize)]
pub struct ServiceEnvResponse {
    pub id: Uuid,
    pub service_id: Uuid,
    pub key: String,
    pub value: String,
    pub is_secret: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl ServiceEnvResponse {
    fn from_env(env: ServiceEnv, secret_key: &str) -> Self {
        let value = if env.is_secret {
            "***".to_string()
        } else {
            shipyard_common::crypto::decrypt_or_passthrough(secret_key, &env.value_encrypted)
        };
        Self {
            id: env.id,
            service_id: env.service_id,
            key: env.key,
            value,
            is_secret: env.is_secret,
            created_at: env.created_at,
        }
    }
}

// ─── Router ───────────────────────────────────────────────────────────────────

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/projects/:project_id/services",
            get(list_services).post(create_service),
        )
        .route(
            "/projects/:project_id/services/:service_id",
            get(get_service).put(update_service).delete(delete_service),
        )
        .route(
            "/projects/:project_id/services/:service_id/duplicate",
            axum::routing::post(duplicate_service),
        )
        .route(
            "/projects/:project_id/services/:service_id/env",
            get(list_env).put(bulk_update_env).post(add_env),
        )
        .route(
            "/projects/:project_id/services/:service_id/env/:key",
            delete(delete_env),
        )
        .route(
            "/projects/:project_id/services/:service_id/env/:env_id/reveal",
            get(reveal_env),
        )
        .route(
            "/projects/:project_id/services/:service_id/webhook",
            get(get_webhook),
        )
        .route(
            "/projects/:project_id/services/:service_id/webhook/rotate",
            post(rotate_webhook),
        )
        .route(
            "/projects/:project_id/services/:service_id/webhook/auto-register",
            post(auto_register_webhook),
        )
        .route(
            "/projects/:project_id/services/:service_id/connection",
            get(get_connection_info),
        )
        .route(
            "/projects/:project_id/services/:service_id/replicas",
            get(list_replicas),
        )
        .route(
            "/projects/:project_id/services/:service_id/exec/token",
            post(exec_token),
        )
        .route(
            "/projects/:project_id/services/:service_id/exec",
            get(exec_ws),
        )
}

// ─── SQL helpers ──────────────────────────────────────────────────────────────

const SERVICE_SELECT: &str =
    "SELECT id, project_id, name, slug, type::text AS type, image, git_repo_url, git_branch, \
     auto_deploy, directory_path, ports, status, replicas, cpu_limit, memory_limit_mb, \
     service_parent_id, git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern, \
     git_provider_id, icon, created_at, updated_at, labels, \
     deploy_strategy, healthcheck_path, healthcheck_port, healthcheck_interval_secs, \
     healthcheck_timeout_secs, healthcheck_retries, healthcheck_start_period_secs, \
     stop_grace_period_secs \
     FROM services";

// ─── Handlers ─────────────────────────────────────────────────────────────────

/// GET /projects/:project_id/services
async fn list_services(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Service>>>, ApiAppError> {
    check_project_access(&state.db, auth_user.user_id, project_id).await?;

    let sql = format!("{} WHERE project_id = $1 ORDER BY created_at ASC", SERVICE_SELECT);
    let services = sqlx::query_as::<_, Service>(&sql)
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(services)))
}

/// POST /projects/:project_id/services
async fn create_service(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    Json(body): Json<CreateServiceRequest>,
) -> Result<(StatusCode, Json<ApiResponse<Service>>), ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;

    if body.name.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("name is required".to_string())));
    }
    if body.slug.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("slug is required".to_string())));
    }
    if body.service_type.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("type is required".to_string())));
    }

    // Verify project exists
    let project_exists: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if project_exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Project '{}' not found",
            project_id
        ))));
    }

    // Check max_replicas quota for the owning org.
    let requested = body.replicas.max(1) as i64;
    let org_id: Option<Uuid> = sqlx::query_scalar("SELECT org_id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
        .flatten();
    if let Some(oid) = org_id {
        let max_replicas: Option<i32> = sqlx::query_scalar(
            "SELECT max_replicas FROM org_quota WHERE org_id = $1",
        )
        .bind(oid)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
        if let Some(max) = max_replicas {
            if max != -1 && requested > max as i64 {
                return Err(ApiAppError(AppError::Forbidden(format!(
                    "Plan limit reached: your plan allows {max} replica(s) per service. Upgrade your plan to add more."
                ))));
            }
        }
    }

    let service_id = Uuid::now_v7();
    let directory_path = if let Some(oid) = org_id {
        format!(
            "{}/{}/{}/{}/{}",
            state.config.data_dir, oid, project_id, service_id, body.slug
        )
    } else {
        format!(
            "{}/{}/{}/{}",
            state.config.data_dir, project_id, service_id, body.slug
        )
    };

    let image = body.image.clone().unwrap_or_default();
    let ports = serde_json::to_value(&body.ports).unwrap_or_default();
    let replicas = body.replicas.max(1);
    let service = sqlx::query_as::<_, Service>(
        "INSERT INTO services (id, project_id, name, slug, type, image, git_repo_url, git_branch, auto_deploy, directory_path, ports, status, replicas, cpu_limit, memory_limit_mb, service_parent_id, git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern, git_provider_id, icon, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5::service_type, $6, $7, $8, true, $9, $10, 'stopped', $11, $12, $13, NULL, 'push', NULL, NULL, $14, $15, NOW(), NOW())
         RETURNING id, project_id, name, slug, type::text AS type, image, git_repo_url, git_branch, auto_deploy, directory_path, ports, status, replicas, cpu_limit, memory_limit_mb, service_parent_id, git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern, git_provider_id, icon, created_at, updated_at, deploy_strategy, healthcheck_path, healthcheck_port, healthcheck_interval_secs, healthcheck_timeout_secs, healthcheck_retries, healthcheck_start_period_secs, stop_grace_period_secs",
    )
    .bind(service_id)
    .bind(project_id)
    .bind(&body.name)
    .bind(&body.slug)
    .bind(&body.service_type)
    .bind(&image)
    .bind(&body.git_repo_url)
    .bind(&body.git_branch)
    .bind(&directory_path)
    .bind(&ports)
    .bind(replicas)
    .bind(body.cpu_limit)
    .bind(body.memory_limit_mb)
    .bind(body.git_provider_id)
    .bind(&body.icon)
    .fetch_one(&state.db)
    .await
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("unique") || msg.contains("duplicate") {
            ApiAppError(AppError::Conflict(format!(
                "A service with slug '{}' already exists in this project",
                body.slug
            )))
        } else if msg.contains("invalid input value for enum") {
            ApiAppError(AppError::BadRequest(format!(
                "Invalid service type: '{}'",
                body.service_type
            )))
        } else {
            ApiAppError(AppError::Database(msg))
        }
    })?;

    // Auto-generate a webhook token so the URL is ready immediately.
    let webhook_token = Uuid::now_v7().to_string().replace('-', "");
    upsert_webhook_token(&state.db, &state.config.auth.secret_key, service_id, &webhook_token).await.ok();

    // Ensure database services have a default persistent named volume record
    let default_target = shipyard_engine::default_database_volume_path_with_icon(&image, body.icon.as_deref())
        .or_else(|| if body.service_type == "database" { Some("/data") } else { None });

    if let Some(target) = default_target {
        let vol_name = format!("{}-data", body.slug);
        if let Some(oid) = org_id {
            let host_dir = shipyard_engine::resolve_volume_host_path(
                &state.config.data_dir,
                oid,
                project_id,
                service_id,
                &vol_name,
            );
            if let Err(e) = tokio::fs::create_dir_all(&host_dir).await {
                tracing::error!("Failed to create volume directory {}: {e}", host_dir.display());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = tokio::fs::set_permissions(&host_dir, std::fs::Permissions::from_mode(0o777)).await;
            }
        }
        let _ = state.docker.create_volume(&vol_name, "local").await;
        let _ = sqlx::query(
            "INSERT INTO volumes (service_id, project_id, name, mount_path, driver)
             VALUES ($1, $2, $3, $4, 'local')
             ON CONFLICT DO NOTHING",
        )
        .bind(service_id)
        .bind(project_id)
        .bind(&vol_name)
        .bind(target)
        .execute(&state.db)
        .await;
    }

    // Auto-assign to the org's active node if one exists.
    if let Ok(Some((_, node_id))) = sqlx::query_as::<_, (Uuid, Uuid)>(
        r#"SELECT p.org_id, cn.id
           FROM projects p
           JOIN compute_nodes cn ON cn.org_id = p.org_id
           WHERE p.id = $1
             AND cn.status = 'active'::node_status
           ORDER BY cn.created_at ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        let _ = sqlx::query(
            r#"INSERT INTO service_node_assignments (service_id, node_id, assigned_at)
               VALUES ($1, $2, NOW())
               ON CONFLICT (service_id) DO NOTHING"#,
        )
        .bind(service.id)
        .bind(node_id)
        .execute(&state.db)
        .await;
        tracing::debug!(service_id = %service.id, node_id = %node_id, "auto-assigned new service to active node");
    }

    crate::middleware::audit::write_audit_log(
        &state.db,
        &auth_user,
        "create_service",
        Some("service"),
        Some(service.id),
        None,
        Some(serde_json::json!({ "name": service.name, "project_id": project_id })),
    ).await;

    if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        let topic = topics::topology(org_id, project_id);
        let payload = MqttPayload::new("service.created")
            .with_meta(serde_json::json!({
                "service_id": service.id,
                "service_name": service.name,
                "service_type": service.service_type,
            }));
        state.mqtt.publish_status(&topic, &payload).await.ok();
        shipyard_db::events::emit(
            &state.db,
            shipyard_db::events::Scope::service(org_id, project_id, service.id),
            "service.created",
            serde_json::json!({ "name": service.name, "slug": service.slug, "type": service.service_type }),
        )
        .await;
    }

    Ok((StatusCode::CREATED, Json(ApiResponse::ok(service))))
}

/// GET /projects/:project_id/services/:service_id
async fn get_service(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Service>>, ApiAppError> {
    check_project_access(&state.db, auth_user.user_id, project_id).await?;
    let sql = format!("{} WHERE id = $1 AND project_id = $2", SERVICE_SELECT);
    let service = sqlx::query_as::<_, Service>(&sql)
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id))))?;

    Ok(Json(ApiResponse::ok(service)))
}

/// PUT /projects/:project_id/services/:service_id
async fn update_service(
    auth_user: AuthUser,
    headers: axum::http::HeaderMap,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(body): Json<UpdateServiceRequest>,
) -> Result<Json<ApiResponse<Service>>, ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;

    // Fetch current service first
    let sql = format!("{} WHERE id = $1 AND project_id = $2", SERVICE_SELECT);
    let current = sqlx::query_as::<_, Service>(&sql)
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id))))?;

    let new_replicas   = body.replicas.unwrap_or(current.replicas).max(0);

    // Only enforce quota when the caller is actually increasing replicas.
    if body.replicas.is_some() && new_replicas > current.replicas {
        let org_id: Option<Uuid> = sqlx::query_scalar("SELECT org_id FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
            .flatten();
        if let Some(oid) = org_id {
            let max_replicas: Option<i32> = sqlx::query_scalar(
                "SELECT max_replicas FROM org_quota WHERE org_id = $1",
            )
            .bind(oid)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
            if let Some(max) = max_replicas {
                if max != -1 && new_replicas as i64 > max as i64 {
                    return Err(ApiAppError(AppError::Forbidden(format!(
                        "Plan limit reached: your plan allows {max} replica(s) per service. Upgrade your plan to add more."
                    ))));
                }
            }
        }
    }

    if let Some(Some(cpu)) = body.cpu_limit {
        if !cpu.is_finite() || cpu <= 0.0 {
            return Err(ApiAppError(AppError::Validation(
                "cpu_limit must be greater than 0".to_string(),
            )));
        }
    }
    if let Some(Some(mem)) = body.memory_limit_mb {
        if mem <= 0 {
            return Err(ApiAppError(AppError::Validation(
                "memory_limit_mb must be greater than 0".to_string(),
            )));
        }
    }

    let prev_cpu       = current.cpu_limit;
    let prev_mem       = current.memory_limit_mb;
    let prev_svc_type  = current.service_type.clone();
    let new_name       = body.name.unwrap_or(current.name);
    let new_status     = body.status.unwrap_or(current.status);
    let new_ports      = body.ports.map(|p| serde_json::to_value(p).unwrap_or(current.ports.clone())).unwrap_or(current.ports);
    let new_image      = body.image.clone().unwrap_or(current.image);
    let new_cpu        = match body.cpu_limit {
        Some(val) => val,
        None => prev_cpu,
    };
    let new_mem        = match body.memory_limit_mb {
        Some(val) => val,
        None => prev_mem,
    };
    let new_git_branch = body.git_branch.unwrap_or(current.git_branch);
    let new_auto_deploy = body.auto_deploy.unwrap_or(current.auto_deploy);
    let new_git_strategy = body.git_deploy_strategy.unwrap_or(current.git_deploy_strategy);
    let new_git_deploy_branch = match body.git_deploy_branch {
        Some(val) => val,
        None => current.git_deploy_branch,
    };
    let new_git_deploy_tag_pattern = match body.git_deploy_tag_pattern {
        Some(val) => val,
        None => current.git_deploy_tag_pattern,
    };
    let new_git_provider_id = match body.git_provider_id {
        Some(val) => val,
        None => current.git_provider_id,
    };
    let new_icon = match body.icon {
        Some(val) => val,
        None => current.icon,
    };

    let new_deploy_strategy = match body.deploy_strategy.as_deref() {
        Some(s) if matches!(s, "auto" | "start_first" | "stop_first") => s.to_string(),
        Some(_) => {
            return Err(ApiAppError(AppError::Validation(
                "deploy_strategy must be one of 'auto', 'start_first', or 'stop_first'".to_string(),
            )));
        }
        None => current.deploy_strategy,
    };
    let new_healthcheck_path = match body.healthcheck_path {
        Some(Some(raw)) => validate_healthcheck_path(&raw)
            .map_err(|msg| ApiAppError(AppError::Validation(msg)))?,
        Some(None) => None,
        None => current.healthcheck_path,
    };
    let new_healthcheck_port = match body.healthcheck_port {
        Some(Some(p)) if (1..=65535).contains(&p) => Some(p),
        Some(Some(_)) => {
            return Err(ApiAppError(AppError::Validation(
                "healthcheck_port must be between 1 and 65535".to_string(),
            )));
        }
        Some(None) => None,
        None => current.healthcheck_port,
    };
    let new_healthcheck_interval_secs = match body.healthcheck_interval_secs {
        Some(v) if (2..=60).contains(&v) => v,
        Some(_) => {
            return Err(ApiAppError(AppError::Validation(
                "healthcheck_interval_secs must be between 2 and 60".to_string(),
            )));
        }
        None => current.healthcheck_interval_secs,
    };
    let new_healthcheck_timeout_secs = match body.healthcheck_timeout_secs {
        Some(v) if (1..=30).contains(&v) => v,
        Some(_) => {
            return Err(ApiAppError(AppError::Validation(
                "healthcheck_timeout_secs must be between 1 and 30".to_string(),
            )));
        }
        None => current.healthcheck_timeout_secs,
    };
    let new_healthcheck_retries = match body.healthcheck_retries {
        Some(v) if (1..=30).contains(&v) => v,
        Some(_) => {
            return Err(ApiAppError(AppError::Validation(
                "healthcheck_retries must be between 1 and 30".to_string(),
            )));
        }
        None => current.healthcheck_retries,
    };
    let new_healthcheck_start_period_secs = match body.healthcheck_start_period_secs {
        Some(v) if (0..=300).contains(&v) => v,
        Some(_) => {
            return Err(ApiAppError(AppError::Validation(
                "healthcheck_start_period_secs must be between 0 and 300".to_string(),
            )));
        }
        None => current.healthcheck_start_period_secs,
    };
    let new_stop_grace_period_secs = match body.stop_grace_period_secs {
        Some(v) if (1..=300).contains(&v) => v,
        Some(_) => {
            return Err(ApiAppError(AppError::Validation(
                "stop_grace_period_secs must be between 1 and 300".to_string(),
            )));
        }
        None => current.stop_grace_period_secs,
    };

    let service = sqlx::query_as::<_, Service>(
        "UPDATE services
         SET name = $1, status = $2, replicas = $3, ports = $4, image = $5,
             cpu_limit = $6, memory_limit_mb = $7, git_branch = $8, auto_deploy = $9,
             git_deploy_strategy = $10, git_deploy_branch = $11, git_deploy_tag_pattern = $12,
             git_provider_id = $13, icon = $14,
             deploy_strategy = $15, healthcheck_path = $16, healthcheck_port = $17,
             healthcheck_interval_secs = $18, healthcheck_timeout_secs = $19,
             healthcheck_retries = $20, healthcheck_start_period_secs = $21,
             stop_grace_period_secs = $22,
             updated_at = NOW()
         WHERE id = $23 AND project_id = $24
         RETURNING id, project_id, name, slug, type::text AS type, image, git_repo_url, git_branch, auto_deploy, directory_path, ports, status, replicas, cpu_limit, memory_limit_mb, service_parent_id, git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern, git_provider_id, icon, created_at, updated_at, deploy_strategy, healthcheck_path, healthcheck_port, healthcheck_interval_secs, healthcheck_timeout_secs, healthcheck_retries, healthcheck_start_period_secs, stop_grace_period_secs",
    )
    .bind(&new_name)
    .bind(&new_status)
    .bind(new_replicas)
    .bind(&new_ports)
    .bind(&new_image)
    .bind(new_cpu)
    .bind(new_mem)
    .bind(&new_git_branch)
    .bind(new_auto_deploy)
    .bind(&new_git_strategy)
    .bind(&new_git_deploy_branch)
    .bind(&new_git_deploy_tag_pattern)
    .bind(new_git_provider_id)
    .bind(&new_icon)
    .bind(&new_deploy_strategy)
    .bind(&new_healthcheck_path)
    .bind(new_healthcheck_port)
    .bind(new_healthcheck_interval_secs)
    .bind(new_healthcheck_timeout_secs)
    .bind(new_healthcheck_retries)
    .bind(new_healthcheck_start_period_secs)
    .bind(new_stop_grace_period_secs)
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id))))?;

    if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        let topic = topics::topology(org_id, project_id);
        let payload = MqttPayload::new("service.updated")
            .with_meta(serde_json::json!({
                "service_id": service.id,
                "service_name": service.name,
            }));
        state.mqtt.publish_status(&topic, &payload).await.ok();
    }

    // Sync tag to service_artifact_sources and service_envs if image was updated
    if let Some(ref img) = body.image {
        let trimmed = img.trim();
        if let Some(pos) = trimmed.rfind(':') {
            let tag_part = &trimmed[pos + 1..];
            if !tag_part.is_empty() {
                let _ = sqlx::query(
                    "UPDATE service_artifact_sources SET tag = $1, updated_at = NOW() WHERE service_id = $2",
                )
                .bind(tag_part)
                .bind(service_id)
                .execute(&state.db)
                .await;
            }
        }
        let _ = sqlx::query(
            "UPDATE service_envs SET value_encrypted = $1 WHERE service_id = $2 AND key = '__IMAGE__'",
        )
        .bind(trimmed)
        .bind(service_id)
        .execute(&state.db)
        .await;
    }

    // Best-effort sync of resource limits to a live Swarm service when limits changed
    // without an image change (which will typically be followed by a full redeploy).
    if (new_cpu != prev_cpu || new_mem != prev_mem)
        && body.image.is_none()
        && !matches!(prev_svc_type.as_str(), "docker_compose" | "static")
    {
        if let Err(e) = crate::shorthand::apply_current_resources(&state, service_id).await {
            tracing::warn!(%service_id, "Failed to sync updated resource limits to Swarm: {e:?}");
        }
    }

    // Auto-register webhook when auto_deploy is switched on and a git provider is configured.
    let auto_deploy_just_enabled = !current.auto_deploy && service.auto_deploy;
    let has_git_setup = service.git_repo_url.as_deref().map(|u| !u.is_empty()).unwrap_or(false)
        && service.git_provider_id.is_some();
    if auto_deploy_just_enabled && has_git_setup {
        let bg_state = state.clone();
        let bg_headers = headers.clone();
        tokio::spawn(async move {
            match perform_webhook_registration(
                &bg_state.db,
                &bg_state.config,
                &bg_state.http_client,
                &bg_headers,
                service_id,
                project_id,
            ).await {
                Ok(msg) => tracing::info!(service_id = %service_id, "{}", msg),
                Err(e) => tracing::warn!(service_id = %service_id, "auto webhook registration failed: {}", e.0),
            }
        });
    }

    Ok(Json(ApiResponse::ok(service)))
}

/// Stop and remove everything a service runs and stores on disk: Swarm
/// service or compose stack (and its child services), static site files,
/// sandbox container, build directory. Does not delete the service row,
/// volumes, domains or DNS records. Used by service delete and project
/// teardown.
pub(crate) async fn teardown_service_runtime(
    state: &AppState,
    project_id: Uuid,
    service_id: Uuid,
    svc_type: &str,
    service_slug: &str,
    directory_path: &str,
) -> Result<(), ApiAppError> {
    if svc_type == "docker_compose" {
        // --- Run `docker compose down` to stop containers and remove compose networks ---
        // Find compose file (best effort — if directory doesn't exist, skip).
        let compose_candidates = [
            format!("{directory_path}/docker-compose.yml"),
            format!("{directory_path}/docker-compose.yaml"),
            format!("{directory_path}/compose.yml"),
            format!("{directory_path}/compose.yaml"),
            // also check .shipyard-compose.yml written by the preprocessor
            format!("{directory_path}/.shipyard-compose.yml"),
        ];
        let compose_file = compose_candidates.iter().find(|p| std::path::Path::new(p).exists());
        if let Some(cf) = compose_file {
            match tokio::process::Command::new("docker")
                .args(["compose", "-f", cf, "down", "--remove-orphans"])
                .current_dir(&directory_path)
                .output()
                .await
            {
                Ok(out) if out.status.success() => {
                    tracing::info!(%service_id, "docker compose down succeeded");
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    tracing::warn!(%service_id, "docker compose down: {stderr}");
                }
                Err(e) => tracing::warn!(%service_id, "docker compose down spawn failed: {e}"),
            }
        }

        // --- Collect child service IDs for Swarm + Traefik cleanup ---
        let children: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, slug FROM services WHERE service_parent_id = $1",
        )
        .bind(service_id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        for (child_id, child_slug) in &children {
            // Swarm remove (best-effort; compose services are usually standalone)
            let name = format!("{}-{}", state.config.docker.label_prefix, child_id);
            if let Err(e) = state.docker.remove_service(&name).await {
                tracing::debug!(%child_id, "child swarm remove: {e}");
            }
            // Traefik dynamic config (best-effort)
            if let Some(dir) = state.config.traefik.dynamic_config_dir.as_deref() {
                let path = std::path::Path::new(dir).join(format!("{child_slug}.yml"));
                let _ = tokio::fs::remove_file(&path).await;
            }
        }

        // --- Delete all child services (CASCADE handles their containers/envs/etc.) ---
        sqlx::query("DELETE FROM services WHERE service_parent_id = $1")
            .bind(service_id)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        // --- Delete networks that no longer belong to any service in this project ---
        sqlx::query(
            "DELETE FROM networks
             WHERE project_id = $1
               AND id NOT IN (SELECT network_id FROM service_networks sn
                              JOIN networks n2 ON n2.id = sn.network_id
                              WHERE n2.project_id = $1)",
        )
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        tracing::info!(%service_id, "compose stack children + orphan networks deleted");

        // Remove compose directory (uploaded compose files, cloned git repo, etc.)
        if !directory_path.is_empty() {
            match tokio::fs::remove_dir_all(&directory_path).await {
                Ok(()) => tracing::info!(%service_id, "Removed compose dir: {directory_path}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(%service_id, "Could not remove compose dir: {e}"),
            }
        }
    } else if svc_type == "static" {
        // Static site: remove served files + nginx conf, then reload nginx.
        // Domains and service_networks are handled by ON DELETE CASCADE in the DB.
        let sites_base = state.config.static_server.sites_dir
            .as_deref()
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{}/static", state.config.data_dir));

        // Remove versioned site directory (all deploy versions + current symlink)
        let site_dir = format!("{sites_base}/{service_id}");
        match tokio::fs::remove_dir_all(&site_dir).await {
            Ok(()) => tracing::info!(%service_id, "Removed static site dir: {site_dir}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(%service_id, "Could not remove static site dir: {e}"),
        }

        // Remove nginx site conf
        let conf_path = format!("{sites_base}/conf.d/{service_slug}.conf");
        match tokio::fs::remove_file(&conf_path).await {
            Ok(()) => tracing::info!(%service_id, "Removed nginx conf: {conf_path}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(%service_id, "Could not remove nginx conf: {e}"),
        }

        // Remove uploaded zip artifacts
        let uploads_dir = format!("{sites_base}/uploads/{service_id}");
        match tokio::fs::remove_dir_all(&uploads_dir).await {
            Ok(()) => tracing::info!(%service_id, "Removed static uploads dir: {uploads_dir}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(%service_id, "Could not remove static uploads dir: {e}"),
        }

        // Remove service data directory (deploy metadata, etc.)
        if !directory_path.is_empty() {
            match tokio::fs::remove_dir_all(&directory_path).await {
                Ok(()) => tracing::info!(%service_id, "Removed static service dir: {directory_path}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(%service_id, "Could not remove static service dir: {e}"),
            }
        }

        // Reload nginx inside the container so the server block is gone (best-effort)
        let _ = tokio::process::Command::new("docker")
            .args(["exec", "shipyard-nginx-static", "nginx", "-s", "reload"])
            .output()
            .await;
    } else if svc_type == "sandbox_app" {
        // Sandbox apps run as a plain container (not a Swarm service), so the
        // catch-all branch below would be a no-op for them — they need their
        // own teardown: container, dedicated volume, preview domain (with
        // Cloudflare DNS cleanup), and Traefik route file.
        crate::sandbox_runtime::manager::teardown_sandbox(state, service_id).await;
    } else {
        // Non-compose, non-static: remove Docker Swarm service
        let docker_svc_name = format!("{}-{}", state.config.docker.label_prefix, service_id);
        match state.docker.remove_service(&docker_svc_name).await {
            Ok(()) => tracing::info!(%service_id, "Docker swarm service removed"),
            Err(e) => tracing::warn!(%service_id, "Docker remove_service: {e}"),
        }

        // Remove service data directory (source code, build artefacts, etc.)
        if !directory_path.is_empty() {
            match tokio::fs::remove_dir_all(&directory_path).await {
                Ok(()) => tracing::info!(%service_id, "Removed service dir: {directory_path}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(%service_id, "Could not remove service dir: {e}"),
            }
        }

        // Remove all service volume directories on host: <data_dir>/<org_id>/<project_id>/<service_id>-*
        if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
            "SELECT org_id FROM projects WHERE id = $1",
        )
        .bind(project_id)
        .fetch_optional(&state.db)
        .await
        {
            shipyard_engine::remove_service_volume_dirs(&state.config.data_dir, org_id, project_id, service_id).await;
        }

        // Best-effort cleanup of any Docker volumes recorded in DB for this service
        if let Ok(vol_names) = sqlx::query_scalar::<_, String>(
            "SELECT name FROM volumes WHERE service_id = $1",
        )
        .bind(service_id)
        .fetch_all(&state.db)
        .await
        {
            for vol_name in vol_names {
                let _ = state.docker.remove_volume(&vol_name).await;
            }
        }
    }

    Ok(())
}

/// DELETE /projects/:project_id/services/:service_id
async fn delete_service(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:delete").await.map_err(ApiAppError)?;

    // Fetch service info before deleting.
    let svc_info: Option<(String, String, String)> = sqlx::query_as(
        "SELECT type::text, slug, COALESCE(directory_path, '') FROM services WHERE id = $1 AND project_id = $2",
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (svc_type, service_slug, directory_path) = svc_info
        .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id))))?;

    teardown_service_runtime(&state, project_id, service_id, &svc_type, &service_slug, &directory_path).await?;

    let rows_affected = sqlx::query(
        "DELETE FROM services WHERE id = $1 AND project_id = $2",
    )
    .bind(service_id)
    .bind(project_id)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .rows_affected();

    if rows_affected == 0 {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Service '{}' not found",
            service_id
        ))));
    }

    crate::middleware::audit::write_audit_log(
        &state.db,
        &auth_user,
        "delete_service",
        Some("service"),
        Some(service_id),
        None,
        Some(serde_json::json!({ "project_id": project_id })),
    ).await;

    // Remove Traefik dynamic config for this (root) service (best-effort).
    if let Some(dir) = state.config.traefik.dynamic_config_dir.as_deref() {
        let path = std::path::Path::new(dir).join(format!("{service_slug}.yml"));
        match tokio::fs::remove_file(&path).await {
            Ok(()) => tracing::info!(%service_id, "Removed Traefik dynamic config: {path:?}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(%service_id, "Could not remove Traefik dynamic config: {e}"),
        }
    }

    // Publish MQTT topology event so connected clients refresh their topology view.
    if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        let topic = shipyard_mqtt::topics::topology(org_id, project_id);
        let payload = MqttPayload::new("service.deleted")
            .with_meta(serde_json::json!({ "service_id": service_id }));
        state.mqtt.publish_status(&topic, &payload).await.ok();
        // The service row is gone; record the event at project scope with the id in data.
        shipyard_db::events::emit(
            &state.db,
            shipyard_db::events::Scope::project(org_id, project_id),
            "service.deleted",
            serde_json::json!({ "service_id": service_id, "slug": service_slug }),
        )
        .await;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Service deleted successfully"
    }))))
}

// ─── Env Var Handlers ─────────────────────────────────────────────────────────

/// GET /projects/:project_id/services/:service_id/env
async fn list_env(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ServiceEnvResponse>>>, ApiAppError> {
    check_project_access(&state.db, auth_user.user_id, project_id).await?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let envs = sqlx::query_as::<_, ServiceEnv>(
        "SELECT id, service_id, key, value_encrypted, is_secret, created_at
         FROM service_envs
         WHERE service_id = $1
         ORDER BY key ASC",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let key = &state.config.auth.secret_key;
    let response: Vec<ServiceEnvResponse> = envs.into_iter().map(|e| ServiceEnvResponse::from_env(e, key)).collect();
    Ok(Json(ApiResponse::ok(response)))
}

/// PUT /projects/:project_id/services/:service_id/env — bulk replace all env vars
async fn bulk_update_env(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(body): Json<Vec<EnvVarRequest>>,
) -> Result<Json<ApiResponse<Vec<ServiceEnvResponse>>>, ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let secret_key = state.config.auth.secret_key.clone();

    // Validate all keys up-front before touching the DB.
    for item in &body {
        if item.key.is_empty() {
            return Err(ApiAppError(AppError::BadRequest("env var key cannot be empty".to_string())));
        }
    }

    // Delete + re-insert inside a single transaction so the service never ends
    // up with zero env vars if an insert fails mid-way.
    let mut tx = state.db.begin().await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    sqlx::query("DELETE FROM service_envs WHERE service_id = $1")
        .bind(service_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let mut results: Vec<ServiceEnvResponse> = Vec::new();

    for item in &body {
        let encrypted = shipyard_common::crypto::encrypt_or_passthrough(&secret_key, &item.value);

        let env = sqlx::query_as::<_, ServiceEnv>(
            "INSERT INTO service_envs (id, service_id, key, value_encrypted, is_secret, created_at)
             VALUES ($1, $2, $3, $4, $5, NOW())
             RETURNING id, service_id, key, value_encrypted, is_secret, created_at",
        )
        .bind(Uuid::now_v7())
        .bind(service_id)
        .bind(&item.key)
        .bind(&encrypted)
        .bind(item.is_secret)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        results.push(ServiceEnvResponse::from_env(env, &secret_key));
    }

    tx.commit().await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    detect_and_store_platform_refs(&state.db, service_id, project_id, &state.config.auth.secret_key).await;

    if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        shipyard_db::events::emit(
            &state.db,
            shipyard_db::events::Scope::service(org_id, project_id, service_id),
            "service.env_changed",
            serde_json::json!({}),
        )
        .await;
        let topic = topics::topology(org_id, project_id);
        state.mqtt.publish_status(&topic, &MqttPayload::new("service.env.changed")
            .with_meta(serde_json::json!({ "service_id": service_id }))).await.ok();
        state.mqtt.publish_status(&topic, &MqttPayload::new("topology.changed")
            .with_meta(serde_json::json!({ "reason": "env_ref" }))).await.ok();
    }

    Ok(Json(ApiResponse::ok(results)))
}

/// POST /projects/:project_id/services/:service_id/env — add single env var
async fn add_env(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(body): Json<EnvVarRequest>,
) -> Result<(StatusCode, Json<ApiResponse<ServiceEnvResponse>>), ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;

    if body.key.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("key is required".to_string())));
    }

    verify_service_project(&state.db, service_id, project_id).await?;

    let secret_key = &state.config.auth.secret_key;
    let encrypted = shipyard_common::crypto::encrypt_or_passthrough(secret_key, &body.value);

    let env = sqlx::query_as::<_, ServiceEnv>(
        "INSERT INTO service_envs (id, service_id, key, value_encrypted, is_secret, created_at)
         VALUES ($1, $2, $3, $4, $5, NOW())
         ON CONFLICT (service_id, key) DO UPDATE
           SET value_encrypted = EXCLUDED.value_encrypted,
               is_secret = EXCLUDED.is_secret
         RETURNING id, service_id, key, value_encrypted, is_secret, created_at",
    )
    .bind(Uuid::now_v7())
    .bind(service_id)
    .bind(&body.key)
    .bind(&encrypted)
    .bind(body.is_secret)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    detect_and_store_platform_refs(&state.db, service_id, project_id, &state.config.auth.secret_key).await;

    if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        shipyard_db::events::emit(
            &state.db,
            shipyard_db::events::Scope::service(org_id, project_id, service_id),
            "service.env_changed",
            serde_json::json!({}),
        )
        .await;
        let topic = topics::topology(org_id, project_id);
        state.mqtt.publish_status(&topic, &MqttPayload::new("service.env.changed")
            .with_meta(serde_json::json!({ "service_id": service_id }))).await.ok();
        state.mqtt.publish_status(&topic, &MqttPayload::new("topology.changed")
            .with_meta(serde_json::json!({ "reason": "env_ref" }))).await.ok();
    }

    Ok((StatusCode::CREATED, Json(ApiResponse::ok(ServiceEnvResponse::from_env(env, secret_key)))))
}

/// DELETE /projects/:project_id/services/:service_id/env/:key
async fn delete_env(
    auth_user: AuthUser,
    Path((project_id, service_id, key)): Path<(Uuid, Uuid, String)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let rows_affected = sqlx::query(
        "DELETE FROM service_envs WHERE service_id = $1 AND key = $2",
    )
    .bind(service_id)
    .bind(&key)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .rows_affected();

    if rows_affected == 0 {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Env var '{}' not found for service '{}'",
            key, service_id
        ))));
    }

    detect_and_store_platform_refs(&state.db, service_id, project_id, &state.config.auth.secret_key).await;

    if let Ok(Some((org_id,))) = sqlx::query_as::<_, (Uuid,)>(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    {
        shipyard_db::events::emit(
            &state.db,
            shipyard_db::events::Scope::service(org_id, project_id, service_id),
            "service.env_changed",
            serde_json::json!({}),
        )
        .await;
        let topic = topics::topology(org_id, project_id);
        state.mqtt.publish_status(&topic, &MqttPayload::new("service.env.changed")
            .with_meta(serde_json::json!({ "service_id": service_id }))).await.ok();
        state.mqtt.publish_status(&topic, &MqttPayload::new("topology.changed")
            .with_meta(serde_json::json!({ "reason": "env_ref" }))).await.ok();
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Env var deleted successfully"
    }))))
}

/// GET /projects/:project_id/services/:service_id/env/:env_id/reveal
/// Returns the decrypted value for a single secret env var.
async fn reveal_env(
    auth_user: AuthUser,
    Path((project_id, service_id, env_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let row: Option<(String, bool)> = sqlx::query_as::<_, (String, bool)>(
        "SELECT value_encrypted, is_secret FROM service_envs WHERE id = $1 AND service_id = $2",
    )
    .bind(env_id)
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (encrypted, is_secret) = row.ok_or_else(|| ApiAppError(AppError::NotFound(format!("Env var {env_id} not found"))))?;
    let value = shipyard_common::crypto::decrypt_or_passthrough(&state.config.auth.secret_key, &encrypted);
    let _ = is_secret; // always decrypt regardless

    Ok(Json(ApiResponse::ok(serde_json::json!({ "value": value }))))
}

// ─── Internal helpers ─────────────────────────────────────────────────────────

async fn verify_service_project(
    db: &sqlx::PgPool,
    service_id: Uuid,
    project_id: Uuid,
) -> Result<(), ApiAppError> {
    let exists: Option<(bool,)> = sqlx::query_as::<_, (bool,)>(
        "SELECT TRUE FROM services WHERE id = $1 AND project_id = $2",
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if exists.is_none() {
        return Err(ApiAppError(AppError::NotFound(format!(
            "Service '{}' not found in project '{}'",
            service_id, project_id
        ))));
    }
    Ok(())
}

// ─── Platform-ref detection ───────────────────────────────────────────────────

/// Extract the `{slug}` part from every `platform-{slug}` token in `value`.
/// Requires that the `p` of `platform-` is either at start-of-string or
/// preceded by a non-alphanumeric, non-hyphen character so we don't match
/// inside longer tokens like `no-platform-x`.
fn extract_platform_slugs(value: &str) -> Vec<String> {
    let prefix = "platform-";
    let mut slugs: Vec<String> = Vec::new();
    let mut search_from = 0;

    while search_from < value.len() {
        let Some(rel) = value[search_from..].find(prefix) else { break };
        let abs = search_from + rel;
        let prev_ok = abs == 0 || {
            let b = value.as_bytes()[abs - 1];
            !b.is_ascii_alphanumeric() && b != b'-'
        };
        let slug_start = abs + prefix.len();
        if prev_ok && slug_start < value.len() {
            let rest = &value[slug_start..];
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .unwrap_or(rest.len());
            if end > 0 && rest.as_bytes().first().map(|b| b.is_ascii_alphanumeric()).unwrap_or(false) {
                slugs.push(rest[..end].to_lowercase());
            }
        }
        search_from = abs + prefix.len();
    }

    slugs.sort();
    slugs.dedup();
    slugs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_single_platform_slug() {
        assert_eq!(
            extract_platform_slugs("DATABASE_URL=postgres://platform-postgres:5432/db"),
            vec!["postgres".to_string()]
        );
    }

    #[test]
    fn extracts_and_sorts_multiple_unique_slugs() {
        let value = "platform-redis and platform-postgres and platform-redis again";
        assert_eq!(
            extract_platform_slugs(value),
            vec!["postgres".to_string(), "redis".to_string()]
        );
    }

    #[test]
    fn ignores_platform_prefix_inside_larger_word() {
        // "not-a-platform-postgres" — prev char before "platform-" is '-', which is
        // explicitly excluded from prev_ok, so this should NOT match.
        assert_eq!(extract_platform_slugs("not-a-platform-postgres"), Vec::<String>::new());
    }

    #[test]
    fn no_match_returns_empty_vec() {
        assert_eq!(extract_platform_slugs("no references here"), Vec::<String>::new());
    }

    #[test]
    fn stops_slug_at_first_non_alphanumeric_non_dash_char() {
        assert_eq!(
            extract_platform_slugs("platform-my-db:5432/name"),
            vec!["my-db".to_string()]
        );
    }

    #[test]
    fn lowercases_extracted_slug() {
        assert_eq!(extract_platform_slugs("platform-MyDB"), vec!["mydb".to_string()]);
    }
}

/// Re-scan ALL envs for this service, resolve `platform-{slug}` references
/// to services / networks / volumes in the same org, and rewrite `service_env_refs`.
pub(crate) async fn detect_and_store_platform_refs(db: &sqlx::PgPool, service_id: Uuid, project_id: Uuid, secret_key: &str) {
    if let Err(e) = do_detect_platform_refs(db, service_id, project_id, secret_key).await {
        tracing::error!(%service_id, "platform ref detection failed: {e}");
    }
}

async fn do_detect_platform_refs(db: &sqlx::PgPool, service_id: Uuid, project_id: Uuid, secret_key: &str) -> Result<(), sqlx::Error> {
    let (org_id,): (Uuid,) = sqlx::query_as(
        "SELECT org_id FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_one(db)
    .await?;

    tracing::debug!(%service_id, %org_id, "scanning envs for platform refs");

    // ALL env values for this service (including secrets — pattern refs are logical, not data)
    let envs: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value_encrypted FROM service_envs WHERE service_id = $1",
    )
    .bind(service_id)
    .fetch_all(db)
    .await?;

    // Collect unique (env_key, slug) pairs — decrypt each value first
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, value_encrypted) in &envs {
        let value = shipyard_common::crypto::decrypt_or_passthrough(secret_key, value_encrypted);
        for slug in extract_platform_slugs(&value) {
            if !pairs.iter().any(|(_, s)| s == &slug) {
                tracing::info!(%service_id, key, %slug, "found platform ref");
                pairs.push((key.clone(), slug));
            }
        }
    }

        if pairs.is_empty() {
            tracing::debug!(%service_id, "no platform refs found in envs");
        }

        // Resolve each slug → resource (service > network > volume)
        let mut resolved: Vec<(String, String, String, Uuid, Uuid)> = Vec::new();

        for (env_key, slug) in &pairs {
            tracing::info!(%service_id, %slug, "resolving platform ref");
            let ref_val = format!("platform-{slug}");

            if let Some((rid, rpid)) = sqlx::query_as::<_, (Uuid, Uuid)>(
                "SELECT s.id, s.project_id FROM services s
                 JOIN projects p ON p.id = s.project_id
                 WHERE p.org_id = $1
                   AND (LOWER(s.slug) = $2 OR s.id::text = $2)
                 LIMIT 1",
            )
            .bind(org_id).bind(slug.as_str())
            .fetch_optional(db).await? {
                tracing::info!(%service_id, %slug, %rid, "resolved as service");
                resolved.push((env_key.clone(), ref_val, "service".into(), rid, rpid));
                continue;
            }
            tracing::debug!(%service_id, %slug, "not a service, trying network");

            if let Some((rid, rpid)) = sqlx::query_as::<_, (Uuid, Uuid)>(
                "SELECT n.id, n.project_id FROM networks n
                 JOIN projects p ON p.id = n.project_id
                 WHERE p.org_id = $1
                   AND (LOWER(REPLACE(n.name, ' ', '-')) = $2 OR n.id::text = $2)
                 LIMIT 1",
            )
            .bind(org_id).bind(slug.as_str())
            .fetch_optional(db).await? {
                tracing::info!(%service_id, %slug, %rid, "resolved as network");
                resolved.push((env_key.clone(), ref_val, "network".into(), rid, rpid));
                continue;
            }
            tracing::debug!(%service_id, %slug, "not a network, trying volume");

            if let Some((rid, rpid)) = sqlx::query_as::<_, (Uuid, Uuid)>(
                "SELECT v.id, COALESCE(v.project_id, s.project_id) AS project_id
                 FROM volumes v
                 LEFT JOIN services s ON s.id = v.service_id
                 JOIN projects p ON p.id = COALESCE(v.project_id, s.project_id)
                 WHERE p.org_id = $1
                   AND (LOWER(REPLACE(v.name, ' ', '-')) = $2 OR v.id::text = $2)
                 LIMIT 1",
            )
            .bind(org_id).bind(slug.as_str())
            .fetch_optional(db).await? {
                tracing::info!(%service_id, %slug, %rid, "resolved as volume");
                resolved.push((env_key.clone(), ref_val, "volume".into(), rid, rpid));
            } else {
                tracing::warn!(%service_id, %slug, %org_id, "platform ref slug not found in org");
            }
        }

        // Rewrite refs for this service
        sqlx::query("DELETE FROM service_env_refs WHERE service_id = $1")
            .bind(service_id)
            .execute(db)
            .await?;

        tracing::info!(%service_id, count = resolved.len(), "storing platform refs");

        for (env_key, ref_value, rtype, rid, rpid) in resolved {
            tracing::info!(%service_id, %ref_value, %rtype, %rid, "inserting env ref");
            sqlx::query(
                "INSERT INTO service_env_refs
                 (id, service_id, env_key, ref_value, resource_type, resource_id, resource_project_id, created_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, NOW())
                 ON CONFLICT (service_id, ref_value) DO UPDATE
                     SET env_key = EXCLUDED.env_key,
                         resource_type = EXCLUDED.resource_type,
                         resource_id = EXCLUDED.resource_id,
                         resource_project_id = EXCLUDED.resource_project_id",
            )
            .bind(Uuid::now_v7())
            .bind(service_id)
            .bind(&env_key)
            .bind(&ref_value)
            .bind(&rtype)
            .bind(rid)
            .bind(rpid)
            .execute(db)
            .await?;
        }

        Ok(())
}

// ─── Webhook token helpers ────────────────────────────────────────────────────

async fn upsert_webhook_token(
    db: &sqlx::PgPool,
    secret_key: &str,
    service_id: Uuid,
    token: &str,
) -> Result<(), ApiAppError> {
    let encrypted = shipyard_common::crypto::encrypt_or_passthrough(secret_key, token);
    sqlx::query(
        "INSERT INTO service_envs (id, service_id, key, value_encrypted, is_secret, created_at)
         VALUES ($1, $2, '__WEBHOOK_TOKEN__', $3, TRUE, NOW())
         ON CONFLICT (service_id, key) DO UPDATE
           SET value_encrypted = EXCLUDED.value_encrypted",
    )
    .bind(Uuid::now_v7())
    .bind(service_id)
    .bind(&encrypted)
    .execute(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    Ok(())
}

async fn read_webhook_token(
    db: &sqlx::PgPool,
    secret_key: &str,
    service_id: Uuid,
) -> Result<String, ApiAppError> {
    let row = sqlx::query_as::<_, (String,)>(
        "SELECT value_encrypted FROM service_envs
         WHERE service_id = $1 AND key = '__WEBHOOK_TOKEN__'
         LIMIT 1",
    )
    .bind(service_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let stored = row.map(|(v,)| v).ok_or_else(|| {
        ApiAppError(AppError::NotFound(
            "No webhook token found for this service".to_string(),
        ))
    })?;
    Ok(shipyard_common::crypto::decrypt_or_passthrough(secret_key, &stored))
}

// ─── Webhook handlers ─────────────────────────────────────────────────────────

/// GET /projects/:project_id/services/:service_id/webhook
///
/// Returns the current (decrypted) webhook token so the frontend can build the URL.
async fn get_webhook(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    check_project_access(&state.db, auth_user.user_id, project_id).await?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let token = read_webhook_token(&state.db, &state.config.auth.secret_key, service_id).await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "token": token,
        "service_id": service_id,
    }))))
}

/// POST /projects/:project_id/services/:service_id/webhook/rotate
///
/// Generates a fresh token, replaces the old one, and returns the new value.
async fn rotate_webhook(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    rbac::require_project_permission(
        &state.db, auth_user.user_id, project_id, "service:write",
    ).await.map_err(ApiAppError)?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let token = Uuid::now_v7().to_string().replace('-', "");
    upsert_webhook_token(&state.db, &state.config.auth.secret_key, service_id, &token).await?;

    tracing::info!(service_id = %service_id, "webhook token rotated");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "token": token,
        "service_id": service_id,
    }))))
}

fn parse_github_repo(url: &str) -> Option<(String, String)> {
    let clean = url.trim_end_matches(".git");
    if clean.starts_with("git@") {
        let parts: Vec<&str> = clean.split(':').collect();
        if parts.len() == 2 {
            let path_parts: Vec<&str> = parts[1].split('/').collect();
            if path_parts.len() == 2 {
                return Some((path_parts[0].to_string(), path_parts[1].to_string()));
            }
        }
    } else {
        let parts: Vec<&str> = clean.split('/').collect();
        if parts.len() >= 5 {
            let owner = parts[parts.len() - 2];
            let repo = parts[parts.len() - 1];
            return Some((owner.to_string(), repo.to_string()));
        }
    }
    None
}

fn parse_gitlab_project(url: &str) -> Option<String> {
    let clean = url.trim_end_matches(".git");
    if clean.starts_with("git@") {
        let parts: Vec<&str> = clean.split(':').collect();
        if parts.len() == 2 {
            return Some(parts[1].to_string());
        }
    } else {
        if let Some(pos) = clean.find("gitlab.com/") {
            let path = &clean[pos + 11..];
            return Some(path.to_string());
        }
    }
    None
}

/// Builds the public base URL for webhook registration.
///
/// Priority: configured `app_url` → `x-forwarded-host` proxy header.
/// `origin` and `referer` are intentionally excluded — they are browser-controlled
/// and could be spoofed to register webhooks pointing to arbitrary servers.
fn resolve_base_url(config: &shipyard_common::config::AppConfig, headers: &axum::http::HeaderMap) -> String {
    let configured = config.app_url.trim_end_matches('/');
    let is_local = configured.is_empty()
        || configured.contains("://localhost")
        || configured.contains("://127.0.0.1")
        || configured.contains("://0.0.0.0");

    if !is_local {
        return configured.to_string();
    }

    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("http");

    if let Some(host) = headers.get("x-forwarded-host").and_then(|h| h.to_str().ok()) {
        return format!("{}://{}", proto, host);
    }

    configured.to_string()
}

/// Core webhook registration logic shared by the HTTP endpoint and the auto-trigger
/// in `update_service`.  Returns the success message on success.
async fn perform_webhook_registration(
    db: &sqlx::PgPool,
    config: &shipyard_common::config::AppConfig,
    http_client: &reqwest::Client,
    headers: &axum::http::HeaderMap,
    service_id: Uuid,
    project_id: Uuid,
) -> Result<String, ApiAppError> {
    let sql = format!("{} WHERE id = $1", SERVICE_SELECT);
    let service = sqlx::query_as::<_, shipyard_db::models::Service>(&sql)
        .bind(service_id)
        .fetch_optional(db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
        .ok_or_else(|| ApiAppError(AppError::NotFound("Service not found".to_string())))?;

    let repo_url = service.git_repo_url.as_deref().unwrap_or("");
    if repo_url.is_empty() {
        return Err(ApiAppError(AppError::BadRequest("Service is not configured with a Git repository".to_string())));
    }

    let git_provider_id = service.git_provider_id
        .ok_or_else(|| ApiAppError(AppError::BadRequest("No Git provider associated with this service".to_string())))?;

    let git_provider = sqlx::query_as::<_, shipyard_db::models::GitProvider>(
        "SELECT id, org_id, name, provider_type, auth_type, token, username, created_at, updated_at
         FROM git_providers
         WHERE id = $1 AND org_id = (SELECT org_id FROM projects WHERE id = $2)",
    )
    .bind(git_provider_id)
    .bind(project_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound("Git provider not found".to_string())))?;

    let webhook_token = read_webhook_token(db, &config.auth.secret_key, service_id).await?;

    let base_url = resolve_base_url(config, headers);
    let webhook_url = format!("{}/api/webhooks/{}/{}/{}", base_url, git_provider.provider_type, service_id, webhook_token);

    if webhook_url.contains("://localhost") || webhook_url.contains("://127.0.0.1") || webhook_url.contains("://0.0.0.0") {
        return Err(ApiAppError(AppError::BadRequest(
            "Localhost URLs are not supported by GitHub/GitLab. To test webhooks locally, \
             use a tunnel service (e.g. ngrok or Cloudflare Tunnel) and set app_url in your config.".to_string(),
        )));
    }

    match git_provider.provider_type.as_str() {
        "github" => {
            let (owner, repo) = parse_github_repo(repo_url)
                .ok_or_else(|| ApiAppError(AppError::BadRequest("Could not parse owner/repo from GitHub URL".to_string())))?;

            let api_url = format!("https://api.github.com/repos/{}/{}/hooks", owner, repo);
            let payload = serde_json::json!({
                "name": "web",
                "active": true,
                "events": ["push"],
                "config": {
                    "url": webhook_url,
                    "content_type": "json",
                    "secret": webhook_token,
                    "insecure_ssl": "0"
                }
            });

            let res = http_client.post(&api_url)
                .header("User-Agent", "shipyard-api")
                .header("Accept", "application/vnd.github+json")
                .header("Authorization", format!("token {}", git_provider.token))
                .json(&payload)
                .send()
                .await
                .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to contact GitHub: {}", e))))?;

            let status = res.status();
            let body_text = res.text().await.unwrap_or_default();

            if status.is_success() {
                Ok("Webhook auto-registered on GitHub successfully!".to_string())
            } else if status == StatusCode::UNPROCESSABLE_ENTITY && body_text.contains("already exists") {
                Ok("Webhook already exists on this GitHub repository!".to_string())
            } else {
                Err(ApiAppError(AppError::BadRequest(format!("GitHub API returned {}: {}", status, body_text))))
            }
        }
        "gitlab" => {
            let project_path = parse_gitlab_project(repo_url)
                .ok_or_else(|| ApiAppError(AppError::BadRequest("Could not parse GitLab project path from URL".to_string())))?;

            let encoded_path = urlencoding::encode(&project_path);
            let api_url = format!("https://gitlab.com/api/v4/projects/{}/hooks", encoded_path);
            let payload = serde_json::json!({
                "url": webhook_url,
                "push_events": true,
                "token": webhook_token
            });

            let res = http_client.post(&api_url)
                .header("User-Agent", "shipyard-api")
                .header("Authorization", format!("Bearer {}", git_provider.token))
                .json(&payload)
                .send()
                .await
                .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to contact GitLab: {}", e))))?;

            let status = res.status();
            let body_text = res.text().await.unwrap_or_default();

            if status.is_success() {
                Ok("Webhook auto-registered on GitLab successfully!".to_string())
            } else {
                Err(ApiAppError(AppError::BadRequest(format!("GitLab API returned {}: {}", status, body_text))))
            }
        }
        other => Err(ApiAppError(AppError::BadRequest(format!(
            "Auto-registration is not supported for provider type: {}", other
        )))),
    }
}

/// POST /projects/:project_id/services/:service_id/webhook/auto-register
async fn auto_register_webhook(
    auth_user: AuthUser,
    headers: axum::http::HeaderMap,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    rbac::require_project_permission(
        &state.db, auth_user.user_id, project_id, "service:write",
    ).await.map_err(ApiAppError)?;
    verify_service_project(&state.db, service_id, project_id).await?;

    let msg = perform_webhook_registration(
        &state.db,
        &state.config,
        &state.http_client,
        &headers,
        service_id,
        project_id,
    ).await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": msg }))))
}

// ─── Connection info ───────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
struct ConnectionInfo {
    /// DNS hostname reachable by other services on the same overlay network.
    host: String,
    port: u16,
    /// Best-guess connection URL template — replace USER/PASSWORD/DATABASE with env var values.
    url_template: String,
    /// Human-readable driver name (e.g. "PostgreSQL").
    driver: String,
}

fn infer_connection(image: &str, host: &str) -> ConnectionInfo {
    let base = image.split(':').next().unwrap_or(image).to_lowercase();
    let img = base.split('/').last().unwrap_or(&base);

    if img.contains("postgres") {
        return ConnectionInfo { host: host.into(), port: 5432, driver: "PostgreSQL".into(),
            url_template: format!("postgresql://USER:PASSWORD@{host}:5432/DATABASE") };
    }
    if img.contains("mysql") {
        return ConnectionInfo { host: host.into(), port: 3306, driver: "MySQL".into(),
            url_template: format!("mysql://USER:PASSWORD@{host}:3306/DATABASE") };
    }
    if img.contains("mariadb") {
        return ConnectionInfo { host: host.into(), port: 3306, driver: "MariaDB".into(),
            url_template: format!("mysql://USER:PASSWORD@{host}:3306/DATABASE") };
    }
    if img.contains("redis") {
        return ConnectionInfo { host: host.into(), port: 6379, driver: "Redis".into(),
            url_template: format!("redis://{host}:6379") };
    }
    if img.contains("mongo") {
        return ConnectionInfo { host: host.into(), port: 27017, driver: "MongoDB".into(),
            url_template: format!("mongodb://USER:PASSWORD@{host}:27017/DATABASE") };
    }
    if img.contains("rabbitmq") {
        return ConnectionInfo { host: host.into(), port: 5672, driver: "RabbitMQ".into(),
            url_template: format!("amqp://USER:PASSWORD@{host}:5672") };
    }
    if img.contains("minio") {
        return ConnectionInfo { host: host.into(), port: 9000, driver: "MinIO".into(),
            url_template: format!("http://{host}:9000") };
    }
    ConnectionInfo { host: host.into(), port: 80, driver: "TCP".into(),
        url_template: format!("http://{host}:PORT") }
}

async fn get_connection_info(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<ConnectionInfo>>, ApiAppError> {
    check_project_access(&state.db, auth_user.user_id, project_id).await?;

    let (image, ports): (String, serde_json::Value) = sqlx::query_as::<_, (String, serde_json::Value)>(
        "SELECT image, ports FROM services WHERE id = $1 AND project_id = $2",
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Service {service_id} not found"))))?;

    let host = format!("{}-{}", state.config.docker.label_prefix, service_id);
    let mut info = infer_connection(&image, &host);

    // Override port if the service has an explicit port configured
    if let Some(first) = ports.as_array().and_then(|a| a.first()) {
        let raw = first.as_str().unwrap_or("").split(':').last().unwrap_or("").split('/').next().unwrap_or("");
        if let Ok(p) = raw.parse::<u16>() {
            if p > 0 {
                let default_port = infer_connection(&image, &host).port;
                info.url_template = info.url_template.replace(
                    &format!(":{default_port}"), &format!(":{p}"),
                );
                info.port = p;
            }
        }
    }

    // Substitute real env var values into the URL template so the user gets a
    // ready-to-use connection string instead of literal USER/PASSWORD/DATABASE
    // placeholders. The endpoint is authenticated so exposing credentials is fine.
    let envs: Vec<ServiceEnv> = sqlx::query_as::<_, ServiceEnv>(
        "SELECT id, service_id, key, value_encrypted, is_secret, created_at
         FROM service_envs WHERE service_id = $1",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let secret_key = &state.config.auth.secret_key;
    // Build key → plaintext value map (decrypt everything for the connection string)
    let env_map: std::collections::HashMap<String, String> = envs
        .into_iter()
        .map(|e| {
            let v = shipyard_common::crypto::decrypt_or_passthrough(secret_key, &e.value_encrypted);
            (e.key, v)
        })
        .collect();

    // Each entry: (template placeholder, list of env var keys to try in order)
    let substitutions: &[(&str, &[&str])] = &[
        ("USER",     &["POSTGRES_USER", "MYSQL_USER", "MONGO_INITDB_ROOT_USERNAME"]),
        ("PASSWORD", &["POSTGRES_PASSWORD", "MYSQL_PASSWORD", "MONGO_INITDB_ROOT_PASSWORD", "REDIS_PASSWORD"]),
        ("DATABASE", &["POSTGRES_DB", "MYSQL_DATABASE", "MONGO_INITDB_DATABASE"]),
    ];
    for (placeholder, keys) in substitutions {
        if let Some(val) = keys.iter().find_map(|k| env_map.get(*k)) {
            if !val.is_empty() {
                info.url_template = info.url_template.replace(placeholder, val);
            }
        }
    }

    Ok(Json(ApiResponse::ok(info)))
}

// ─── Exec token ───────────────────────────────────────────────────────────────

/// POST /projects/:project_id/services/:service_id/exec/token
///
/// Issues a short-lived JWT (5 min) for use as the `?token=` query param on
/// the WebSocket exec endpoint. Calling this through the normal /api proxy lets
/// the browser use its httponly session cookie, so the JS client doesn't need
/// to carry its own copy of the long-lived access token.
async fn exec_token(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((project_id, _service_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    check_project_access(&state.db, auth.user_id, project_id).await?;

    let token = crate::auth::create_access_token(
        auth.user_id,
        &auth.email,
        &state.config.auth.jwt_secret,
        300, // 5 minutes
        vec![],
    )
    .map_err(|e| ApiAppError(e))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "token": token }))))
}

// ─── Replicas ─────────────────────────────────────────────────────────────────

/// GET /projects/:project_id/services/:service_id/replicas
///
/// Returns the list of live Swarm tasks (one per replica) for the service,
/// including the container ID needed to open an exec session.
async fn list_replicas(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, ApiAppError> {
    rbac::require_project_access(&state.db, auth.user_id, project_id).await
        .map_err(ApiAppError)?;

    let local_node_id = state.docker.swarm_info().await
        .map(|i| i.node_id)
        .unwrap_or_default();

    let swarm_name = format!("{}-{}", state.config.docker.label_prefix, service_id);
    let tasks = state.docker.list_tasks(&swarm_name).await.unwrap_or_default();

    let items: Vec<serde_json::Value> = tasks.into_iter().map(|t| {
        let is_local = !local_node_id.is_empty()
            && t.node_id.as_deref().map(|n| n == local_node_id).unwrap_or(true);
        serde_json::json!({
            "id":             t.id,
            "slot":           t.slot,
            "node_id":        t.node_id,
            "container_id":   t.container_id,
            "status":         t.status,
            "image":          t.image,
            "is_local_node":  is_local,
        })
    }).collect();

    Ok(Json(ApiResponse::ok(items)))
}

// ─── Exec WebSocket ───────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ExecParams {
    /// Short-lived JWT passed as a query param (WebSocket API has no custom headers).
    token:        String,
    container_id: String,
    #[serde(default = "default_cmd")]
    cmd:          String,
    #[serde(default = "default_cols")]
    cols:         u16,
    #[serde(default = "default_rows")]
    rows:         u16,
}
fn default_cmd()  -> String { "/bin/sh".to_string() }
fn default_cols() -> u16    { 80 }
fn default_rows() -> u16    { 24 }

/// GET /projects/:project_id/services/:service_id/exec  (WebSocket upgrade)
///
/// Bridges the WebSocket to a `docker exec` PTY in the specified container.
///
/// Protocol:
///   Client → Server  binary frame = raw keystrokes (stdin)
///   Client → Server  text frame   = JSON `{"type":"resize","cols":N,"rows":N}`
///   Server → Client  binary frame = raw stdout/stderr bytes
///   Server → Client  text frame   = JSON `{"type":"error","message":"..."}`
async fn exec_ws(
    State(state): State<AppState>,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    Query(params): Query<ExecParams>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    // Validate token before upgrading — reject invalid creds before WS handshake.
    let claims = match decode_token(&params.token, &state.config.auth.jwt_secret) {
        Ok(c) => c,
        Err(_) => {
            return axum::http::StatusCode::UNAUTHORIZED.into_response();
        }
    };

    let user_id = Uuid::parse_str(&claims.sub).unwrap_or_default();

    // Authorization: a valid token proves "some authenticated user," not that
    // this user may access THIS project/service — check before upgrading,
    // mirroring exec_token's own check_project_access call above.
    if check_project_access(&state.db, user_id, project_id).await.is_err() {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    }

    ws.on_upgrade(move |socket| {
        handle_exec_socket(socket, state, project_id, service_id, params, user_id)
    })
}

async fn handle_exec_socket(
    socket:     WebSocket,
    state:      AppState,
    _project_id: Uuid,
    service_id: Uuid,
    params:     ExecParams,
    user_id:    Uuid,
) {
    let (mut ws_sink, mut ws_stream) = socket.split();

    // Verify container is on the local node before attempting exec.
    // exec_container uses the local Docker socket and fails for containers on worker nodes.
    let local_node_id = state.docker.swarm_info().await
        .map(|i| i.node_id)
        .unwrap_or_default();

    if !local_node_id.is_empty() {
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT node_id FROM containers WHERE docker_container_id = $1",
        )
        .bind(&params.container_id)
        .fetch_optional(&state.db)
        .await
        .unwrap_or(None);

        if let Some((Some(ref node_id),)) = row {
            if !node_id.is_empty() && node_id != &local_node_id {
                proxy_exec_to_agent(ws_sink, ws_stream, &state, node_id, &params).await;
                return;
            }
        }
    }

    let cmd: Vec<String> = params.cmd.split_whitespace().map(String::from).collect();

    let exec_handle = match state.docker.exec_container(
        &params.container_id, cmd, params.cols, params.rows,
    ).await {
        Ok(h) => h,
        Err(e) => {
            let _ = ws_sink.send(Message::Text(
                serde_json::json!({"type":"error","message": e.to_string()}).to_string()
            )).await;
            return;
        }
    };

    let exec_id    = exec_handle.exec_id;
    let mut output = exec_handle.output;
    let mut stdin  = exec_handle.stdin;

    // Write audit log (fire-and-forget) — WS path has no AuthUser, use bare variant
    crate::middleware::audit::write_audit_log_user(
        &state.db, user_id, "", "exec_container", Some("service"), Some(service_id),
        None, None,
    ).await;

    // Task 1: container stdout/stderr → WebSocket client
    let mut out_task = tokio::spawn(async move {
        while let Some(chunk) = output.next().await {
            if chunk.is_empty() { continue; }
            if ws_sink.send(Message::Binary(chunk.to_vec())).await.is_err() {
                break;
            }
        }
        let _ = ws_sink.close().await;
    });

    // Task 2: WebSocket client → container stdin; resize messages handled inline
    let docker = state.docker.clone();
    let exec_id_clone = exec_id.clone();
    let mut in_task = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        while let Some(Ok(msg)) = ws_stream.next().await {
            match msg {
                Message::Binary(data) => {
                    if stdin.write_all(&data).await.is_err() { break; }
                }
                Message::Text(text) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                        if v["type"] == "resize" {
                            let cols = v["cols"].as_u64().unwrap_or(80) as u16;
                            let rows = v["rows"].as_u64().unwrap_or(24) as u16;
                            let _ = docker.resize_exec(&exec_id_clone, cols, rows).await;
                        }
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        // Dropping stdin signals EOF to the container process.
        drop(stdin);
    });

    // Drive both tasks; cancel the other when one finishes.
    tokio::select! {
        _ = &mut out_task => {
            in_task.abort();
        }
        _ = &mut in_task => {
            out_task.abort();
        }
    }
}

// ─── Node agent exec proxy ────────────────────────────────────────────────────


type WsSink = futures::stream::SplitSink<WebSocket, Message>;
type WsStream = futures::stream::SplitStream<WebSocket>;

async fn proxy_exec_to_agent(
    mut ws_sink: WsSink,
    mut ws_stream: WsStream,
    state: &AppState,
    swarm_node_id: &str,
    params: &ExecParams,
) {
    // Resolve this node's IP via the Swarm node list.
    let node_addr = match state.docker.list_nodes().await {
        Ok(nodes) => nodes
            .into_iter()
            .find(|n| n.id == swarm_node_id)
            .and_then(|n| n.addr),
        Err(e) => {
            let _ = ws_sink.send(Message::Text(
                serde_json::json!({"type":"error","message": format!("Failed to resolve node: {e}")}).to_string(),
            )).await;
            return;
        }
    };

    let addr = match node_addr {
        Some(a) => a,
        None => {
            let _ = ws_sink.send(Message::Text(
                serde_json::json!({"type":"error","message":"Node agent address not available"}).to_string(),
            )).await;
            return;
        }
    };

    let agent_port = state.config.node_agent_port;
    let agent_token = &state.config.node_agent_token;
    let cmd_enc = urlencoding::encode(&params.cmd);
    let url = format!(
        "ws://{addr}:{agent_port}/containers/{}/exec?cmd={cmd_enc}&cols={}&rows={}&token={agent_token}",
        params.container_id, params.cols, params.rows,
    );

    let agent_ws = match tokio_tungstenite::connect_async(&url).await {
        Ok((ws, _)) => ws,
        Err(e) => {
            let _ = ws_sink.send(Message::Text(
                serde_json::json!({"type":"error","message": format!("Failed to connect to node agent: {e}")}).to_string(),
            )).await;
            return;
        }
    };

    let (mut agent_sink, mut agent_stream) = agent_ws.split();

    // client → agent
    let mut to_agent = tokio::spawn(async move {
        use tokio_tungstenite::tungstenite::Message as TMsg;
        while let Some(Ok(msg)) = ws_stream.next().await {
            let tmsg = match msg {
                Message::Binary(b) => TMsg::Binary(b.into()),
                Message::Text(t)   => TMsg::Text(t.into()),
                Message::Close(_)  => break,
                _                  => continue,
            };
            if agent_sink.send(tmsg).await.is_err() { break; }
        }
    });

    // agent → client
    let mut from_agent = tokio::spawn(async move {
        use tokio_tungstenite::tungstenite::Message as TMsg;
        while let Some(Ok(msg)) = agent_stream.next().await {
            let amsg = match msg {
                TMsg::Binary(b) => Message::Binary(b.into()),
                TMsg::Text(t)   => Message::Text(t.to_string()),
                TMsg::Close(_)  => break,
                _               => continue,
            };
            if ws_sink.send(amsg).await.is_err() { break; }
        }
    });

    tokio::select! {
        _ = &mut to_agent   => { from_agent.abort(); }
        _ = &mut from_agent => { to_agent.abort(); }
    }
}

// ─── Duplicate ────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct DuplicateServiceRequest {
    pub name: String,
    pub slug: String,
    /// Copy into another project of the same org. Defaults to the same project.
    pub target_project_id: Option<Uuid>,
}

/// POST /projects/:project_id/services/:service_id/duplicate — copy a service
/// (config, image/git settings, ports, resources, env vars, volume
/// definitions, networks) under a new name. The copy is stopped, its volumes
/// start empty and it has no domains.
async fn duplicate_service(
    auth_user: AuthUser,
    Path((project_id, service_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
    Json(body): Json<DuplicateServiceRequest>,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), ApiAppError> {
    rbac::require_project_permission(&state.db, auth_user.user_id, project_id, "service:write").await.map_err(ApiAppError)?;
    let name = body.name.trim();
    let slug = body.slug.trim();
    let slug_ok = !slug.is_empty()
        && slug.len() <= 63
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.starts_with('-');
    if name.is_empty() || !slug_ok {
        return Err(ApiAppError(AppError::BadRequest(
            "name is required and slug must be lowercase letters, digits and '-'".to_string(),
        )));
    }

    let src: Option<(String, Option<Uuid>, Uuid)> = sqlx::query_as(
        "SELECT s.type::text, s.service_parent_id, p.org_id
         FROM services s JOIN projects p ON p.id = s.project_id
         WHERE s.id = $1 AND s.project_id = $2",
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let (svc_type, parent, org_id) =
        src.ok_or_else(|| ApiAppError(AppError::NotFound(format!("Service '{service_id}' not found"))))?;
    match svc_type.as_str() {
        "docker_compose" => {
            return Err(ApiAppError(AppError::BadRequest(
                "Compose stacks can't be duplicated one service at a time; duplicate the project instead".to_string(),
            )))
        }
        "sandbox_app" => {
            return Err(ApiAppError(AppError::BadRequest("Sandbox apps can't be duplicated".to_string())))
        }
        _ => {}
    }
    if parent.is_some() {
        return Err(ApiAppError(AppError::BadRequest(
            "This service belongs to a compose stack; duplicate the stack's project instead".to_string(),
        )));
    }

    let target = body.target_project_id.unwrap_or(project_id);
    let (target_org, target_dir): (Uuid, String) = sqlx::query_as("SELECT org_id, directory_path FROM projects WHERE id = $1")
        .bind(target)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
        .ok_or_else(|| ApiAppError(AppError::NotFound("Target project not found".to_string())))?;
    if target_org != org_id {
        return Err(ApiAppError(AppError::BadRequest("The target project must be in the same organization".to_string())));
    }
    if target != project_id {
        rbac::require_project_permission(&state.db, auth_user.user_id, target, "service:write").await.map_err(ApiAppError)?;
    }

    use crate::projects::duplicate::{copy_service, service_copy_sql, NetworkTarget};
    let empty = std::collections::HashMap::new();
    let networks = if target == project_id { NetworkTarget::Same } else { NetworkTarget::Map(&empty) };
    let sql = service_copy_sql(&state.db).await?;
    let copied = copy_service(&state, &sql, org_id, service_id, target, &target_dir, Some((name, slug)), &networks).await?;

    crate::middleware::audit::write_audit_log(
        &state.db,
        &auth_user,
        "duplicate_service",
        Some("service"),
        Some(copied.service_id),
        None,
        Some(serde_json::json!({ "from_service_id": service_id, "project_id": target })),
    )
    .await;

    // The canvas listens for this to add the new node.
    let topic = topics::topology(org_id, target);
    let payload = MqttPayload::new("service.created").with_meta(serde_json::json!({
        "service_id": copied.service_id,
        "service_name": copied.name,
        "service_type": svc_type,
    }));
    state.mqtt.publish_status(&topic, &payload).await.ok();

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::ok(serde_json::json!({
            "service_id": copied.service_id,
            "project_id": target,
            "name": copied.name,
            "slug": copied.slug,
            "volumes": copied.volumes,
            "networks_dropped": copied.networks_dropped,
            "domains_not_copied": copied.domains_not_copied,
        }))),
    ))
}

#[cfg(test)]
mod healthcheck_tests {
    use super::validate_healthcheck_path;

    #[test]
    fn validate_healthcheck_path_accepts_valid_and_empty() {
        assert_eq!(validate_healthcheck_path(""), Ok(None));
        assert_eq!(validate_healthcheck_path("   "), Ok(None));
        assert_eq!(
            validate_healthcheck_path("/health"),
            Ok(Some("/health".to_string()))
        );
        assert_eq!(
            validate_healthcheck_path(" /api/v1/ready?full=1&check=db-1 "),
            Ok(Some("/api/v1/ready?full=1&check=db-1".to_string()))
        );
        assert_eq!(
            validate_healthcheck_path("/healthz_ok.json?p=100%25"),
            Ok(Some("/healthz_ok.json?p=100%25".to_string()))
        );
    }

    #[test]
    fn validate_healthcheck_path_rejects_invalid_and_shell_chars() {
        assert!(validate_healthcheck_path("health").is_err());
        assert!(validate_healthcheck_path("/health; rm -rf /").is_err());
        assert!(validate_healthcheck_path("/health$(id)").is_err());
        assert!(validate_healthcheck_path("/health'").is_err());
        assert!(validate_healthcheck_path(&format!("/{}", "a".repeat(256))).is_err());
    }
}
