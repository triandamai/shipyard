//! MCP Streamable HTTP (`2025-03-26` / `2024-11-05`) transport helpers.

use axum::{
    body::Bytes,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{sse::Event, IntoResponse, Response},
};
use serde_json::{json, Value};

use crate::handler::{McpError, McpHandler};
use crate::protocol::{
    CallToolParams, CallToolResult, GetPromptParams, InitializeParams, InitializeResult,
    JsonRpcError, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, LoggingCapability,
    PromptsCapability, ReadResourceParams, ResourcesCapability, ServerCapabilities,
    ToolsCapability, HEADER_PROTOCOL_VERSION, HEADER_SESSION_ID, LATEST_PROTOCOL_VERSION,
    SUPPORTED_PROTOCOL_VERSIONS,
};
use crate::session::{SessionStore, SseBroker};

pub struct JsonRpcOutcome {
    pub status: StatusCode,
    pub payload: Option<Value>,
    pub session_id: Option<String>,
    pub protocol_version: Option<String>,
}

struct DispatchMeta {
    created_session: Option<String>,
    protocol_version: Option<String>,
}

/// Process a JSON-RPC 2.0 `POST` payload (single object or batch array) and
/// return the structured outcome for either Streamable HTTP or Legacy HTTP+SSE.
pub async fn process_json_rpc_payload<H, C>(
    handler: &H,
    sessions: &SessionStore,
    caller: &C,
    headers: &HeaderMap,
    body: Bytes,
) -> JsonRpcOutcome
where
    H: McpHandler<C>,
    C: Send + Sync + Clone + 'static,
{
    let incoming_session = headers
        .get(HEADER_SESSION_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if let Some(ref sid) = incoming_session {
        sessions.touch(sid);
    }

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return JsonRpcOutcome {
                status: StatusCode::OK,
                payload: Some(json!(JsonRpcResponse::err(
                    Value::Null,
                    JsonRpcError::parse_error(format!("Invalid JSON payload: {e}"))
                ))),
                session_id: incoming_session,
                protocol_version: None,
            };
        }
    };

    let mut meta = DispatchMeta {
        created_session: None,
        protocol_version: incoming_session
            .as_deref()
            .and_then(|sid| sessions.get_protocol_version(sid))
            .or_else(|| {
                headers
                    .get(HEADER_PROTOCOL_VERSION)
                    .and_then(|v| v.to_str().ok())
                    .map(ToString::to_string)
            }),
    };

    if let Some(arr) = parsed.as_array() {
        if arr.is_empty() {
            return JsonRpcOutcome {
                status: StatusCode::OK,
                payload: Some(json!(JsonRpcResponse::err(
                    Value::Null,
                    JsonRpcError::invalid_request("Empty JSON-RPC batch")
                ))),
                session_id: incoming_session,
                protocol_version: meta.protocol_version,
            };
        }

        let mut replies = Vec::with_capacity(arr.len());
        for item in arr {
            if let Some(resp) = dispatch_value(handler, sessions, caller, item.clone(), &mut meta).await {
                replies.push(resp);
            }
        }

        let session_header = meta.created_session.or(incoming_session);
        if replies.is_empty() {
            return JsonRpcOutcome {
                status: StatusCode::ACCEPTED,
                payload: None,
                session_id: session_header,
                protocol_version: meta.protocol_version,
            };
        }
        let arr_val = Value::Array(
            replies
                .into_iter()
                .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                .collect(),
        );
        return JsonRpcOutcome {
            status: StatusCode::OK,
            payload: Some(arr_val),
            session_id: session_header,
            protocol_version: meta.protocol_version,
        };
    }

    match dispatch_value(handler, sessions, caller, parsed, &mut meta).await {
        Some(resp) => {
            let session_header = meta.created_session.or(incoming_session);
            JsonRpcOutcome {
                status: StatusCode::OK,
                payload: Some(serde_json::to_value(resp).unwrap_or(Value::Null)),
                session_id: session_header,
                protocol_version: meta.protocol_version,
            }
        }
        None => {
            let session_header = meta.created_session.or(incoming_session);
            JsonRpcOutcome {
                status: StatusCode::ACCEPTED,
                payload: None,
                session_id: session_header,
                protocol_version: meta.protocol_version,
            }
        }
    }
}

/// Handle a Streamable HTTP JSON-RPC `POST` request (single object or batch array).
pub async fn handle_post<H, C>(
    handler: &H,
    sessions: &SessionStore,
    caller: &C,
    headers: &HeaderMap,
    body: Bytes,
) -> Response
where
    H: McpHandler<C>,
    C: Send + Sync + Clone + 'static,
{
    let outcome = process_json_rpc_payload(handler, sessions, caller, headers, body).await;
    let Some(payload) = outcome.payload else {
        return empty_accepted(
            outcome.session_id.as_deref(),
            outcome.protocol_version.as_deref(),
        );
    };

    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let wants_sse_only = accept.contains("text/event-stream")
        && !accept.contains("application/json")
        && !accept.contains("*/*");

    if wants_sse_only {
        return sse_json_rpc_response(
            outcome.status,
            payload,
            outcome.session_id.as_deref(),
            outcome.protocol_version.as_deref(),
        );
    }

    json_rpc_response(
        outcome.status,
        payload,
        outcome.session_id.as_deref(),
        outcome.protocol_version.as_deref(),
    )
}

/// Handle a Legacy HTTP+SSE (`2024-11-05`) `POST /messages?sessionId=...` request:
/// executes the JSON-RPC request and delivers the response onto the session's SSE stream.
pub async fn handle_sse_message<H, C>(
    handler: &H,
    sessions: &SessionStore,
    broker: &SseBroker,
    session_id: &str,
    caller: &C,
    headers: &HeaderMap,
    body: Bytes,
) -> Response
where
    H: McpHandler<C>,
    C: Send + Sync + Clone + 'static,
{
    if !broker.contains(session_id) {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"error":"Unknown or closed MCP SSE session"}"#,
        )
            .into_response();
    }

    sessions.touch(session_id);
    let outcome = process_json_rpc_payload(handler, sessions, caller, headers, body).await;

    if let Some(payload) = outcome.payload {
        let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
        let ev = Event::default().event("message").data(data);
        if !broker.send(session_id, ev).await {
            return (
                StatusCode::GONE,
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"error":"MCP SSE session closed"}"#,
            )
                .into_response();
        }
    }

    empty_accepted(Some(session_id), outcome.protocol_version.as_deref())
}

/// Handle `DELETE` session termination.
pub fn handle_delete(sessions: &SessionStore, headers: &HeaderMap) -> Response {
    if let Some(sid) = headers
        .get(HEADER_SESSION_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sessions.remove(sid);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Build an MCP `notifications/message` SSE event for live server-to-client streaming.
pub fn sse_notification_event(level: &str, logger: &str, data: Value) -> Option<Event> {
    let payload = JsonRpcNotification::new(
        "notifications/message",
        Some(json!({
            "level": level,
            "logger": logger,
            "data": data,
        })),
    );
    let json = serde_json::to_string(&payload).ok()?;
    Some(Event::default().event("message").data(json))
}

async fn dispatch_value<H, C>(
    handler: &H,
    sessions: &SessionStore,
    caller: &C,
    raw: Value,
    meta: &mut DispatchMeta,
) -> Option<JsonRpcResponse>
where
    H: McpHandler<C>,
    C: Send + Sync + Clone + 'static,
{
    let req: JsonRpcRequest = match serde_json::from_value(raw.clone()) {
        Ok(r) => r,
        Err(e) => {
            let id = raw.get("id").cloned().unwrap_or(Value::Null);
            // If it looks like a notification without an id, ignore malformed notification? No, spec returns invalid_request.
            return Some(JsonRpcResponse::err(
                id,
                JsonRpcError::invalid_request(format!("Invalid JSON-RPC request: {e}")),
            ));
        }
    };

    if req.jsonrpc != "2.0" {
        let id = req.id.unwrap_or(Value::Null);
        return Some(JsonRpcResponse::err(
            id,
            JsonRpcError::invalid_request("jsonrpc must be '2.0'"),
        ));
    }

    // Notifications carry no `id` (or `notifications/*` without `id`) -> 202 Accepted.
    let id = match req.id {
        Some(id) if !id.is_null() => id,
        _ => {
            // Silently handle notifications (`notifications/initialized`, `notifications/cancelled`, etc.)
            tracing::debug!(method = %req.method, "Received MCP notification");
            return None;
        }
    };

    let params = req.params.unwrap_or(Value::Null);
    let result = match req.method.as_str() {
        "initialize" => {
            let init_params: InitializeParams = match params {
                Value::Null => InitializeParams::default(),
                other => match serde_json::from_value(other) {
                    Ok(p) => p,
                    Err(e) => {
                        return Some(JsonRpcResponse::err(
                            id,
                            JsonRpcError::invalid_params(format!("Invalid initialize params: {e}")),
                        ));
                    }
                },
            };
            let negotiated = init_params
                .protocol_version
                .as_deref()
                .and_then(|v| {
                    SUPPORTED_PROTOCOL_VERSIONS
                        .iter()
                        .copied()
                        .find(|supported| *supported == v)
                })
                .unwrap_or(LATEST_PROTOCOL_VERSION)
                .to_string();

            let sid = sessions.create(&negotiated);
            meta.created_session = Some(sid);
            meta.protocol_version = Some(negotiated.clone());

            let init = InitializeResult {
                protocol_version: negotiated,
                capabilities: ServerCapabilities {
                    tools: Some(ToolsCapability { list_changed: false }),
                    resources: Some(ResourcesCapability {
                        subscribe: false,
                        list_changed: false,
                    }),
                    prompts: Some(PromptsCapability { list_changed: false }),
                    logging: Some(LoggingCapability {}),
                },
                server_info: handler.server_info(),
                instructions: handler.instructions(caller),
            };
            serde_json::to_value(init).map_err(|e| JsonRpcError::internal_error(e.to_string()))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": handler.list_tools(caller) })),
        "tools/call" => {
            let call: CallToolParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => {
                    return Some(JsonRpcResponse::err(
                        id,
                        JsonRpcError::invalid_params(format!("Invalid tools/call params: {e}")),
                    ));
                }
            };
            let args = call.arguments.unwrap_or_else(|| json!({}));
            let tool_res = match handler.call_tool(caller, &call.name, args).await {
                Ok(res) => res,
                Err(McpError::NotFound(m))
                | Err(McpError::InvalidParams(m))
                | Err(McpError::Forbidden(m))
                | Err(McpError::Internal(m)) => CallToolResult::error(m),
            };
            serde_json::to_value(tool_res).map_err(|e| JsonRpcError::internal_error(e.to_string()))
        }
        "resources/list" => Ok(json!({ "resources": handler.list_resources(caller) })),
        "resources/templates/list" => {
            Ok(json!({ "resourceTemplates": handler.list_resource_templates(caller) }))
        }
        "resources/read" => {
            let rp: ReadResourceParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => {
                    return Some(JsonRpcResponse::err(
                        id,
                        JsonRpcError::invalid_params(format!(
                            "Invalid resources/read params: {e}"
                        )),
                    ));
                }
            };
            match handler.read_resource(caller, &rp.uri).await {
                Ok(res) => serde_json::to_value(res)
                    .map_err(|e| JsonRpcError::internal_error(e.to_string())),
                Err(e) => Err(mcp_error_to_rpc(e)),
            }
        }
        "prompts/list" => Ok(json!({ "prompts": handler.list_prompts(caller) })),
        "prompts/get" => {
            let gp: GetPromptParams = match serde_json::from_value(params) {
                Ok(p) => p,
                Err(e) => {
                    return Some(JsonRpcResponse::err(
                        id,
                        JsonRpcError::invalid_params(format!("Invalid prompts/get params: {e}")),
                    ));
                }
            };
            match handler.get_prompt(caller, &gp.name, gp.arguments).await {
                Ok(res) => serde_json::to_value(res)
                    .map_err(|e| JsonRpcError::internal_error(e.to_string())),
                Err(e) => Err(mcp_error_to_rpc(e)),
            }
        }
        "logging/setLevel" => Ok(json!({})),
        "completion/complete" => Ok(json!({ "completion": { "values": [], "hasMore": false } })),
        other => Err(JsonRpcError::method_not_found(other)),
    };

    Some(match result {
        Ok(val) => JsonRpcResponse::ok(id, val),
        Err(err) => JsonRpcResponse::err(id, err),
    })
}

fn mcp_error_to_rpc(err: McpError) -> JsonRpcError {
    match err {
        McpError::InvalidParams(m) => JsonRpcError::invalid_params(m),
        McpError::NotFound(m) => JsonRpcError {
            code: -32002,
            message: m,
            data: None,
        },
        McpError::Forbidden(m) => JsonRpcError {
            code: -32003,
            message: m,
            data: None,
        },
        McpError::Internal(m) => JsonRpcError::internal_error(m),
    }
}

fn attach_mcp_headers(
    headers: &mut HeaderMap,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
) {
    if let Some(sid) = session_id {
        if let Ok(val) = HeaderValue::from_str(sid) {
            headers.insert(HEADER_SESSION_ID, val);
        }
    }
    if let Some(ver) = protocol_version {
        if let Ok(val) = HeaderValue::from_str(ver) {
            headers.insert(HEADER_PROTOCOL_VERSION, val);
        }
    }
}

fn json_rpc_response(
    status: StatusCode,
    payload: Value,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
) -> Response {
    let mut resp = (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
    )
        .into_response();
    attach_mcp_headers(resp.headers_mut(), session_id, protocol_version);
    resp
}

fn sse_json_rpc_response(
    status: StatusCode,
    payload: Value,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
) -> Response {
    let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    let body = format!("event: message\ndata: {data}\n\n");
    let mut resp = (
        status,
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response();
    attach_mcp_headers(resp.headers_mut(), session_id, protocol_version);
    resp
}

fn empty_accepted(session_id: Option<&str>, protocol_version: Option<&str>) -> Response {
    let mut resp = StatusCode::ACCEPTED.into_response();
    attach_mcp_headers(resp.headers_mut(), session_id, protocol_version);
    resp
}
