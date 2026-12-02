//! Dashboard wake endpoint: `POST /projects/:project_id/wake`.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::post,
    Json, Router,
};
use uuid::Uuid;

use shipyard_common::error::AppError;
use shipyard_common::types::ApiResponse;

use super::lifecycle::{env_state, spawn_wake, WakeOutcome};
use crate::auth::AuthUser;
use crate::error::ApiAppError;
use crate::middleware::rbac::require_org_member;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/projects/:project_id/wake", post(wake_project))
}

/// Pure decision: the HTTP status and reported state for a wake request.
/// `dormant` is whether `dormant_at` is set; `waking` whether a wake is running.
fn wake_response(dormant: bool, waking: bool, outcome: impl FnOnce() -> WakeOutcome) -> (StatusCode, &'static str) {
    if !dormant && !waking {
        return (StatusCode::OK, "running");
    }
    match outcome() {
        WakeOutcome::Woken | WakeOutcome::InProgress => (StatusCode::ACCEPTED, "waking"),
        WakeOutcome::AlreadyAwake => (StatusCode::OK, "running"),
    }
}

/// POST /projects/:project_id/wake
async fn wake_project(
    auth_user: AuthUser,
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<ApiResponse<serde_json::Value>>), ApiAppError> {
    // Same gate as start_service: membership of the project's org.
    let row: Option<(Uuid, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as("SELECT org_id, dormant_at FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;
    let (org_id, dormant_at) = row
        .ok_or_else(|| ApiAppError(AppError::NotFound(format!("Project '{project_id}' not found"))))?;
    require_org_member(&state.db, auth_user.user_id, org_id).await.map_err(ApiAppError)?;

    let waking = env_state(None, project_id) == "waking";
    if dormant_at.is_some() || waking {
        // Waking starts containers: same billing gate as a deploy or restart.
        crate::deployments::check_billing_for_org(&state.db, org_id).await?;
    }
    let (status, st) = wake_response(dormant_at.is_some(), waking, || spawn_wake(state.clone(), project_id));
    Ok((status, Json(ApiResponse::ok(serde_json::json!({ "state": st })))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_env_is_not_woken() {
        let (s, st) = wake_response(false, false, || panic!("must not spawn"));
        assert_eq!((s, st), (StatusCode::OK, "running"));
    }

    #[test]
    fn dormant_env_wakes() {
        assert_eq!(wake_response(true, false, || WakeOutcome::Woken), (StatusCode::ACCEPTED, "waking"));
        assert_eq!(wake_response(true, false, || WakeOutcome::InProgress), (StatusCode::ACCEPTED, "waking"));
    }

    #[test]
    fn already_waking_reports_waking() {
        assert_eq!(wake_response(false, true, || WakeOutcome::InProgress), (StatusCode::ACCEPTED, "waking"));
    }
}
