//! Shipyard MCP resources & templates.

use serde_json::json;
use uuid::Uuid;

use shipyard_mcp::{
    ContentBlock, McpError, ReadResourceResult, ResourceContent, ResourceDefinition,
    ResourceTemplate,
};

use super::auth::McpCaller;
use super::tools;
use crate::AppState;

pub fn static_resources() -> Vec<ResourceDefinition> {
    vec![
        ResourceDefinition {
            uri: "shipyard://whoami".into(),
            name: "Caller Identity".into(),
            description: Some("Current MCP caller identity, scopes, and accessible organizations.".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceDefinition {
            uri: "shipyard://orgs".into(),
            name: "Accessible Organizations".into(),
            description: Some("Organizations reachable by the authenticated credential.".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceDefinition {
            uri: "shipyard://plans".into(),
            name: "Hosting Plans".into(),
            description: Some("Enabled Shipyard plans and resource quota defaults.".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceDefinition {
            uri: "shipyard://watcher/status".into(),
            name: "Watcher Status".into(),
            description: Some("Active shipyard-watcher event sources and handlers.".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceDefinition {
            uri: "shipyard://watcher/events".into(),
            name: "Recent Watcher Events".into(),
            description: Some("Latest cluster, deployment, container, and resource spike events.".into()),
            mime_type: Some("application/json".into()),
        },
    ]
}

pub fn resource_templates() -> Vec<ResourceTemplate> {
    vec![
        ResourceTemplate {
            uri_template: "shipyard://orgs/{org}".into(),
            name: "Organization Details".into(),
            description: Some("Organization details, quota, projects, and Nomi apps.".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceTemplate {
            uri_template: "shipyard://services/{service_id}".into(),
            name: "Service Overview".into(),
            description: Some("Service config, domains, containers, deployments, and env var names.".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceTemplate {
            uri_template: "shipyard://services/{service_id}/logs".into(),
            name: "Service Logs (Last 60m)".into(),
            description: Some("Coalesced multi-line logs for a service (secret-masked).".into()),
            mime_type: Some("application/json".into()),
        },
        ResourceTemplate {
            uri_template: "shipyard://deployments/{deployment_id}".into(),
            name: "Deployment Inspection".into(),
            description: Some("Deployment status, step phases, and log tail.".into()),
            mime_type: Some("application/json".into()),
        },
    ]
}

fn text_from_tool_result(uri: &str, res: shipyard_mcp::CallToolResult) -> ReadResourceResult {
    let text = res
        .content
        .into_iter()
        .map(|b| match b {
            ContentBlock::Text { text } => text,
        })
        .collect::<Vec<_>>()
        .join("\n");

    ReadResourceResult {
        contents: vec![ResourceContent {
            uri: uri.to_string(),
            mime_type: Some("application/json".into()),
            text: Some(text),
        }],
    }
}

pub async fn read_resource(
    state: &AppState,
    caller: &McpCaller,
    uri: &str,
) -> Result<ReadResourceResult, McpError> {
    match uri {
        "shipyard://whoami" => {
            let res = tools::whoami(state, caller).await?;
            Ok(text_from_tool_result(uri, res))
        }
        "shipyard://orgs" => {
            let res = tools::list_orgs(state, caller).await?;
            Ok(text_from_tool_result(uri, res))
        }
        "shipyard://plans" => {
            let res = tools::list_plans(state).await?;
            Ok(text_from_tool_result(uri, res))
        }
        "shipyard://watcher/status" => {
            let res = tools::watcher_status(state, caller).await?;
            Ok(text_from_tool_result(uri, res))
        }
        "shipyard://watcher/events" => {
            let res = tools::watcher_events(state, caller, &json!({ "limit": 50 })).await?;
            Ok(text_from_tool_result(uri, res))
        }
        _ => {
            if let Some(org) = uri.strip_prefix("shipyard://orgs/") {
                if org.trim().is_empty() || org.contains('/') {
                    return Err(McpError::NotFound(format!("Resource not found: {uri}")));
                }
                let res = tools::get_org(state, caller, org).await?;
                return Ok(text_from_tool_result(uri, res));
            }
            if let Some(rest) = uri.strip_prefix("shipyard://services/") {
                if let Some(sid_raw) = rest.strip_suffix("/logs") {
                    let sid = Uuid::parse_str(sid_raw)
                        .map_err(|_| McpError::InvalidParams("Invalid service_id in URI".into()))?;
                    let res = tools::query_logs(
                        state,
                        caller,
                        &json!({ "service_id": sid, "since_minutes": 60, "limit": 100 }),
                    )
                    .await?;
                    return Ok(text_from_tool_result(uri, res));
                }
                if !rest.contains('/') {
                    let sid = Uuid::parse_str(rest)
                        .map_err(|_| McpError::InvalidParams("Invalid service_id in URI".into()))?;
                    let res = tools::get_service(state, caller, sid).await?;
                    return Ok(text_from_tool_result(uri, res));
                }
            }
            if let Some(did_raw) = uri.strip_prefix("shipyard://deployments/") {
                if !did_raw.contains('/') {
                    let did = Uuid::parse_str(did_raw).map_err(|_| {
                        McpError::InvalidParams("Invalid deployment_id in URI".into())
                    })?;
                    let res = tools::get_deployment(state, caller, did).await?;
                    return Ok(text_from_tool_result(uri, res));
                }
            }
            Err(McpError::NotFound(format!("Resource not found: {uri}")))
        }
    }
}
