use axum::{
    routing::get,
    Router,
    Json,
};

use crate::AppState;
use crate::admin;
use crate::alerts;
use crate::auth;
use crate::compose;
use crate::setup;
use crate::orgs;
use crate::projects;
use crate::services;
use crate::resources;
use crate::containers;
use crate::deployments;
use crate::topology;
use crate::logs;
use crate::templates;
use crate::webhooks;
use crate::settings;
use crate::shorthand;
use crate::dbclient;
use crate::static_site;
use crate::git_providers;
use crate::cloudflare_connections;
use crate::billing;
use crate::nodes;
use crate::plans;
use crate::edge_functions;
use crate::artifactory;
use crate::artifact_source;
use crate::sandbox_runtime;
use crate::static_deployments;
use crate::transfers;
use crate::telemetry;
use crate::watcher_api;
use shipyard_common::types::ApiResponse;

/// Build the main API router with all route groups.
///
/// Route groups completed by milestone:
/// - /auth/*  (Milestone 2.1)
/// - /setup/* (Milestone 2.2)
/// - /orgs/*  (Milestone 2.3)
/// - /projects/* (Milestone 2.4–2.9)
/// - /webhooks/* (Milestone 2.10)
///
/// NOTE: The `setup::require_initialized_middleware` is applied in main.rs
/// via `axum::middleware::from_fn_with_state(state.clone(), ...)` after the
/// router is built, so the real AppState is available.
pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/status", get(api_status))
        .nest("/auth", auth::routes::routes())
        .merge(auth::oauth::routes())
        .nest("/setup", setup::routes())
        .nest("/migration", admin::migration::public_pull_routes())
        .nest("/orgs", orgs::routes())
        // Public invite routes — no auth required
        .nest("/invite", orgs::public_routes())
        // Projects — /orgs/:org_id/projects/...
        .nest("/orgs/:org_id", projects::routes())
        // Services — /projects/:project_id/services/...
        .merge(services::routes())
        // Domains, Volumes, Networks
        .merge(resources::routes())
        // Containers & Docker events
        .merge(containers::routes())
        // Deployments — /projects/:project_id/services/:service_id/deploy, /deployments, etc.
        .merge(deployments::routes())
        // Dormancy — POST /projects/:project_id/wake
        .merge(crate::dormancy::routes::routes())
        // Topology — /projects/:project_id/topology
        .nest("/projects/:project_id", topology::routes())
        // Logs & Replicas — /services/:service_id/logs, /replicas, /logs/stream
        .merge(logs::routes())
        // Templates — /templates, /templates/:id
        .merge(templates::routes())
        // Webhooks — /webhooks/github/:service_id/:token, etc.
        .nest("/webhooks", webhooks::routes())
        // Docker Compose import — /projects/:project_id/compose/import
        .merge(compose::routes())
        // Platform settings — /settings
        .merge(settings::routes())
        // Shorthand service routes — /services/:id/... (no project prefix)
        .merge(shorthand::routes())
        // DB client — /services/:service_id/db/meta, /db/query
        .merge(dbclient::routes())
        // Static site — /services/:service_id/static/config, /static/upload
        .merge(static_site::routes())
        // Generic Static Artifact Deployments — /static/orgs/..., /static/projects/...
        .merge(static_deployments::api_routes())
        // Static Serving — /dpl/:id/..., /alias/:id/:alias/...
        .merge(static_deployments::serving_routes())
        // Ownership Transfers — /orgs/search, /orgs/:org_id/projects/:project_id/transfer, /services/:service_id/transfer, etc.
        .merge(transfers::routes())
        // Artifact source — /services/:service_id/artifact-source
        .merge(artifact_source::routes())
        // Sandbox runtime — /apps/:service_id/sandbox/{start,stop,heartbeat}
        .merge(sandbox_runtime::routes::routes())
        // Sandbox runtime — /projects/:project_id/apps (create app from template)
        .merge(sandbox_runtime::routes::project_routes())
        // Git providers — org-scoped Git integrations
        .merge(git_providers::routes())
        .merge(cloudflare_connections::routes())
        // Billing webhook — /billing/webhooks
        .merge(billing::routes())
        // Billing org routes — /orgs/:org_id/billing
        .nest("/orgs/:org_id", billing::org_routes())
        // Nodes — /orgs/:org_id/nodes
        .nest("/orgs/:org_id", nodes::routes())
        // Edge functions — /orgs/:org_id/edge-functions
        .nest("/orgs/:org_id/edge-functions", edge_functions::routes())
        // Internal: runtime container endpoints — /internal/...
        .nest("/internal", edge_functions::internal_routes())
        // Internal: node agent callbacks — /internal/node-agent/...
        .nest("/internal", alerts::internal_routes())
        // Internal: Swarm node metrics ingestion — /api/internal/node-metrics
        .nest("/internal", crate::node_metrics::internal_routes())
        // Plans — GET /plans (public, no auth)
        .merge(plans::routes())
        // Artifactory — /orgs/:org_id/registry/...
        .nest("/orgs/:org_id/registry", artifactory::routes())
        // Admin Artifactory — /admin/registry/...
        .nest("/admin/registry", artifactory::admin_routes())
        // Admin integrations (Nomi keys) — /admin/integrations/...
        .nest("/admin/integrations", crate::integration::keys::admin_routes())
        // Platform integrations (ship_int_ keys) — accessible via /api/...
        .nest("/integration", crate::integration::routes())
        .nest("/integrations", crate::integration::routes())
        .nest("/openapi/v1/integration", crate::integration::routes())
        // Public anonymous install telemetry — POST /telemetry/install
        .nest("/telemetry", telemetry::public_routes())
        // Admin install analytics — /admin/telemetry/...
        .nest("/admin/telemetry", telemetry::admin_routes())
        // Admin event watcher — /admin/watcher/...
        .nest("/admin/watcher", watcher_api::routes())
        // Admin — /admin/...
        .nest("/admin", admin::routes())
}

async fn api_status() -> Json<ApiResponse<serde_json::Value>> {
    Json(ApiResponse::ok(serde_json::json!({
        "name": "Shipyard PaaS",
        "version": env!("CARGO_PKG_VERSION"),
        "initialized": false,
    })))
}
