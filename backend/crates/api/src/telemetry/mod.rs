use axum::{
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use shipyard_common::{error::AppError, types::ApiResponse};

use crate::{admin::require_superadmin, auth::AuthUser, error::ApiAppError, AppState};

// ─── Constants & Validation ──────────────────────────────────────────────────

const ALLOWED_TYPES: &[&str] = &["fresh_install", "reinstall", "worker_install"];
const ALLOWED_STATUSES: &[&str] = &["started", "succeeded", "failed"];

fn sanitize_opt(val: Option<String>, max_len: usize) -> Option<String> {
    val.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.chars().take(max_len).collect())
        }
    })
}

// ─── Request / Response types ────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct IngestInstallEventRequest {
    #[serde(default)]
    pub install_id: Option<String>,
    pub install_type: String,
    pub status: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub os_id: Option<String>,
    #[serde(default)]
    pub os_version: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub step: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct IngestInstallEventResponse {
    pub accepted: bool,
}

#[derive(Debug, Deserialize)]
pub struct SummaryQuery {
    /// Optional rolling window in days (e.g. 7, 30, 90). Omit or 0 for all-time totals.
    #[serde(default)]
    pub days: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ListEventsQuery {
    #[serde(default)]
    pub page: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub install_type: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct BreakdownBucket {
    pub label: String,
    pub count: i64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct DailyInstallBucket {
    pub date: String,
    pub fresh_installs: i64,
    pub reinstalls: i64,
    pub worker_installs: i64,
    pub failed_installs: i64,
}

#[derive(Debug, Serialize)]
pub struct InstallAnalyticsSummary {
    pub fresh_installs: i64,
    pub reinstalls: i64,
    pub worker_installs: i64,
    pub failed_installs: i64,
    pub failed_shipyard_installs: i64,
    pub failed_worker_installs: i64,
    pub total_events: i64,
    pub by_os: Vec<BreakdownBucket>,
    pub by_version: Vec<BreakdownBucket>,
    pub by_failed_step: Vec<BreakdownBucket>,
    pub daily: Vec<DailyInstallBucket>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct InstallEventRow {
    pub id: Uuid,
    pub install_id: String,
    pub install_type: String,
    pub status: String,
    pub version: Option<String>,
    pub os_id: Option<String>,
    pub os_version: Option<String>,
    pub arch: Option<String>,
    pub step: Option<String>,
    pub exit_code: Option<i32>,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ListInstallEventsResponse {
    pub items: Vec<InstallEventRow>,
    pub total: i64,
    pub page: i64,
    pub limit: i64,
}

// ─── Routers ─────────────────────────────────────────────────────────────────

/// Public telemetry ingest routes — mounted at `/api/telemetry`.
pub fn public_routes() -> Router<AppState> {
    Router::new().route("/install", post(ingest_install_event))
}

/// Superadmin analytics routes — mounted at `/api/admin/telemetry`.
pub fn admin_routes() -> Router<AppState> {
    Router::new()
        .route("/installs/summary", get(get_install_summary))
        .route("/installs", get(list_install_events))
}

// ─── Handlers ────────────────────────────────────────────────────────────────

/// POST /api/telemetry/install (public, anonymous)
async fn ingest_install_event(
    State(state): State<AppState>,
    Json(payload): Json<IngestInstallEventRequest>,
) -> Result<(StatusCode, Json<ApiResponse<IngestInstallEventResponse>>), ApiAppError> {
    let install_type = payload.install_type.trim().to_lowercase();
    if !ALLOWED_TYPES.contains(&install_type.as_str()) {
        return Err(ApiAppError(AppError::Validation(format!(
            "Invalid install_type '{}'; expected one of: {}",
            install_type,
            ALLOWED_TYPES.join(", ")
        ))));
    }

    let status = payload.status.trim().to_lowercase();
    if !ALLOWED_STATUSES.contains(&status.as_str()) {
        return Err(ApiAppError(AppError::Validation(format!(
            "Invalid status '{}'; expected one of: {}",
            status,
            ALLOWED_STATUSES.join(", ")
        ))));
    }

    let install_id = sanitize_opt(payload.install_id, 64)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let version = sanitize_opt(payload.version, 64);
    let os_id = sanitize_opt(payload.os_id, 64);
    let os_version = sanitize_opt(payload.os_version, 64);
    let arch = sanitize_opt(payload.arch, 64);
    let step = sanitize_opt(payload.step, 128);
    let error_message = sanitize_opt(payload.error_message, 512);

    sqlx::query(
        r#"
        INSERT INTO install_events (
            install_id, install_type, status, version,
            os_id, os_version, arch, step, exit_code, error_message
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        "#,
    )
    .bind(&install_id)
    .bind(&install_type)
    .bind(&status)
    .bind(&version)
    .bind(&os_id)
    .bind(&os_version)
    .bind(&arch)
    .bind(&step)
    .bind(payload.exit_code)
    .bind(&error_message)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok((
        StatusCode::ACCEPTED,
        Json(ApiResponse::ok(IngestInstallEventResponse { accepted: true })),
    ))
}

/// GET /api/admin/telemetry/installs/summary
async fn get_install_summary(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(query): Query<SummaryQuery>,
) -> Result<Json<ApiResponse<InstallAnalyticsSummary>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let days = query.days.filter(|&d| d > 0).map(|d| d.clamp(1, 3650));
    let daily_days = days.unwrap_or(30).clamp(1, 90);

    #[derive(sqlx::FromRow)]
    struct CountsRow {
        fresh_installs: i64,
        reinstalls: i64,
        worker_installs: i64,
        failed_installs: i64,
        failed_shipyard_installs: i64,
        failed_worker_installs: i64,
        total_events: i64,
    }

    let counts: CountsRow = sqlx::query_as(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE install_type = 'fresh_install' AND status = 'succeeded') AS fresh_installs,
            COUNT(*) FILTER (WHERE install_type = 'reinstall' AND status = 'succeeded') AS reinstalls,
            COUNT(*) FILTER (WHERE install_type = 'worker_install' AND status = 'succeeded') AS worker_installs,
            COUNT(*) FILTER (WHERE status = 'failed') AS failed_installs,
            COUNT(*) FILTER (WHERE install_type IN ('fresh_install', 'reinstall') AND status = 'failed') AS failed_shipyard_installs,
            COUNT(*) FILTER (WHERE install_type = 'worker_install' AND status = 'failed') AS failed_worker_installs,
            COUNT(*) AS total_events
        FROM install_events
        WHERE ($1::BIGINT IS NULL OR created_at >= NOW() - make_interval(days => $1::INT))
        "#,
    )
    .bind(days)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let by_os: Vec<BreakdownBucket> = sqlx::query_as(
        r#"
        SELECT COALESCE(NULLIF(os_id, ''), 'unknown') AS label, COUNT(*) AS count
        FROM install_events
        WHERE ($1::BIGINT IS NULL OR created_at >= NOW() - make_interval(days => $1::INT))
        GROUP BY label
        ORDER BY count DESC, label ASC
        LIMIT 10
        "#,
    )
    .bind(days)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let by_version: Vec<BreakdownBucket> = sqlx::query_as(
        r#"
        SELECT COALESCE(NULLIF(version, ''), 'unknown') AS label, COUNT(*) AS count
        FROM install_events
        WHERE install_type IN ('fresh_install', 'reinstall')
          AND ($1::BIGINT IS NULL OR created_at >= NOW() - make_interval(days => $1::INT))
        GROUP BY label
        ORDER BY count DESC, label ASC
        LIMIT 10
        "#,
    )
    .bind(days)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let by_failed_step: Vec<BreakdownBucket> = sqlx::query_as(
        r#"
        SELECT COALESCE(NULLIF(step, ''), 'unknown') AS label, COUNT(*) AS count
        FROM install_events
        WHERE status = 'failed'
          AND ($1::BIGINT IS NULL OR created_at >= NOW() - make_interval(days => $1::INT))
        GROUP BY label
        ORDER BY count DESC, label ASC
        LIMIT 10
        "#,
    )
    .bind(days)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let daily: Vec<DailyInstallBucket> = sqlx::query_as(
        r#"
        WITH days AS (
            SELECT generate_series(
                CURRENT_DATE - ($1::INT - 1),
                CURRENT_DATE,
                INTERVAL '1 day'
            )::DATE AS day
        )
        SELECT
            to_char(d.day, 'YYYY-MM-DD') AS date,
            COALESCE(COUNT(e.id) FILTER (WHERE e.install_type = 'fresh_install' AND e.status = 'succeeded'), 0) AS fresh_installs,
            COALESCE(COUNT(e.id) FILTER (WHERE e.install_type = 'reinstall' AND e.status = 'succeeded'), 0) AS reinstalls,
            COALESCE(COUNT(e.id) FILTER (WHERE e.install_type = 'worker_install' AND e.status = 'succeeded'), 0) AS worker_installs,
            COALESCE(COUNT(e.id) FILTER (WHERE e.status = 'failed'), 0) AS failed_installs
        FROM days d
        LEFT JOIN install_events e
            ON e.created_at >= d.day::TIMESTAMPTZ
           AND e.created_at < (d.day + 1)::TIMESTAMPTZ
        GROUP BY d.day
        ORDER BY d.day ASC
        "#,
    )
    .bind(daily_days as i32)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(InstallAnalyticsSummary {
        fresh_installs: counts.fresh_installs,
        reinstalls: counts.reinstalls,
        worker_installs: counts.worker_installs,
        failed_installs: counts.failed_installs,
        failed_shipyard_installs: counts.failed_shipyard_installs,
        failed_worker_installs: counts.failed_worker_installs,
        total_events: counts.total_events,
        by_os,
        by_version,
        by_failed_step,
        daily,
    })))
}

/// GET /api/admin/telemetry/installs
async fn list_install_events(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(query): Query<ListEventsQuery>,
) -> Result<Json<ApiResponse<ListInstallEventsResponse>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;

    let page = query.page.unwrap_or(1).max(1);
    let limit = query.limit.unwrap_or(25).clamp(1, 200);
    let offset = (page - 1) * limit;

    let install_type = query
        .install_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && ALLOWED_TYPES.contains(s))
        .map(str::to_string);
    let status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && ALLOWED_STATUSES.contains(s))
        .map(str::to_string);

    let total: (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM install_events
        WHERE ($1::TEXT IS NULL OR install_type = $1)
          AND ($2::TEXT IS NULL OR status = $2)
        "#,
    )
    .bind(&install_type)
    .bind(&status)
    .fetch_one(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let items: Vec<InstallEventRow> = sqlx::query_as(
        r#"
        SELECT
            id, install_id, install_type, status, version,
            os_id, os_version, arch, step, exit_code, error_message, created_at
        FROM install_events
        WHERE ($1::TEXT IS NULL OR install_type = $1)
          AND ($2::TEXT IS NULL OR status = $2)
        ORDER BY created_at DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(&install_type)
    .bind(&status)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    Ok(Json(ApiResponse::ok(ListInstallEventsResponse {
        items,
        total: total.0,
        page,
        limit,
    })))
}
