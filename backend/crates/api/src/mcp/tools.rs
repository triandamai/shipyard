//! Shipyard MCP tools (26 high-signal operational + Nomi integration tools).
//!
//! Security guarantee: secret values (`service_envs.value_encrypted`,
//! `secrets.value_encrypted`, `secrets:reveal`) are NEVER exposed through MCP.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use shipyard_db::models::{Container, Deployment, DeploymentStep, Domain, Service};
use shipyard_engine::DeploymentEngine;
use shipyard_mcp::{CallToolResult, McpError, ToolAnnotations, ToolDefinition};
use shipyard_observability::{
    LogQuery, LogQueryParams, LogStatsParams, LogStatsQuery, LogStore, PgLogStore, Scope,
};
use shipyard_watcher::EventFilter;

use super::auth::McpCaller;
use crate::integration::{normalize_deploy_status, normalize_step_status, step_phase};
use crate::AppState;

fn ro_annotations(title: &str) -> Option<ToolAnnotations> {
    Some(ToolAnnotations {
        title: Some(title.to_string()),
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        ..Default::default()
    })
}

fn mut_annotations(title: &str, idempotent: bool, destructive: bool) -> Option<ToolAnnotations> {
    Some(ToolAnnotations {
        title: Some(title.to_string()),
        read_only_hint: Some(false),
        destructive_hint: Some(destructive),
        idempotent_hint: Some(idempotent),
        ..Default::default()
    })
}

fn tool(
    name: &str,
    description: &str,
    input_schema: Value,
    annotations: Option<ToolAnnotations>,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        description: Some(description.to_string()),
        input_schema,
        annotations,
    }
}

pub fn tool_definitions(caller: &McpCaller) -> Vec<ToolDefinition> {
    let mut list = vec![
        tool(
            "shipyard_whoami",
            "Return the authenticated MCP caller identity, credential kind, scopes, and accessible organizations.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ro_annotations("Caller Identity"),
        ),
        tool(
            "shipyard_list_orgs",
            "List organizations accessible to the current caller.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ro_annotations("List Organizations"),
        ),
        tool(
            "shipyard_get_org",
            "Get organization details, active quota/plan, projects, and Nomi apps.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string", "description": "Organization UUID, slug, or integration external_id" }
                },
                "required": ["org"]
            }),
            ro_annotations("Get Organization"),
        ),
        tool(
            "shipyard_list_plans",
            "List enabled Shipyard hosting plans and their resource limits.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ro_annotations("List Plans"),
        ),
        tool(
            "shipyard_list_projects",
            "List projects (environments) inside an organization.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string", "description": "Organization UUID, slug, or external_id" }
                },
                "required": ["org"]
            }),
            ro_annotations("List Projects"),
        ),
        tool(
            "shipyard_list_services",
            "List services within a project or across an entire organization.",
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project UUID (preferred when known)" },
                    "org": { "type": "string", "description": "Organization UUID, slug, or external_id (used when project_id is omitted)" }
                }
            }),
            ro_annotations("List Services"),
        ),
        tool(
            "shipyard_get_service",
            "Get service configuration, domains, container replicas, recent deployments, and env var NAMES only (secret values are never exposed).",
            json!({
                "type": "object",
                "properties": {
                    "service_id": { "type": "string", "description": "Service UUID" }
                },
                "required": ["service_id"]
            }),
            ro_annotations("Get Service"),
        ),
        tool(
            "shipyard_list_deployments",
            "List recent deployments for a service.",
            json!({
                "type": "object",
                "properties": {
                    "service_id": { "type": "string", "description": "Service UUID" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Max rows (default 20)" }
                },
                "required": ["service_id"]
            }),
            ro_annotations("List Deployments"),
        ),
        tool(
            "shipyard_get_deployment",
            "Inspect a deployment with normalized status, step phases, and recent build/deploy logs.",
            json!({
                "type": "object",
                "properties": {
                    "deployment_id": { "type": "string", "description": "Deployment UUID" }
                },
                "required": ["deployment_id"]
            }),
            ro_annotations("Get Deployment"),
        ),
        tool(
            "shipyard_trigger_deploy",
            "Trigger a new deployment for a service (respects billing and parallelism limits).",
            json!({
                "type": "object",
                "properties": {
                    "service_id": { "type": "string", "description": "Service UUID" },
                    "source_ref": { "type": "string", "description": "Optional source ref label (default: 'mcp')" }
                },
                "required": ["service_id"]
            }),
            mut_annotations("Trigger Deployment", false, false),
        ),
        tool(
            "shipyard_service_action",
            "Control a service lifecycle: start, stop, restart, or redeploy.",
            json!({
                "type": "object",
                "properties": {
                    "service_id": { "type": "string", "description": "Service UUID" },
                    "action": { "type": "string", "enum": ["start", "stop", "restart", "redeploy"] }
                },
                "required": ["service_id", "action"]
            }),
            mut_annotations("Service Lifecycle Action", false, false),
        ),
        tool(
            "shipyard_query_logs",
            "Query coalesced, secret-masked multi-line logs across an org, project, or service.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string", "description": "Organization identifier (optional when project_id or service_id is passed)" },
                    "project_id": { "type": "string" },
                    "service_id": { "type": "string" },
                    "level": { "type": "string", "description": "Comma-separated levels: debug,info,warn,error" },
                    "source": { "type": "string", "description": "Comma-separated sources: app,traefik,backend,build" },
                    "search": { "type": "string", "description": "Case-insensitive keyword filter" },
                    "since_minutes": { "type": "integer", "minimum": 1, "maximum": 10080, "description": "Lookback minutes (default 60)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max entries (default 50)" }
                }
            }),
            ro_annotations("Query Multi-Line Logs"),
        ),
        tool(
            "shipyard_log_stats",
            "Return hourly/daily log volume and error counts for an org, project, or service.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string", "description": "Organization identifier" },
                    "project_id": { "type": "string" },
                    "service_id": { "type": "string" },
                    "since_minutes": { "type": "integer", "minimum": 1, "maximum": 10080, "description": "Lookback minutes (default 60)" }
                }
            }),
            ro_annotations("Log Statistics"),
        ),
        tool(
            "shipyard_watcher_status",
            "Inspect shipyard-watcher active event sources, handlers, and visible event counts.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ro_annotations("Watcher Status"),
        ),
        tool(
            "shipyard_watcher_events",
            "Read recent Shipyard platform/container/resource spike watcher events (scoped to your accessible organizations).",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Comma-separated event patterns (e.g. 'deployment.*,container.*,resource.*' or '*')" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max events (default 50)" }
                }
            }),
            ro_annotations("Watcher Events"),
        ),
    ];

    // Integration-only org/quota provisioning tools (for ship_int_... keys like Nomi)
    if caller.is_integration() {
        list.push(tool(
            "nomi_upsert_org",
            "Idempotently create or update an integration-managed organization (PUT /orgs/{org}).",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string", "description": "External org ID" },
                    "name": { "type": "string", "description": "Display name" },
                    "plan": { "type": "string", "description": "Optional plan slug or UUID" },
                    "sub_status": { "type": "string", "enum": ["active", "past_due", "canceled", "trialing"] },
                    "quota": { "type": "object", "description": "Optional quota overrides" },
                    "labels": { "type": "object", "description": "Optional string labels" }
                },
                "required": ["org", "name"]
            }),
            mut_annotations("Nomi Upsert Org", true, false),
        ));
        list.push(tool(
            "nomi_update_org_quota",
            "Update an integration org's plan, billing status, or quota overrides (PUT /orgs/{org}/quota).",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "plan": { "type": "string" },
                    "sub_status": { "type": "string", "enum": ["active", "past_due", "canceled", "trialing"] },
                    "quota": { "type": "object" }
                },
                "required": ["org"]
            }),
            mut_annotations("Nomi Update Org Quota", true, false),
        ));
    }

    // Nomi App / Publish / Domain / Secret-ref tools (supported by Integration keys, Org keys with write/admin, and Dashboard users)
    list.extend([
        tool(
            "nomi_upsert_app",
            "Idempotently create or rename an app, optionally provisioning its shared Postgres dev database (returns secret refs only).",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string", "description": "App key slug (a-z0-9-)" },
                    "name": { "type": "string" },
                    "dev_database": { "type": "boolean", "description": "Provision dev Postgres DB on create" }
                },
                "required": ["org", "app", "name"]
            }),
            mut_annotations("Nomi Upsert App", true, false),
        ),
        tool(
            "nomi_get_app",
            "Get a Nomi app, its environments, live URLs, and dev database metadata.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string" }
                },
                "required": ["org", "app"]
            }),
            ro_annotations("Nomi Get App"),
        ),
        tool(
            "nomi_get_env",
            "Get a Nomi app environment's latest publish status, services, URLs, and domain.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string" },
                    "env": { "type": "string" }
                },
                "required": ["org", "app", "env"]
            }),
            ro_annotations("Nomi Get Environment"),
        ),
        tool(
            "nomi_publish",
            "Publish an app environment using a manifest (supports manifest.source_url or re-applying to the previous source). Poll nomi_get_publish >= 3s.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string" },
                    "env": { "type": "string" },
                    "manifest": { "type": "object", "description": "Shipyard integration publish manifest (services, domain, database, source_url, labels)" }
                },
                "required": ["org", "app", "env", "manifest"]
            }),
            mut_annotations("Nomi Publish", false, false),
        ),
        tool(
            "nomi_get_publish",
            "Poll a publish job status, step progress, and live URLs.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "publish_id": { "type": "string" }
                },
                "required": ["org", "publish_id"]
            }),
            ro_annotations("Nomi Get Publish"),
        ),
        tool(
            "nomi_check_domain",
            "Check availability and get candidate suggestions for a hostname or subdomain.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "hostname": { "type": "string", "description": "Full hostname (e.g. todo.nomi.app)" },
                    "subdomain": { "type": "string", "description": "Subdomain label when base domain is configured" }
                },
                "required": ["org"]
            }),
            ro_annotations("Nomi Check Domain"),
        ),
        tool(
            "nomi_set_domain",
            "Assign or move an environment's custom hostname without republishing.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string" },
                    "env": { "type": "string" },
                    "hostname": { "type": "string" }
                },
                "required": ["org", "app", "env", "hostname"]
            }),
            mut_annotations("Nomi Set Domain", true, false),
        ),
        tool(
            "nomi_manage_secrets",
            "List, server-generate, or delete app/env secret refs (NEVER reveals secret values over MCP).",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string" },
                    "action": { "type": "string", "enum": ["list", "generate", "delete"] },
                    "name": { "type": "string", "description": "Env var name (required for generate/delete)" },
                    "env": { "type": "string", "description": "Optional environment scope" },
                    "generate": { "type": "string", "enum": ["password", "hex32", "base64_32", "uuid"], "description": "Generator kind (default: hex32)" }
                },
                "required": ["org", "app", "action"]
            }),
            mut_annotations("Nomi Manage Secret Refs", false, false),
        ),
        tool(
            "nomi_env_action",
            "Operate a Nomi environment: restart, wake, rollback a service, inspect usage, or delete_env.",
            json!({
                "type": "object",
                "properties": {
                    "org": { "type": "string" },
                    "app": { "type": "string" },
                    "env": { "type": "string" },
                    "action": { "type": "string", "enum": ["restart", "wake", "rollback", "usage", "delete_env"] },
                    "service": { "type": "string", "description": "Service name (required for rollback)" }
                },
                "required": ["org", "app", "env", "action"]
            }),
            mut_annotations("Nomi Environment Action", false, true),
        ),
    ]);

    list
}

pub async fn execute_tool(
    state: &AppState,
    caller: &McpCaller,
    name: &str,
    args: Value,
) -> Result<CallToolResult, McpError> {
    match name {
        "shipyard_whoami" => whoami(state, caller).await,
        "shipyard_list_orgs" => list_orgs(state, caller).await,
        "shipyard_get_org" => get_org(state, caller, &req_str(&args, "org")?).await,
        "shipyard_list_plans" => list_plans(state).await,
        "shipyard_list_projects" => list_projects(state, caller, &req_str(&args, "org")?).await,
        "shipyard_list_services" => list_services(state, caller, &args).await,
        "shipyard_get_service" => {
            let sid = req_uuid(&args, "service_id")?;
            get_service(state, caller, sid).await
        }
        "shipyard_list_deployments" => list_deployments(state, caller, &args).await,
        "shipyard_get_deployment" => {
            let did = req_uuid(&args, "deployment_id")?;
            get_deployment(state, caller, did).await
        }
        "shipyard_trigger_deploy" => trigger_deploy(state, caller, &args).await,
        "shipyard_service_action" => service_action(state, caller, &args).await,
        "shipyard_query_logs" => query_logs(state, caller, &args).await,
        "shipyard_log_stats" => log_stats(state, caller, &args).await,
        "shipyard_watcher_status" => watcher_status(state, caller).await,
        "shipyard_watcher_events" => watcher_events(state, caller, &args).await,
        "nomi_upsert_org" => nomi_upsert_org(state, caller, &args).await,
        "nomi_update_org_quota" => nomi_update_org_quota(state, caller, &args).await,
        "nomi_upsert_app" => nomi_upsert_app(state, caller, &args).await,
        "nomi_get_app" => {
            let org = req_str(&args, "org")?;
            let app = req_str(&args, "app")?;
            let uri = format!(
                "/orgs/{}/apps/{}",
                urlencoding::encode(&org),
                urlencoding::encode(&app)
            );
            dispatch_integration(state, caller, Method::GET, &uri, None).await
        }
        "nomi_get_env" => {
            let org = req_str(&args, "org")?;
            let app = req_str(&args, "app")?;
            let env = req_str(&args, "env")?;
            let uri = format!(
                "/orgs/{}/apps/{}/envs/{}",
                urlencoding::encode(&org),
                urlencoding::encode(&app),
                urlencoding::encode(&env)
            );
            dispatch_integration(state, caller, Method::GET, &uri, None).await
        }
        "nomi_publish" => nomi_publish(state, caller, &args).await,
        "nomi_get_publish" => {
            let org = req_str(&args, "org")?;
            let pid = req_str(&args, "publish_id")?;
            let uri = format!(
                "/orgs/{}/publishes/{}",
                urlencoding::encode(&org),
                urlencoding::encode(&pid)
            );
            dispatch_integration(state, caller, Method::GET, &uri, None).await
        }
        "nomi_check_domain" => nomi_check_domain(state, caller, &args).await,
        "nomi_set_domain" => {
            let org = req_str(&args, "org")?;
            let app = req_str(&args, "app")?;
            let env = req_str(&args, "env")?;
            let hostname = req_str(&args, "hostname")?;
            let uri = format!(
                "/orgs/{}/apps/{}/envs/{}/domain",
                urlencoding::encode(&org),
                urlencoding::encode(&app),
                urlencoding::encode(&env)
            );
            dispatch_integration(
                state,
                caller,
                Method::PUT,
                &uri,
                Some(json!({ "hostname": hostname })),
            )
            .await
        }
        "nomi_manage_secrets" => nomi_manage_secrets(state, caller, &args).await,
        "nomi_env_action" => nomi_env_action(state, caller, &args).await,
        _ => Err(McpError::NotFound(format!("Unknown tool: {name}"))),
    }
}

// ─── Argument helpers ─────────────────────────────────────────────────────────

fn req_str(args: &Value, key: &str) -> Result<String, McpError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| McpError::InvalidParams(format!("'{key}' (non-empty string) is required")))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn req_uuid(args: &Value, key: &str) -> Result<Uuid, McpError> {
    let raw = req_str(args, key)?;
    Uuid::parse_str(&raw)
        .map_err(|_| McpError::InvalidParams(format!("'{key}' must be a valid UUID")))
}

fn opt_uuid(args: &Value, key: &str) -> Result<Option<Uuid>, McpError> {
    match opt_str(args, key) {
        None => Ok(None),
        Some(raw) => Uuid::parse_str(&raw)
            .map(Some)
            .map_err(|_| McpError::InvalidParams(format!("'{key}' must be a valid UUID"))),
    }
}

fn db_err(e: sqlx::Error) -> McpError {
    McpError::Internal(format!("Database error: {e}"))
}

// ─── Core Shipyard tools ──────────────────────────────────────────────────────

pub(crate) async fn whoami(state: &AppState, caller: &McpCaller) -> Result<CallToolResult, McpError> {
    let org_ids = caller.accessible_org_ids(&state.db).await?;
    let orgs: Vec<(Uuid, String, String, Option<String>)> = match &org_ids {
        None => sqlx::query_as(
            "SELECT id, name, slug, external_id FROM organizations ORDER BY created_at DESC LIMIT 100",
        )
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?,
        Some(ids) if ids.is_empty() => Vec::new(),
        Some(ids) => sqlx::query_as(
            "SELECT id, name, slug, external_id FROM organizations WHERE id = ANY($1) ORDER BY created_at DESC",
        )
        .bind(ids)
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?,
    };

    Ok(CallToolResult::json(&json!({
        "kind": caller.kind_label(),
        "actor_name": caller.actor_name(),
        "actor_id": caller.actor_id(),
        "scopes": caller.scopes_list(),
        "can_read": caller.can_read(),
        "can_deploy": caller.can_deploy(),
        "can_manage": caller.can_manage(),
        "orgs": orgs.into_iter().map(|(id, name, slug, external_id)| json!({
            "id": id,
            "name": name,
            "slug": slug,
            "external_id": external_id,
        })).collect::<Vec<_>>()
    })))
}

pub(crate) async fn list_orgs(state: &AppState, caller: &McpCaller) -> Result<CallToolResult, McpError> {
    if !caller.can_read() {
        return Err(McpError::Forbidden("Caller lacks read scope".into()));
    }
    let org_ids = caller.accessible_org_ids(&state.db).await?;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(Uuid, String, String, Option<String>, Option<String>, Option<String>, DateTime<Utc>)> = match &org_ids {
        None => sqlx::query_as(
            "SELECT o.id, o.name, o.slug, o.external_id, o.integration, p.name, o.created_at
             FROM organizations o
             LEFT JOIN plans p ON p.id = o.plan_id
             ORDER BY o.created_at DESC LIMIT 200",
        )
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?,
        Some(ids) if ids.is_empty() => Vec::new(),
        Some(ids) => sqlx::query_as(
            "SELECT o.id, o.name, o.slug, o.external_id, o.integration, p.name, o.created_at
             FROM organizations o
             LEFT JOIN plans p ON p.id = o.plan_id
             WHERE o.id = ANY($1)
             ORDER BY o.created_at DESC",
        )
        .bind(ids)
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?,
    };

    let out: Vec<Value> = rows
        .into_iter()
        .map(|(id, name, slug, external_id, integration, plan, created_at)| {
            json!({
                "id": id,
                "name": name,
                "slug": slug,
                "external_id": external_id,
                "integration": integration,
                "plan": plan,
                "created_at": created_at,
            })
        })
        .collect();

    Ok(CallToolResult::json(&out))
}

pub(crate) async fn get_org(
    state: &AppState,
    caller: &McpCaller,
    org_ident: &str,
) -> Result<CallToolResult, McpError> {
    let org_id = caller.resolve_org_id(&state.db, org_ident).await?;
    caller.require_org_read(&state.db, org_id).await?;

    #[allow(clippy::type_complexity)]
    let org_row: (
        Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<i32>,
        Option<i32>,
        Option<i32>,
        DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT o.id, o.name, o.slug, o.external_id, o.integration,
                COALESCE(p.name, op.name), b.sub_status,
                q.max_projects, q.max_replicas, q.cpu_cores, q.memory_mb,
                o.created_at
         FROM organizations o
         LEFT JOIN org_billing b ON b.org_id = o.id
         LEFT JOIN org_quota q ON q.org_id = o.id
         LEFT JOIN plans p ON p.id = COALESCE(b.plan_id, q.plan_id, o.plan_id)
         LEFT JOIN plans op ON op.id = o.plan_id
         WHERE o.id = $1",
    )
    .bind(org_id)
    .fetch_one(&state.db)
    .await
    .map_err(db_err)?;

    let projects: Vec<(Uuid, String, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, name, slug, environment, created_at
         FROM projects WHERE org_id = $1 ORDER BY created_at DESC",
    )
    .bind(org_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    let apps: Vec<(Uuid, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, app_key, name, created_at
         FROM integration_apps WHERE org_id = $1 ORDER BY created_at DESC",
    )
    .bind(org_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    Ok(CallToolResult::json(&json!({
        "org": {
            "id": org_row.0,
            "name": org_row.1,
            "slug": org_row.2,
            "external_id": org_row.3,
            "integration": org_row.4,
            "plan": org_row.5,
            "sub_status": org_row.6,
            "quota": {
                "max_projects": org_row.7,
                "max_replicas": org_row.8,
                "cpu_cores": org_row.9,
                "memory_mb": org_row.10,
            },
            "created_at": org_row.11,
        },
        "projects": projects.into_iter().map(|(id, name, slug, environment, created_at)| json!({
            "id": id,
            "name": name,
            "slug": slug,
            "environment": environment,
            "created_at": created_at,
        })).collect::<Vec<_>>(),
        "apps": apps.into_iter().map(|(id, key, name, created_at)| json!({
            "id": id,
            "key": key,
            "name": name,
            "created_at": created_at,
        })).collect::<Vec<_>>(),
    })))
}

pub(crate) async fn list_plans(state: &AppState) -> Result<CallToolResult, McpError> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        Uuid,
        String,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        Option<i32>,
        f64,
    )> = sqlx::query_as(
        "SELECT id, name, cpu_cores, memory_mb, max_replicas, node_count,
                max_members, max_projects, max_orgs, max_parallel_deployments,
                max_git_providers, dormant_after_days, price_monthly
         FROM plans WHERE is_enabled = TRUE ORDER BY price_monthly ASC, name ASC",
    )
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    let out: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.0,
                "name": r.1,
                "cpu_cores": r.2,
                "memory_mb": r.3,
                "max_replicas": r.4,
                "node_count": r.5,
                "max_members": r.6,
                "max_projects": r.7,
                "max_orgs": r.8,
                "max_parallel_deployments": r.9,
                "max_git_providers": r.10,
                "dormant_after_days": r.11,
                "price_monthly": r.12,
            })
        })
        .collect();
    Ok(CallToolResult::json(&out))
}

async fn list_projects(
    state: &AppState,
    caller: &McpCaller,
    org_ident: &str,
) -> Result<CallToolResult, McpError> {
    let org_id = caller.resolve_org_id(&state.db, org_ident).await?;
    caller.require_org_read(&state.db, org_id).await?;

    let rows: Vec<(Uuid, String, String, Option<String>, Option<DateTime<Utc>>, DateTime<Utc>)> =
        sqlx::query_as(
            "SELECT id, name, slug, environment, dormant_at, created_at
             FROM projects WHERE org_id = $1 ORDER BY created_at DESC",
        )
        .bind(org_id)
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?;

    let out: Vec<Value> = rows
        .into_iter()
        .map(|(id, name, slug, environment, dormant_at, created_at)| {
            json!({
                "id": id,
                "org_id": org_id,
                "name": name,
                "slug": slug,
                "environment": environment,
                "dormant_at": dormant_at,
                "created_at": created_at,
            })
        })
        .collect();
    Ok(CallToolResult::json(&out))
}

async fn list_services(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    if !caller.can_read() {
        return Err(McpError::Forbidden("Caller lacks read scope".into()));
    }

    let project_id = opt_uuid(args, "project_id")?;
    let services: Vec<Service> = if let Some(pid) = project_id {
        caller.resolve_project(&state.db, pid).await?;
        sqlx::query_as(
            "SELECT id, project_id, name, slug, type, image, git_repo_url, git_branch,
                    auto_deploy, directory_path, ports, status::text AS status, replicas,
                    cpu_limit, memory_limit_mb, service_parent_id, git_deploy_strategy,
                    git_deploy_branch, git_deploy_tag_pattern, git_provider_id, icon,
                    created_at, updated_at, labels
             FROM services WHERE project_id = $1 ORDER BY created_at DESC",
        )
        .bind(pid)
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?
    } else if let Some(org_ident) = opt_str(args, "org") {
        let org_id = caller.resolve_org_id(&state.db, &org_ident).await?;
        sqlx::query_as(
            "SELECT s.id, s.project_id, s.name, s.slug, s.type, s.image, s.git_repo_url,
                    s.git_branch, s.auto_deploy, s.directory_path, s.ports,
                    s.status::text AS status, s.replicas, s.cpu_limit, s.memory_limit_mb,
                    s.service_parent_id, s.git_deploy_strategy, s.git_deploy_branch,
                    s.git_deploy_tag_pattern, s.git_provider_id, s.icon,
                    s.created_at, s.updated_at, s.labels
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE p.org_id = $1
             ORDER BY s.created_at DESC LIMIT 200",
        )
        .bind(org_id)
        .fetch_all(&state.db)
        .await
        .map_err(db_err)?
    } else {
        return Err(McpError::InvalidParams(
            "Provide either 'project_id' or 'org'".into(),
        ));
    };

    Ok(CallToolResult::json(&services))
}

pub(crate) async fn get_service(
    state: &AppState,
    caller: &McpCaller,
    service_id: Uuid,
) -> Result<CallToolResult, McpError> {
    let (org_id, _project_id) = caller.resolve_service(&state.db, service_id).await?;

    let svc: Service = sqlx::query_as(
        "SELECT id, project_id, name, slug, type, image, git_repo_url, git_branch,
                auto_deploy, directory_path, ports, status::text AS status, replicas,
                cpu_limit, memory_limit_mb, service_parent_id, git_deploy_strategy,
                git_deploy_branch, git_deploy_tag_pattern, git_provider_id, icon,
                created_at, updated_at, labels
         FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_one(&state.db)
    .await
    .map_err(db_err)?;

    let domains: Vec<Domain> = sqlx::query_as(
        "SELECT id, service_id, hostname, tls_enabled, traefik_router_name,
                cert_provider, port, created_at, cloudflare_zone_id, cloudflare_record_id
         FROM domains WHERE service_id = $1 ORDER BY created_at DESC",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    // SECURITY: Select ONLY key, is_secret, created_at — NEVER value_encrypted!
    let env_vars: Vec<(String, bool, DateTime<Utc>)> = sqlx::query_as(
        "SELECT key, is_secret, created_at
         FROM service_envs WHERE service_id = $1 ORDER BY key ASC",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    let containers: Vec<Container> = sqlx::query_as(
        "SELECT id, service_id, docker_container_id, docker_task_id, node_id, replica_index,
                status::text AS status, status_message, image, started_at, finished_at,
                exit_code, created_at, updated_at
         FROM containers WHERE service_id = $1 ORDER BY created_at DESC LIMIT 20",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    let deployments: Vec<Deployment> = sqlx::query_as(
        "SELECT id, service_id, triggered_by, source_ref, status::text AS status, created_at, finished_at
         FROM deployments WHERE service_id = $1 ORDER BY created_at DESC LIMIT 10",
    )
    .bind(service_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    Ok(CallToolResult::json(&json!({
        "org_id": org_id,
        "service": svc,
        "domains": domains,
        "env_vars": env_vars.into_iter().map(|(key, is_secret, created_at)| json!({
            "key": key,
            "is_secret": is_secret,
            "created_at": created_at,
        })).collect::<Vec<_>>(),
        "containers": containers,
        "recent_deployments": deployments,
    })))
}

async fn list_deployments(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let service_id = req_uuid(args, "service_id")?;
    caller.resolve_service(&state.db, service_id).await?;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_i64())
        .unwrap_or(20)
        .clamp(1, 100);

    let deployments: Vec<Deployment> = sqlx::query_as(
        "SELECT id, service_id, triggered_by, source_ref, status::text AS status, created_at, finished_at
         FROM deployments WHERE service_id = $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(service_id)
    .bind(limit)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    Ok(CallToolResult::json(&deployments))
}

pub(crate) async fn get_deployment(
    state: &AppState,
    caller: &McpCaller,
    deployment_id: Uuid,
) -> Result<CallToolResult, McpError> {
    let deployment: Deployment = sqlx::query_as(
        "SELECT id, service_id, triggered_by, source_ref, status::text AS status, created_at, finished_at
         FROM deployments WHERE id = $1",
    )
    .bind(deployment_id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_err)?
    .ok_or_else(|| McpError::NotFound(format!("Deployment '{deployment_id}' not found")))?;

    caller.resolve_service(&state.db, deployment.service_id).await?;

    let norm_status = normalize_deploy_status(&deployment.status);
    let steps: Vec<DeploymentStep> = sqlx::query_as(
        "SELECT id, deployment_id, name, status::text AS status, order_index, started_at, finished_at
         FROM deployment_steps WHERE deployment_id = $1 ORDER BY order_index ASC",
    )
    .bind(deployment_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    let logs: Vec<(Option<Uuid>, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT step_id, level::text AS level, message, timestamp
         FROM deployment_logs WHERE deployment_id = $1
         ORDER BY timestamp DESC LIMIT 80",
    )
    .bind(deployment_id)
    .fetch_all(&state.db)
    .await
    .map_err(db_err)?;

    let mut log_tail: Vec<Value> = logs
        .into_iter()
        .rev()
        .map(|(step_id, level, message, timestamp)| {
            json!({
                "step_id": step_id,
                "level": level,
                "message": message,
                "timestamp": timestamp,
            })
        })
        .collect();
    if log_tail.len() > 80 {
        log_tail.truncate(80);
    }

    let step_views: Vec<Value> = steps
        .into_iter()
        .map(|s| {
            let status = normalize_step_status(&s.status, norm_status);
            json!({
                "id": s.id,
                "name": s.name,
                "phase": step_phase(&s.name),
                "status": status,
                "raw_status": s.status,
                "order_index": s.order_index,
                "started_at": s.started_at,
                "finished_at": s.finished_at,
            })
        })
        .collect();

    Ok(CallToolResult::json(&json!({
        "deployment": deployment,
        "status": norm_status,
        "steps": step_views,
        "log_tail": log_tail,
    })))
}

async fn trigger_deploy(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    if state.maintenance_mode.load(Ordering::Relaxed) {
        return Err(McpError::Forbidden(
            "Shipyard is currently in maintenance mode".into(),
        ));
    }
    let service_id = req_uuid(args, "service_id")?;
    let (org_id, _project_id) = caller.resolve_service(&state.db, service_id).await?;
    caller.require_org_deploy(&state.db, org_id).await?;

    crate::deployments::check_billing_for_org(&state.db, org_id)
        .await
        .map_err(|e| McpError::Forbidden(e.0.to_string()))?;

    let source_ref = opt_str(args, "source_ref").unwrap_or_else(|| "mcp".to_string());
    let triggered_by = format!("mcp:{}", caller.actor_name());

    let max_parallel = sqlx::query_as::<_, (String,)>(
        "SELECT value::text FROM system_config WHERE key = 'max_parallel_deployments'",
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .and_then(|(v,)| v.trim_matches('"').parse::<i64>().ok())
    .unwrap_or(2);

    let deployment_id = Uuid::now_v7();
    if max_parallel > 0 {
        let (running,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM deployments WHERE status = 'running'::deployment_status",
        )
        .fetch_one(&state.db)
        .await
        .map_err(db_err)?;

        if running >= max_parallel {
            sqlx::query(
                "INSERT INTO deployments (id, service_id, triggered_by, source_ref, status, created_at)
                 VALUES ($1, $2, $3, $4, 'queued'::deployment_status, NOW())",
            )
            .bind(deployment_id)
            .bind(service_id)
            .bind(&triggered_by)
            .bind(&source_ref)
            .execute(&state.db)
            .await
            .map_err(db_err)?;

            caller
                .audit(
                    &state.db,
                    "trigger_deployment",
                    "deployment",
                    Some(deployment_id),
                    json!({ "service_id": service_id, "source_ref": source_ref, "queued": true }),
                )
                .await;

            return Ok(CallToolResult::json(&json!({
                "deployment_id": deployment_id,
                "status": "queued",
                "service_id": service_id,
                "source_ref": source_ref,
            })));
        }
    }

    sqlx::query(
        "INSERT INTO deployments (id, service_id, triggered_by, source_ref, status, created_at)
         VALUES ($1, $2, $3, $4, 'running'::deployment_status, NOW())",
    )
    .bind(deployment_id)
    .bind(service_id)
    .bind(&triggered_by)
    .bind(&source_ref)
    .execute(&state.db)
    .await
    .map_err(db_err)?;

    let engine = build_deployment_engine(state);
    let src_clone = source_ref.clone();
    let trig_clone = triggered_by.clone();
    tokio::spawn(async move {
        if let Err(e) = engine
            .deploy(deployment_id, service_id, &trig_clone, &src_clone)
            .await
        {
            tracing::error!(deployment_id = %deployment_id, "MCP deployment error: {e}");
        }
    });

    caller
        .audit(
            &state.db,
            "trigger_deployment",
            "deployment",
            Some(deployment_id),
            json!({ "service_id": service_id, "source_ref": source_ref }),
        )
        .await;

    Ok(CallToolResult::json(&json!({
        "deployment_id": deployment_id,
        "status": "running",
        "service_id": service_id,
        "source_ref": source_ref,
    })))
}

async fn service_action(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    if state.maintenance_mode.load(Ordering::Relaxed) {
        return Err(McpError::Forbidden(
            "Shipyard is currently in maintenance mode".into(),
        ));
    }
    let service_id = req_uuid(args, "service_id")?;
    let action = req_str(args, "action")?;
    let (org_id, _project_id) = caller.resolve_service(&state.db, service_id).await?;
    caller.require_org_deploy(&state.db, org_id).await?;

    let docker_svc_name = format!("{}-{}", state.config.docker.label_prefix, service_id);

    let out = match action.as_str() {
        "start" => {
            if let Some(outcome) = crate::dormancy::lifecycle::wake_if_service_dormant(state, service_id)
                .await
                .map_err(|e| McpError::Internal(e.to_string()))?
            {
                json!({ "status": "waking", "dormancy_outcome": format!("{outcome:?}") })
            } else {
                state
                    .docker
                    .scale_service(&docker_svc_name, 1)
                    .await
                    .map_err(|e| McpError::Internal(e.to_string()))?;
                sqlx::query(
                    "UPDATE services SET status = 'running', replicas = 1, updated_at = NOW() WHERE id = $1",
                )
                .bind(service_id)
                .execute(&state.db)
                .await
                .map_err(db_err)?;
                json!({ "service_id": service_id, "action": "start", "replicas": 1 })
            }
        }
        "stop" => {
            state
                .docker
                .scale_service(&docker_svc_name, 0)
                .await
                .map_err(|e| McpError::Internal(e.to_string()))?;
            sqlx::query(
                "UPDATE services SET status = 'stopped', replicas = 0, updated_at = NOW() WHERE id = $1",
            )
            .bind(service_id)
            .execute(&state.db)
            .await
            .map_err(db_err)?;
            json!({ "service_id": service_id, "action": "stop", "replicas": 0 })
        }
        "restart" => {
            if let Some(outcome) = crate::dormancy::lifecycle::wake_if_service_dormant(state, service_id)
                .await
                .map_err(|e| McpError::Internal(e.to_string()))?
            {
                json!({ "status": "waking", "dormancy_outcome": format!("{outcome:?}") })
            } else {
                state
                    .docker
                    .scale_service(&docker_svc_name, 0)
                    .await
                    .map_err(|e| McpError::Internal(e.to_string()))?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                state
                    .docker
                    .scale_service(&docker_svc_name, 1)
                    .await
                    .map_err(|e| McpError::Internal(e.to_string()))?;
                sqlx::query(
                    "UPDATE services SET status = 'running', replicas = 1, updated_at = NOW() WHERE id = $1",
                )
                .bind(service_id)
                .execute(&state.db)
                .await
                .map_err(db_err)?;
                json!({ "service_id": service_id, "action": "restart", "replicas": 1 })
            }
        }
        "redeploy" => {
            return trigger_deploy(state, caller, &json!({
                "service_id": service_id,
                "source_ref": "redeploy"
            }))
            .await;
        }
        other => {
            return Err(McpError::InvalidParams(format!(
                "Invalid action '{other}'. Expected start | stop | restart | redeploy"
            )));
        }
    };

    caller
        .audit(
            &state.db,
            &format!("service_{action}"),
            "service",
            Some(service_id),
            json!({ "service_id": service_id }),
        )
        .await;

    Ok(CallToolResult::json(&out))
}

fn build_deployment_engine(state: &AppState) -> DeploymentEngine {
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
    .with_registry(shipyard_registry::push::ArtifactPusher::new(
        state.db.clone(),
        Arc::clone(&state.registry_storage),
    ))
    .with_registry_hostname(state.config.registry.hostname.clone())
}

async fn resolve_log_scope_org(
    state: &AppState,
    caller: &McpCaller,
    org_ident: Option<String>,
    project_id: Option<Uuid>,
    service_id: Option<Uuid>,
) -> Result<Option<Uuid>, McpError> {
    if let Some(sid) = service_id {
        let (org_id, _) = caller.resolve_service(&state.db, sid).await?;
        return Ok(Some(org_id));
    }
    if let Some(pid) = project_id {
        let org_id = caller.resolve_project(&state.db, pid).await?;
        return Ok(Some(org_id));
    }
    if let Some(ident) = org_ident {
        let org_id = caller.resolve_org_id(&state.db, &ident).await?;
        return Ok(Some(org_id));
    }
    if caller.is_superadmin() {
        return Ok(None);
    }
    if let Some(ids) = caller.accessible_org_ids(&state.db).await? {
        if ids.len() == 1 {
            return Ok(Some(ids[0]));
        }
    }
    Err(McpError::InvalidParams(
        "Specify 'org', 'project_id', or 'service_id' to scope the log query".into(),
    ))
}

pub(crate) async fn query_logs(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    if !caller.can_read() {
        return Err(McpError::Forbidden("Caller lacks read scope".into()));
    }
    let project_id = opt_uuid(args, "project_id")?;
    let service_id = opt_uuid(args, "service_id")?;
    let org_ident = opt_str(args, "org");

    let scoped_org =
        resolve_log_scope_org(state, caller, org_ident, project_id, service_id).await?;

    let since_minutes = args
        .get("since_minutes")
        .and_then(|v| v.as_i64())
        .unwrap_or(60)
        .clamp(1, 10080);
    let now = Utc::now();
    let from = now - chrono::Duration::minutes(since_minutes);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .clamp(1, 200) as u32;

    let params = LogQueryParams {
        source: opt_str(args, "source"),
        level: opt_str(args, "level"),
        q: opt_str(args, "search"),
        from: Some(from),
        to: Some(now),
        project_id,
        service_id,
        limit: Some(limit),
        ..Default::default()
    };

    let scope = match scoped_org {
        Some(oid) => Scope::Org(oid),
        None => Scope::Admin,
    };
    let query =
        LogQuery::new(scope, params, now).map_err(|e| McpError::InvalidParams(e.to_string()))?;

    let store = PgLogStore::new(state.db.clone());
    let page = store
        .query_logs(&query)
        .await
        .map_err(|e| McpError::Internal(e.to_string()))?;

    Ok(CallToolResult::json(&page))
}

async fn log_stats(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    if !caller.can_read() {
        return Err(McpError::Forbidden("Caller lacks read scope".into()));
    }
    let project_id = opt_uuid(args, "project_id")?;
    let service_id = opt_uuid(args, "service_id")?;
    let org_ident = opt_str(args, "org");
    let scoped_org =
        resolve_log_scope_org(state, caller, org_ident, project_id, service_id).await?;

    let since_minutes = args
        .get("since_minutes")
        .and_then(|v| v.as_i64())
        .unwrap_or(60)
        .clamp(1, 10080);
    let now = Utc::now();
    let from = now - chrono::Duration::minutes(since_minutes);

    let params = LogStatsParams {
        from: Some(from),
        to: Some(now),
        project_id,
        service_id,
        ..Default::default()
    };
    let query = LogStatsQuery::new(scoped_org, params, now)
        .map_err(|e| McpError::InvalidParams(e.to_string()))?;

    let store = PgLogStore::new(state.db.clone());
    let stats = store
        .query_stats(&query)
        .await
        .map_err(|e| McpError::Internal(e.to_string()))?;

    Ok(CallToolResult::json(&stats))
}

pub(crate) async fn watcher_status(
    state: &AppState,
    caller: &McpCaller,
) -> Result<CallToolResult, McpError> {
    if !caller.can_read() {
        return Err(McpError::Forbidden("Caller lacks read scope".into()));
    }
    let status = state.watcher.status();
    if caller.is_superadmin() {
        return Ok(CallToolResult::json(&status));
    }
    let orgs = caller.accessible_org_ids(&state.db).await?;
    let visible = state
        .watcher
        .recent(&EventFilter::all(), 500)
        .await
        .into_iter()
        .filter(|ev| match (&orgs, ev.scope.org_id) {
            (None, _) => true,
            (Some(allowed), Some(eid)) => allowed.contains(&eid),
            (Some(_), None) => false,
        })
        .count();

    Ok(CallToolResult::json(&json!({
        "sources": status.sources,
        "handlers": status.handlers,
        "visible_buffered_events": visible,
    })))
}

pub(crate) async fn watcher_events(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    if !caller.can_read() {
        return Err(McpError::Forbidden("Caller lacks read scope".into()));
    }
    let filter = match opt_str(args, "pattern") {
        Some(raw) => {
            let parts: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                EventFilter::all()
            } else {
                EventFilter::patterns(parts)
            }
        }
        None => EventFilter::all(),
    };
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .clamp(1, 200) as usize;

    let orgs = caller.accessible_org_ids(&state.db).await?;
    let mut events = state.watcher.recent(&filter, 500).await;
    events.retain(|ev| match (&orgs, ev.scope.org_id) {
        (None, _) => true,
        (Some(allowed), Some(eid)) => allowed.contains(&eid),
        (Some(_), None) => false,
    });
    events.truncate(limit);

    Ok(CallToolResult::json(&events))
}

// ─── Nomi / Integration delegation via in-process router ─────────────────────

async fn dispatch_integration(
    state: &AppState,
    caller: &McpCaller,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<CallToolResult, McpError> {
    if method != Method::GET && state.maintenance_mode.load(Ordering::Relaxed) {
        return Err(McpError::Forbidden(
            "Shipyard is currently in maintenance mode".into(),
        ));
    }

    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", caller.raw_token),
        );

    let req = if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder
            .body(Body::from(
                serde_json::to_vec(&b).map_err(|e| McpError::Internal(e.to_string()))?,
            ))
            .map_err(|e| McpError::Internal(e.to_string()))?
    } else {
        builder
            .body(Body::empty())
            .map_err(|e| McpError::Internal(e.to_string()))?
    };

    let router = crate::integration::routes().with_state(state.clone());
    let resp = router
        .oneshot(req)
        .await
        .map_err(|e| McpError::Internal(format!("Integration dispatch failed: {e}")))?;

    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|e| McpError::Internal(e.to_string()))?;

    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({ "raw": String::from_utf8_lossy(&bytes).to_string() })
    });

    if status.is_success() {
        let data = parsed.get("data").filter(|d| !d.is_null()).unwrap_or(&parsed);
        Ok(CallToolResult::json(data))
    } else {
        let msg = parsed
            .get("error")
            .and_then(|e| {
                let code = e.get("code").and_then(|c| c.as_str()).unwrap_or("ERROR");
                let message = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("Request failed");
                Some(format!("[{code}] {message}"))
            })
            .unwrap_or_else(|| format!("Integration request failed ({status}): {parsed}"));
        Ok(CallToolResult::error(msg))
    }
}

async fn nomi_upsert_org(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let name = req_str(args, "name")?;
    let mut payload = json!({ "name": name });
    for field in ["plan", "sub_status", "quota", "labels"] {
        if let Some(v) = args.get(field) {
            if !v.is_null() {
                payload[field] = v.clone();
            }
        }
    }
    let uri = format!("/orgs/{}", urlencoding::encode(&org));
    dispatch_integration(state, caller, Method::PUT, &uri, Some(payload)).await
}

async fn nomi_update_org_quota(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let mut payload = json!({});
    for field in ["plan", "sub_status", "quota"] {
        if let Some(v) = args.get(field) {
            if !v.is_null() {
                payload[field] = v.clone();
            }
        }
    }
    let uri = format!("/orgs/{}/quota", urlencoding::encode(&org));
    dispatch_integration(state, caller, Method::PUT, &uri, Some(payload)).await
}

async fn nomi_upsert_app(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let app = req_str(args, "app")?;
    let name = req_str(args, "name")?;
    let dev_db = args
        .get("dev_database")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let uri = format!(
        "/orgs/{}/apps/{}",
        urlencoding::encode(&org),
        urlencoding::encode(&app)
    );
    dispatch_integration(
        state,
        caller,
        Method::PUT,
        &uri,
        Some(json!({ "name": name, "dev_database": dev_db })),
    )
    .await
}

async fn nomi_publish(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let app = req_str(args, "app")?;
    let env = req_str(args, "env")?;
    let manifest = args
        .get("manifest")
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| McpError::InvalidParams("'manifest' object is required".into()))?;
    let uri = format!(
        "/orgs/{}/apps/{}/envs/{}/publish",
        urlencoding::encode(&org),
        urlencoding::encode(&app),
        urlencoding::encode(&env)
    );
    dispatch_integration(state, caller, Method::POST, &uri, Some(manifest)).await
}

async fn nomi_check_domain(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let hostname = opt_str(args, "hostname");
    let subdomain = opt_str(args, "subdomain");
    let mut qs = Vec::new();
    if let Some(h) = hostname {
        qs.push(format!("hostname={}", urlencoding::encode(&h)));
    }
    if let Some(s) = subdomain {
        qs.push(format!("subdomain={}", urlencoding::encode(&s)));
    }
    if qs.is_empty() {
        return Err(McpError::InvalidParams(
            "Provide either 'hostname' or 'subdomain'".into(),
        ));
    }
    let uri = format!(
        "/orgs/{}/domains/check?{}",
        urlencoding::encode(&org),
        qs.join("&")
    );
    dispatch_integration(state, caller, Method::GET, &uri, None).await
}

async fn nomi_manage_secrets(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let app = req_str(args, "app")?;
    let action = req_str(args, "action")?;
    let env_q = opt_str(args, "env")
        .map(|e| format!("?env={}", urlencoding::encode(&e)))
        .unwrap_or_default();

    // SECURITY: 'reveal' is deliberately omitted — raw secret values must never enter MCP context.
    match action.as_str() {
        "list" => {
            let uri = format!(
                "/orgs/{}/apps/{}/secrets{}",
                urlencoding::encode(&org),
                urlencoding::encode(&app),
                env_q
            );
            dispatch_integration(state, caller, Method::GET, &uri, None).await
        }
        "generate" => {
            let name = req_str(args, "name")?;
            let gen_kind = opt_str(args, "generate").unwrap_or_else(|| "hex32".to_string());
            let uri = format!(
                "/orgs/{}/apps/{}/secrets/{}{}",
                urlencoding::encode(&org),
                urlencoding::encode(&app),
                urlencoding::encode(&name),
                env_q
            );
            dispatch_integration(
                state,
                caller,
                Method::PUT,
                &uri,
                Some(json!({ "generate": gen_kind })),
            )
            .await
        }
        "delete" => {
            let name = req_str(args, "name")?;
            let uri = format!(
                "/orgs/{}/apps/{}/secrets/{}{}",
                urlencoding::encode(&org),
                urlencoding::encode(&app),
                urlencoding::encode(&name),
                env_q
            );
            dispatch_integration(state, caller, Method::DELETE, &uri, None).await
        }
        other => Err(McpError::InvalidParams(format!(
            "Unsupported action '{other}'. Allowed: list | generate | delete (secrets cannot be revealed over MCP)"
        ))),
    }
}

async fn nomi_env_action(
    state: &AppState,
    caller: &McpCaller,
    args: &Value,
) -> Result<CallToolResult, McpError> {
    let org = req_str(args, "org")?;
    let app = req_str(args, "app")?;
    let env = req_str(args, "env")?;
    let action = req_str(args, "action")?;

    let base = format!(
        "/orgs/{}/apps/{}/envs/{}",
        urlencoding::encode(&org),
        urlencoding::encode(&app),
        urlencoding::encode(&env)
    );

    match action.as_str() {
        "restart" => {
            dispatch_integration(state, caller, Method::POST, &format!("{base}/restart"), None).await
        }
        "wake" => {
            dispatch_integration(state, caller, Method::POST, &format!("{base}/wake"), None).await
        }
        "usage" => {
            dispatch_integration(state, caller, Method::GET, &format!("{base}/usage"), None).await
        }
        "delete_env" => {
            dispatch_integration(state, caller, Method::DELETE, &base, None).await
        }
        "rollback" => {
            let svc = req_str(args, "service")?;
            dispatch_integration(
                state,
                caller,
                Method::POST,
                &format!("{base}/services/{}/rollback", urlencoding::encode(&svc)),
                None,
            )
            .await
        }
        other => Err(McpError::InvalidParams(format!(
            "Invalid action '{other}'. Expected restart | wake | rollback | usage | delete_env"
        ))),
    }
}
