//! Domain handler trait and errors implemented by consumers of `shipyard-mcp`.

use std::collections::HashMap;

use async_trait::async_trait;
use serde_json::Value;

use crate::protocol::{
    CallToolResult, GetPromptResult, PromptDefinition, ReadResourceResult, ResourceDefinition,
    ResourceTemplate, ServerInfo, ToolDefinition,
};

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("{0}")]
    InvalidParams(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Internal(String),
}

#[async_trait]
pub trait McpHandler<C: Send + Sync + Clone + 'static>: Send + Sync + 'static {
    fn server_info(&self) -> ServerInfo;

    fn instructions(&self, _caller: &C) -> Option<String> {
        None
    }

    fn list_tools(&self, caller: &C) -> Vec<ToolDefinition>;

    async fn call_tool(
        &self,
        caller: &C,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, McpError>;

    fn list_resources(&self, _caller: &C) -> Vec<ResourceDefinition> {
        Vec::new()
    }

    fn list_resource_templates(&self, _caller: &C) -> Vec<ResourceTemplate> {
        Vec::new()
    }

    async fn read_resource(&self, _caller: &C, uri: &str) -> Result<ReadResourceResult, McpError> {
        Err(McpError::NotFound(format!("Resource not found: {uri}")))
    }

    fn list_prompts(&self, _caller: &C) -> Vec<PromptDefinition> {
        Vec::new()
    }

    async fn get_prompt(
        &self,
        _caller: &C,
        name: &str,
        _arguments: HashMap<String, String>,
    ) -> Result<GetPromptResult, McpError> {
        Err(McpError::NotFound(format!("Prompt not found: {name}")))
    }
}
