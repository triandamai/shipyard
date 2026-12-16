//! Streamable HTTP Model Context Protocol (MCP) server library for Shipyard.

pub mod handler;
pub mod protocol;
pub mod session;
pub mod transport;

pub use handler::{McpError, McpHandler};
pub use protocol::{
    CallToolResult, ContentBlock, GetPromptResult, PromptArgument, PromptDefinition,
    PromptMessage, ReadResourceResult, ResourceContent, ResourceDefinition, ResourceTemplate,
    ServerInfo, ToolAnnotations, ToolDefinition, HEADER_PROTOCOL_VERSION, HEADER_SESSION_ID,
    LATEST_PROTOCOL_VERSION,
};
pub use session::SessionStore;
pub use transport::{handle_delete, handle_post, sse_notification_event};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use async_trait::async_trait;
    use axum::body::{to_bytes, Bytes};
    use axum::http::{HeaderMap, StatusCode};
    use serde_json::{json, Value};

    use super::*;

    #[derive(Clone)]
    struct TestCaller {
        name: String,
    }

    struct EchoHandler;

    #[async_trait]
    impl McpHandler<TestCaller> for EchoHandler {
        fn server_info(&self) -> ServerInfo {
            ServerInfo {
                name: "test-mcp".into(),
                version: "1.0.0".into(),
                title: Some("Test MCP".into()),
            }
        }

        fn instructions(&self, caller: &TestCaller) -> Option<String> {
            Some(format!("Hello {}", caller.name))
        }

        fn list_tools(&self, _caller: &TestCaller) -> Vec<ToolDefinition> {
            vec![ToolDefinition {
                name: "echo".into(),
                description: Some("Echo text".into()),
                input_schema: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } },
                    "required": ["msg"]
                }),
                annotations: Some(ToolAnnotations {
                    read_only_hint: Some(true),
                    ..Default::default()
                }),
            }]
        }

        async fn call_tool(
            &self,
            _caller: &TestCaller,
            name: &str,
            arguments: Value,
        ) -> Result<CallToolResult, McpError> {
            match name {
                "echo" => {
                    let msg = arguments
                        .get("msg")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| McpError::InvalidParams("msg is required".into()))?;
                    Ok(CallToolResult::json(&json!({ "echo": msg })))
                }
                _ => Err(McpError::NotFound(format!("unknown tool: {name}"))),
            }
        }

        fn list_resources(&self, _caller: &TestCaller) -> Vec<ResourceDefinition> {
            vec![ResourceDefinition {
                uri: "shipyard://status".into(),
                name: "Status".into(),
                description: None,
                mime_type: Some("application/json".into()),
            }]
        }

        fn list_resource_templates(&self, _caller: &TestCaller) -> Vec<ResourceTemplate> {
            vec![ResourceTemplate {
                uri_template: "shipyard://items/{id}".into(),
                name: "Item".into(),
                description: None,
                mime_type: Some("application/json".into()),
            }]
        }

        async fn read_resource(
            &self,
            _caller: &TestCaller,
            uri: &str,
        ) -> Result<ReadResourceResult, McpError> {
            if uri == "shipyard://status" {
                Ok(ReadResourceResult {
                    contents: vec![ResourceContent {
                        uri: uri.into(),
                        mime_type: Some("application/json".into()),
                        text: Some(r#"{"ok":true}"#.into()),
                    }],
                })
            } else {
                Err(McpError::NotFound(format!("missing {uri}")))
            }
        }

        fn list_prompts(&self, _caller: &TestCaller) -> Vec<PromptDefinition> {
            vec![PromptDefinition {
                name: "hello".into(),
                description: Some("Greet".into()),
                arguments: vec![PromptArgument {
                    name: "target".into(),
                    description: None,
                    required: Some(true),
                }],
            }]
        }

        async fn get_prompt(
            &self,
            _caller: &TestCaller,
            name: &str,
            arguments: HashMap<String, String>,
        ) -> Result<GetPromptResult, McpError> {
            if name == "hello" {
                let target = arguments
                    .get("target")
                    .cloned()
                    .unwrap_or_else(|| "world".into());
                Ok(GetPromptResult {
                    description: Some("Greeting prompt".into()),
                    messages: vec![PromptMessage {
                        role: "user".into(),
                        content: ContentBlock::Text {
                            text: format!("Hello {target}"),
                        },
                    }],
                })
            } else {
                Err(McpError::NotFound(name.into()))
            }
        }
    }

    async fn post_json(
        sessions: &SessionStore,
        headers: HeaderMap,
        payload: Value,
    ) -> (StatusCode, HeaderMap, Value) {
        let caller = TestCaller {
            name: "nomi".into(),
        };
        let bytes = Bytes::from(serde_json::to_vec(&payload).unwrap());
        let resp = handle_post(&EchoHandler, sessions, &caller, &headers, bytes).await;
        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let raw = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let val = if raw.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&raw).unwrap()
        };
        (status, resp_headers, val)
    }

    #[tokio::test]
    async fn initialize_creates_session_and_negotiates_version() {
        let sessions = SessionStore::new();
        let (status, headers, body) = post_json(
            &sessions,
            HeaderMap::new(),
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "clientInfo": { "name": "claude-code", "version": "1.0" }
                }
            }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        let sid = headers
            .get(HEADER_SESSION_ID)
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        assert_eq!(sessions.len(), 1);
        assert_eq!(body["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(body["result"]["serverInfo"]["name"], "test-mcp");
        assert_eq!(body["result"]["instructions"], "Hello nomi");

        // Delete session
        let mut del_headers = HeaderMap::new();
        del_headers.insert(HEADER_SESSION_ID, sid.parse().unwrap());
        let del_resp = handle_delete(&sessions, &del_headers);
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
        assert_eq!(sessions.len(), 0);
    }

    #[tokio::test]
    async fn notifications_return_accepted_without_body() {
        let sessions = SessionStore::new();
        let (status, _, body) = post_json(
            &sessions,
            HeaderMap::new(),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body, Value::Null);
    }

    #[tokio::test]
    async fn tools_call_handles_success_and_domain_errors() {
        let sessions = SessionStore::new();

        let (status, _, list) = post_json(
            &sessions,
            HeaderMap::new(),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["result"]["tools"][0]["name"], "echo");

        let (_, _, ok) = post_json(
            &sessions,
            HeaderMap::new(),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "echo", "arguments": { "msg": "hi" } }
            }),
        )
        .await;
        assert!(ok["result"]["isError"].is_null());
        assert!(ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"hi\""));

        let (_, _, err) = post_json(
            &sessions,
            HeaderMap::new(),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "missing", "arguments": {} }
            }),
        )
        .await;
        assert_eq!(err["result"]["isError"], true);
    }

    #[tokio::test]
    async fn resources_prompts_and_batch_work() {
        let sessions = SessionStore::new();
        let (status, _, batch) = post_json(
            &sessions,
            HeaderMap::new(),
            json!([
                { "jsonrpc": "2.0", "method": "notifications/initialized" },
                { "jsonrpc": "2.0", "id": 10, "method": "ping" },
                { "jsonrpc": "2.0", "id": 11, "method": "resources/list" },
                { "jsonrpc": "2.0", "id": 12, "method": "resources/read", "params": { "uri": "shipyard://status" } },
                { "jsonrpc": "2.0", "id": 13, "method": "prompts/get", "params": { "name": "hello", "arguments": { "target": "agent" } } },
                { "jsonrpc": "2.0", "id": 14, "method": "unknown/method" }
            ]),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let arr = batch.as_array().unwrap();
        assert_eq!(arr.len(), 5);
        assert_eq!(arr[0]["id"], 10);
        assert_eq!(arr[1]["result"]["resources"][0]["uri"], "shipyard://status");
        assert_eq!(arr[2]["result"]["contents"][0]["text"], r#"{"ok":true}"#);
        assert_eq!(arr[3]["result"]["messages"][0]["content"]["text"], "Hello agent");
        assert_eq!(arr[4]["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn malformed_json_returns_parse_error() {
        let sessions = SessionStore::new();
        let caller = TestCaller { name: "x".into() };
        let resp = handle_post(
            &EchoHandler,
            &sessions,
            &caller,
            &HeaderMap::new(),
            Bytes::from_static(b"{bad json"),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let raw = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let val: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(val["error"]["code"], -32700);
    }
}
