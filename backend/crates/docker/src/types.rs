use bytes::Bytes;
use futures::Stream;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::pin::Pin;
use tokio::io::AsyncWrite;

/// Optional registry credentials sent to Docker Swarm via `X-Registry-Auth`
/// so worker nodes can pull private images (including `@sha256:...` digests).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegistryAuthSpec {
    pub username: String,
    pub password: String,
    pub server_address: String,
}

/// Explicit Swarm update order override.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeployOrder {
    StartFirst,
    StopFirst,
}

/// HTTP readiness / healthcheck probe configured on a Swarm service container.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthcheckSpec {
    pub path: String,
    pub port: u16,
    pub interval_secs: u64,
    pub timeout_secs: u64,
    pub retries: u32,
    pub start_period_secs: u64,
}

/// Specification for creating/updating a swarm service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceSpec {
    pub name: String,
    pub image: String,
    pub replicas: u64,
    pub env: Vec<String>,
    pub labels: HashMap<String, String>,
    pub mounts: Vec<MountSpec>,
    pub networks: Vec<String>,
    pub ports: Vec<PortSpec>,
    pub resources: Option<ResourceSpec>,
    /// Swarm placement constraints (e.g. `node.id==abc123`). Used to keep a
    /// service holding local volume data on the node where that data lives.
    #[serde(default)]
    pub constraints: Vec<String>,
    /// Extra DNS aliases per network name (network -> aliases).
    #[serde(default)]
    pub network_aliases: HashMap<String, Vec<String>>,
    /// Optional registry credentials forwarded to Swarm on create/update.
    #[serde(default)]
    pub registry_auth: Option<RegistryAuthSpec>,
    /// Optional explicit Swarm update order override (`None` = auto based on mounts/ports).
    #[serde(default)]
    pub update_order: Option<DeployOrder>,
    /// Optional HTTP readiness probe translated into Docker `HealthCheck`.
    #[serde(default)]
    pub healthcheck: Option<HealthcheckSpec>,
    /// Optional graceful shutdown period (`StopGracePeriod`) in seconds.
    #[serde(default)]
    pub stop_grace_period_secs: Option<u64>,
}

/// Specification for creating a single plain (non-Swarm) container — used for
/// sandbox runtime containers and short-lived stack-detection probe containers,
/// neither of which need Swarm's declarative reconciliation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerSpec {
    pub name: String,
    pub image: String,
    pub cmd: Option<Vec<String>>,
    pub env: Vec<String>,
    pub mounts: Vec<MountSpec>,
    pub network: Option<String>,
    /// DNS aliases this container is reachable by on `network` — used so a
    /// sandbox's Traefik upstream target stays stable across container
    /// recreation (same alias, new container each start).
    pub network_aliases: Vec<String>,
    /// Docker runtime class, e.g. Some("runsc") for gVisor isolation.
    /// None uses the daemon's default runtime.
    pub runtime_class: Option<String>,
    /// Working directory inside the container, e.g. Some("/app") for sandbox
    /// containers whose startup command assumes that cwd. None uses the
    /// image's own default (Docker's own default is "/" if the image sets
    /// nothing).
    pub working_dir: Option<String>,
    pub resources: Option<ResourceSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountSpec {
    pub source: String,
    pub target: String,
    pub mount_type: MountType,
    pub readonly: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountType {
    Volume,
    Bind,
    Tmpfs,
}

/// A volume mounted into a running container, as reported by container inspect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerVolumeMount {
    /// Docker volume name (a 64-char hex id for anonymous volumes).
    pub name: String,
    /// Path inside the container.
    pub destination: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortSpec {
    pub target: u16,
    pub published: Option<u16>,
    pub protocol: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceSpec {
    pub cpu_limit: Option<f64>,
    pub memory_limit_mb: Option<u64>,
    pub cpu_reservation: Option<f64>,
    pub memory_reservation_mb: Option<u64>,
}

/// Information about a swarm task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub id: String,
    pub service_id: String,
    pub node_id: Option<String>,
    pub status: String,
    pub desired_state: String,
    pub container_id: Option<String>,
    pub image: String,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub error: Option<String>,
    pub exit_code: Option<i64>,
    pub slot: Option<i64>,
    /// Labels from the task's ContainerSpec — available on the manager without
    /// needing to inspect the actual container (which may be on another node).
    pub labels: HashMap<String, String>,
}

/// Detailed task/container information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDetail {
    pub id: String,
    pub service_id: String,
    pub node_id: Option<String>,
    pub container_id: Option<String>,
    pub status: String,
    pub desired_state: String,
    pub message: Option<String>,
    pub error: Option<String>,
    pub exit_code: Option<i64>,
    pub image: String,
    pub slot: Option<i64>,
}

/// A single published port binding from Docker inspect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortBinding {
    pub container_port: u16,
    pub protocol: String,
    pub host_ip: String,
    pub host_port: u16,
}

/// Detailed container information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerDetail {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub state: String,
    pub created: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i64>,
    pub restart_count: i64,
    pub platform: Option<String>,
    pub port_bindings: Vec<PortBinding>,
    pub env: Vec<String>,
    pub labels: HashMap<String, String>,
}

/// Swarm information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmInfo {
    pub node_id: String,
    pub node_addr: String,
    pub is_manager: bool,
    pub nodes: u64,
    pub managers: u64,
}

/// Swarm join tokens for worker and manager nodes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmJoinTokens {
    pub worker: String,
    pub manager: String,
    pub addr: String,
}

/// Log streaming options.
#[derive(Debug, Clone, Default)]
pub struct LogOpts {
    pub follow: bool,
    pub stdout: bool,
    pub stderr: bool,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub tail: Option<String>,
    pub timestamps: bool,
}

/// Filters for Docker event stream.
#[derive(Debug, Clone, Default)]
pub struct EventFilters {
    pub event_types: Vec<String>,
    pub actions: Vec<String>,
    pub labels: Vec<String>,
}

/// Summary of a container (from `docker ps -a`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerSummary {
    pub id: String,
    pub names: Vec<String>,
    pub image: String,
    pub status: String,
    pub state: String,
    pub created: i64,
    pub ports: Vec<String>,
    pub labels: HashMap<String, String>,
}

/// Summary of a Docker volume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeSummary {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    pub scope: String,
    pub labels: HashMap<String, String>,
    pub created_at: Option<String>,
}

/// Summary of a Docker network.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkSummary {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub scope: String,
    pub internal: bool,
    pub attachable: bool,
    pub ipam_subnet: Option<String>,
    pub labels: HashMap<String, String>,
    pub containers: usize,
}

/// Summary of a swarm service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceSummary {
    pub id: String,
    pub name: String,
    pub image: String,
    pub replicas_running: u64,
    pub replicas_desired: u64,
    pub mode: String,
    pub ports: Vec<String>,
    pub labels: HashMap<String, String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Summary of a Docker image.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageSummary {
    pub id: String,
    pub tags: Vec<String>,
    pub size: i64,
    pub created: i64,
}

/// A live exec session attached to a container — stdin writer + stdout/stderr stream.
pub struct ExecHandle {
    pub exec_id: String,
    pub stdin: Pin<Box<dyn AsyncWrite + Send>>,
    pub output: Pin<Box<dyn Stream<Item = Bytes> + Send>>,
}

/// Result of a one-shot, non-interactive exec (no PTY) — used for file
/// operations where PTY translation would corrupt exact byte content.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecOutput {
    pub stdout: String,
    pub stdout_bytes: Vec<u8>,
    pub stderr: String,
    pub exit_code: i64,
}

/// Summary of a swarm node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeInfo {
    pub id: String,
    pub hostname: String,
    pub role: String,       // "manager" | "worker"
    pub status: String,     // "ready" | "down" | "disconnected"
    pub availability: String, // "active" | "pause" | "drain"
    pub engine_version: Option<String>,
    pub addr: Option<String>,
    #[serde(default)]
    pub cpu_cores: Option<u64>,
    #[serde(default)]
    pub memory_total_mb: Option<u64>,
}

/// One-shot resource usage snapshot for a container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerResourceStats {
    pub cpu_pct: f64,
    pub mem_used_mb: f64,
    pub mem_limit_mb: f64,
    pub mem_pct: f64,
    pub blkio_read_bytes: u64,
    pub blkio_write_bytes: u64,
}

/// Output of `docker build`, carrying all build output lines even when the
/// build exits non-zero so callers can persist full build logs before failing.
#[derive(Debug, Clone)]
pub struct DockerBuildOutput {
    pub lines: Vec<String>,
    /// `Some(summary)` when `docker build` exited with a non-zero status.
    pub error: Option<String>,
}

