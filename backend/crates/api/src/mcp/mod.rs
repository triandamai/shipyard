//! Shipyard Model Context Protocol (MCP) Streamable HTTP server (`2025-03-26`).
//!
//! Endpoints (mounted at `/mcp`, `/api/mcp`, and `/openapi/v1/mcp`):
//! - `POST` — JSON-RPC 2.0 requests & batches (`initialize`, `tools/*`, `resources/*`, `prompts/*`, `ping`)
//! - `GET`  — Live tenant-scoped SSE stream bridging `shipyard-watcher` events as MCP `notifications/message`
//! - `DELETE` — Session teardown via `Mcp-Session-Id`

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::LazyLock;
use std::time::Duration;

use async_stream::stream;
use async_trait::async_trait;
use axum::{
    body::Bytes,
    extract::{OriginalUri, Query, State},
    http::HeaderMap,
    response::{
        sse::{Event, KeepAlive, Sse},
        Response,
    },
    routing::{get, post},
    Router,
};
use futures::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;

use shipyard_mcp::{
    handle_delete, handle_post, handle_sse_message, sse_notification_event, CallToolResult,
    GetPromptResult, McpError, McpHandler, PromptDefinition, ReadResourceResult,
    ResourceDefinition, ResourceTemplate, ServerInfo, SessionStore, SseBroker, ToolDefinition,
};
use shipyard_watcher::EventFilter;

use crate::AppState;

pub mod auth;
pub mod prompts;
pub mod resources;
pub mod tools;

use auth::McpCaller;

static MCP_SESSIONS: LazyLock<SessionStore> = LazyLock::new(SessionStore::new);
static MCP_SSE_BROKER: LazyLock<SseBroker> = LazyLock::new(SseBroker::new);

pub struct ShipyardMcpHandler {
    pub state: AppState,
}

#[async_trait]
impl McpHandler<McpCaller> for ShipyardMcpHandler {
    fn server_info(&self) -> ServerInfo {
        ServerInfo {
            name: "shipyard".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            title: Some("Shipyard PaaS MCP Server".into()),
        }
    }

    fn instructions(&self, caller: &McpCaller) -> Option<String> {
        Some(format!(
            "Shipyard MCP Server authenticated as {} ({}). \
             Rules: (1) Secret values are never exposed over MCP — use secret refs and env var names only. \
             (2) Never invent deployment URLs; read live URLs from succeeded publishes/deployments. \
             (3) Poll `nomi_get_publish` no faster than every 3 seconds. \
             (4) Use `shipyard_query_logs` to read coalesced multi-line logs and stack traces.",
            caller.actor_name(),
            caller.kind_label(),
        ))
    }

    fn list_tools(&self, caller: &McpCaller) -> Vec<ToolDefinition> {
        tools::tool_definitions(caller)
    }

    async fn call_tool(
        &self,
        caller: &McpCaller,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, McpError> {
        tools::execute_tool(&self.state, caller, name, arguments).await
    }

    fn list_resources(&self, _caller: &McpCaller) -> Vec<ResourceDefinition> {
        resources::static_resources()
    }

    fn list_resource_templates(&self, _caller: &McpCaller) -> Vec<ResourceTemplate> {
        resources::resource_templates()
    }

    async fn read_resource(
        &self,
        caller: &McpCaller,
        uri: &str,
    ) -> Result<ReadResourceResult, McpError> {
        resources::read_resource(&self.state, caller, uri).await
    }

    fn list_prompts(&self, _caller: &McpCaller) -> Vec<PromptDefinition> {
        prompts::prompt_definitions()
    }

    async fn get_prompt(
        &self,
        _caller: &McpCaller,
        name: &str,
        arguments: HashMap<String, String>,
    ) -> Result<GetPromptResult, McpError> {
        prompts::render_prompt(name, &arguments)
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct McpStreamQuery {
    /// Comma-separated watcher event patterns (default `*`).
    #[serde(default)]
    pub pattern: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SseMessageQuery {
    #[serde(alias = "sessionId")]
    pub session_id: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", post(mcp_post).get(mcp_sse).delete(mcp_delete))
        .route("/sse", get(mcp_legacy_sse))
        .route("/messages", post(mcp_legacy_messages))
}

struct SseSessionGuard(String);

impl Drop for SseSessionGuard {
    fn drop(&mut self) {
        MCP_SSE_BROKER.remove(&self.0);
        MCP_SESSIONS.remove(&self.0);
    }
}

fn build_event_filter(pattern: Option<&str>) -> EventFilter {
    match pattern.map(str::trim).filter(|s| !s.is_empty()) {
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
    }
}

fn watcher_event_to_sse(
    filter: &EventFilter,
    is_superadmin: bool,
    allowed_orgs: &Option<Vec<uuid::Uuid>>,
    ev: &shipyard_watcher::WatchEvent,
) -> Option<Event> {
    if !filter.matches(ev) {
        return None;
    }
    if !is_superadmin {
        let visible = match (allowed_orgs, ev.scope.org_id) {
            (None, _) => true,
            (Some(orgs), Some(eid)) => orgs.contains(&eid),
            (Some(_), None) => false,
        };
        if !visible {
            return None;
        }
    }
    let level = match ev.severity {
        shipyard_watcher::EventSeverity::Info => "info",
        shipyard_watcher::EventSeverity::Warning => "warning",
        shipyard_watcher::EventSeverity::Critical => "error",
    };
    sse_notification_event(
        level,
        "shipyard.watcher",
        serde_json::to_value(ev).unwrap_or_else(|_| json!({ "event": ev.event_type })),
    )
}

async fn mcp_post(
    caller: McpCaller,
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Opportunistically prune stale sessions older than 24h on incoming handshakes.
    if MCP_SESSIONS.len() > 256 {
        MCP_SESSIONS.prune_expired(Duration::from_secs(24 * 3600));
    }
    let handler = ShipyardMcpHandler { state };
    handle_post(&handler, &MCP_SESSIONS, &caller, &headers, body).await
}

async fn mcp_delete(
    _caller: McpCaller,
    headers: HeaderMap,
) -> Response {
    handle_delete(&MCP_SESSIONS, &headers)
}

/// GET `/mcp` — Streamable HTTP SSE channel streaming tenant-filtered `shipyard-watcher`
/// events formatted as MCP `notifications/message` JSON-RPC notifications.
async fn mcp_sse(
    caller: McpCaller,
    Query(q): Query<McpStreamQuery>,
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let filter = build_event_filter(q.pattern.as_deref());
    let allowed_orgs = caller.accessible_org_ids(&state.db).await.ok().flatten();
    let is_superadmin = caller.is_superadmin();
    let mut rx = state.watcher.subscribe();

    let sse_stream = stream! {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if let Some(sse_ev) = watcher_event_to_sse(&filter, is_superadmin, &allowed_orgs, &ev) {
                        yield Ok(sse_ev);
                    }
                }
                Err(RecvError::Lagged(skipped)) => {
                    tracing::debug!(skipped, "MCP SSE watcher stream lagged");
                    continue;
                }
                Err(RecvError::Closed) => break,
            }
        }
    };

    Sse::new(sse_stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

/// GET `/mcp/sse` — Legacy HTTP+SSE (`2024-11-05`) endpoint for older/SSE-only MCP clients.
async fn mcp_legacy_sse(
    caller: McpCaller,
    OriginalUri(orig_uri): OriginalUri,
    headers: HeaderMap,
    Query(q): Query<McpStreamQuery>,
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let filter = build_event_filter(q.pattern.as_deref());
    let allowed_orgs = caller.accessible_org_ids(&state.db).await.ok().flatten();
    let is_superadmin = caller.is_superadmin();
    let mut watcher_rx = state.watcher.subscribe();

    let sid = MCP_SESSIONS.create("2024-11-05");
    let mut broker_rx = MCP_SSE_BROKER.register(sid.clone());
    let messages_path = orig_uri
        .path()
        .strip_suffix("/sse")
        .map(|p| format!("{p}/messages"))
        .unwrap_or_else(|| "/mcp/messages".to_string());
    let has_header_auth = headers.get(axum::http::header::AUTHORIZATION).is_some()
        || headers.get("x-api-key").is_some();
    let endpoint_uri = if has_header_auth {
        format!("{messages_path}?sessionId={sid}")
    } else {
        format!(
            "{messages_path}?sessionId={sid}&api_key={}",
            urlencoding::encode(&caller.raw_token)
        )
    };

    let sse_stream = stream! {
        let _guard = SseSessionGuard(sid);
        yield Ok(Event::default().event("endpoint").data(endpoint_uri));

        loop {
            tokio::select! {
                maybe_ev = broker_rx.recv() => {
                    match maybe_ev {
                        Some(ev) => yield Ok(ev),
                        None => break,
                    }
                }
                recv = watcher_rx.recv() => {
                    match recv {
                        Ok(ev) => {
                            if let Some(sse_ev) = watcher_event_to_sse(&filter, is_superadmin, &allowed_orgs, &ev) {
                                yield Ok(sse_ev);
                            }
                        }
                        Err(RecvError::Lagged(skipped)) => {
                            tracing::debug!(skipped, "Legacy MCP SSE watcher stream lagged");
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
            }
        }
    };

    Sse::new(sse_stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

/// POST `/mcp/messages?sessionId=...` — Legacy HTTP+SSE (`2024-11-05`) JSON-RPC ingress.
async fn mcp_legacy_messages(
    caller: McpCaller,
    Query(q): Query<SseMessageQuery>,
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let handler = ShipyardMcpHandler { state };
    handle_sse_message(
        &handler,
        &MCP_SESSIONS,
        &MCP_SSE_BROKER,
        &q.session_id,
        &caller,
        &headers,
        body,
    )
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use uuid::Uuid;

    use super::auth::{McpCaller, McpIdentity};
    use super::{prompts, resources, tools};
    use shipyard_mcp::ContentBlock;

    fn integration_caller() -> McpCaller {
        McpCaller {
            identity: McpIdentity::Integration {
                integration_id: Uuid::now_v7(),
                key_id: Uuid::now_v7(),
                key_name: "nomi-agent".into(),
                scopes: vec!["manage".into()],
            },
            raw_token: "ship_int_test".into(),
        }
    }

    fn org_key_caller() -> McpCaller {
        McpCaller {
            identity: McpIdentity::OrgKey {
                org_id: Uuid::now_v7(),
                key_id: Uuid::now_v7(),
                key_name: "ci-bot".into(),
                scopes: vec!["read".into(), "deploy".into()],
            },
            raw_token: "ship_test".into(),
        }
    }

    #[test]
    fn tool_catalog_filters_org_provisioning_and_never_exposes_secret_reveal() {
        let int_tools = tools::tool_definitions(&integration_caller());
        let org_tools = tools::tool_definitions(&org_key_caller());

        assert!(int_tools.iter().any(|t| t.name == "nomi_upsert_org"));
        assert!(int_tools.iter().any(|t| t.name == "nomi_update_org_quota"));
        assert!(!org_tools.iter().any(|t| t.name == "nomi_upsert_org"));
        assert!(!org_tools.iter().any(|t| t.name == "nomi_update_org_quota"));

        assert_eq!(int_tools.len(), 26);
        assert_eq!(org_tools.len(), 24);

        // Critical invariant: no tool may reveal secret values
        for t in &int_tools {
            assert!(
                !t.name.contains("reveal"),
                "Unexpected secret-reveal tool: {}",
                t.name
            );
            if t.name == "nomi_manage_secrets" {
                let enum_vals = t.input_schema["properties"]["action"]["enum"]
                    .as_array()
                    .unwrap();
                assert!(enum_vals.iter().all(|v| v.as_str() != Some("reveal")));
            }
        }
    }

    #[test]
    fn prompts_render_and_validate_arguments() {
        let defs = prompts::prompt_definitions();
        assert_eq!(defs.len(), 3);

        let missing = prompts::render_prompt("debug_deployment", &HashMap::new());
        assert!(missing.is_err());

        let mut args = HashMap::new();
        args.insert("org".into(), "org_123".into());
        args.insert("app".into(), "todo".into());
        args.insert("env".into(), "production".into());
        let rendered = prompts::render_prompt("nomi_publish_flow", &args).unwrap();
        let ContentBlock::Text { ref text } = rendered.messages[0].content;
        assert!(text.contains("nomi_publish"));
        assert!(text.contains("org_123"));
    }

    #[test]
    fn resources_and_templates_are_advertised() {
        assert_eq!(resources::static_resources().len(), 5);
        assert_eq!(resources::resource_templates().len(), 4);
    }
}
