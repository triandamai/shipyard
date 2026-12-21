//! Database models — Rust structs mapping to PostgreSQL tables.
//! These use sqlx::FromRow for direct query mapping.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

// ─── Auth & Org ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub password_hash: String,
    pub is_superadmin: bool,
    pub staff_permissions: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Organization {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub plan_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    /// Name of the integration that manages this org (e.g. "nomi"), if any.
    #[sqlx(default)]
    pub integration: Option<String>,
    #[sqlx(default)]
    pub labels: sqlx::types::Json<crate::labels::Labels>,
    /// Calling user's direct membership role ("owner", "admin", "member", "viewer"),
    /// or None when visible via superadmin/staff global access.
    #[sqlx(default)]
    pub my_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OrgMember {
    pub id: Uuid,
    pub org_id: Uuid,
    pub user_id: Uuid,
    pub role: String, // member_role enum as text
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Invitation {
    pub id: Uuid,
    pub org_id: Uuid,
    pub email: String,
    pub role: String,
    pub token: String,
    pub expires_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub permissions: Vec<String>,
    /// JSON array of { project_id, permissions } — applied to project_members on accept.
    pub project_assignments: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OrgMemberPermission {
    pub id: Uuid,
    pub org_id: Uuid,
    pub user_id: Uuid,
    pub permission: String,
    pub granted_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

// ─── Projects ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Project {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub slug: String,
    pub directory_path: String,
    pub node_positions: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[sqlx(default)]
    pub labels: sqlx::types::Json<crate::labels::Labels>,
}

// ─── Services ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Service {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub slug: String,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub service_type: String,
    pub image: String,
    pub git_repo_url: Option<String>,
    pub git_branch: String,
    pub auto_deploy: bool,
    pub directory_path: String,
    pub ports: serde_json::Value,
    pub status: String,
    pub replicas: i32,
    pub cpu_limit: Option<f64>,
    pub memory_limit_mb: Option<i64>,
    pub service_parent_id: Option<Uuid>,
    pub git_deploy_strategy: String,
    pub git_deploy_branch: Option<String>,
    pub git_deploy_tag_pattern: Option<String>,
    pub git_provider_id: Option<Uuid>,
    pub icon: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[sqlx(default)]
    pub labels: sqlx::types::Json<crate::labels::Labels>,
    #[sqlx(default)]
    #[serde(default = "default_deploy_strategy")]
    pub deploy_strategy: String,
    #[sqlx(default)]
    #[serde(default)]
    pub healthcheck_path: Option<String>,
    #[sqlx(default)]
    #[serde(default)]
    pub healthcheck_port: Option<i32>,
    #[sqlx(default)]
    #[serde(default = "default_healthcheck_interval_secs")]
    pub healthcheck_interval_secs: i32,
    #[sqlx(default)]
    #[serde(default = "default_healthcheck_timeout_secs")]
    pub healthcheck_timeout_secs: i32,
    #[sqlx(default)]
    #[serde(default = "default_healthcheck_retries")]
    pub healthcheck_retries: i32,
    #[sqlx(default)]
    #[serde(default = "default_healthcheck_start_period_secs")]
    pub healthcheck_start_period_secs: i32,
    #[sqlx(default)]
    #[serde(default = "default_stop_grace_period_secs")]
    pub stop_grace_period_secs: i32,
}

fn default_deploy_strategy() -> String {
    "auto".to_string()
}

fn default_healthcheck_interval_secs() -> i32 {
    5
}

fn default_healthcheck_timeout_secs() -> i32 {
    3
}

fn default_healthcheck_retries() -> i32 {
    6
}

fn default_healthcheck_start_period_secs() -> i32 {
    15
}

fn default_stop_grace_period_secs() -> i32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AuditLog {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub action: String,
    pub resource_type: Option<String>,
    pub resource_id: Option<Uuid>,
    pub ip_address: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ServiceEnv {
    pub id: Uuid,
    pub service_id: Uuid,
    pub key: String,
    pub value_encrypted: String,
    pub is_secret: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Volume {
    pub id: Uuid,
    pub project_id: Option<Uuid>,
    pub service_id: Option<Uuid>,
    pub name: String,
    pub mount_path: String,
    pub driver: String,
    pub size_mb: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Network {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub driver: String,
    pub subnet: String,
    /// Docker-assigned network ID (hash). Populated when created via the API;
    /// used by the event worker to match `network destroy` events back to DB rows.
    pub docker_network_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Domain {
    pub id: Uuid,
    pub service_id: Uuid,
    pub hostname: String,
    pub tls_enabled: bool,
    pub traefik_router_name: String,
    pub cert_provider: String,
    pub port: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub cloudflare_zone_id: Option<String>,
    pub cloudflare_record_id: Option<String>,
}

// ─── Containers ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Container {
    pub id: Uuid,
    pub service_id: Uuid,
    pub docker_container_id: String,
    pub docker_task_id: Option<String>,
    pub node_id: Option<String>,
    pub replica_index: Option<i32>,
    pub status: String, // container_status enum as text
    pub status_message: Option<String>,
    pub image: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ─── Docker Events ───────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DockerEvent {
    pub id: i64,
    pub event_type: String,
    pub action: String,
    pub actor_id: String,
    pub actor_attributes: Option<serde_json::Value>,
    pub scope: Option<String>,
    pub raw: serde_json::Value,
    pub received_at: DateTime<Utc>,
}

// ─── Deployments ─────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Deployment {
    pub id: Uuid,
    pub service_id: Uuid,
    pub triggered_by: String,
    pub source_ref: String,
    pub status: String, // deployment_status enum as text
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DeploymentStep {
    pub id: Uuid,
    pub deployment_id: Uuid,
    pub name: String,
    pub status: String, // step_status enum as text
    pub order_index: i32,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DeploymentLog {
    pub id: Uuid,
    pub deployment_id: Uuid,
    pub step_id: Option<Uuid>,
    pub level: String, // log_level enum as text
    pub message: String,
    pub timestamp: DateTime<Utc>,
}

// ─── Topology ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct TopologyEdge {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source_node_id: String,
    pub target_node_id: String,
    pub edge_type: String,
    pub created_at: DateTime<Utc>,
}

// ─── System Config ───────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SystemConfig {
    pub key: String,
    pub value: serde_json::Value,
    pub updated_at: DateTime<Utc>,
}

// ─── Templates ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    #[sqlx(rename = "type")]
    pub template_type: String,
    pub image: Option<String>,
    pub env: serde_json::Value,
    pub volumes: serde_json::Value,
    pub ports: serde_json::Value,
    pub icon: Option<String>,
    pub is_builtin: bool,
    pub created_at: DateTime<Utc>,
}

// ─── Git Providers ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct GitProvider {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub provider_type: String,
    pub auth_type: String,
    pub token: String,
    pub username: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ─── Cloudflare ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct CloudflareConnection {
    pub id: Uuid,
    pub org_id: Uuid,
    pub api_token: String,
    pub account_id: String,
    pub account_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

// ─── SaaS Billing & Compute ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OrgBilling {
    pub org_id: Uuid,
    pub stripe_customer_id: Option<String>,
    pub stripe_sub_id: Option<String>,
    pub tier: String,         // subscription_tier enum as text
    pub sub_status: String,
    pub current_period_end: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ComputeNode {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub provider: String,
    pub provider_vm_id: Option<String>,
    pub region: String,
    pub ip_address: Option<String>,
    pub public_ip: Option<String>,
    pub status: String,       // node_status enum as text
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    pub cpu_cores: i32,
    pub ram_mb: i32,
    pub tls_ca_cert: Option<String>,
    pub tls_client_cert: Option<String>,
    pub tls_client_key: Option<String>,
    pub agent_callback_token: Option<String>,
    pub provision_error: Option<String>,
    pub provision_attempts: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ServiceNodeAssignment {
    pub service_id: Uuid,
    pub node_id: Uuid,
    pub assigned_at: DateTime<Utc>,
}
