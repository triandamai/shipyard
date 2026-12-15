use std::sync::atomic::Ordering;

use axum::{
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use shipyard_common::types::ApiResponse;

use crate::AppState;

/// Returns `true` when an incoming HTTP request is safe to serve while
/// read-only maintenance mode is active (during server backup/migration).
pub fn is_allowed_during_maintenance(method: &Method, path: &str) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }

    let norm = path.strip_prefix("/api").unwrap_or(path);
    norm == "/health"
        || norm == "/status"
        || norm.starts_with("/_dormant")
        || norm.starts_with("/_errors/")
        || norm.starts_with("/internal/")
        || norm.starts_with("/auth/")
        || norm.starts_with("/setup/")
        || norm == "/setup"
        || norm.starts_with("/admin/migration")
        || norm.starts_with("/migration/pull")
}

/// Blocks mutating API & integration requests with HTTP 503 (`MAINTENANCE_MODE`)
/// while `state.maintenance_mode` is `true`, leaving read-only requests, auth,
/// setup/restore, migration endpoints, health, and internal node callbacks active.
pub async fn maintenance_gate_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if state.maintenance_mode.load(Ordering::Relaxed)
        && !is_allowed_during_maintenance(req.method(), req.uri().path())
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ApiResponse::<()>::err(
                "MAINTENANCE_MODE",
                "Shipyard is in read-only maintenance mode (migration in progress). Try again once maintenance mode is disabled.",
            )),
        )
            .into_response();
    }

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_safe_read_methods_everywhere() {
        for m in [Method::GET, Method::HEAD, Method::OPTIONS] {
            assert!(is_allowed_during_maintenance(&m, "/api/projects"));
            assert!(is_allowed_during_maintenance(&m, "/projects/123"));
            assert!(is_allowed_during_maintenance(&m, "/v2/"));
        }
    }

    #[test]
    fn allows_auth_setup_migration_and_internal_mutations() {
        for path in [
            "/auth/login",
            "/api/auth/login",
            "/auth/register",
            "/setup/restore",
            "/api/setup/restore",
            "/setup/init",
            "/admin/migration/maintenance",
            "/api/admin/migration/export",
            "/api/admin/migration/upload",
            "/admin/migration/import",
            "/admin/migration/reconcile",
            "/admin/migration/verify",
            "/internal/node-metrics",
            "/_dormant/wake",
            "/health",
        ] {
            assert!(
                is_allowed_during_maintenance(&Method::POST, path),
                "expected POST {path} to be allowed"
            );
        }
        assert!(is_allowed_during_maintenance(
            &Method::DELETE,
            "/api/admin/migration/jobs/00000000-0000-0000-0000-000000000000"
        ));
    }

    #[test]
    fn blocks_app_and_integration_mutations() {
        for (method, path) in [
            (Method::POST, "/projects"),
            (Method::POST, "/api/projects"),
            (Method::POST, "/services/123/deploy"),
            (Method::PUT, "/api/services/123/envs"),
            (Method::PATCH, "/api/projects/123"),
            (Method::DELETE, "/api/services/123"),
            (Method::POST, "/webhooks/github/123"),
            (Method::POST, "/api/webhooks/github/123"),
            (Method::POST, "/integration/orgs/acme/apps"),
            (Method::POST, "/openapi/v1/integration/orgs/acme/apps"),
            (Method::POST, "/orgs/acme/apps/web/publish"),
        ] {
            assert!(
                !is_allowed_during_maintenance(&method, path),
                "expected {method} {path} to be blocked"
            );
        }
    }
}
