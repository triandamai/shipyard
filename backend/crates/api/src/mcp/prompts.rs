//! Built-in MCP workflow prompts for agents & Nomi.

use std::collections::HashMap;

use shipyard_mcp::{
    ContentBlock, GetPromptResult, McpError, PromptArgument, PromptDefinition, PromptMessage,
};

pub fn prompt_definitions() -> Vec<PromptDefinition> {
    vec![
        PromptDefinition {
            name: "debug_deployment".into(),
            description: Some(
                "Diagnose a failed or stuck Shipyard deployment using step status, logs, and recent watcher events."
                    .into(),
            ),
            arguments: vec![PromptArgument {
                name: "deployment_id".into(),
                description: Some("Deployment UUID to inspect".into()),
                required: Some(true),
            }],
        },
        PromptDefinition {
            name: "investigate_service".into(),
            description: Some(
                "Inspect a Shipyard service's runtime state, multi-line error logs, replicas, and recent cluster events."
                    .into(),
            ),
            arguments: vec![
                PromptArgument {
                    name: "service_id".into(),
                    description: Some("Service UUID to investigate".into()),
                    required: Some(true),
                },
                PromptArgument {
                    name: "minutes".into(),
                    description: Some("Lookback window in minutes (default 60)".into()),
                    required: Some(false),
                },
            ],
        },
        PromptDefinition {
            name: "nomi_publish_flow".into(),
            description: Some(
                "Step-by-step guide for Nomi to validate domains, bind secrets without exposing values, publish a manifest, and verify live status."
                    .into(),
            ),
            arguments: vec![
                PromptArgument {
                    name: "org".into(),
                    description: Some("Nomi organization external ID or Shipyard org slug/UUID".into()),
                    required: Some(true),
                },
                PromptArgument {
                    name: "app".into(),
                    description: Some("Nomi app key".into()),
                    required: Some(true),
                },
                PromptArgument {
                    name: "env".into(),
                    description: Some("Target environment (e.g. production, staging, preview-1)".into()),
                    required: Some(true),
                },
            ],
        },
    ]
}

pub fn render_prompt(
    name: &str,
    arguments: &HashMap<String, String>,
) -> Result<GetPromptResult, McpError> {
    match name {
        "debug_deployment" => {
            let deployment_id = arguments
                .get("deployment_id")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| McpError::InvalidParams("deployment_id argument is required".into()))?;
            Ok(GetPromptResult {
                description: Some("Diagnose a Shipyard deployment".into()),
                messages: vec![PromptMessage {
                    role: "user".into(),
                    content: ContentBlock::Text {
                        text: format!(
                            "Investigate Shipyard deployment `{deployment_id}`:\n\
                             1. Call `shipyard_get_deployment` with `deployment_id=\"{deployment_id}\"` to inspect step statuses, phases (`validate`, `build`, `configure`, `deploy`, `finalize`), and deployment log tail.\n\
                             2. Use the deployment's `service_id` to call `shipyard_get_service` and `shipyard_query_logs` (`level=\"error,warn\"`) so you see full multi-line stack traces or structured JSON logs.\n\
                             3. Call `shipyard_watcher_events` (`pattern=\"deployment.*,container.*,resource.*\"`) to check for OOM kills, container crashes, or CPU/memory spikes.\n\
                             4. Summarize root cause (code/Dockerfile vs platform/runtime) and recommend exact next steps without guessing URLs or exposing secrets."
                        ),
                    },
                }],
            })
        }
        "investigate_service" => {
            let service_id = arguments
                .get("service_id")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| McpError::InvalidParams("service_id argument is required".into()))?;
            let minutes = arguments
                .get("minutes")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("60");
            Ok(GetPromptResult {
                description: Some("Investigate a Shipyard service".into()),
                messages: vec![PromptMessage {
                    role: "user".into(),
                    content: ContentBlock::Text {
                        text: format!(
                            "Investigate Shipyard service `{service_id}` over the last {minutes} minutes:\n\
                             1. Call `shipyard_get_service` (`service_id=\"{service_id}\"`) for container states, domains, env var names, and recent deployments.\n\
                             2. Call `shipyard_query_logs` (`service_id=\"{service_id}\"`, `since_minutes={minutes}`, `level=\"error,warn\"`) to read coalesced multi-line errors and stack traces.\n\
                             3. Call `shipyard_watcher_events` (`pattern=\"container.*,resource.*,service.*\"`) to check for resource spikes or container restarts.\n\
                             4. Summarize service health, active failures, and remediation actions."
                        ),
                    },
                }],
            })
        }
        "nomi_publish_flow" => {
            let org = arguments
                .get("org")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| McpError::InvalidParams("org argument is required".into()))?;
            let app = arguments
                .get("app")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| McpError::InvalidParams("app argument is required".into()))?;
            let env = arguments
                .get("env")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| McpError::InvalidParams("env argument is required".into()))?;
            Ok(GetPromptResult {
                description: Some("Safe Nomi publish workflow".into()),
                messages: vec![PromptMessage {
                    role: "user".into(),
                    content: ContentBlock::Text {
                        text: format!(
                            "Run the Nomi publish workflow for org `{org}`, app `{app}`, environment `{env}`:\n\
                             1. Verify org & quota via `shipyard_get_org` (`org=\"{org}\"`), and ensure the app exists via `nomi_upsert_app`.\n\
                             2. Manage any generated app secrets via `nomi_manage_secrets` (`action=\"generate\"` or `\"list\"`). Never request or place raw secret values in prompts or outputs — use secret refs only.\n\
                             3. If choosing or verifying a custom hostname, call `nomi_check_domain` first.\n\
                             4. Call `nomi_publish` with the manifest (including `source_url` for source archives when building from source).\n\
                             5. Poll `nomi_get_publish` no faster than every 3 seconds until `status` is `succeeded` or `failed`. Never present URLs before `succeeded`, and never invent URLs — return `urls` from the succeeded publish."
                        ),
                    },
                }],
            })
        }
        _ => Err(McpError::NotFound(format!("Prompt not found: {name}"))),
    }
}
