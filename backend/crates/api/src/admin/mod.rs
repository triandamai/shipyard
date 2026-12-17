use axum::{
    body::Body,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use shipyard_common::{error::AppError, types::ApiResponse};
use crate::{auth::AuthUser, error::ApiAppError, AppState};

pub mod migration;
pub mod orphans;

// ─── Admin access guards ──────────────────────────────────────────────────────

pub async fn require_superadmin(
    db: &sqlx::PgPool,
    user_id: Uuid,
) -> Result<(), ApiAppError> {
    let is_super: Option<bool> = sqlx::query_scalar(
        "SELECT is_superadmin FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    match is_super {
        Some(true) => Ok(()),
        _ => Err(ApiAppError(AppError::Forbidden(
            "Super admin access required".to_string(),
        ))),
    }
}

/// Check that the user is either a superadmin or has the specific staff permission.
/// Superadmin bypasses all permission checks.
pub async fn require_admin_access(
    db: &sqlx::PgPool,
    user_id: Uuid,
    permission: &str,
) -> Result<(), ApiAppError> {
    let row: Option<(bool, Vec<String>)> = sqlx::query_as(
        "SELECT is_superadmin, staff_permissions FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    match row {
        Some((true, _)) => Ok(()),
        Some((false, perms)) if perms.contains(&permission.to_string()) => Ok(()),
        _ => Err(ApiAppError(AppError::Forbidden(
            "Admin access required".to_string(),
        ))),
    }
}

/// Check if the user is a superadmin or has organization management staff permissions.
pub async fn is_admin_or_superadmin(
    db: &sqlx::PgPool,
    user_id: Uuid,
) -> bool {
    let row: Option<(bool, Vec<String>)> = sqlx::query_as(
        "SELECT is_superadmin, staff_permissions FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    match row {
        Some((true, _)) => true,
        Some((false, perms)) => {
            perms.iter().any(|p| p == "shipyard:admin:organization:manage" || p == "shipyard:admin:organization:view")
        }
        None => false,
    }
}

// ─── Router ───────────────────────────────────────────────────────────────────

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/stats", get(get_stats))
        .route("/orgs", get(list_orgs))
        .route("/orgs/:org_id", patch(patch_org).delete(delete_admin_org))
        .route("/orgs/:org_id/quota", get(get_org_quota).put(put_org_quota))
        .route("/users", get(list_users))
        .route("/users/:user_id", patch(patch_user))
        .route("/nodes", get(list_nodes))
        .route("/config", get(get_system_config))
        .route("/config/:key", patch(patch_system_config))
        .route("/audit-logs", get(list_all_audit_logs))
        // new routes
        .route("/projects", get(list_projects))
        .route("/projects/:project_id", delete(delete_admin_project))
        .route("/deployments/app", get(list_app_deployments))
        .route("/deployments/provisioning", get(list_provisioning))
        .route("/infra/core-services", get(list_core_services))
        .route("/traefik/logs/stream", get(traefik_log_stream))
        .route("/plans", get(list_plans).post(create_plan))
        .route("/plans/:plan_id", patch(update_plan))
        .route("/staff", get(list_staff))
        .route("/staff/grant", post(grant_staff))
        .route("/staff/:user_id/revoke", post(revoke_staff))
        .route("/docker/prune/:what", post(docker_prune))
        .route("/mqtt/logs/stream", get(mqtt_log_stream))
        .route("/redis/info", get(get_redis_info))
        .route("/payments", get(list_payments))
        .route("/swarm/nodes", get(list_swarm_nodes))
        .route("/storage/buckets", get(list_storage_buckets))
        .route("/storage/list", get(list_storage))
        .route("/storage/preview", get(preview_storage))
        .route("/logs", get(admin_get_logs))
        .route("/logs/stats", get(admin_get_logs_stats))
        .route("/storage/download", get(download_storage))
        .route("/storage/download-archive", get(download_storage))
        .route("/storage/test", get(test_storage))
        .nest("/migration", migration::routes())
        .nest("/orphans", orphans::routes())
}

// ─── GET /admin/stats ─────────────────────────────────────────────────────────

#[derive(Serialize)]
struct AdminStats {
    total_orgs: i64,
    total_users: i64,
    active_nodes: i64,
    paid_orgs: i64,
}

async fn get_stats(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<AdminStats>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?; // overview requires superadmin

    let total_orgs: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM organizations")
        .fetch_one(&state.db).await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let total_users: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
        .fetch_one(&state.db).await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let active_nodes: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM compute_nodes WHERE status = 'active'::node_status"
    ).fetch_one(&state.db).await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let paid_orgs: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM org_billing WHERE tier != 'free' AND sub_status = 'active'"
    ).fetch_one(&state.db).await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(AdminStats {
        total_orgs: total_orgs.0,
        total_users: total_users.0,
        active_nodes: active_nodes.0,
        paid_orgs: paid_orgs.0,
    })))
}

// ─── GET /admin/orgs ──────────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct AdminOrg {
    id: Uuid,
    name: String,
    slug: String,
    tier: Option<String>,
    sub_status: Option<String>,
    member_count: i64,
    project_count: i64,
    node_count: i64,
    created_at: chrono::DateTime<chrono::Utc>,
}

async fn list_orgs(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<AdminOrg>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:organization:view").await?;

    let orgs: Vec<AdminOrg> = sqlx::query_as::<_, AdminOrg>(
        r#"SELECT
               o.id, o.name, o.slug, o.created_at,
               ob.tier::text AS tier,
               ob.sub_status,
               (SELECT COUNT(*) FROM org_members om WHERE om.org_id = o.id) AS member_count,
               (SELECT COUNT(*) FROM projects p WHERE p.org_id = o.id) AS project_count,
               (SELECT COUNT(*) FROM compute_nodes cn WHERE cn.org_id = o.id
                  AND cn.status NOT IN ('failed'::node_status, 'stopped'::node_status)) AS node_count
           FROM organizations o
           LEFT JOIN org_billing ob ON ob.org_id = o.id
           ORDER BY o.created_at DESC"#,
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(orgs)))
}

// ─── PATCH /admin/orgs/:org_id ────────────────────────────────────────────────

#[derive(Deserialize)]
struct PatchOrgRequest {
    sub_status: Option<String>,
}

async fn patch_org(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(org_id): Path<Uuid>,
    Json(body): Json<PatchOrgRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:organization:manage").await?;

    if let Some(status) = &body.sub_status {
        sqlx::query(
            "UPDATE org_billing SET sub_status = $2, updated_at = NOW() WHERE org_id = $1"
        )
        .bind(org_id)
        .bind(status)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({ "updated": true }))))
}

// ─── DELETE /admin/orgs/:org_id ───────────────────────────────────────────────

async fn delete_admin_org(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(org_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:organization:manage").await?;

    let org_meta: Option<(String, String)> =
        sqlx::query_as("SELECT name, slug FROM organizations WHERE id = $1")
            .bind(org_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let Some((org_name, org_slug)) = org_meta else {
        return Err(ApiAppError(AppError::NotFound(
            "Organization not found".to_string(),
        )));
    };

    let report = crate::projects::teardown::teardown_organization(&state, org_id).await?;

    crate::middleware::audit::write_audit_log(
        &state.db,
        &auth,
        "admin_delete_org",
        Some("org"),
        Some(org_id),
        None,
        Some(serde_json::json!({
            "name": org_name,
            "slug": org_slug,
            "report": report,
        })),
    )
    .await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "deleted": true,
        "report": report,
    }))))
}

// ─── GET /admin/orgs/:org_id/quota ────────────────────────────────────────────

#[derive(Debug, Serialize, sqlx::FromRow)]
struct AdminOrgQuota {
    org_id: Uuid,
    plan_id: Option<Uuid>,
    max_projects: i32,
    max_members: i32,
    max_replicas: i32,
    max_parallel_deployments: i32,
    max_git_providers: i32,
    max_orgs: i32,
    node_count: i32,
    cpu_cores: i32,
    memory_mb: i32,
    dormant_after_days: Option<i32>,
}

async fn get_org_quota(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(org_id): Path<Uuid>,
) -> Result<Json<ApiResponse<AdminOrgQuota>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:organization:view").await?;

    let row: Option<AdminOrgQuota> = sqlx::query_as(
        "SELECT org_id, plan_id,
                max_projects, max_members, max_replicas, max_parallel_deployments,
                max_git_providers, max_orgs, node_count, cpu_cores, memory_mb,
                dormant_after_days
         FROM org_quota WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let quota = row.unwrap_or(AdminOrgQuota {
        org_id,
        plan_id: None,
        max_projects: 3,
        max_members: 5,
        max_replicas: 1,
        max_parallel_deployments: 1,
        max_git_providers: 1,
        max_orgs: 1,
        node_count: 1,
        cpu_cores: 1,
        memory_mb: 2048,
        dormant_after_days: None,
    });

    Ok(Json(ApiResponse::ok(quota)))
}

// ─── PUT /admin/orgs/:org_id/quota ────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct PutOrgQuotaRequest {
    max_projects: i32,
    max_members: i32,
    max_replicas: i32,
    max_parallel_deployments: i32,
    max_git_providers: i32,
    max_orgs: i32,
    node_count: i32,
    cpu_cores: i32,
    memory_mb: i32,
    /// Absent = unchanged; null = inherit plan; -1 = never; else >= 1 days.
    #[serde(default, deserialize_with = "double_option")]
    dormant_after_days: Option<Option<i32>>,
}

/// Plan idle limit: null (never) or >= 1 days.
fn validate_plan_dormant(v: Option<i32>) -> Result<(), ApiAppError> {
    if matches!(v, Some(d) if d < 1) {
        return Err(ApiAppError(AppError::BadRequest(
            "dormant_after_days must be >= 1 or null (never)".to_string(),
        )));
    }
    Ok(())
}

/// Org idle override: null (inherit), -1 (never) or >= 1 days.
fn validate_org_dormant(v: Option<i32>) -> Result<(), ApiAppError> {
    if let Some(d) = v {
        if d < -1 || d == 0 {
            return Err(ApiAppError(AppError::BadRequest(format!(
                "dormant_after_days must be -1 (unlimited) or >= 1, got {d}"
            ))));
        }
    }
    Ok(())
}

async fn put_org_quota(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(org_id): Path<Uuid>,
    Json(body): Json<PutOrgQuotaRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:organization:manage").await?;

    validate_org_dormant(body.dormant_after_days.flatten())?;
    let dormant_set = body.dormant_after_days.is_some();
    let dormant_val = body.dormant_after_days.flatten();

    sqlx::query(
        "INSERT INTO org_quota
             (org_id, max_projects, max_members, max_replicas, max_parallel_deployments,
              max_git_providers, max_orgs, node_count, cpu_cores, memory_mb,
              dormant_after_days, applied_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NOW(), NOW())
         ON CONFLICT (org_id) DO UPDATE SET
             max_projects             = EXCLUDED.max_projects,
             max_members              = EXCLUDED.max_members,
             max_replicas             = EXCLUDED.max_replicas,
             max_parallel_deployments = EXCLUDED.max_parallel_deployments,
             max_git_providers        = EXCLUDED.max_git_providers,
             max_orgs                 = EXCLUDED.max_orgs,
             node_count               = EXCLUDED.node_count,
             cpu_cores                = EXCLUDED.cpu_cores,
             memory_mb                = EXCLUDED.memory_mb,
             dormant_after_days       = CASE WHEN $12 THEN EXCLUDED.dormant_after_days
                                             ELSE org_quota.dormant_after_days END,
             updated_at               = NOW()",
    )
    .bind(org_id)
    .bind(body.max_projects)
    .bind(body.max_members)
    .bind(body.max_replicas)
    .bind(body.max_parallel_deployments)
    .bind(body.max_git_providers)
    .bind(body.max_orgs)
    .bind(body.node_count)
    .bind(body.cpu_cores)
    .bind(body.memory_mb)
    .bind(dormant_val)
    .bind(dormant_set)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "updated": true }))))
}

// ─── GET /admin/users ─────────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct AdminUser {
    id: Uuid,
    email: String,
    is_superadmin: bool,
    is_suspended: bool,
    org_count: i64,
    created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Deserialize)]
struct ListUsersParams {
    /// Case-insensitive email substring filter (used by email autocomplete).
    q:     Option<String>,
    limit: Option<i64>,
}

async fn list_users(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<ListUsersParams>,
) -> Result<Json<ApiResponse<Vec<AdminUser>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:users:view").await?;

    let q = params.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let limit = params.limit.map(|l| l.clamp(1, 100));

    let users: Vec<AdminUser> = sqlx::query_as::<_, AdminUser>(
        r#"SELECT
               u.id, u.email, u.is_superadmin,
               COALESCE(u.is_suspended, FALSE) AS is_suspended,
               u.created_at,
               (SELECT COUNT(*) FROM org_members om WHERE om.user_id = u.id) AS org_count
           FROM users u
           WHERE ($1::text IS NULL OR u.email ILIKE '%' || $1 || '%')
           ORDER BY u.created_at DESC
           LIMIT $2"#,
    )
    .bind(q)
    .bind(limit)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(users)))
}

// ─── PATCH /admin/users/:user_id ──────────────────────────────────────────────

#[derive(Deserialize)]
struct PatchUserRequest {
    is_superadmin: Option<bool>,
    is_suspended: Option<bool>,
}

async fn patch_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<PatchUserRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:users:manage").await?;

    if user_id == auth.user_id {
        return Err(ApiAppError(AppError::Forbidden(
            "Cannot modify your own flags".to_string(),
        )));
    }

    if let Some(flag) = body.is_superadmin {
        sqlx::query("UPDATE users SET is_superadmin = $2, updated_at = NOW() WHERE id = $1")
            .bind(user_id)
            .bind(flag)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }

    if let Some(flag) = body.is_suspended {
        sqlx::query("UPDATE users SET is_suspended = $2, updated_at = NOW() WHERE id = $1")
            .bind(user_id)
            .bind(flag)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({ "updated": true }))))
}

// ─── GET /admin/nodes ─────────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct AdminNode {
    id: Uuid,
    org_id: Uuid,
    org_name: String,
    name: String,
    provider: String,
    region: String,
    status: String,
    public_ip: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
}

async fn list_nodes(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<AdminNode>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:nodes:view").await?;

    let nodes: Vec<AdminNode> = sqlx::query_as::<_, AdminNode>(
        r#"SELECT
               cn.id, cn.org_id, o.name AS org_name,
               cn.name, cn.provider, cn.region,
               cn.status::text AS status,
               cn.public_ip, cn.created_at
           FROM compute_nodes cn
           JOIN organizations o ON o.id = cn.org_id
           ORDER BY cn.created_at DESC"#,
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(nodes)))
}

// ─── GET /admin/system ────────────────────────────────────────────────────────

async fn get_system_config(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT key, value FROM system_config ORDER BY key"
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let map: serde_json::Map<String, serde_json::Value> = rows
        .into_iter()
        .map(|(k, v)| (k, v))
        .collect();

    Ok(Json(ApiResponse::ok(serde_json::Value::Object(map))))
}

// ─── PATCH /admin/system/:key ─────────────────────────────────────────────────

#[derive(Deserialize)]
struct PatchSystemConfigRequest {
    value: serde_json::Value,
}

async fn patch_system_config(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(body): Json<PatchSystemConfigRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    sqlx::query(
        "INSERT INTO system_config (key, value, updated_at) VALUES ($1, $2, NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()"
    )
    .bind(&key)
    .bind(&body.value)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "updated": true }))))
}

// ─── GET /admin/audit-logs ───────────────────────────────────────────────────

#[derive(Deserialize)]
struct AdminAuditParams {
    cursor: Option<String>,
    limit:  Option<i64>,
    org_id: Option<Uuid>,
    /// 0-indexed page. When set, uses offset pagination and returns `total`.
    page:   Option<i64>,
}

async fn list_all_audit_logs(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<AdminAuditParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:audit:view").await?;

    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let fetch = limit + 1;

    #[derive(sqlx::FromRow)]
    struct AuditRow {
        id:            Uuid,
        user_id:       Option<Uuid>,
        action:        String,
        resource_type: String,
        resource_id:   Option<Uuid>,
        ip_address:    Option<String>,
        metadata:      Option<serde_json::Value>,
        created_at:    chrono::DateTime<chrono::Utc>,
    }

    let row_json = |r: &AuditRow| serde_json::json!({
        "id":            r.id,
        "user_id":       r.user_id,
        "action":        r.action,
        "resource_type": r.resource_type,
        "resource_id":   r.resource_id,
        "ip_address":    r.ip_address,
        "metadata":      r.metadata,
        "created_at":    r.created_at,
    });

    if let Some(page) = params.page {
        let offset = page.max(0) * limit;
        let (rows, total): (Vec<AuditRow>, (i64,)) = match &params.org_id {
            Some(org_id) => {
                let rows = sqlx::query_as(
                    r#"SELECT al.id, al.user_id, al.action, al.resource_type, al.resource_id,
                              al.ip_address, al.metadata, al.created_at
                       FROM audit_logs al
                       WHERE (al.resource_type = 'org' AND al.resource_id = $1)
                          OR al.user_id IN (SELECT user_id FROM org_members WHERE org_id = $1)
                       ORDER BY al.created_at DESC, al.id DESC LIMIT $2 OFFSET $3"#,
                )
                .bind(org_id).bind(limit).bind(offset)
                .fetch_all(&state.db).await
                .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
                let total = sqlx::query_as(
                    r#"SELECT COUNT(*)
                       FROM audit_logs al
                       WHERE (al.resource_type = 'org' AND al.resource_id = $1)
                          OR al.user_id IN (SELECT user_id FROM org_members WHERE org_id = $1)"#,
                )
                .bind(org_id)
                .fetch_one(&state.db).await
                .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
                (rows, total)
            }
            None => {
                let rows = sqlx::query_as(
                    r#"SELECT id, user_id, action, resource_type, resource_id,
                              ip_address, metadata, created_at
                       FROM audit_logs
                       ORDER BY created_at DESC, id DESC LIMIT $1 OFFSET $2"#,
                )
                .bind(limit).bind(offset)
                .fetch_all(&state.db).await
                .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
                let total = sqlx::query_as(r#"SELECT COUNT(*) FROM audit_logs"#)
                    .fetch_one(&state.db).await
                    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
                (rows, total)
            }
        };
        let items: Vec<serde_json::Value> = rows.iter().map(row_json).collect();
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "items":       items,
            "total":       total.0,
            "next_cursor": serde_json::Value::Null,
        }))));
    }

    let rows: Vec<AuditRow> = match (&params.cursor, &params.org_id) {
        (Some(cursor), Some(org_id)) => {
            let ts = cursor.parse::<chrono::DateTime<chrono::Utc>>()
                .map_err(|_| ApiAppError(AppError::BadRequest("Invalid cursor".to_string())))?;
            sqlx::query_as(
                r#"SELECT al.id, al.user_id, al.action, al.resource_type, al.resource_id,
                          al.ip_address, al.metadata, al.created_at
                   FROM audit_logs al
                   WHERE ((al.resource_type = 'org' AND al.resource_id = $1)
                      OR al.user_id IN (SELECT user_id FROM org_members WHERE org_id = $1))
                     AND al.created_at < $2
                   ORDER BY al.created_at DESC LIMIT $3"#,
            )
            .bind(org_id).bind(ts).bind(fetch)
            .fetch_all(&state.db).await
        }
        (None, Some(org_id)) => {
            sqlx::query_as(
                r#"SELECT al.id, al.user_id, al.action, al.resource_type, al.resource_id,
                          al.ip_address, al.metadata, al.created_at
                   FROM audit_logs al
                   WHERE (al.resource_type = 'org' AND al.resource_id = $1)
                      OR al.user_id IN (SELECT user_id FROM org_members WHERE org_id = $1)
                   ORDER BY al.created_at DESC LIMIT $2"#,
            )
            .bind(org_id).bind(fetch)
            .fetch_all(&state.db).await
        }
        (Some(cursor), None) => {
            let ts = cursor.parse::<chrono::DateTime<chrono::Utc>>()
                .map_err(|_| ApiAppError(AppError::BadRequest("Invalid cursor".to_string())))?;
            sqlx::query_as(
                r#"SELECT id, user_id, action, resource_type, resource_id,
                          ip_address, metadata, created_at
                   FROM audit_logs
                   WHERE created_at < $1
                   ORDER BY created_at DESC LIMIT $2"#,
            )
            .bind(ts).bind(fetch)
            .fetch_all(&state.db).await
        }
        (None, None) => {
            sqlx::query_as(
                r#"SELECT id, user_id, action, resource_type, resource_id,
                          ip_address, metadata, created_at
                   FROM audit_logs
                   ORDER BY created_at DESC LIMIT $1"#,
            )
            .bind(fetch)
            .fetch_all(&state.db).await
        }
    }
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let has_next = rows.len() > limit as usize;
    let page = if has_next { &rows[..limit as usize] } else { &rows[..] };
    let next_cursor = if has_next {
        page.last().map(|r| r.created_at.to_rfc3339())
    } else {
        None
    };

    let items: Vec<serde_json::Value> = page.iter().map(row_json).collect();

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "items":       items,
        "next_cursor": next_cursor,
    }))))
}

// ─── GET /admin/projects ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct PaginationSearch {
    page:  Option<i64>,
    limit: Option<i64>,
    q:     Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct AdminProject {
    id:            Uuid,
    name:          String,
    slug:          String,
    org_id:        Uuid,
    org_name:      String,
    org_slug:      String,
    service_count: i64,
    created_at:    chrono::DateTime<chrono::Utc>,
}

async fn list_projects(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<PaginationSearch>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:projects:view").await?;

    let limit  = params.limit.unwrap_or(25).clamp(1, 100);
    let offset = params.page.unwrap_or(0) * limit;
    let q      = params.q.as_deref().unwrap_or("").to_string();
    let search = format!("%{}%", q);

    let total: (i64,) = if q.is_empty() {
        sqlx::query_as("SELECT COUNT(*) FROM projects")
            .fetch_one(&state.db).await
    } else {
        sqlx::query_as("SELECT COUNT(*) FROM projects WHERE name ILIKE $1 OR slug ILIKE $1")
            .bind(&search)
            .fetch_one(&state.db).await
    }
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let items: Vec<AdminProject> = if q.is_empty() {
        sqlx::query_as::<_, AdminProject>(
            r#"SELECT p.id, p.name, p.slug, p.org_id, p.created_at,
                      o.name AS org_name, o.slug AS org_slug,
                      (SELECT COUNT(*) FROM services s WHERE s.project_id = p.id) AS service_count
               FROM projects p
               JOIN organizations o ON o.id = p.org_id
               ORDER BY p.created_at DESC
               LIMIT $1 OFFSET $2"#,
        )
        .bind(limit).bind(offset)
        .fetch_all(&state.db).await
    } else {
        sqlx::query_as::<_, AdminProject>(
            r#"SELECT p.id, p.name, p.slug, p.org_id, p.created_at,
                      o.name AS org_name, o.slug AS org_slug,
                      (SELECT COUNT(*) FROM services s WHERE s.project_id = p.id) AS service_count
               FROM projects p
               JOIN organizations o ON o.id = p.org_id
               WHERE p.name ILIKE $1 OR p.slug ILIKE $1
               ORDER BY p.created_at DESC
               LIMIT $2 OFFSET $3"#,
        )
        .bind(&search).bind(limit).bind(offset)
        .fetch_all(&state.db).await
    }
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "items": items,
        "total": total.0,
        "page":  params.page.unwrap_or(0),
        "limit": limit,
    }))))
}

// ─── DELETE /admin/projects/:project_id ──────────────────────────────────────

async fn delete_admin_project(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:projects:manage").await?;

    let proj_meta: Option<(Uuid, String, String)> =
        sqlx::query_as("SELECT org_id, name, slug FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let Some((org_id, name, slug)) = proj_meta else {
        return Err(ApiAppError(AppError::NotFound(
            "Project not found".to_string(),
        )));
    };

    let report = crate::projects::teardown::teardown_project(
        &state,
        project_id,
        crate::projects::teardown::TeardownOptions {
            remove_volumes: true,
        },
    )
    .await?;

    shipyard_db::events::emit(
        &state.db,
        shipyard_db::events::Scope::project(org_id, project_id),
        "project.deleted",
        serde_json::json!({
            "services_removed": report.services,
            "deleted_by_admin": true,
        }),
    )
    .await;

    crate::middleware::audit::write_audit_log(
        &state.db,
        &auth,
        "admin_delete_project",
        Some("project"),
        Some(project_id),
        None,
        Some(serde_json::json!({
            "org_id": org_id,
            "name": name,
            "slug": slug,
            "services_removed": report.services,
        })),
    )
    .await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "deleted": true,
        "report": report,
    }))))
}

// ─── GET /admin/deployments/app ──────────────────────────────────────────────

#[derive(Deserialize)]
struct DeploymentParams {
    page:   Option<i64>,
    limit:  Option<i64>,
    org_id: Option<Uuid>,
    status: Option<String>,
}

async fn list_app_deployments(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<DeploymentParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:deployments:projects:view").await?;

    let limit  = params.limit.unwrap_or(30).clamp(1, 100);
    let offset = params.page.unwrap_or(0) * limit;

    let total: (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*)
           FROM deployments d
           JOIN services sv ON sv.id = d.service_id
           JOIN projects p  ON p.id  = sv.project_id
           JOIN organizations o ON o.id = p.org_id
           WHERE ($1::uuid IS NULL OR o.id = $1)
             AND ($2::text IS NULL OR d.status::text = $2)"#,
    )
    .bind(params.org_id)
    .bind(params.status.as_deref())
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    #[derive(sqlx::FromRow, Serialize)]
    struct DeployRow {
        id:           Uuid,
        service_id:   Uuid,
        service_name: String,
        org_id:       Uuid,
        org_name:     String,
        triggered_by: String,
        source_ref:   String,
        status:       String,
        created_at:   chrono::DateTime<chrono::Utc>,
        finished_at:  Option<chrono::DateTime<chrono::Utc>>,
    }

    let items: Vec<DeployRow> = sqlx::query_as::<_, DeployRow>(
        r#"SELECT
               d.id, d.triggered_by, d.source_ref,
               d.status::text AS status,
               d.created_at, d.finished_at,
               sv.id AS service_id, sv.name AS service_name,
               o.id AS org_id, o.name AS org_name
           FROM deployments d
           JOIN services sv ON sv.id = d.service_id
           JOIN projects p  ON p.id  = sv.project_id
           JOIN organizations o ON o.id = p.org_id
           WHERE ($1::uuid IS NULL OR o.id = $1)
             AND ($2::text IS NULL OR d.status::text = $2)
           ORDER BY d.created_at DESC
           LIMIT $3 OFFSET $4"#,
    )
    .bind(params.org_id)
    .bind(params.status.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "items": items,
        "total": total.0,
        "page":  params.page.unwrap_or(0),
        "limit": limit,
    }))))
}

// ─── GET /admin/deployments/provisioning ─────────────────────────────────────

#[derive(Deserialize)]
struct ProvisioningParams {
    page:  Option<i64>,
    limit: Option<i64>,
}

async fn list_provisioning(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<ProvisioningParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:deployments:orgs:view").await?;

    let limit  = params.limit.unwrap_or(30).clamp(1, 100);
    let offset = params.page.unwrap_or(0) * limit;

    let total: (i64,) = sqlx::query_as(
        r#"SELECT COUNT(*)
           FROM compute_nodes cn
           JOIN organizations o ON o.id = cn.org_id
           WHERE cn.status NOT IN ('active'::node_status, 'stopped'::node_status)"#,
    )
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    #[derive(sqlx::FromRow, Serialize)]
    struct ProvRow {
        id:         Uuid,
        name:       String,
        provider:   String,
        region:     String,
        status:     String,
        org_id:     Uuid,
        org_name:   String,
        created_at: chrono::DateTime<chrono::Utc>,
    }

    let items: Vec<ProvRow> = sqlx::query_as::<_, ProvRow>(
        r#"SELECT
               cn.id, cn.name, cn.provider, cn.region,
               cn.status::text AS status,
               o.id AS org_id, o.name AS org_name,
               cn.created_at
           FROM compute_nodes cn
           JOIN organizations o ON o.id = cn.org_id
           WHERE cn.status NOT IN ('active'::node_status, 'stopped'::node_status)
           ORDER BY cn.created_at DESC
           LIMIT $1 OFFSET $2"#,
    )
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "items": items,
        "total": total.0,
        "page":  params.page.unwrap_or(0),
        "limit": limit,
    }))))
}

// ─── GET /admin/infra/core-services ──────────────────────────────────────────

async fn list_core_services(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, ApiAppError> {
    use futures::stream::{self, StreamExt};

    require_admin_access(&state.db, auth.user_id, "shipyard:admin:infra:view").await?;

    let containers = state.docker.list_all_containers().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

    let core_containers: Vec<_> = containers.into_iter()
        .filter(|c| {
            let name = c.names.first().cloned().unwrap_or_default().to_lowercase();
            let trimmed = name.trim_start_matches('/');
            trimmed.starts_with("shipyard-") || trimmed.starts_with("shipyard_")
        })
        .collect();

    let services: Vec<serde_json::Value> = stream::iter(core_containers.into_iter().map(|c| {
        let docker = state.docker.clone();
        async move {
            let name = c.names.first().cloned().unwrap_or_default();
            let stats = if c.state.eq_ignore_ascii_case("running") {
                docker.container_resource_stats(&c.id).await.ok().flatten()
            } else {
                None
            };
            serde_json::json!({
                "id":           c.id,
                "name":         name,
                "image":        c.image,
                "status":       c.status,
                "state":        c.state,
                "cpu_pct":      stats.as_ref().map(|s| s.cpu_pct),
                "mem_used_mb":  stats.as_ref().map(|s| s.mem_used_mb),
                "mem_limit_mb": stats.as_ref().map(|s| s.mem_limit_mb),
                "mem_pct":      stats.as_ref().map(|s| s.mem_pct),
            })
        }
    }))
    .buffer_unordered(12)
    .collect()
    .await;

    Ok(Json(ApiResponse::ok(services)))
}

// ─── GET /admin/traefik/logs/stream (SSE) ────────────────────────────────────

async fn traefik_log_stream(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Response<Body>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    use axum::http::header;

    let log_path = "/var/log/traefik/access.log";
    let content  = tokio::fs::read_to_string(log_path).await.unwrap_or_default();

    let lines: Vec<String> = content
        .lines()
        .rev()
        .take(200)
        .map(|l| format!("data: {}\n\n", l))
        .collect();

    let stream = futures::stream::iter(
        lines.into_iter().map(Ok::<_, std::convert::Infallible>)
    );

    let body = Body::from_stream(stream);

    Ok((
        [(header::CONTENT_TYPE, "text/event-stream"),
         (header::CACHE_CONTROL, "no-cache"),
         (header::CONNECTION, "keep-alive")],
        body,
    ).into_response())
}

// ─── GET /admin/plans ─────────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct Plan {
    id:                       Uuid,
    name:                     String,
    enabled:                  bool,
    cpu_cores:                i32,
    memory_mb:                i32,
    max_replicas:             i32,
    node_count:               i32,
    max_members:              i32,
    max_projects:             i32,
    max_orgs:                 i32,
    max_parallel_deployments: i32,
    max_git_providers:        i32,
    dormant_after_days:       Option<i32>,
    price_monthly:            f64,
    created_at:               chrono::DateTime<chrono::Utc>,
    updated_at:               chrono::DateTime<chrono::Utc>,
}

async fn list_plans(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<Plan>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:plan:view").await?;

    let plans: Vec<Plan> = sqlx::query_as::<_, Plan>(
        "SELECT * FROM plans ORDER BY price_monthly ASC"
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(plans)))
}

// ─── POST /admin/plans ────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct CreatePlanRequest {
    name:                     String,
    enabled:                  Option<bool>,
    cpu_cores:                Option<i32>,
    memory_mb:                Option<i32>,
    max_replicas:             Option<i32>,
    node_count:               Option<i32>,
    max_members:              Option<i32>,
    max_projects:             Option<i32>,
    max_orgs:                 Option<i32>,
    max_parallel_deployments: Option<i32>,
    max_git_providers:        Option<i32>,
    dormant_after_days:       Option<i32>,
    price_monthly:            Option<f64>,
}

async fn create_plan(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreatePlanRequest>,
) -> Result<Json<ApiResponse<Plan>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:plan:manage").await?;
    validate_plan_dormant(body.dormant_after_days)?;

    let plan: Plan = sqlx::query_as::<_, Plan>(
        r#"INSERT INTO plans
               (name, enabled, cpu_cores, memory_mb, max_replicas, node_count,
                max_members, max_projects, max_orgs, max_parallel_deployments,
                max_git_providers, dormant_after_days, price_monthly)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
           RETURNING *"#,
    )
    .bind(&body.name)
    .bind(body.enabled.unwrap_or(true))
    .bind(body.cpu_cores.unwrap_or(2))
    .bind(body.memory_mb.unwrap_or(4096))
    .bind(body.max_replicas.unwrap_or(3))
    .bind(body.node_count.unwrap_or(1))
    .bind(body.max_members.unwrap_or(5))
    .bind(body.max_projects.unwrap_or(10))
    .bind(body.max_orgs.unwrap_or(1))
    .bind(body.max_parallel_deployments.unwrap_or(1))
    .bind(body.max_git_providers.unwrap_or(1))
    .bind(body.dormant_after_days)
    .bind(body.price_monthly.unwrap_or(0.0))
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(plan)))
}

// ─── PATCH /admin/plans/:plan_id ─────────────────────────────────────────────

#[derive(Deserialize)]
struct UpdatePlanRequest {
    enabled:                  Option<bool>,
    cpu_cores:                Option<i32>,
    memory_mb:                Option<i32>,
    max_replicas:             Option<i32>,
    node_count:               Option<i32>,
    max_members:              Option<i32>,
    max_projects:             Option<i32>,
    max_orgs:                 Option<i32>,
    max_parallel_deployments: Option<i32>,
    max_git_providers:        Option<i32>,
    /// Absent = unchanged; null = never sleeps; number = days (>= 1).
    #[serde(default, deserialize_with = "double_option")]
    dormant_after_days:       Option<Option<i32>>,
    price_monthly:            Option<f64>,
}

fn double_option<'de, D>(d: D) -> Result<Option<Option<i32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i32>::deserialize(d).map(Some)
}

async fn update_plan(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(plan_id): Path<Uuid>,
    Json(body): Json<UpdatePlanRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:plan:manage").await?;
    // Validate before any write so a bad value cannot leave a partial update.
    validate_plan_dormant(body.dormant_after_days.flatten())?;

    if let Some(v) = body.enabled {
        sqlx::query("UPDATE plans SET enabled = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.cpu_cores {
        sqlx::query("UPDATE plans SET cpu_cores = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.memory_mb {
        sqlx::query("UPDATE plans SET memory_mb = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.max_replicas {
        sqlx::query("UPDATE plans SET max_replicas = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.node_count {
        sqlx::query("UPDATE plans SET node_count = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.max_members {
        sqlx::query("UPDATE plans SET max_members = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.max_projects {
        sqlx::query("UPDATE plans SET max_projects = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.max_orgs {
        sqlx::query("UPDATE plans SET max_orgs = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.max_parallel_deployments {
        sqlx::query("UPDATE plans SET max_parallel_deployments = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.max_git_providers {
        sqlx::query("UPDATE plans SET max_git_providers = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.dormant_after_days {
        sqlx::query("UPDATE plans SET dormant_after_days = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }
    if let Some(v) = body.price_monthly {
        sqlx::query("UPDATE plans SET price_monthly = $2, updated_at = NOW() WHERE id = $1")
            .bind(plan_id).bind(v).execute(&state.db).await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({ "updated": true }))))
}

// ─── POST /admin/staff/grant ─────────────────────────────────────────────────

#[derive(Deserialize)]
struct GrantStaffRequest {
    email:       String,
    permissions: Option<Vec<String>>,
}

async fn grant_staff(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<GrantStaffRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:staff:manage").await?;

    let user_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM users WHERE email = $1"
    )
    .bind(&body.email)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let uid = user_id.ok_or_else(|| ApiAppError(AppError::NotFound(
        format!("User with email {} not found", body.email)
    )))?;

    let perms = body.permissions.unwrap_or_default();
    if perms.is_empty() {
        return Err(ApiAppError(AppError::BadRequest(
            "At least one permission must be selected".to_string(),
        )));
    }

    sqlx::query(
        "UPDATE users SET staff_permissions = $2, updated_at = NOW() WHERE id = $1"
    )
    .bind(uid)
    .bind(&perms)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "granted": true,
        "user_id": uid,
        "permissions": perms,
    }))))
}

// ─── GET /admin/staff ────────────────────────────────────────────────────────

#[derive(Serialize, sqlx::FromRow)]
struct StaffUser {
    id:                Uuid,
    email:             String,
    staff_permissions: Vec<String>,
    created_at:        chrono::DateTime<chrono::Utc>,
}

async fn list_staff(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<StaffUser>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:staff:view").await?;

    let staff: Vec<StaffUser> = sqlx::query_as::<_, StaffUser>(
        r#"SELECT id, email, staff_permissions, created_at
           FROM users
           WHERE cardinality(staff_permissions) > 0
           ORDER BY created_at DESC"#,
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(staff)))
}

// ─── POST /admin/staff/:user_id/revoke ───────────────────────────────────────

async fn revoke_staff(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:staff:manage").await?;

    sqlx::query("UPDATE users SET staff_permissions = '{}', updated_at = NOW() WHERE id = $1")
        .bind(user_id)
        .execute(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "revoked": true }))))
}

// ─── GET /admin/redis/info ────────────────────────────────────────────────────

#[derive(Serialize)]
struct RedisInfoEntry {
    key:   String,
    value: String,
}

async fn get_redis_info(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<RedisInfoEntry>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:infra:redis:view").await?;

    let mut conn = match state.redis.clone() {
        Some(c) => c,
        None => return Err(ApiAppError(AppError::Internal("Redis not configured".to_string()))),
    };
    
    let raw: String = redis::cmd("INFO")
        .arg("all")
        .query_async(&mut conn)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

    let entries: Vec<RedisInfoEntry> = raw
        .lines()
        .filter(|l| !l.starts_with('#') && l.contains(':'))
        .map(|l| {
            let mut parts = l.splitn(2, ':');
            let key   = parts.next().unwrap_or("").trim().to_string();
            let value = parts.next().unwrap_or("").trim().to_string();
            RedisInfoEntry { key, value }
        })
        .collect();

    Ok(Json(ApiResponse::ok(entries)))
}

// ─── GET /admin/mqtt/logs/stream (SSE) ───────────────────────────────────────

async fn mqtt_log_stream(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Response<Body>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    use axum::http::header;

    let log_paths = [
        "/var/log/mosquitto/mosquitto.log",
        "/mosquitto/log/mosquitto.log",
        "/var/log/mosquitto.log",
    ];

    let mut content = String::new();
    for path in &log_paths {
        if let Ok(c) = tokio::fs::read_to_string(path).await {
            content = c;
            break;
        }
    }

    let lines: Vec<String> = content
        .lines()
        .rev()
        .take(200)
        .map(|l| format!("data: {}\n\n", l))
        .collect();

    let stream = futures::stream::iter(
        lines.into_iter().map(Ok::<_, std::convert::Infallible>)
    );

    let body = Body::from_stream(stream);

    Ok((
        [(header::CONTENT_TYPE, "text/event-stream"),
         (header::CACHE_CONTROL, "no-cache"),
         (header::CONNECTION, "keep-alive")],
        body,
    ).into_response())
}

// ─── POST /admin/docker/prune/:what ──────────────────────────────────────────

async fn docker_prune(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(what): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let freed = match what.as_str() {
        "containers" => state.docker.prune_containers().await
            .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?,
        "volumes" => state.docker.prune_volumes().await
            .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?,
        "images" => {
            let count = shipyard_docker_worker::orphans::prune_images_keeping_referenced(&state.db, state.docker.as_ref()).await
                .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;
            let _ = shipyard_docker_worker::orphans::record_docker_image_prune(&state.db).await;
            count
        }
        _ => return Err(ApiAppError(AppError::BadRequest(
            format!("Unknown prune target: {}. Use containers, volumes, or images", what)
        ))),
    };

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "pruned": what,
        "space_reclaimed_bytes": freed,
    }))))
}

// ─── GET /admin/swarm/nodes ───────────────────────────────────────────────────

#[derive(Serialize)]
struct SwarmNodeRow {
    id:             String,
    hostname:       String,
    role:           String,
    status:         String,
    availability:   String,
    engine_version: Option<String>,
    addr:           Option<String>,
}

async fn list_swarm_nodes(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<SwarmNodeRow>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:infra:view").await?;

    let nodes = state.docker.list_nodes().await
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

    let rows = nodes.into_iter().map(|n| SwarmNodeRow {
        id:             n.id,
        hostname:       n.hostname,
        role:           n.role,
        status:         n.status,
        availability:   n.availability,
        engine_version: n.engine_version,
        addr:           n.addr,
    }).collect();

    Ok(Json(ApiResponse::ok(rows)))
}

// ─── GET /admin/payments ──────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct PaymentQuery {
    status: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct PaymentRow {
    id:                       Uuid,
    org_id:                   Option<Uuid>,
    org_name:                 Option<String>,
    stripe_payment_intent_id: Option<String>,
    amount:                   i32,
    currency:                 String,
    status:                   String,
    description:              Option<String>,
    created_at:               chrono::DateTime<chrono::Utc>,
}

async fn list_payments(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<PaymentQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "shipyard:admin:billing:view").await?;

    let per_page = q.per_page.unwrap_or(25).clamp(1, 100);
    let page     = q.page.unwrap_or(0).max(0);
    let offset   = page * per_page;

    let status_filter = q.status.as_deref().unwrap_or("");

    let rows: Vec<PaymentRow> = if status_filter.is_empty() {
        sqlx::query_as(
            r#"SELECT p.id, p.org_id, o.name AS org_name,
                      p.stripe_payment_intent_id, p.amount, p.currency,
                      p.status, p.description, p.created_at
               FROM payments p
               LEFT JOIN organizations o ON o.id = p.org_id
               ORDER BY p.created_at DESC
               LIMIT $1 OFFSET $2"#,
        )
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    } else {
        sqlx::query_as(
            r#"SELECT p.id, p.org_id, o.name AS org_name,
                      p.stripe_payment_intent_id, p.amount, p.currency,
                      p.status, p.description, p.created_at
               FROM payments p
               LEFT JOIN organizations o ON o.id = p.org_id
               WHERE p.status = $1
               ORDER BY p.created_at DESC
               LIMIT $2 OFFSET $3"#,
        )
        .bind(status_filter)
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    };

    let total: (i64,) = if status_filter.is_empty() {
        sqlx::query_as("SELECT COUNT(*) FROM payments")
            .fetch_one(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    } else {
        sqlx::query_as("SELECT COUNT(*) FROM payments WHERE status = $1")
            .bind(status_filter)
            .fetch_one(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
    };

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "items": rows,
        "total": total.0,
        "page": page,
        "per_page": per_page,
    }))))
}

#[derive(Serialize)]
struct StorageBucketInfo {
    backend: String,
    bucket: String,
    endpoint: String,
}

#[derive(Serialize)]
struct StorageTestResult {
    put_ok: bool,
    put_error: Option<String>,
    exists_after_put: bool,
    list_objects: Vec<String>,
    list_prefixes: Vec<String>,
    list_error: Option<String>,
    delete_ok: bool,
}

async fn test_storage(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<StorageTestResult>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "infra:read").await?;

    let test_key = "shipyard-storage-test/probe.txt";
    let test_data = axum::body::Bytes::from("shipyard-storage-test");

    let (put_ok, put_error) = match state.registry_storage.put(test_key, test_data).await {
        Ok(_) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    };

    let exists_after_put = if put_ok {
        state.registry_storage.exists(test_key).await.unwrap_or(false)
    } else {
        false
    };

    let (list_objects, list_prefixes, list_error) = match state
        .registry_storage
        .list("", "/")
        .await
    {
        Ok(r) => (
            r.objects.into_iter().map(|o| o.key).collect(),
            r.common_prefixes,
            None,
        ),
        Err(e) => (vec![], vec![], Some(e.to_string())),
    };

    let delete_ok = state.registry_storage.delete(test_key).await.is_ok();

    Ok(Json(ApiResponse::ok(StorageTestResult {
        put_ok,
        put_error,
        exists_after_put,
        list_objects,
        list_prefixes,
        list_error,
        delete_ok,
    })))
}

async fn list_storage_buckets(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<Vec<StorageBucketInfo>>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "infra:read").await?;

    let cfg = &state.config.registry;
    let info = if cfg.storage == "s3" {
        StorageBucketInfo {
            backend: "s3".to_string(),
            bucket: cfg.s3_bucket.clone().unwrap_or_else(|| "shipyard-registry".to_string()),
            endpoint: cfg.s3_endpoint.clone().unwrap_or_default(),
        }
    } else {
        StorageBucketInfo {
            backend: "local".to_string(),
            bucket: "shipyard-registry".to_string(),
            endpoint: cfg.local_path.clone(),
        }
    };

    Ok(Json(ApiResponse::ok(vec![info])))
}

#[derive(Deserialize)]
struct StorageListQuery {
    prefix: Option<String>,
    delimiter: Option<String>,
}

#[derive(Deserialize)]
struct StoragePreviewQuery {
    key: String,
}

fn guess_content_type(key: &str) -> &'static str {
    let ext = key.split('.').last().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "application/javascript",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" => "application/gzip",
        "yaml" | "yml" => "text/yaml",
        "md" => "text/markdown",
        _ => "application/octet-stream",
    }
}

async fn list_storage(
    State(state): State<AppState>,
    Query(query): Query<StorageListQuery>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<shipyard_registry::storage::StorageListResult>>, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "infra:read").await?;

    let prefix = query.prefix.unwrap_or_default();
    let delimiter = query.delimiter.unwrap_or_else(|| "/".to_string());

    let result = state
        .registry_storage
        .list(&prefix, &delimiter)
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Storage list error: {e}"))))?;

    Ok(Json(ApiResponse::ok(result)))
}

async fn preview_storage(
    State(state): State<AppState>,
    Query(query): Query<StoragePreviewQuery>,
    auth: AuthUser,
) -> Result<Response, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "infra:read").await?;

    let bytes = state
        .registry_storage
        .get_bytes(&query.key)
        .await
        .map_err(|e| ApiAppError(AppError::NotFound(format!("Key not found: {e}"))))?;

    let content_type = guess_content_type(&query.key);

    let response = Response::builder()
        .header("content-type", content_type)
        .header("content-length", bytes.len().to_string())
        .body(Body::from(bytes))
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

    Ok(response)
}

#[derive(Deserialize)]
struct StorageDownloadQuery {
    key: Option<String>,
    prefix: Option<String>,
    archive: Option<bool>,
}

async fn download_storage(
    State(state): State<AppState>,
    Query(query): Query<StorageDownloadQuery>,
    auth: AuthUser,
) -> Result<Response, ApiAppError> {
    require_admin_access(&state.db, auth.user_id, "infra:read").await?;

    let is_archive_requested = query.archive.unwrap_or(false)
        || query.prefix.is_some()
        || query.key.as_ref().map_or(false, |k| k.ends_with('/'));

    if is_archive_requested {
        let prefix = query
            .prefix
            .or(query.key)
            .unwrap_or_default();
        return create_archive_response(&state, &prefix).await;
    }

    let key = query.key.ok_or_else(|| {
        ApiAppError(AppError::BadRequest("Missing 'key' or 'prefix' query parameter".to_string()))
    })?;

    // Try downloading as a single file
    match state.registry_storage.get_bytes(&key).await {
        Ok(bytes) => {
            let content_type = guess_content_type(&key);
            let filename = key.split('/').last().unwrap_or("file");
            let safe_filename = filename.replace('"', "").replace(['\r', '\n'], "");
            let encoded_filename = urlencoding::encode(&safe_filename);

            let response = Response::builder()
                .header("content-type", content_type)
                .header(
                    "content-disposition",
                    format!("attachment; filename=\"{safe_filename}\"; filename*=UTF-8''{encoded_filename}"),
                )
                .header("content-length", bytes.len().to_string())
                .body(Body::from(bytes))
                .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

            Ok(response)
        }
        Err(e) => {
            // If direct file get fails, check if it's a directory
            let folder_prefix = if key.ends_with('/') { key.clone() } else { format!("{key}/") };
            let list_res = state.registry_storage.list(&folder_prefix, "").await;
            if let Ok(res) = list_res {
                if !res.objects.is_empty() {
                    return create_archive_response(&state, &folder_prefix).await;
                }
            }
            Err(ApiAppError(AppError::NotFound(format!("Key not found: {e}"))))
        }
    }
}

async fn create_archive_response(
    state: &AppState,
    prefix: &str,
) -> Result<Response, ApiAppError> {
    let clean_prefix = if prefix.is_empty() || prefix.ends_with('/') {
        prefix.to_string()
    } else {
        format!("{prefix}/")
    };

    let list_res = state
        .registry_storage
        .list(&clean_prefix, "")
        .await
        .map_err(|e| ApiAppError(AppError::Internal(format!("Storage list error: {e}"))))?;

    let mut zip_buffer = std::io::Cursor::new(Vec::new());
    {
        let mut zip_writer = zip::ZipWriter::new(&mut zip_buffer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        for obj in &list_res.objects {
            let rel_path = if !clean_prefix.is_empty() {
                obj.key
                    .strip_prefix(&clean_prefix)
                    .or_else(|| obj.key.strip_prefix(clean_prefix.trim_end_matches('/')))
                    .unwrap_or(&obj.key)
                    .trim_start_matches('/')
            } else {
                obj.key.as_str()
            };

            if rel_path.is_empty() {
                continue;
            }

            if let Ok(data) = state.registry_storage.get_bytes(&obj.key).await {
                use std::io::Write;
                if zip_writer.start_file(rel_path, options).is_ok() {
                    let _ = zip_writer.write_all(&data);
                }
            }
        }
        zip_writer
            .finish()
            .map_err(|e| ApiAppError(AppError::Internal(format!("Failed to finalize zip archive: {e}"))))?;
    }

    let zip_bytes = zip_buffer.into_inner();
    let folder_name = clean_prefix
        .trim_matches('/')
        .split('/')
        .last()
        .filter(|s| !s.is_empty())
        .unwrap_or("storage");
    let filename = format!("{folder_name}.zip");
    let safe_filename = filename.replace('"', "").replace(['\r', '\n'], "");
    let encoded_filename = urlencoding::encode(&safe_filename);

    let response = Response::builder()
        .header("content-type", "application/zip")
        .header(
            "content-disposition",
            format!("attachment; filename=\"{safe_filename}\"; filename*=UTF-8''{encoded_filename}"),
        )
        .header("content-length", zip_bytes.len().to_string())
        .body(Body::from(zip_bytes))
        .map_err(|e| ApiAppError(AppError::Internal(e.to_string())))?;

    Ok(response)
}

/// GET /api/admin/logs
pub async fn admin_get_logs(
    auth_user: AuthUser,
    Query(params): Query<shipyard_observability::LogQueryParams>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<shipyard_observability::LogPage>>, ApiAppError> {
    require_admin_access(&state.db, auth_user.user_id, shipyard_common::permissions::PERM_ADMIN_LOGS_READ).await?;

    let query = shipyard_observability::LogQuery::new(
        shipyard_observability::Scope::Admin,
        params,
        chrono::Utc::now(),
    )
    .map_err(|e| ApiAppError(AppError::BadRequest(e.to_string())))?;

    let store = shipyard_observability::PgLogStore::new(state.db.clone());
    use shipyard_observability::LogStore;
    let page = store
        .query_logs(&query)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(page)))
}

/// GET /api/admin/logs/stats
pub async fn admin_get_logs_stats(
    auth_user: AuthUser,
    Query(params): Query<shipyard_observability::LogStatsParams>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<shipyard_observability::LogStatsResult>>, ApiAppError> {
    require_admin_access(&state.db, auth_user.user_id, shipyard_common::permissions::PERM_ADMIN_LOGS_READ).await?;

    let query = shipyard_observability::LogStatsQuery::new(
        None,
        params,
        chrono::Utc::now(),
    )
    .map_err(|e| ApiAppError(AppError::BadRequest(e.to_string())))?;

    let store = shipyard_observability::PgLogStore::new(state.db.clone());
    use shipyard_observability::LogStore;
    let stats = store
        .query_stats(&query)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(stats)))
}



#[cfg(test)]
mod dormant_validation_tests {
    use super::*;

    #[test]
    fn plan_dormant_validation() {
        assert!(validate_plan_dormant(None).is_ok());
        assert!(validate_plan_dormant(Some(1)).is_ok());
        assert!(validate_plan_dormant(Some(0)).is_err());
        assert!(validate_plan_dormant(Some(-5)).is_err());
        assert!(validate_plan_dormant(Some(-1)).is_err());
    }

    #[test]
    fn org_dormant_validation() {
        assert!(validate_org_dormant(None).is_ok());
        assert!(validate_org_dormant(Some(-1)).is_ok());
        assert!(validate_org_dormant(Some(7)).is_ok());
        assert!(validate_org_dormant(Some(0)).is_err());
        assert!(validate_org_dormant(Some(-2)).is_err());
    }
}
