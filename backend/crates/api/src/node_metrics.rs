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

/// Ensure the `shipyard-node-metrics` global Swarm service is deployed when Swarm is active.
/// Returns `Ok(true)` if created/updated, `Ok(false)` if skipped or already up to date.
pub async fn reconcile_global_metrics_service(
    docker: &Arc<dyn DockerEngine>,
    config: &AppConfig,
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

    let metrics_url = format!(
        "http://{}:{}/internal/node-metrics",
        config.docker.backend_container, config.server.port
    );
    let token = derive_metrics_token(&config.auth.jwt_secret);

    let env = vec![
        "NODE_ID={{.Node.ID}}".to_string(),
        "NODE_HOSTNAME={{.Node.Hostname}}".to_string(),
        format!("SHIPYARD_METRICS_URL={metrics_url}"),
        format!("SHIPYARD_METRICS_TOKEN={token}"),
        "METRICS_INTERVAL_SECS=5".to_string(),
    ];

    docker
        .ensure_global_metrics_service(
            METRICS_AGENT_SERVICE_NAME,
            &image,
            &config.traefik.network,
            env,
        )
        .await
        .map_err(|e| e.to_string())
}

/// Entrypoint for `shipyard metrics-agent` — runs inside the global Swarm service on every node.
pub async fn run_metrics_agent() {
    let url = std::env::var("SHIPYARD_METRICS_URL")
        .unwrap_or_else(|_| "http://shipyard-backend:3001/internal/node-metrics".to_string());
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

    tracing::info!(
        node_id = %node_id,
        hostname = %hostname,
        target = %url,
        interval_secs,
        "Starting Shipyard Swarm node metrics agent"
    );

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("reqwest client");

    let mut sys = sysinfo::System::new();
    let mut consecutive_failures: u32 = 0;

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

        let res = client
            .post(&url)
            .bearer_auth(&token)
            .json(&report)
            .send()
            .await;

        match res {
            Ok(resp) if resp.status().is_success() => {
                if consecutive_failures > 0 {
                    tracing::info!("metrics-agent reconnected to {url}");
                    consecutive_failures = 0;
                }
            }
            Ok(resp) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures == 1 || consecutive_failures % 12 == 0 {
                    tracing::warn!(
                        status = %resp.status(),
                        failures = consecutive_failures,
                        "metrics-agent failed to push snapshot to {url}"
                    );
                }
            }
            Err(e) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures == 1 || consecutive_failures % 12 == 0 {
                    tracing::warn!(
                        error = %e,
                        failures = consecutive_failures,
                        "metrics-agent request error posting to {url}"
                    );
                }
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
}
