use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    Json,
};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use shipyard_common::config::AppConfig;
use shipyard_docker::engine::DockerEngine;
use shipyard_docker::types::NodeInfo;

use crate::settings::{collect_system_disks, DiskInfo, NetInfo};
use crate::AppState;

/// Name of the Docker Swarm global service that runs `shipyard metrics-agent` on every node.
pub const METRICS_AGENT_SERVICE_NAME: &str = "shipyard-node-metrics";

/// Maximum age before a node's reported metrics are considered stale.
pub const METRICS_STALE_SECS: u64 = 30;

/// Retention window before an unreported node entry is evicted from the in-memory store.
const METRICS_EVICT_SECS: u64 = 300;

/// Payload posted by each `shipyard metrics-agent` task to `POST /internal/node-metrics`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeMetricsReport {
    pub node_id: String,
    pub hostname: String,
    #[serde(default)]
    pub cpu_cores: u64,
    pub cpu_usage_pct: f64,
    pub memory_total_mb: u64,
    pub memory_used_mb: u64,
    pub memory_used_pct: f64,
    pub swap_total_mb: u64,
    pub swap_used_mb: u64,
    pub uptime_secs: u64,
    pub disks: Vec<DiskInfo>,
    pub networks: Vec<NetInfo>,
}

/// Entry stored in memory for each reporting Swarm node.
#[derive(Debug, Clone)]
pub struct StoredNodeMetrics {
    pub report: NodeMetricsReport,
    pub received_at: Instant,
    pub reported_at_unix: i64,
}

/// Shared in-memory store of live node metrics keyed by Swarm node ID.
pub type NodeMetricsStore = Arc<DashMap<String, StoredNodeMetrics>>;

pub fn new_store() -> NodeMetricsStore {
    Arc::new(DashMap::new())
}

/// Per-node live metrics snapshot returned in `/api/admin/system/stream` and `/api/admin/system/info`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeMetricsSnapshot {
    pub node_id: String,
    pub hostname: String,
    pub role: String,
    pub status: String,
    pub availability: String,
    pub addr: Option<String>,
    pub engine_version: Option<String>,
    /// True when live usage metrics were recently received (or sampled locally for the manager).
    pub live: bool,
    pub last_seen_secs_ago: Option<u64>,
    pub cpu_cores: Option<u64>,
    pub cpu_usage_pct: Option<f64>,
    pub memory_total_mb: Option<u64>,
    pub memory_used_mb: Option<u64>,
    pub memory_used_pct: Option<f64>,
    pub swap_total_mb: Option<u64>,
    pub swap_used_mb: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub disks: Vec<DiskInfo>,
    pub networks: Vec<NetInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_task_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_task_error: Option<String>,
}

/// Aggregated cluster-wide resource usage across all live Swarm nodes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterMetricsSummary {
    pub total_nodes: usize,
    pub live_nodes: usize,
    pub cpu_cores: u64,
    pub cpu_usage_pct: f64,
    pub memory_total_mb: u64,
    pub memory_used_mb: u64,
    pub memory_used_pct: f64,
    pub disk_total_gb: f64,
    pub disk_used_gb: f64,
    pub disk_used_pct: f64,
}

/// Derive a deterministic internal bearer token for node-metrics ingestion from `jwt_secret`.
pub fn derive_metrics_token(jwt_secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"shipyard-node-metrics:");
    hasher.update(jwt_secret.as_bytes());
    hex::encode(hasher.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Collect a host metrics snapshot on the current machine using `sysinfo`.
pub fn collect_local_metrics(
    sys: &mut sysinfo::System,
    node_id: String,
    hostname: String,
) -> NodeMetricsReport {
    use sysinfo::{Networks, System};

    if sys.cpus().is_empty() {
        sys.refresh_cpu_all();
        std::thread::sleep(Duration::from_millis(250));
    }
    sys.refresh_cpu_all();
    sys.refresh_memory();

    let cpus = sys.cpus();
    let cpu_cores = cpus.len() as u64;
    let cpu_usage_pct = if cpus.is_empty() {
        0.0
    } else {
        cpus.iter().map(|c| c.cpu_usage() as f64).sum::<f64>() / cpus.len() as f64
    };

    let mem_total = sys.total_memory();
    let mem_used = sys.used_memory();
    let mem_pct = if mem_total > 0 {
        mem_used as f64 / mem_total as f64 * 100.0
    } else {
        0.0
    };

    let swap_total = sys.total_swap();
    let swap_used = sys.used_swap();
    let disks = collect_system_disks();

    let networks: Vec<NetInfo> = Networks::new_with_refreshed_list()
        .iter()
        .map(|(name, data)| NetInfo {
            iface: name.clone(),
            rx_bytes: data.total_received(),
            tx_bytes: data.total_transmitted(),
        })
        .collect();

    NodeMetricsReport {
        node_id,
        hostname,
        cpu_cores,
        cpu_usage_pct,
        memory_total_mb: mem_total / 1_048_576,
        memory_used_mb: mem_used / 1_048_576,
        memory_used_pct: mem_pct,
        swap_total_mb: swap_total / 1_048_576,
        swap_used_mb: swap_used / 1_048_576,
        uptime_secs: System::uptime(),
        disks,
        networks,
    }
}

/// POST /internal/node-metrics — receives periodic host metrics from `shipyard metrics-agent` tasks.
pub async fn ingest_node_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(report): Json<NodeMetricsReport>,
) -> StatusCode {
    let expected = derive_metrics_token(&state.config.auth.jwt_secret);
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");

    if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        return StatusCode::UNAUTHORIZED;
    }

    let node_id = report.node_id.trim().to_string();
    if node_id.is_empty() || node_id.len() > 128 {
        return StatusCode::BAD_REQUEST;
    }

    let now = Instant::now();
    let reported_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let max_disk_pct = report
        .disks
        .iter()
        .map(|d| d.used_pct)
        .reduce(f64::max);
    state.watcher.evaluate_metrics(&shipyard_watcher::MetricSample {
        target_id: format!("node:{node_id}"),
        node_id: Some(node_id.clone()),
        hostname: Some(report.hostname.clone()),
        container_id: None,
        service_id: None,
        cpu_pct: Some(report.cpu_usage_pct),
        memory_pct: Some(report.memory_used_pct),
        disk_pct: max_disk_pct,
    });

    state.node_metrics.insert(
        node_id,
        StoredNodeMetrics {
            report,
            received_at: now,
            reported_at_unix,
        },
    );

    // Opportunistically evict nodes that have been gone for > 5 minutes.
    state
        .node_metrics
        .retain(|_, v| now.saturating_duration_since(v.received_at).as_secs() < METRICS_EVICT_SECS);

    StatusCode::NO_CONTENT
}

/// Merge Docker Swarm node inventory with live metrics from `NodeMetricsStore` and the local manager snapshot.
pub fn build_cluster_and_node_metrics(
    swarm_nodes: &[NodeInfo],
    local_manager_report: &NodeMetricsReport,
    store: &NodeMetricsStore,
    now: Instant,
) -> (ClusterMetricsSummary, Vec<NodeMetricsSnapshot>) {
    let mut snapshots: Vec<NodeMetricsSnapshot> = Vec::with_capacity(swarm_nodes.len().max(1));

    // Identify the local manager node (preferring hostname match, else sole manager).
    let manager_count = swarm_nodes.iter().filter(|n| n.role == "manager").count();

    if swarm_nodes.is_empty() {
        // Standalone (non-Swarm) fallback: present the local host as a single manager node.
        snapshots.push(NodeMetricsSnapshot {
            node_id: local_manager_report.node_id.clone(),
            hostname: local_manager_report.hostname.clone(),
            role: "manager".to_string(),
            status: "ready".to_string(),
            availability: "active".to_string(),
            addr: None,
            engine_version: None,
            live: true,
            last_seen_secs_ago: Some(0),
            cpu_cores: Some(local_manager_report.cpu_cores),
            cpu_usage_pct: Some(local_manager_report.cpu_usage_pct),
            memory_total_mb: Some(local_manager_report.memory_total_mb),
            memory_used_mb: Some(local_manager_report.memory_used_mb),
            memory_used_pct: Some(local_manager_report.memory_used_pct),
            swap_total_mb: Some(local_manager_report.swap_total_mb),
            swap_used_mb: Some(local_manager_report.swap_used_mb),
            uptime_secs: Some(local_manager_report.uptime_secs),
            disks: local_manager_report.disks.clone(),
            networks: local_manager_report.networks.clone(),
            agent_task_state: None,
            agent_task_error: None,
        });
    } else {
        for node in swarm_nodes {
            let stored = store.get(&node.id).map(|entry| entry.clone());
            let fresh_stored = stored.and_then(|s| {
                let age = now.saturating_duration_since(s.received_at).as_secs();
                if age <= METRICS_STALE_SECS {
                    Some((s.report, age))
                } else {
                    None
                }
            });

            let is_local_manager = node.role == "manager"
                && (node.hostname == local_manager_report.hostname
                    || node.id == local_manager_report.node_id
                    || manager_count == 1);

            if let Some((report, age)) = fresh_stored {
                snapshots.push(NodeMetricsSnapshot {
                    node_id: node.id.clone(),
                    hostname: node.hostname.clone(),
                    role: node.role.clone(),
                    status: node.status.clone(),
                    availability: node.availability.clone(),
                    addr: node.addr.clone(),
                    engine_version: node.engine_version.clone(),
                    live: true,
                    last_seen_secs_ago: Some(age),
                    cpu_cores: node.cpu_cores.or(Some(report.cpu_cores)),
                    cpu_usage_pct: Some(report.cpu_usage_pct),
                    memory_total_mb: Some(report.memory_total_mb).filter(|&v| v > 0).or(node.memory_total_mb),
                    memory_used_mb: Some(report.memory_used_mb),
                    memory_used_pct: Some(report.memory_used_pct),
                    swap_total_mb: Some(report.swap_total_mb),
                    swap_used_mb: Some(report.swap_used_mb),
                    uptime_secs: Some(report.uptime_secs),
                    disks: report.disks,
                    networks: report.networks,
                    agent_task_state: None,
                    agent_task_error: None,
                });
            } else if is_local_manager {
                snapshots.push(NodeMetricsSnapshot {
                    node_id: node.id.clone(),
                    hostname: node.hostname.clone(),
                    role: node.role.clone(),
                    status: node.status.clone(),
                    availability: node.availability.clone(),
                    addr: node.addr.clone(),
                    engine_version: node.engine_version.clone(),
                    live: true,
                    last_seen_secs_ago: Some(0),
                    cpu_cores: node.cpu_cores.or(Some(local_manager_report.cpu_cores)),
                    cpu_usage_pct: Some(local_manager_report.cpu_usage_pct),
                    memory_total_mb: Some(local_manager_report.memory_total_mb)
                        .filter(|&v| v > 0)
                        .or(node.memory_total_mb),
                    memory_used_mb: Some(local_manager_report.memory_used_mb),
                    memory_used_pct: Some(local_manager_report.memory_used_pct),
                    swap_total_mb: Some(local_manager_report.swap_total_mb),
                    swap_used_mb: Some(local_manager_report.swap_used_mb),
                    uptime_secs: Some(local_manager_report.uptime_secs),
                    disks: local_manager_report.disks.clone(),
                    networks: local_manager_report.networks.clone(),
                    agent_task_state: None,
                    agent_task_error: None,
                });
            } else {
                // Worker (or remote manager) without a fresh agent report yet — expose static Swarm capacity.
                snapshots.push(NodeMetricsSnapshot {
                    node_id: node.id.clone(),
                    hostname: node.hostname.clone(),
                    role: node.role.clone(),
                    status: node.status.clone(),
                    availability: node.availability.clone(),
                    addr: node.addr.clone(),
                    engine_version: node.engine_version.clone(),
                    live: false,
                    last_seen_secs_ago: None,
                    cpu_cores: node.cpu_cores,
                    cpu_usage_pct: None,
                    memory_total_mb: node.memory_total_mb,
                    memory_used_mb: None,
                    memory_used_pct: None,
                    swap_total_mb: None,
                    swap_used_mb: None,
                    uptime_secs: None,
                    disks: Vec::new(),
                    networks: Vec::new(),
                    agent_task_state: None,
                    agent_task_error: None,
                });
            }
        }
    }

    // Sort: managers first, then workers, alphabetically by hostname.
    snapshots.sort_by(|a, b| {
        let rank = |r: &str| if r == "manager" { 0 } else { 1 };
        rank(&a.role)
            .cmp(&rank(&b.role))
            .then_with(|| a.hostname.cmp(&b.hostname))
    });

    // Aggregate cluster-wide metrics across all live nodes (weighted CPU by core count).
    let total_nodes = snapshots.len();
    let mut live_nodes = 0usize;
    let mut total_cores = 0u64;
    let mut weighted_cpu_sum = 0.0f64;
    let mut weighted_cores_sum = 0u64;
    let mut mem_total_mb = 0u64;
    let mut mem_used_mb = 0u64;
    let mut disk_total_gb = 0.0f64;
    let mut disk_used_gb = 0.0f64;

    for s in &snapshots {
        if let Some(c) = s.cpu_cores {
            total_cores += c;
        }
        if s.live {
            live_nodes += 1;
            let weight = s.cpu_cores.unwrap_or(1).max(1);
            if let Some(cpu) = s.cpu_usage_pct {
                weighted_cpu_sum += cpu * weight as f64;
                weighted_cores_sum += weight;
            }
            if let (Some(mt), Some(mu)) = (s.memory_total_mb, s.memory_used_mb) {
                mem_total_mb += mt;
                mem_used_mb += mu;
            }
            if let Some(root_disk) = s.disks.first() {
                disk_total_gb += root_disk.total_gb;
                disk_used_gb += root_disk.used_gb;
            }
        }
    }

    let cpu_usage_pct = if weighted_cores_sum > 0 {
        weighted_cpu_sum / weighted_cores_sum as f64
    } else {
        0.0
    };
    let memory_used_pct = if mem_total_mb > 0 {
        mem_used_mb as f64 / mem_total_mb as f64 * 100.0
    } else {
        0.0
    };
    let disk_used_pct = if disk_total_gb > 0.0 {
        disk_used_gb / disk_total_gb * 100.0
    } else {
        0.0
    };

    let cluster = ClusterMetricsSummary {
        total_nodes,
        live_nodes,
        cpu_cores: total_cores,
        cpu_usage_pct,
        memory_total_mb: mem_total_mb,
        memory_used_mb: mem_used_mb,
        memory_used_pct,
        disk_total_gb,
        disk_used_gb,
        disk_used_pct,
    };

    (cluster, snapshots)
}

/// Attach latest per-node Swarm task state/error diagnostics for `shipyard-node-metrics`.
pub fn attach_agent_task_states(
    snapshots: &mut [NodeMetricsSnapshot],
    tasks: &std::collections::HashMap<String, (String, Option<String>)>,
) {
    for snap in snapshots {
        if let Some((state, err)) = tasks.get(&snap.node_id) {
            snap.agent_task_state = Some(state.clone());
            snap.agent_task_error = err.clone();
        }
    }
}

/// Extract a public domain hostname from `http(s)://host[:port]/...`.
/// Returns `None` for IP literals and container-local hostnames.
fn extract_url_domain(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let host_port = after_scheme.split('/').next().unwrap_or("");
    if host_port.starts_with('[') {
        return None;
    }
    let host = host_port.split(':').next().unwrap_or("").trim();
    let lower = host.to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower == "backend"
        || lower == "shipyard-backend"
        || host.parse::<std::net::IpAddr>().is_ok()
    {
        return None;
    }
    Some(host.to_string())
}

/// Internal router mounted under `/api/internal`.
pub fn internal_routes() -> axum::Router<AppState> {
    axum::Router::new().route("/node-metrics", axum::routing::post(ingest_node_metrics))
}

fn push_unique_url(out: &mut Vec<String>, candidate: String) {
    let trimmed = candidate.trim().trim_end_matches('/').to_string();
    if !trimmed.is_empty() && !out.iter().any(|existing| existing == &trimmed) {
        out.push(trimmed);
    }
}

fn normalize_metrics_endpoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.ends_with("/node-metrics") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{trimmed}/internal/node-metrics"))
    }
}

fn is_container_local_url(url: &str, backend_container: &str) -> bool {
    let after_scheme = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))
        .unwrap_or(url.trim());
    let host_port = after_scheme.split('/').next().unwrap_or("");
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let h = host.to_ascii_lowercase();
    h.is_empty()
        || h == backend_container.to_ascii_lowercase()
        || h == "shipyard-backend"
        || h == "backend"
        || h == "localhost"
        || h == "127.0.0.1"
        || h == "0.0.0.0"
}

/// Extract `(api_base_url, frontend_base_url)` from Traefik dynamic config `shipyard.yml`.
fn extract_traefik_shipyard_urls(yaml_content: &str) -> (Option<String>, Option<String>) {
    fn parse_router(block: &str) -> Option<String> {
        let mut host: Option<String> = None;
        let mut is_https = false;
        for raw_line in block.lines() {
            let line = raw_line.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if line.starts_with("tls:") || line.contains("websecure") {
                is_https = true;
            }
            if host.is_none() && line.contains("Host(`") {
                if let Some(start) = line.find("Host(`") {
                    let rest = &line[start + 6..];
                    if let Some(end) = rest.find("`)") {
                        let candidate = rest[..end].trim();
                        if !candidate.is_empty()
                            && !candidate.contains('*')
                            && !candidate.contains('+')
                        {
                            host = Some(candidate.to_string());
                        }
                    }
                }
            }
        }
        let h = host?;
        let scheme = if is_https { "https" } else { "http" };
        Some(format!("{scheme}://{h}"))
    }

    let mut in_routers = false;
    let mut routers_indent: Option<usize> = None;
    let mut current_name: Option<String> = None;
    let mut current_indent: Option<usize> = None;
    let mut current_lines: Vec<&str> = Vec::new();
    let mut api_url: Option<String> = None;
    let mut frontend_url: Option<String> = None;

    let flush = |name: Option<String>,
                 lines: &[&str],
                 api_url: &mut Option<String>,
                 frontend_url: &mut Option<String>| {
        let Some(n) = name else { return };
        let joined = lines.join("\n");
        if n == "shipyard-api" && api_url.is_none() {
            *api_url = parse_router(&joined);
        } else if n == "shipyard-frontend" && frontend_url.is_none() {
            *frontend_url = parse_router(&joined);
        }
    };

    for line in yaml_content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();

        if !in_routers {
            if trimmed == "routers:" {
                in_routers = true;
                routers_indent = Some(indent);
            }
            continue;
        }

        if let Some(ri) = routers_indent {
            if indent <= ri {
                flush(current_name.take(), &current_lines, &mut api_url, &mut frontend_url);
                current_lines.clear();
                in_routers = trimmed == "routers:";
                routers_indent = if in_routers { Some(indent) } else { None };
                current_indent = None;
                continue;
            }
        }

        let is_new_router = match current_indent {
            None => trimmed.ends_with(':'),
            Some(ci) => indent == ci && trimmed.ends_with(':'),
        };

        if is_new_router {
            flush(current_name.take(), &current_lines, &mut api_url, &mut frontend_url);
            current_lines.clear();
            current_indent = Some(indent);
            current_name = Some(trimmed.trim_end_matches(':').trim().to_string());
        } else if current_name.is_some() {
            current_lines.push(line);
        }
    }
    flush(current_name.take(), &current_lines, &mut api_url, &mut frontend_url);

    (api_url, frontend_url)
}

fn format_host_for_url(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn extract_manager_host(addr: &str) -> Option<String> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next()?.trim()
    } else if let Some((h, _port)) = trimmed.rsplit_once(':') {
        if h.contains(':') {
            trimmed
        } else {
            h.trim()
        }
    } else {
        trimmed
    };
    let lower = host.to_ascii_lowercase();
    if lower.is_empty() || lower == "0.0.0.0" || lower == "127.0.0.1" || lower == "localhost" {
        return None;
    }
    Some(format_host_for_url(host))
}

#[allow(clippy::too_many_arguments)]
fn build_candidate_metrics_urls(
    explicit_env: Option<&str>,
    overlay_ip: Option<&str>,
    runtime_api_url: Option<&str>,
    env_api_domain: Option<&str>,
    traefik_api_base: Option<&str>,
    traefik_frontend_base: Option<&str>,
    swarm_manager_addr: Option<&str>,
    backend_container: &str,
    backend_port: u16,
) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();

    // 1. Explicit override(s) from SHIPYARD_METRICS_AGENT_URL (comma-separated)
    if let Some(raw) = explicit_env {
        for part in raw.split(',') {
            if let Some(ep) = normalize_metrics_endpoint(part) {
                push_unique_url(&mut urls, ep);
            }
        }
    }

    // 2. Direct Swarm overlay IP of shipyard-backend on the shared overlay network
    if let Some(ip) = overlay_ip.map(str::trim).filter(|s| !s.is_empty()) {
        let host = format_host_for_url(ip);
        push_unique_url(&mut urls, format!("http://{host}:{backend_port}/internal/node-metrics"));
    }

    // 3. Configured runtime_api_url (when not a container-local hostname)
    if let Some(api) = runtime_api_url.map(str::trim).filter(|s| !s.is_empty()) {
        if !is_container_local_url(api, backend_container) {
            if let Some(ep) = normalize_metrics_endpoint(api) {
                push_unique_url(&mut urls, ep);
            }
        }
    }

    // 4. SHIPYARD__API_DOMAIN env var (scheme inferred from runtime_api_url / traefik_api_base / https)
    if let Some(domain) = env_api_domain.map(str::trim).filter(|s| !s.is_empty()) {
        if domain.starts_with("http://") || domain.starts_with("https://") {
            if !is_container_local_url(domain, backend_container) {
                if let Some(ep) = normalize_metrics_endpoint(domain) {
                    push_unique_url(&mut urls, ep);
                }
            }
        } else {
            let non_local_runtime_api = runtime_api_url
                .map(str::trim)
                .filter(|u| !u.is_empty() && !is_container_local_url(u, backend_container));
            let scheme = if non_local_runtime_api.is_some_and(|u| u.starts_with("http://"))
                || traefik_api_base.is_some_and(|u| u.trim().starts_with("http://"))
            {
                "http"
            } else {
                "https"
            };
            let base = format!("{scheme}://{domain}");
            if !is_container_local_url(&base, backend_container) {
                if let Some(ep) = normalize_metrics_endpoint(&base) {
                    push_unique_url(&mut urls, ep);
                }
            }
        }
    }

    // 5. Traefik API router URL from shipyard.yml
    if let Some(api_base) = traefik_api_base.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ep) = normalize_metrics_endpoint(api_base) {
            push_unique_url(&mut urls, ep);
        }
    }

    // 6. Traefik frontend router URL from shipyard.yml (proxied via /api/internal/node-metrics)
    if let Some(fe_base) = traefik_frontend_base.map(str::trim).filter(|s| !s.is_empty()) {
        let base = fe_base.trim_end_matches('/');
        push_unique_url(&mut urls, format!("{base}/api/internal/node-metrics"));
    }

    // 7. Swarm manager advertise IP fallback
    if let Some(addr) = swarm_manager_addr {
        if let Some(mgr_host) = extract_manager_host(addr) {
            push_unique_url(&mut urls, format!("http://{mgr_host}/api/internal/node-metrics"));
            push_unique_url(&mut urls, format!("http://{mgr_host}:3000/api/internal/node-metrics"));
        }
    }

    // 8. Local Compose container DNS fallback (works on the manager node)
    push_unique_url(
        &mut urls,
        format!("http://{backend_container}:{backend_port}/internal/node-metrics"),
    );

    urls
}

/// Ensure the `shipyard-node-metrics` global Swarm service is deployed when Swarm is active.
/// Returns `Ok(true)` if created/updated, `Ok(false)` if skipped or already up to date.
pub async fn reconcile_global_metrics_service(
    docker: &Arc<dyn DockerEngine>,
    config: &AppConfig,
    force: bool,
) -> Result<bool, String> {
    let swarm = docker.swarm_info().await.map_err(|e| e.to_string())?;
    if !swarm.is_manager {
        return Ok(false);
    }

    // Resolve the image to run for the global metrics agent:
    // 1. Explicit env override
    // 2. The exact image currently running the `shipyard-backend` container
    // 3. Fallback to `SHIPYARD_DOCKER_REPO:<crate_version>` if set
    let image = if let Ok(explicit) = std::env::var("SHIPYARD_METRICS_AGENT_IMAGE") {
        let trimmed = explicit.trim().to_string();
        if trimmed.is_empty() { None } else { Some(trimmed) }
    } else {
        None
    };

    let image = match image {
        Some(img) => Some(img),
        None => match docker.inspect_container_image(&config.docker.backend_container).await {
            Ok(Some(img)) => Some(img),
            Ok(None) => std::env::var("SHIPYARD_DOCKER_REPO")
                .ok()
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .map(|r| format!("{r}:{}", env!("CARGO_PKG_VERSION"))),
            Err(e) => {
                tracing::debug!(error = %e, "Could not inspect backend container image for metrics agent");
                None
            }
        },
    };

    let Some(image) = image else {
        tracing::debug!("Skipping global node-metrics service reconciliation: no backend container image detected");
        return Ok(false);
    };

    let overlay_ip = docker
        .inspect_container_network_ip(&config.docker.backend_container, &config.traefik.network)
        .await
        .ok()
        .flatten();

    let traefik_yaml = match config.traefik.dynamic_config_dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => {
            let traefik_yml_path = format!("{}/shipyard.yml", dir.trim_end_matches('/'));
            tokio::fs::read_to_string(&traefik_yml_path).await.ok()
        }
        _ => None,
    };
    let (traefik_api_base, traefik_frontend_base) = traefik_yaml
        .as_deref()
        .map(extract_traefik_shipyard_urls)
        .unwrap_or((None, None));

    let explicit_env = std::env::var("SHIPYARD_METRICS_AGENT_URL").ok();
    let env_api_domain = std::env::var("SHIPYARD__API_DOMAIN").ok();
    let swarm_manager_addr = docker.get_join_tokens().await.ok().map(|t| t.addr);

    let urls = build_candidate_metrics_urls(
        explicit_env.as_deref(),
        overlay_ip.as_deref(),
        config.edge_functions.runtime_api_url.as_deref(),
        env_api_domain.as_deref(),
        traefik_api_base.as_deref(),
        traefik_frontend_base.as_deref(),
        swarm_manager_addr.as_deref(),
        &config.docker.backend_container,
        config.server.port,
    );

    let primary_url = urls
        .first()
        .cloned()
        .unwrap_or_else(|| format!("http://{}:{}/internal/node-metrics", config.docker.backend_container, config.server.port));
    let token = derive_metrics_token(&config.auth.jwt_secret);

    let mut env = vec![
        "NODE_ID={{.Node.ID}}".to_string(),
        "NODE_HOSTNAME={{.Node.Hostname}}".to_string(),
        format!("SHIPYARD_METRICS_URL={primary_url}"),
        format!("SHIPYARD_METRICS_URLS={}", urls.join(",")),
        format!("SHIPYARD_METRICS_TOKEN={token}"),
        "METRICS_INTERVAL_SECS=5".to_string(),
    ];

    if let Some(mgr_host) = swarm_manager_addr.as_deref().and_then(extract_manager_host) {
        let bare = mgr_host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
            if !ip.is_unspecified() && !ip.is_loopback() {
                env.push(format!("SHIPYARD_METRICS_DIRECT_IP={ip}"));
            }
        }
    }

    docker
        .ensure_global_metrics_service(
            METRICS_AGENT_SERVICE_NAME,
            &image,
            &config.traefik.network,
            env,
            force,
        )
        .await
        .map_err(|e| e.to_string())
}

/// Entrypoint for `shipyard metrics-agent` — runs inside the global Swarm service on every node.
pub async fn run_metrics_agent() {
    let mut urls: Vec<String> = Vec::new();
    if let Ok(multi) = std::env::var("SHIPYARD_METRICS_URLS") {
        for part in multi.split(',') {
            push_unique_url(&mut urls, part.to_string());
        }
    }
    if urls.is_empty() {
        let single = std::env::var("SHIPYARD_METRICS_URL")
            .unwrap_or_else(|_| "http://shipyard-backend:3001/internal/node-metrics".to_string());
        push_unique_url(&mut urls, single);
    }
    if urls.is_empty() {
        urls.push("http://shipyard-backend:3001/internal/node-metrics".to_string());
    }

    let token = std::env::var("SHIPYARD_METRICS_TOKEN").unwrap_or_default();
    let node_id = std::env::var("NODE_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            sysinfo::System::host_name().unwrap_or_else(|| "unknown".to_string())
        });
    let hostname = std::env::var("NODE_HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            sysinfo::System::host_name().unwrap_or_else(|| node_id.clone())
        });
    let interval_secs: u64 = std::env::var("METRICS_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5)
        .clamp(2, 60);

    let direct_ip: Option<std::net::IpAddr> = std::env::var("SHIPYARD_METRICS_DIRECT_IP")
        .ok()
        .and_then(|s| s.trim().parse::<std::net::IpAddr>().ok())
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback());

    let user_agent = concat!("shipyard-metrics-agent/", env!("CARGO_PKG_VERSION"));
    let normal_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(4))
        .user_agent(user_agent)
        .build()
        .expect("reqwest client");

    let mut attempts: Vec<(String, reqwest::Client, String)> = Vec::new();
    for url in &urls {
        if let (Some(ip), Some(domain)) = (direct_ip, extract_url_domain(url)) {
            if let Ok(direct_client) = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(4))
                .user_agent(user_agent)
                .resolve(&domain, std::net::SocketAddr::new(ip, 0))
                .build()
            {
                attempts.push((format!("{url} [direct-ip={ip}]"), direct_client, url.clone()));
            }
        }
        attempts.push((url.clone(), normal_client.clone(), url.clone()));
    }

    tracing::info!(
        node_id = %node_id,
        hostname = %hostname,
        targets = %attempts.iter().map(|(label, _, _)| label.as_str()).collect::<Vec<_>>().join(", "),
        interval_secs,
        "Starting Shipyard Swarm node metrics agent"
    );

    let mut sys = sysinfo::System::new();
    let mut consecutive_failures: u32 = 0;
    let mut preferred_idx: usize = 0;

    loop {
        let nid = node_id.clone();
        let hname = hostname.clone();
        let (next_sys, report) = match tokio::task::spawn_blocking(move || {
            let mut s = sys;
            let rep = collect_local_metrics(&mut s, nid, hname);
            (s, rep)
        })
        .await
        {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!("metrics-agent sampler panicked: {e}");
                (sysinfo::System::new(), NodeMetricsReport {
                    node_id: node_id.clone(),
                    hostname: hostname.clone(),
                    cpu_cores: 0,
                    cpu_usage_pct: 0.0,
                    memory_total_mb: 0,
                    memory_used_mb: 0,
                    memory_used_pct: 0.0,
                    swap_total_mb: 0,
                    swap_used_mb: 0,
                    uptime_secs: 0,
                    disks: Vec::new(),
                    networks: Vec::new(),
                })
            }
        };
        sys = next_sys;

        let mut delivered = false;
        let mut last_err = String::new();
        let count = attempts.len();

        for offset in 0..count {
            let idx = (preferred_idx + offset) % count;
            let (label, client, actual_url) = &attempts[idx];
            match client
                .post(actual_url)
                .bearer_auth(&token)
                .json(&report)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    if offset > 0 {
                        tracing::info!(
                            previous = %attempts[preferred_idx].0,
                            active = %label,
                            "metrics-agent switched active ingestion endpoint"
                        );
                        preferred_idx = idx;
                    } else if consecutive_failures > 0 {
                        tracing::info!("metrics-agent reconnected to {label}");
                    }
                    consecutive_failures = 0;
                    delivered = true;
                    break;
                }
                Ok(resp) => {
                    last_err = format!("{label} returned HTTP {}", resp.status());
                }
                Err(e) => {
                    last_err = format!("{label}: {e}");
                }
            }
        }

        if !delivered {
            consecutive_failures = consecutive_failures.saturating_add(1);
            if consecutive_failures == 1 || consecutive_failures % 12 == 0 {
                tracing::warn!(
                    failures = consecutive_failures,
                    last_error = %last_err,
                    "metrics-agent failed to push snapshot to any configured endpoint"
                );
            }
        }

        tokio::time::sleep(Duration::from_secs(interval_secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report(node_id: &str, hostname: &str, cores: u64, cpu: f64, mem_used: u64, mem_total: u64) -> NodeMetricsReport {
        NodeMetricsReport {
            node_id: node_id.to_string(),
            hostname: hostname.to_string(),
            cpu_cores: cores,
            cpu_usage_pct: cpu,
            memory_total_mb: mem_total,
            memory_used_mb: mem_used,
            memory_used_pct: mem_used as f64 / mem_total as f64 * 100.0,
            swap_total_mb: 0,
            swap_used_mb: 0,
            uptime_secs: 3600,
            disks: vec![DiskInfo {
                mount: "/".to_string(),
                total_gb: 100.0,
                used_gb: 40.0,
                used_pct: 40.0,
            }],
            networks: Vec::new(),
        }
    }

    #[test]
    fn token_derivation_is_deterministic_and_constant_time() {
        let t1 = derive_metrics_token("secret-a");
        let t2 = derive_metrics_token("secret-a");
        let t3 = derive_metrics_token("secret-b");
        assert_eq!(t1, t2);
        assert_ne!(t1, t3);
        assert_eq!(t1.len(), 64);
        assert!(constant_time_eq(t1.as_bytes(), t2.as_bytes()));
        assert!(!constant_time_eq(t1.as_bytes(), t3.as_bytes()));
    }

    #[test]
    fn cluster_aggregates_manager_and_worker_nodes() {
        let now = Instant::now();
        let store = new_store();

        let worker_report = sample_report("node-w1", "worker-1", 4, 50.0, 4096, 8192);
        store.insert(
            "node-w1".to_string(),
            StoredNodeMetrics {
                report: worker_report,
                received_at: now,
                reported_at_unix: 1000,
            },
        );

        let manager_local = sample_report("node-m1", "manager-1", 2, 20.0, 2048, 4096);

        let swarm_nodes = vec![
            NodeInfo {
                id: "node-w2".to_string(),
                hostname: "worker-2".to_string(),
                role: "worker".to_string(),
                status: "ready".to_string(),
                availability: "active".to_string(),
                engine_version: Some("27.5.0".to_string()),
                addr: Some("10.0.0.3".to_string()),
                cpu_cores: Some(2),
                memory_total_mb: Some(4096),
            },
            NodeInfo {
                id: "node-w1".to_string(),
                hostname: "worker-1".to_string(),
                role: "worker".to_string(),
                status: "ready".to_string(),
                availability: "active".to_string(),
                engine_version: Some("27.5.0".to_string()),
                addr: Some("10.0.0.2".to_string()),
                cpu_cores: Some(4),
                memory_total_mb: Some(8192),
            },
            NodeInfo {
                id: "node-m1".to_string(),
                hostname: "manager-1".to_string(),
                role: "manager".to_string(),
                status: "ready".to_string(),
                availability: "active".to_string(),
                engine_version: Some("27.5.0".to_string()),
                addr: Some("10.0.0.1".to_string()),
                cpu_cores: Some(2),
                memory_total_mb: Some(4096),
            },
        ];

        let (cluster, nodes) = build_cluster_and_node_metrics(&swarm_nodes, &manager_local, &store, now);

        assert_eq!(cluster.total_nodes, 3);
        assert_eq!(cluster.live_nodes, 2);
        assert_eq!(cluster.cpu_cores, 8); // 2 + 4 + 2
        // Weighted CPU across live nodes: (2*20 + 4*50) / 6 = 240 / 6 = 40.0%
        assert!((cluster.cpu_usage_pct - 40.0).abs() < 0.01);
        assert_eq!(cluster.memory_total_mb, 12288); // 4096 + 8192
        assert_eq!(cluster.memory_used_mb, 6144);   // 2048 + 4096
        assert!((cluster.memory_used_pct - 50.0).abs() < 0.01);
        assert!((cluster.disk_total_gb - 200.0).abs() < 0.01);
        assert!((cluster.disk_used_gb - 80.0).abs() < 0.01);

        // Managers sorted first, then workers alphabetically
        assert_eq!(nodes[0].hostname, "manager-1");
        assert!(nodes[0].live);
        assert_eq!(nodes[1].hostname, "worker-1");
        assert!(nodes[1].live);
        assert_eq!(nodes[2].hostname, "worker-2");
        assert!(!nodes[2].live);
        assert_eq!(nodes[2].cpu_cores, Some(2));
        assert_eq!(nodes[2].memory_total_mb, Some(4096));
    }

    #[test]
    fn extracts_api_and_frontend_urls_from_traefik_shipyard_yml() {
        let yaml = r#"
http:
  routers:
    shipyard-frontend:
      rule: "Host(`infra.nomi.build`)"
      entryPoints: [websecure]
      service: shipyard-frontend
      tls:
        certResolver: letsencrypt

    shipyard-api:
      rule: "Host(`api-infra.nomi.build`)"
      entryPoints: [websecure]
      service: shipyard-backend
      tls:
        certResolver: letsencrypt

    static-sites:
      rule: "HostRegexp(`.+`)"
      priority: 1
      entryPoints: [websecure]
      service: nginx-static
      tls: {}
  services:
    shipyard-frontend:
      loadBalancer:
        servers:
          - url: "http://shipyard-frontend:3000"
"#;
        let (api_url, fe_url) = extract_traefik_shipyard_urls(yaml);
        assert_eq!(api_url.as_deref(), Some("https://api-infra.nomi.build"));
        assert_eq!(fe_url.as_deref(), Some("https://infra.nomi.build"));
    }

    #[test]
    fn candidate_urls_prioritize_overlay_and_external_over_container_dns() {
        let urls = build_candidate_metrics_urls(
            None,
            Some("10.0.1.5"),
            Some("http://shipyard-backend:3001"),
            Some("api-infra.nomi.build"),
            Some("https://api-infra.nomi.build"),
            Some("https://infra.nomi.build"),
            Some("203.0.113.10:2377"),
            "shipyard-backend",
            3001,
        );
        assert_eq!(
            urls,
            vec![
                "http://10.0.1.5:3001/internal/node-metrics",
                "https://api-infra.nomi.build/internal/node-metrics",
                "https://infra.nomi.build/api/internal/node-metrics",
                "http://203.0.113.10/api/internal/node-metrics",
                "http://203.0.113.10:3000/api/internal/node-metrics",
                "http://shipyard-backend:3001/internal/node-metrics",
            ]
        );
    }

    #[test]
    fn extract_url_domain_identifies_public_hostnames_only() {
        assert_eq!(
            extract_url_domain("https://api-infra.nomi.build/internal/node-metrics").as_deref(),
            Some("api-infra.nomi.build")
        );
        assert_eq!(
            extract_url_domain("http://infra.nomi.build:8080/api/internal/node-metrics").as_deref(),
            Some("infra.nomi.build")
        );
        assert_eq!(extract_url_domain("http://10.0.1.5:3001/internal/node-metrics"), None);
        assert_eq!(extract_url_domain("http://[::1]:3001/internal/node-metrics"), None);
        assert_eq!(extract_url_domain("http://shipyard-backend:3001/internal/node-metrics"), None);
        assert_eq!(extract_url_domain("http://localhost:3001/internal/node-metrics"), None);
    }
}
