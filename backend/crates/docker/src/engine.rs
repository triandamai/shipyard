use bollard::container::{
    Config as ContainerConfig, CreateContainerOptions, InspectContainerOptions, LogsOptions,
    NetworkingConfig, RemoveContainerOptions, RestartContainerOptions, StopContainerOptions,
    WaitContainerOptions,
};
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use bollard::image::{CreateImageOptions, TagImageOptions};
use bollard::models::{
    EndpointPortConfig, EndpointPortConfigProtocolEnum, EndpointPortConfigPublishModeEnum,
    EndpointSettings, EndpointSpec, EndpointSpecModeEnum, HealthConfig, HostConfig, Limit, Mount,
    MountTypeEnum, NetworkAttachmentConfig, ResourceObject, ServiceSpec as BollardServiceSpec,
    ServiceSpecMode, ServiceSpecModeReplicated, ServiceSpecRollbackConfig,
    ServiceSpecRollbackConfigOrderEnum, ServiceSpecUpdateConfig,
    ServiceSpecUpdateConfigFailureActionEnum, ServiceSpecUpdateConfigOrderEnum, SwarmInitRequest,
    TaskSpec, TaskSpecContainerSpec, TaskSpecPlacement, TaskSpecResources,
};
use bollard::network::{ConnectNetworkOptions, CreateNetworkOptions, InspectNetworkOptions};
use bollard::service::{InspectServiceOptions, ListServicesOptions, UpdateServiceOptions};
use bollard::volume::{CreateVolumeOptions, RemoveVolumeOptions};
use bollard::errors::Error as BollardError;
use bollard::Docker;
use bytes::Bytes;
use std::collections::HashMap;
use futures::{StreamExt, TryStreamExt};
use shipyard_common::error::{AppError, AppResult};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::types::*;

// ─── Trait definition ────────────────────────────────────────────────────────

/// Primary interface for all Docker / Swarm operations used by Shipyard.
///
/// Every method returns a typed `AppResult<T>` so callers never touch
/// bollard types directly.
#[async_trait::async_trait]
pub trait DockerEngine: Send + Sync {
    /// Create a new swarm service and return its ID.
    async fn create_service(&self, spec: ServiceSpec) -> AppResult<String>;

    /// Replace the spec of an existing service.
    async fn update_service(&self, id: &str, spec: ServiceSpec) -> AppResult<()>;

    /// Remove a service by ID or name.
    async fn remove_service(&self, id: &str) -> AppResult<()>;

    /// Change the replica count of a replicated service.
    async fn scale_service(&self, id: &str, replicas: u64) -> AppResult<()>;

    /// Replace the env vars of an existing service in-place, incrementing
    /// `force_update` so Docker Swarm restarts tasks even when the image is
    /// unchanged.  All other spec fields are preserved from the current service.
    async fn apply_envs_to_service(&self, id: &str, envs: Vec<String>) -> AppResult<()>;

    /// Replace the resource limits/reservations of an existing Swarm service in-place
    /// and increment `force_update` so tasks restart with the updated cgroup limits.
    async fn apply_resources_to_service(
        &self,
        _id: &str,
        _resources: Option<ResourceSpec>,
    ) -> AppResult<()> {
        Ok(())
    }

    /// Return the current Swarm service `(update_status.state, update_status.message)`
    /// in lowercase, if any update status has been recorded by Docker Swarm.
    async fn service_update_status(&self, _id: &str) -> AppResult<Option<(String, String)>> {
        Ok(None)
    }

    /// List all tasks (container instances) belonging to a service.
    async fn list_tasks(&self, service_id: &str) -> AppResult<Vec<TaskInfo>>;

    /// Fetch log lines from a container.
    async fn container_logs(
        &self,
        container_id: &str,
        opts: LogOpts,
    ) -> AppResult<Vec<String>>;

    /// Fetch log lines for a Swarm task by task ID (works across worker nodes).
    async fn task_logs(&self, _task_id: &str, _tail: usize) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// Fetch recent log lines for a Swarm service (cluster-wide fallback when an
    /// individual task was evicted before logs could be read).
    async fn service_logs(&self, _service_id: &str, _tail: usize) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// Raise Swarm `TaskHistoryRetentionLimit` to at least `min_limit` if it is
    /// currently explicitly set below `min_limit`. Returns `Ok(true)` if updated.
    async fn ensure_swarm_task_history_limit(&self, _min_limit: i64) -> AppResult<bool> {
        Ok(false)
    }

    /// Create an overlay network and return its ID.
    async fn create_network(&self, name: &str, driver: &str) -> AppResult<String>;

    /// Remove a network by ID or name.
    async fn remove_network(&self, id: &str) -> AppResult<()>;

    /// Create an attachable overlay network with the given labels unless one
    /// with that name already exists. Idempotent and race-safe.
    async fn ensure_overlay_network(
        &self,
        name: &str,
        labels: HashMap<String, String>,
    ) -> AppResult<()>;

    /// Connect a running container to a network. Succeeds if the container is
    /// already connected.
    async fn connect_container_to_network(&self, network: &str, container: &str) -> AppResult<()>;

    /// Create a named volume.
    async fn create_volume(&self, name: &str, driver: &str) -> AppResult<()>;

    /// Remove a named volume.
    async fn remove_volume(&self, name: &str) -> AppResult<()>;

    /// Create (but do not start) a plain, non-Swarm container. Used for
    /// sandbox runtime containers and short-lived detection probes — neither
    /// needs Swarm's declarative reconciliation, and Swarm has no per-service
    /// runtime-class selection, which gVisor isolation requires.
    async fn create_container(&self, spec: ContainerSpec) -> AppResult<String>;

    /// Start a previously created container.
    async fn start_container(&self, container_id: &str) -> AppResult<()>;

    /// Remove a container. `force` also stops it first if still running.
    async fn remove_container(&self, container_id: &str, force: bool) -> AppResult<()>;

    /// Block until the container exits, returning its exit code. Used for
    /// short-lived probe containers whose stdout is read via `container_logs`
    /// after this returns.
    async fn wait_container(&self, container_id: &str) -> AppResult<i64>;

    /// Pull an image; returns the status lines emitted by the daemon.
    /// Pass `auth` as `Some((username, password, server_address))` for private registries.
    async fn pull_image(&self, image: &str, tag: &str, auth: Option<(&str, &str, &str)>) -> AppResult<Vec<String>>;

    /// After pulling, return the canonical digest reference
    /// (e.g. `docker.io/library/nginx@sha256:abc...`) so that Docker Swarm
    /// detects an image change even when the tag name hasn't changed.
    /// Falls back to `image:tag` if the digest cannot be resolved.
    async fn resolve_image_digest(&self, image: &str, tag: &str) -> AppResult<String>;

    /// The `VOLUME` paths declared in an image's config
    /// (e.g. `["/var/lib/postgresql/data"]`). Errors if the image is not
    /// present locally (never pulled).
    /// Default user configured in the image metadata (`Config.User`), if any.
    async fn image_user(&self, _image_ref: &str) -> AppResult<Option<String>> {
        Ok(None)
    }

    async fn image_declared_volumes(&self, image_ref: &str) -> AppResult<Vec<String>>;

    /// Volumes (named or anonymous) mounted into a container. Bind and tmpfs
    /// mounts are skipped.
    async fn container_volume_mounts(&self, container_id: &str) -> AppResult<Vec<ContainerVolumeMount>>;

    /// Add `mounts` to an existing service (skipping targets it already mounts),
    /// optionally pin it with a placement `constraint`, and switch it to
    /// stop-first updates — preserving every other spec field. Used to make a
    /// running service's data persistent without a full redeploy.
    async fn secure_service_mounts(
        &self,
        id: &str,
        mounts: Vec<MountSpec>,
        constraint: Option<String>,
    ) -> AppResult<()>;

    /// Build an image from a local directory context.
    /// `tag` is the full image reference (e.g. `shipyard/my-svc:abc1234`).
    /// `context_path` is the absolute path to the build context directory.
    /// `dockerfile` is the path to the Dockerfile relative to context_path.
    /// Returns all build output lines (stdout + stderr) and an optional failure summary.
    async fn build_image(
        &self,
        tag: &str,
        context_path: &str,
        dockerfile: &str,
    ) -> AppResult<DockerBuildOutput>;

    /// Tag an existing local image with a new repository and tag.
    async fn tag_image(
        &self,
        source_image: &str,
        target_repo: &str,
        target_tag: &str,
    ) -> AppResult<()>;

    /// Bootstrap a new swarm on this node.
    async fn init_swarm(&self, advertise_addr: &str) -> AppResult<()>;

    /// Return high-level information about the swarm this node belongs to.
    async fn swarm_info(&self) -> AppResult<SwarmInfo>;

    /// Inspect a single swarm task.
    async fn inspect_task(&self, task_id: &str) -> AppResult<TaskDetail>;

    /// Inspect a container and return key details.
    async fn inspect_container(&self, container_id: &str) -> AppResult<ContainerDetail>;

    /// Return the first available internal IP address of a container
    /// (from its Docker network attachments). Returns `None` if the container
    /// has no network or hasn't been assigned an IP yet.
    async fn get_container_ip(&self, container_id: &str) -> AppResult<Option<String>>;

    /// Stop a running container (SIGTERM, then SIGKILL after timeout_secs).
    async fn stop_container(&self, container_id: &str, timeout_secs: i64) -> AppResult<()>;

    /// Restart a container.
    async fn restart_container(&self, container_id: &str, timeout_secs: i64) -> AppResult<()>;

    /// Verify that the daemon is reachable.
    async fn ping(&self) -> AppResult<()>;

    /// List all swarm services, each summarised as a `TaskInfo`.
    async fn list_services(&self) -> AppResult<Vec<TaskInfo>>;

    /// Update only the image of an existing service, preserving all other spec
    /// fields (networks, labels, mounts, resources). Increments force_update so
    /// Swarm always restarts tasks even when the digest is unchanged.
    async fn update_service_image(&self, id: &str, image: &str) -> AppResult<()>;

    /// Remove all stopped containers. Returns the number removed.
    async fn prune_containers(&self) -> AppResult<u64>;

    /// List all containers (running + stopped).
    async fn list_all_containers(&self) -> AppResult<Vec<ContainerSummary>>;

    /// List all volumes.
    async fn list_all_volumes(&self) -> AppResult<Vec<VolumeSummary>>;

    /// List all networks.
    async fn list_all_networks(&self) -> AppResult<Vec<NetworkSummary>>;

    /// List all swarm services with full summary.
    async fn list_all_services(&self) -> AppResult<Vec<ServiceSummary>>;

    /// List all local Docker images.
    async fn list_all_images(&self) -> AppResult<Vec<ImageSummary>>;

    /// Remove dangling images; returns count of images deleted.
    async fn prune_images(&self) -> AppResult<u64>;

    /// Remove a single image by id (no force). Conflicts (image still in use) are
    /// an error for the caller to decide on.
    async fn remove_image(&self, id: &str) -> AppResult<()>;

    /// Remove every image not used by any container (any state) and not matching
    /// `keep_refs` (image refs still referenced by services, e.g. dormant apps).
    /// Returns count of images deleted.
    async fn prune_unused_images_except(&self, keep_refs: &std::collections::HashSet<String>) -> AppResult<u64>;

    /// Remove unused volumes; returns count of volumes removed.
    async fn prune_volumes(&self) -> AppResult<u64>;

    /// Take a one-shot resource stats snapshot for a container (by name or ID).
    /// Returns None if the container is not found or not running.
    async fn container_resource_stats(&self, container_name: &str) -> AppResult<Option<ContainerResourceStats>>;

    /// List all nodes in the swarm.
    async fn list_nodes(&self) -> AppResult<Vec<NodeInfo>>;

    /// Inspect a container by name or ID and return its configured image reference, if found.
    async fn inspect_container_image(&self, container_name: &str) -> AppResult<Option<String>>;

    /// Inspect a container by name or ID and return its IPv4/IPv6 address on `network`, if attached.
    async fn inspect_container_network_ip(
        &self,
        _container_name: &str,
        _network: &str,
    ) -> AppResult<Option<String>> {
        Ok(None)
    }

    /// Ensure a global-mode Swarm service exists (creating or updating it as needed)
    /// to run the Shipyard node metrics agent on every Swarm node.
    /// Returns `Ok(true)` if the service was created or updated, `Ok(false)` if already up to date.
    async fn ensure_global_metrics_service(
        &self,
        service_name: &str,
        image: &str,
        network: &str,
        env: Vec<String>,
        force: bool,
    ) -> AppResult<bool>;

    /// Return the most recent Swarm task `(state, error)` per `NodeID` for `service_name`.
    async fn list_service_node_tasks(
        &self,
        _service_name: &str,
    ) -> AppResult<std::collections::HashMap<String, (String, Option<String>)>> {
        Ok(std::collections::HashMap::new())
    }

    /// Return the swarm join tokens (worker + manager) and the advertise address.
    /// Returns an error if this node is not a swarm manager.
    async fn get_join_tokens(&self) -> AppResult<SwarmJoinTokens>;

    /// Open an interactive exec session in a running container with a PTY.
    /// Returns an `ExecHandle` with a stdin writer and a stdout/stderr byte stream.
    async fn exec_container(
        &self,
        container_id: &str,
        cmd: Vec<String>,
        cols: u16,
        rows: u16,
    ) -> AppResult<ExecHandle>;

    /// Resize the TTY of an active exec session.
    async fn resize_exec(&self, exec_id: &str, cols: u16, rows: u16) -> AppResult<()>;

    /// Run a one-shot, non-interactive command in a container and collect its
    /// full output. Unlike `exec_container` (always PTY, for interactive
    /// terminals), this never allocates a TTY, so stdout is returned exactly
    /// as the process wrote it — required for reading/writing file content
    /// without corruption.
    async fn exec_container_oneshot(&self, container_id: &str, cmd: Vec<String>) -> AppResult<ExecOutput>;

    /// Pull an image, streaming each status line to `tx` as it arrives.
    /// Used by the self-update flow so progress appears in real time.
    async fn pull_image_stream(
        &self,
        image: &str,
        tag: &str,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> AppResult<()>;

    /// Stream a container's log lines to `tx` as they arrive. Unlike
    /// `container_logs` (which fully collects into a `Vec` before returning —
    /// unusable with `follow: true`, since it would never return), this
    /// forwards each line as soon as Docker emits it, so a caller can drive a
    /// live tail (e.g. over a WebSocket) without buffering the whole history
    /// in memory first.
    async fn container_logs_stream(
        &self,
        container_id: &str,
        opts: LogOpts,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> AppResult<()>;

    /// Spawn a detached `docker:cli` container that runs
    /// `docker compose up -d --remove-orphans` after a short delay.
    /// Used by the self-update flow to restart services without killing
    /// the process being replaced.
    async fn spawn_compose_restart(&self, compose_dir: &str) -> AppResult<()>;
}

// ─── Concrete implementation ──────────────────────────────────────────────────

/// Bollard-backed implementation of [`DockerEngine`].
pub struct BollardDockerEngine {
    client: Docker,
    /// Backing directory for `with_tls`'s cert/key files. Bollard's client-cert
    /// resolver re-reads these paths from disk on every TLS handshake (lazily,
    /// not just once at connect time) — this must outlive `client`, so it's
    /// never `None` after `with_tls` and never read again, just kept alive.
    _tls_dir: Option<tempfile::TempDir>,
}

impl BollardDockerEngine {
    /// Connect to the local Docker socket (`/var/run/docker.sock`).
    pub fn new() -> AppResult<Self> {
        let client = Docker::connect_with_local_defaults()
            .map_err(|e| AppError::Docker(format!("Failed to connect to Docker: {e}")))?;
        tracing::info!("Connected to Docker daemon");
        Ok(Self { client, _tls_dir: None })
    }

    /// Connect to a specific Docker socket path.
    pub fn with_socket(socket_path: &str) -> AppResult<Self> {
        let client =
            Docker::connect_with_socket(socket_path, 120, bollard::API_DEFAULT_VERSION)
                .map_err(|e| {
                    AppError::Docker(format!(
                        "Failed to connect to Docker at {socket_path}: {e}"
                    ))
                })?;
        tracing::info!("Connected to Docker daemon at {}", socket_path);
        Ok(Self { client, _tls_dir: None })
    }

    /// Connect to a remote tenant compute node's Docker daemon over mTLS
    /// (port 2376, Docker's standard `--tlsverify` scheme). `ca_pem`/`cert_pem`/
    /// `key_pem` are the node's stored `compute_nodes.tls_ca_cert` /
    /// `tls_client_cert` / `tls_client_key` values.
    ///
    /// Bollard's SSL API is path-based, not in-memory, so this writes the PEM
    /// material to a mode-0600 temp directory kept alive for the lifetime of
    /// the returned engine (bollard's client-cert resolver re-reads these
    /// files from disk on every handshake, not just once at connect time).
    pub fn with_tls(addr: &str, ca_pem: &str, cert_pem: &str, key_pem: &str) -> AppResult<Self> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::Builder::new()
            .prefix("shipyard-node-tls-")
            .tempdir()
            .map_err(|e| AppError::Internal(format!("create TLS temp dir: {e}")))?;

        let write_pem = |name: &str, pem: &str| -> AppResult<std::path::PathBuf> {
            let path = dir.path().join(name);
            let mut file = std::fs::File::create(&path)
                .map_err(|e| AppError::Internal(format!("write {name}: {e}")))?;
            #[cfg(unix)]
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|e| AppError::Internal(format!("chmod {name}: {e}")))?;
            file.write_all(pem.as_bytes())
                .map_err(|e| AppError::Internal(format!("write {name}: {e}")))?;
            Ok(path)
        };

        let ca_path = write_pem("ca.pem", ca_pem)?;
        let cert_path = write_pem("cert.pem", cert_pem)?;
        let key_path = write_pem("key.pem", key_pem)?;

        let client = Docker::connect_with_ssl(
            addr,
            &key_path,
            &cert_path,
            &ca_path,
            120,
            bollard::API_DEFAULT_VERSION,
        )
        .map_err(|e| AppError::Internal(format!("Docker TLS connect '{addr}': {e}")))?;

        Ok(Self { client, _tls_dir: Some(dir) })
    }

    /// Return a reference to the underlying bollard `Docker` client.
    pub fn client(&self) -> &Docker {
        &self.client
    }

    // ── helpers ──────────────────────────────────────────────────────────────

    /// Build a bollard `ServiceSpec` from our domain type.
    fn build_bollard_spec(spec: &ServiceSpec) -> BollardServiceSpec {
        // Mounts
        let mounts: Vec<Mount> = spec
            .mounts
            .iter()
            .map(|m| Mount {
                source: Some(m.source.clone()),
                target: Some(m.target.clone()),
                typ: Some(match m.mount_type {
                    MountType::Volume => MountTypeEnum::VOLUME,
                    MountType::Bind => MountTypeEnum::BIND,
                    MountType::Tmpfs => MountTypeEnum::TMPFS,
                }),
                read_only: Some(m.readonly),
                ..Default::default()
            })
            .collect();

        // Networks (task-level, preferred in API >= v1.44)
        let networks: Vec<NetworkAttachmentConfig> = spec
            .networks
            .iter()
            .map(|n| NetworkAttachmentConfig {
                target: Some(n.clone()),
                aliases: spec.network_aliases.get(n).filter(|a| !a.is_empty()).cloned(),
                driver_opts: None,
            })
            .collect();

        // Resources
        let resources = build_task_resources(spec.resources.as_ref());

        // Task template
        let task_template = TaskSpec {
            container_spec: Some(TaskSpecContainerSpec {
                image: Some(spec.image.clone()),
                env: if spec.env.is_empty() {
                    None
                } else {
                    Some(spec.env.clone())
                },
                mounts: if mounts.is_empty() { None } else { Some(mounts) },
                labels: if spec.labels.is_empty() {
                    None
                } else {
                    Some(spec.labels.clone())
                },
                stop_grace_period: spec
                    .stop_grace_period_secs
                    .map(|s| (s as i64) * 1_000_000_000),
                health_check: spec.healthcheck.as_ref().map(build_http_health_config),
                ..Default::default()
            }),
            networks: if networks.is_empty() {
                None
            } else {
                Some(networks)
            },
            resources,
            placement: if spec.constraints.is_empty() {
                None
            } else {
                Some(TaskSpecPlacement {
                    constraints: Some(spec.constraints.clone()),
                    ..Default::default()
                })
            },
            ..Default::default()
        };

        // Build endpoint port configs. On macOS Docker Desktop, port_proxy mode is
        // used instead (socat containers), so spec.ports will be empty here. On
        // Linux production, ports are published directly via Swarm host mode.
        let endpoint_ports: Vec<EndpointPortConfig> = spec
            .ports
            .iter()
            .filter_map(|p| {
                let published = p.published?;
                let proto = match p.protocol.to_ascii_lowercase().as_str() {
                    "udp" => EndpointPortConfigProtocolEnum::UDP,
                    "sctp" => EndpointPortConfigProtocolEnum::SCTP,
                    _ => EndpointPortConfigProtocolEnum::TCP,
                };
                Some(EndpointPortConfig {
                    protocol: Some(proto),
                    target_port: Some(p.target as i64),
                    published_port: Some(published as i64),
                    publish_mode: Some(EndpointPortConfigPublishModeEnum::HOST),
                    ..Default::default()
                })
            })
            .collect();

        let endpoint_spec = Some(EndpointSpec {
            mode: Some(EndpointSpecModeEnum::DNSRR),
            ports: if endpoint_ports.is_empty() { None } else { Some(endpoint_ports) },
        });

        // Start the new task before stopping the old one so there is no
        // availability gap during redeploys. Swarm records shutdown tasks per
        // slot (task history), which we keep at 3 via `docker swarm update
        // --task-history-limit 3` so failed rollback tasks remain inspectable.
        //
        // Exception: a service with writable persistent storage or published
        // host-mode ports must stop the old task first. Two containers sharing
        // one data directory can corrupt it, and two tasks publishing the same
        // host port cannot run simultaneously on the same node.
        let resolved_order = match spec.update_order {
            Some(DeployOrder::StartFirst) => ServiceSpecUpdateConfigOrderEnum::START_FIRST,
            Some(DeployOrder::StopFirst) => ServiceSpecUpdateConfigOrderEnum::STOP_FIRST,
            None => Self::update_order_for(&spec.mounts, &spec.ports),
        };
        let update_config = Some(ServiceSpecUpdateConfig {
            parallelism: Some(1),
            order: Some(resolved_order),
            failure_action: Some(ServiceSpecUpdateConfigFailureActionEnum::ROLLBACK),
            monitor: Some(5_000_000_000), // 5 s in nanoseconds
            ..Default::default()
        });

        let rollback_config = Some(ServiceSpecRollbackConfig {
            parallelism: Some(1),
            order: Some(ServiceSpecRollbackConfigOrderEnum::STOP_FIRST),
            ..Default::default()
        });

        BollardServiceSpec {
            name: Some(spec.name.clone()),
            labels: if spec.labels.is_empty() {
                None
            } else {
                Some(spec.labels.clone())
            },
            task_template: Some(task_template),
            mode: Some(ServiceSpecMode {
                replicated: Some(ServiceSpecModeReplicated {
                    replicas: Some(spec.replicas as i64),
                }),
                ..Default::default()
            }),
            update_config,
            rollback_config,
            endpoint_spec,
            ..Default::default()
        }
    }

    /// Stop-first when the service has a writable volume/bind mount or publishes
    /// host-mode ports, start-first otherwise.
    fn update_order_for(
        mounts: &[MountSpec],
        ports: &[PortSpec],
    ) -> ServiceSpecUpdateConfigOrderEnum {
        let has_writable_storage = mounts
            .iter()
            .any(|m| !m.readonly && matches!(m.mount_type, MountType::Volume | MountType::Bind));
        let has_published_port = ports.iter().any(|p| p.published.is_some());
        if has_writable_storage || has_published_port {
            ServiceSpecUpdateConfigOrderEnum::STOP_FIRST
        } else {
            ServiceSpecUpdateConfigOrderEnum::START_FIRST
        }
    }

    /// Build a bollard `ServiceSpec` with an explicit image string (already includes tag).
    fn build_bollard_spec_with_image(spec: &ServiceSpec, image: &str) -> BollardServiceSpec {
        let mut s = Self::build_bollard_spec(spec);
        if let Some(tt) = s.task_template.as_mut() {
            if let Some(cs) = tt.container_spec.as_mut() {
                cs.image = Some(image.to_string());
            }
        }
        s
    }

    /// Public wrapper so the docker crate's lib.rs can re-export this.
    pub async fn raw_unix_request_pub(
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> AppResult<String> {
        Self::raw_unix_request(method, path, body).await
    }

    /// Perform a raw HTTP/1.1 request over the Docker Unix socket.
    ///
    /// Returns the response body as a `String`.  This is used for Swarm and
    /// Task endpoints that bollard 0.17 does not expose as public methods.
    async fn raw_unix_request(
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> AppResult<String> {
        use tokio::net::UnixStream;

        let socket_path = "/var/run/docker.sock";
        let mut stream = UnixStream::connect(socket_path).await.map_err(|e| {
            AppError::Docker(format!("Cannot connect to Docker socket: {e}"))
        })?;

        let content_type = "application/json";
        let body_bytes = body.unwrap_or("").as_bytes();
        let request = if body.is_some() {
            format!(
                "{method} {path} HTTP/1.1\r\n\
                 Host: localhost\r\n\
                 Content-Type: {content_type}\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\
                 \r\n\
                 {}",
                body_bytes.len(),
                body.unwrap_or("")
            )
        } else {
            format!(
                "{method} {path} HTTP/1.1\r\n\
                 Host: localhost\r\n\
                 Content-Length: 0\r\n\
                 Connection: close\r\n\
                 \r\n"
            )
        };

        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| AppError::Docker(format!("Write to Docker socket failed: {e}")))?;

        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .await
            .map_err(|e| AppError::Docker(format!("Read from Docker socket failed: {e}")))?;

        // Split headers from body
        let body_start = response
            .find("\r\n\r\n")
            .map(|i| i + 4)
            .unwrap_or(response.len());
        let raw_body = &response[body_start..];

        // Handle chunked transfer encoding
        let first_line = response.lines().next().unwrap_or("");
        let is_chunked = response
            .lines()
            .any(|l| l.to_ascii_lowercase().contains("transfer-encoding: chunked"));

        if is_chunked {
            Ok(decode_chunked(raw_body))
        } else {
            // Check HTTP status
            if !first_line.contains("200") && !first_line.contains("201") && !first_line.contains("204") {
                return Err(AppError::Docker(format!(
                    "Docker API error: {}  body={}",
                    first_line,
                    raw_body.chars().take(300).collect::<String>()
                )));
            }
            Ok(raw_body.to_string())
        }
    }

    async fn raw_unix_request_bytes(method: &str, path: &str) -> AppResult<Vec<u8>> {
        use tokio::net::UnixStream;

        let socket_path = "/var/run/docker.sock";
        let mut stream = UnixStream::connect(socket_path).await.map_err(|e| {
            AppError::Docker(format!("Cannot connect to Docker socket: {e}"))
        })?;

        let request = format!(
            "{method} {path} HTTP/1.1\r\n\
             Host: localhost\r\n\
             Content-Length: 0\r\n\
             Connection: close\r\n\
             \r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| AppError::Docker(format!("Write to Docker socket failed: {e}")))?;

        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .await
            .map_err(|e| AppError::Docker(format!("Read from Docker socket failed: {e}")))?;

        let header_end = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| i + 4)
            .unwrap_or(response.len());
        let header_str = String::from_utf8_lossy(&response[..header_end]);
        let first_line = header_str.lines().next().unwrap_or("");
        let is_chunked = header_str
            .lines()
            .any(|l| l.to_ascii_lowercase().contains("transfer-encoding: chunked"));
        let raw_body = &response[header_end..];

        if !first_line.contains("200") && !first_line.contains("201") && !first_line.contains("204") {
            let preview = String::from_utf8_lossy(&raw_body[..raw_body.len().min(300)]);
            return Err(AppError::Docker(format!(
                "Docker API error: {first_line}  body={preview}"
            )));
        }

        if is_chunked {
            Ok(decode_chunked_bytes(raw_body))
        } else {
            Ok(raw_body.to_vec())
        }
    }
}

fn encode_docker_filter_query(filters_json: &str) -> String {
    filters_json
        .replace('%', "%25")
        .replace('{', "%7B")
        .replace('}', "%7D")
        .replace('[', "%5B")
        .replace(']', "%5D")
        .replace('"', "%22")
        .replace(':', "%3A")
        .replace(',', "%2C")
        .replace(' ', "%20")
}

fn decode_chunked_bytes(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&input[..pos])
            .unwrap_or("0")
            .split(';')
            .next()
            .unwrap_or("0")
            .trim();
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        let data_start = pos + 2;
        if data_start + size > input.len() {
            break;
        }
        out.extend_from_slice(&input[data_start..data_start + size]);
        let next = data_start + size + 2;
        if next >= input.len() {
            break;
        }
        input = &input[next..];
    }
    out
}

/// Demux Docker's 8-byte multiplexed log framing (`[stream_type, 0, 0, 0, size_be_u32]`),
/// falling back to plain UTF-8 lines if the payload is not multiplexed (e.g. TTY).
fn demux_docker_log_frames(raw: &[u8]) -> Vec<String> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    let mut parsed_any = false;

    while i + 8 <= raw.len() {
        let stream_type = raw[i];
        let zero_pad = raw[i + 1] == 0 && raw[i + 2] == 0 && raw[i + 3] == 0;
        let len = u32::from_be_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]) as usize;
        if !matches!(stream_type, 1 | 2) || !zero_pad || i + 8 + len > raw.len() {
            break;
        }
        parsed_any = true;
        let chunk = String::from_utf8_lossy(&raw[i + 8..i + 8 + len]);
        for line in chunk.lines() {
            out.push(line.to_string());
        }
        i += 8 + len;
    }

    if parsed_any {
        out
    } else {
        String::from_utf8_lossy(raw)
            .lines()
            .map(String::from)
            .collect()
    }
}

/// Build Swarm `TaskSpecResources` from our `ResourceSpec`, omitting zero/negative/non-finite limits
/// and omitting `reservations` entirely when neither reservation field is set.
fn build_task_resources(spec: Option<&ResourceSpec>) -> Option<TaskSpecResources> {
    let r = spec?;
    let cpu_to_nano = |cpus: f64| -> Option<i64> {
        (cpus.is_finite() && cpus > 0.0).then(|| (cpus * 1_000_000_000.0).round() as i64)
    };
    let mb_to_bytes = |mb: u64| -> Option<i64> {
        (mb > 0).then(|| mb.saturating_mul(1024 * 1024).min(i64::MAX as u64) as i64)
    };

    let limit_cpus = r.cpu_limit.and_then(cpu_to_nano);
    let limit_mem = r.memory_limit_mb.and_then(mb_to_bytes);
    let limits = if limit_cpus.is_some() || limit_mem.is_some() {
        Some(Limit {
            nano_cpus: limit_cpus,
            memory_bytes: limit_mem,
            pids: None,
        })
    } else {
        None
    };

    let res_cpus = r.cpu_reservation.and_then(cpu_to_nano);
    let res_mem = r.memory_reservation_mb.and_then(mb_to_bytes);
    let reservations = if res_cpus.is_some() || res_mem.is_some() {
        Some(ResourceObject {
            nano_cpus: res_cpus,
            memory_bytes: res_mem,
            generic_resources: None,
        })
    } else {
        None
    };

    if limits.is_none() && reservations.is_none() {
        None
    } else {
        Some(TaskSpecResources {
            limits,
            reservations,
        })
    }
}

/// Build a bollard container `Config` from our domain `ContainerSpec` — pure
/// and unit-testable, used by `create_container`.
fn build_container_config(spec: &ContainerSpec) -> ContainerConfig<String> {
    let mounts: Vec<Mount> = spec
        .mounts
        .iter()
        .map(|m| Mount {
            source: Some(m.source.clone()),
            target: Some(m.target.clone()),
            typ: Some(match m.mount_type {
                MountType::Volume => MountTypeEnum::VOLUME,
                MountType::Bind => MountTypeEnum::BIND,
                MountType::Tmpfs => MountTypeEnum::TMPFS,
            }),
            read_only: Some(m.readonly),
            ..Default::default()
        })
        .collect();

    let cpu_to_nano = |cpus: f64| -> Option<i64> {
        (cpus.is_finite() && cpus > 0.0).then(|| (cpus * 1_000_000_000.0).round() as i64)
    };
    let mb_to_bytes = |mb: u64| -> Option<i64> {
        (mb > 0).then(|| mb.saturating_mul(1024 * 1024).min(i64::MAX as u64) as i64)
    };

    let host_config = HostConfig {
        mounts: Some(mounts),
        runtime: spec.runtime_class.clone(),
        network_mode: spec.network.clone(),
        nano_cpus: spec.resources.as_ref().and_then(|r| r.cpu_limit.and_then(cpu_to_nano)),
        memory: spec.resources.as_ref().and_then(|r| r.memory_limit_mb.and_then(mb_to_bytes)),
        ..Default::default()
    };

    ContainerConfig {
        image: Some(spec.image.clone()),
        cmd: spec.cmd.clone(),
        env: Some(spec.env.clone()),
        working_dir: spec.working_dir.clone(),
        host_config: Some(host_config),
        // NOTE: `bollard::container::Config::networking_config` is typed as
        // `Option<bollard::container::NetworkingConfig<T>>`, a distinct,
        // non-Option-field type from `bollard::models::NetworkingConfig`
        // (which the plan text imported) — the latter doesn't fit here.
        networking_config: spec.network.as_ref().map(|net| NetworkingConfig {
            endpoints_config: std::collections::HashMap::from([(
                net.clone(),
                EndpointSettings {
                    aliases: Some(spec.network_aliases.clone()),
                    ..Default::default()
                },
            )]),
        }),
        ..Default::default()
    }
}

/// Decode an HTTP/1.1 chunked body.
fn decode_chunked(input: &str) -> String {
    let mut out = String::new();
    let mut remaining = input;
    loop {
        // Find the chunk-size line
        let Some(nl) = remaining.find("\r\n") else {
            break;
        };
        let size_str = remaining[..nl].trim();
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        let data_start = nl + 2;
        if data_start + size > remaining.len() {
            break;
        }
        out.push_str(&remaining[data_start..data_start + size]);
        remaining = &remaining[data_start + size..];
        // skip trailing CRLF after chunk data
        if remaining.starts_with("\r\n") {
            remaining = &remaining[2..];
        }
    }
    out
}

#[cfg(test)]
mod container_spec_tests {
    use super::*;

    fn sample_spec() -> ContainerSpec {
        ContainerSpec {
            name: "shipyard-sandbox-abcd1234".to_string(),
            image: "node:20-alpine".to_string(),
            cmd: Some(vec!["sh".to_string(), "-c".to_string(), "npm run dev".to_string()]),
            env: vec!["PORT=3000".to_string()],
            mounts: vec![MountSpec {
                source: "sandbox-vol-abcd1234".to_string(),
                target: "/app".to_string(),
                mount_type: MountType::Volume,
                readonly: false,
            }],
            network: Some("shipyard-net".to_string()),
            network_aliases: vec!["shipyard-sandbox-abcd1234".to_string()],
            runtime_class: Some("runsc".to_string()),
            working_dir: Some("/app".to_string()),
            resources: Some(ResourceSpec {
                cpu_limit: Some(0.5),
                memory_limit_mb: Some(1024),
                cpu_reservation: None,
                memory_reservation_mb: None,
            }),
        }
    }

    #[test]
    fn build_container_config_sets_runtime_class() {
        let config = build_container_config(&sample_spec());
        let host_config = config.host_config.expect("host_config must be set");
        assert_eq!(host_config.runtime.as_deref(), Some("runsc"));
    }

    #[test]
    fn build_container_config_sets_resource_limits_in_bytes_and_nanocpus() {
        let config = build_container_config(&sample_spec());
        let host_config = config.host_config.expect("host_config must be set");
        assert_eq!(host_config.memory, Some(1024 * 1024 * 1024));
        assert_eq!(host_config.nano_cpus, Some(500_000_000));
    }

    #[test]
    fn build_task_resources_sets_positive_limits_and_skips_invalid_values() {
        assert!(build_task_resources(None).is_none());

        let zero_spec = ResourceSpec {
            cpu_limit: Some(0.0),
            memory_limit_mb: Some(0),
            cpu_reservation: Some(-1.0),
            memory_reservation_mb: None,
        };
        assert!(build_task_resources(Some(&zero_spec)).is_none());

        let valid_spec = ResourceSpec {
            cpu_limit: Some(0.3),
            memory_limit_mb: Some(512),
            cpu_reservation: None,
            memory_reservation_mb: None,
        };
        let res = build_task_resources(Some(&valid_spec)).expect("resources must be set");
        let limits = res.limits.expect("limits must be set");
        assert_eq!(limits.nano_cpus, Some(300_000_000));
        assert_eq!(limits.memory_bytes, Some(512 * 1024 * 1024));
        assert!(res.reservations.is_none());
    }

    #[test]
    fn build_container_config_mounts_volume_at_target() {
        let config = build_container_config(&sample_spec());
        let host_config = config.host_config.expect("host_config must be set");
        let mounts = host_config.mounts.expect("mounts must be set");
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].source.as_deref(), Some("sandbox-vol-abcd1234"));
        assert_eq!(mounts[0].target.as_deref(), Some("/app"));
    }

    #[test]
    fn build_container_config_sets_network_mode() {
        let config = build_container_config(&sample_spec());
        let host_config = config.host_config.expect("host_config must be set");
        assert_eq!(host_config.network_mode.as_deref(), Some("shipyard-net"));
    }

    #[test]
    fn build_container_config_sets_network_alias() {
        let config = build_container_config(&sample_spec());
        let networking_config = config.networking_config.expect("networking_config must be set");
        let endpoint = networking_config
            .endpoints_config
            .get("shipyard-net")
            .expect("endpoint config for the spec's network must be present");
        assert_eq!(
            endpoint.aliases.as_deref(),
            Some(["shipyard-sandbox-abcd1234".to_string()].as_slice())
        );
    }

    #[test]
    fn build_container_config_none_runtime_class_omits_field() {
        let mut spec = sample_spec();
        spec.runtime_class = None;
        let config = build_container_config(&spec);
        let host_config = config.host_config.expect("host_config must be set");
        assert_eq!(host_config.runtime, None);
    }

    #[test]
    fn build_container_config_sets_working_dir() {
        let config = build_container_config(&sample_spec());
        assert_eq!(config.working_dir.as_deref(), Some("/app"));
    }

    #[test]
    fn build_container_config_none_working_dir_omits_field() {
        let mut spec = sample_spec();
        spec.working_dir = None;
        let config = build_container_config(&spec);
        assert_eq!(config.working_dir, None);
    }
}

#[cfg(test)]
mod decode_chunked_tests {
    use super::decode_chunked;

    #[test]
    fn decodes_a_single_chunk() {
        assert_eq!(decode_chunked("5\r\nhello\r\n0\r\n\r\n"), "hello");
    }

    #[test]
    fn decodes_multiple_chunks_concatenated() {
        assert_eq!(decode_chunked("4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"), "Wikipedia");
    }

    #[test]
    fn empty_input_yields_empty_string() {
        assert_eq!(decode_chunked(""), "");
    }

    #[test]
    fn input_with_no_crlf_yields_empty_string() {
        assert_eq!(decode_chunked("not chunked at all"), "");
    }

    #[test]
    fn zero_size_chunk_terminates_immediately() {
        assert_eq!(decode_chunked("0\r\n\r\n"), "");
    }

    #[test]
    fn declared_size_exceeding_available_bytes_stops_without_partial_data() {
        // Size 0xa (10) declared but only 9 bytes follow — the decoder bails
        // out rather than reading past the end of the buffer.
        assert_eq!(decode_chunked("a\r\nhi\r\n0\r\n\r\n"), "");
    }

    #[test]
    fn invalid_hex_size_falls_back_to_zero_and_terminates() {
        // usize::from_str_radix on non-hex input fails -> unwrap_or(0) treats
        // it as the terminating zero-chunk rather than panicking.
        assert_eq!(decode_chunked("zz\r\nhello\r\n0\r\n\r\n"), "");
    }
}

// ─── DockerEngine impl ────────────────────────────────────────────────────────

fn format_bollard_error(err: &BollardError) -> String {
    match err {
        BollardError::DockerStreamError { error } => error.clone(),
        BollardError::DockerContainerWaitError { error, code } => {
            format!("container exited with code {code}: {error}")
        }
        other => other.to_string(),
    }
}

fn normalize_service_image(image: &str) -> String {
    if image.contains('@') {
        return image.to_string();
    }
    let last_slash = image.rfind('/').unwrap_or(0);
    let has_tag = image[last_slash..].contains(':');
    if has_tag {
        image.to_string()
    } else {
        format!("{image}:latest")
    }
}

fn select_repo_digest(image: &str, repo_digests: &[String]) -> Option<String> {
    let expected_prefix = format!("{image}@");
    if let Some(exact) = repo_digests
        .iter()
        .find(|d| d.starts_with(&expected_prefix) && d[expected_prefix.len()..].starts_with("sha256:"))
    {
        return Some(exact.clone());
    }
    repo_digests
        .iter()
        .find(|d| {
            d.split_once('@')
                .map(|(_, digest)| digest.starts_with("sha256:"))
                .unwrap_or(false)
        })
        .cloned()
}

fn to_docker_credentials(auth: Option<&RegistryAuthSpec>) -> Option<bollard::auth::DockerCredentials> {
    auth.map(|a| bollard::auth::DockerCredentials {
        username: Some(a.username.clone()),
        password: Some(a.password.clone()),
        serveraddress: Some(a.server_address.clone()),
        ..Default::default()
    })
}

#[async_trait::async_trait]
impl DockerEngine for BollardDockerEngine {
    // ── Service management ────────────────────────────────────────────────────

    async fn create_service(&self, spec: ServiceSpec) -> AppResult<String> {
        let image = normalize_service_image(&spec.image);
        let credentials = to_docker_credentials(spec.registry_auth.as_ref());
        let bollard_spec = Self::build_bollard_spec_with_image(&spec, &image);

        let resp = self
            .client
            .create_service(bollard_spec, credentials)
            .await
            .map_err(|e| AppError::Docker(format!("create_service failed: {e}")))?;

        if let Some(warnings) = &resp.warnings {
            for w in warnings {
                tracing::warn!("Docker create_service warning: {w}");
            }
        }

        resp.id
            .ok_or_else(|| AppError::Docker("create_service returned no ID".into()))
    }

    async fn update_service(&self, id: &str, spec: ServiceSpec) -> AppResult<()> {
        // We need the current version to avoid a conflict error.
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let version = current
            .version
            .and_then(|v| v.index)
            .ok_or_else(|| AppError::Docker("Could not read service version".into()))?;

        let image = normalize_service_image(&spec.image);
        let credentials = to_docker_credentials(spec.registry_auth.as_ref());
        let mut bollard_spec = Self::build_bollard_spec_with_image(&spec, &image);

        // Retrieve current force_update value and increment it so Swarm always restarts tasks.
        let current_force = current
            .spec
            .as_ref()
            .and_then(|s| s.task_template.as_ref())
            .and_then(|t| t.force_update)
            .unwrap_or(0);

        if let Some(tt) = bollard_spec.task_template.as_mut() {
            tt.force_update = Some(current_force.wrapping_add(1));
        }

        // Keep `registry_auth_from: false` ("spec"), which reuses the current
        // Spec's auth when `credentials` is None. Setting `true` sends
        // `registryAuthFrom=previous-spec`, which Docker rejects with HTTP 500
        // ("service does not have a previous spec") on a service's first update.
        let opts = UpdateServiceOptions {
            version,
            ..Default::default()
        };

        self.client
            .update_service(id, bollard_spec, opts, credentials)
            .await
            .map_err(|e| AppError::Docker(format!("update_service failed: {e}")))?;

        Ok(())
    }

    async fn remove_service(&self, id: &str) -> AppResult<()> {
        self.client
            .delete_service(id)
            .await
            .map_err(|e| AppError::Docker(format!("delete_service failed: {e}")))?;
        Ok(())
    }

    async fn scale_service(&self, id: &str, replicas: u64) -> AppResult<()> {
        // Fetch the current service spec so we can preserve all other fields.
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let version = current
            .version
            .and_then(|v| v.index)
            .ok_or_else(|| AppError::Docker("Could not read service version".into()))?;

        // Start from the existing spec, then patch the replica count.
        let mut bollard_spec: BollardServiceSpec =
            current.spec.unwrap_or_default();

        let mode = bollard_spec.mode.get_or_insert_with(Default::default);
        let replicated = mode
            .replicated
            .get_or_insert_with(Default::default);
        replicated.replicas = Some(replicas as i64);

        self.client
            .update_service(
                id,
                bollard_spec,
                UpdateServiceOptions {
                    version,
                    ..Default::default()
                },
                None,
            )
            .await
            .map_err(|e| AppError::Docker(format!("scale_service failed: {e}")))?;

        Ok(())
    }

    async fn apply_envs_to_service(&self, id: &str, envs: Vec<String>) -> AppResult<()> {
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let version = current
            .version
            .and_then(|v| v.index)
            .ok_or_else(|| AppError::Docker("Could not read service version".into()))?;

        let mut bollard_spec: BollardServiceSpec = current.spec.unwrap_or_default();

        // Patch env vars and bump force_update so Swarm always restarts tasks.
        let tt = bollard_spec.task_template.get_or_insert_with(Default::default);
        let current_force = tt.force_update.unwrap_or(0);
        tt.force_update = Some(current_force + 1);
        let cs = tt.container_spec.get_or_insert_with(Default::default);
        cs.env = if envs.is_empty() { None } else { Some(envs) };

        self.client
            .update_service(
                id,
                bollard_spec,
                UpdateServiceOptions { version, ..Default::default() },
                None,
            )
            .await
            .map_err(|e| AppError::Docker(format!("apply_envs_to_service failed: {e}")))?;

        Ok(())
    }

    async fn secure_service_mounts(
        &self,
        id: &str,
        mounts: Vec<MountSpec>,
        constraint: Option<String>,
    ) -> AppResult<()> {
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let version = current
            .version
            .and_then(|v| v.index)
            .ok_or_else(|| AppError::Docker("Could not read service version".into()))?;

        let mut bollard_spec: BollardServiceSpec = current.spec.unwrap_or_default();

        let tt = bollard_spec.task_template.get_or_insert_with(Default::default);
        let cs = tt.container_spec.get_or_insert_with(Default::default);
        let existing = cs.mounts.get_or_insert_with(Vec::new);
        for m in mounts {
            let new_mount = Mount {
                source: Some(m.source),
                target: Some(m.target.clone()),
                typ: Some(match m.mount_type {
                    MountType::Volume => MountTypeEnum::VOLUME,
                    MountType::Bind => MountTypeEnum::BIND,
                    MountType::Tmpfs => MountTypeEnum::TMPFS,
                }),
                read_only: Some(m.readonly),
                ..Default::default()
            };
            if let Some(pos) = existing.iter().position(|e| e.target.as_deref() == Some(m.target.as_str())) {
                existing[pos] = new_mount;
            } else {
                existing.push(new_mount);
            }
        }

        if let Some(c) = constraint {
            let placement = tt.placement.get_or_insert_with(Default::default);
            let constraints = placement.constraints.get_or_insert_with(Vec::new);
            if !constraints.contains(&c) {
                constraints.push(c);
            }
        }

        let uc = bollard_spec.update_config.get_or_insert_with(Default::default);
        uc.order = Some(ServiceSpecUpdateConfigOrderEnum::STOP_FIRST);

        self.client
            .update_service(
                id,
                bollard_spec,
                UpdateServiceOptions { version, ..Default::default() },
                None,
            )
            .await
            .map_err(|e| AppError::Docker(format!("secure_service_mounts failed: {e}")))?;

        Ok(())
    }

    async fn update_service_image(&self, id: &str, image: &str) -> AppResult<()> {
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let version = current
            .version
            .and_then(|v| v.index)
            .ok_or_else(|| AppError::Docker("Could not read service version".into()))?;

        let mut bollard_spec: BollardServiceSpec = current.spec.unwrap_or_default();

        let tt = bollard_spec.task_template.get_or_insert_with(Default::default);
        let current_force = tt.force_update.unwrap_or(0);
        tt.force_update = Some(current_force + 1);
        let cs = tt.container_spec.get_or_insert_with(Default::default);
        cs.image = Some(image.to_string());

        self.client
            .update_service(
                id,
                bollard_spec,
                UpdateServiceOptions { version, ..Default::default() },
                None,
            )
            .await
            .map_err(|e| AppError::Docker(format!("update_service_image failed: {e}")))?;

        Ok(())
    }

    async fn apply_resources_to_service(
        &self,
        id: &str,
        resources: Option<ResourceSpec>,
    ) -> AppResult<()> {
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let version = current
            .version
            .and_then(|v| v.index)
            .ok_or_else(|| AppError::Docker("Could not read service version".into()))?;

        let mut bollard_spec: BollardServiceSpec = current.spec.unwrap_or_default();
        let tt = bollard_spec.task_template.get_or_insert_with(Default::default);
        tt.resources = build_task_resources(resources.as_ref());
        let current_force = tt.force_update.unwrap_or(0);
        tt.force_update = Some(current_force.wrapping_add(1));

        self.client
            .update_service(
                id,
                bollard_spec,
                UpdateServiceOptions {
                    version,
                    ..Default::default()
                },
                None,
            )
            .await
            .map_err(|e| AppError::Docker(format!("apply_resources_to_service failed: {e}")))?;

        Ok(())
    }

    async fn service_update_status(&self, id: &str) -> AppResult<Option<(String, String)>> {
        let current = self
            .client
            .inspect_service(id, None::<InspectServiceOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_service failed: {e}")))?;

        let Some(us) = current.update_status else {
            return Ok(None);
        };
        let Some(state) = us.state else {
            return Ok(None);
        };
        let state_str = serde_json::to_value(&state)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_ascii_lowercase()))
            .unwrap_or_default();
        if state_str.is_empty() {
            return Ok(None);
        }
        Ok(Some((state_str, us.message.unwrap_or_default())))
    }

    // ── Task inspection ───────────────────────────────────────────────────────

    async fn list_tasks(&self, service_id: &str) -> AppResult<Vec<TaskInfo>> {
        // bollard 0.17 does not expose a `list_tasks` method; we call the
        // Docker API directly over the Unix socket with URL-encoded filters.
        let filters = serde_json::json!({ "service": [service_id] }).to_string();
        let encoded = encode_docker_filter_query(&filters);
        let path = format!("/v1.45/tasks?filters={encoded}");
        let body = BollardDockerEngine::raw_unix_request("GET", &path, None).await?;

        let tasks: Vec<serde_json::Value> = serde_json::from_str(&body)
            .map_err(|e| AppError::Docker(format!("Failed to parse task list: {e}")))?;

        Ok(tasks.into_iter().map(task_value_to_info).collect())
    }

    async fn inspect_task(&self, task_id: &str) -> AppResult<TaskDetail> {
        let path = format!("/v1.45/tasks/{task_id}");
        let body = BollardDockerEngine::raw_unix_request("GET", &path, None).await?;

        let v: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| AppError::Docker(format!("Failed to parse task: {e}")))?;

        Ok(task_value_to_detail(&v))
    }

    // ── Container logs ────────────────────────────────────────────────────────

    async fn container_logs(
        &self,
        container_id: &str,
        opts: LogOpts,
    ) -> AppResult<Vec<String>> {
        let log_opts = LogsOptions::<String> {
            stdout: opts.stdout,
            stderr: opts.stderr,
            follow: opts.follow,
            since: opts.since.unwrap_or(0),
            until: opts.until.unwrap_or(0),
            timestamps: opts.timestamps,
            tail: opts.tail.unwrap_or_else(|| "all".into()),
        };

        let mut stream = self.client.logs(container_id, Some(log_opts));
        let mut lines = Vec::new();

        while let Some(item) = stream.next().await {
            match item {
                Ok(log_output) => {
                    lines.push(log_output.to_string());
                }
                Err(e) => {
                    return Err(AppError::Docker(format!("Log stream error: {e}")));
                }
            }
        }

        Ok(lines)
    }

    async fn task_logs(&self, task_id: &str, tail: usize) -> AppResult<Vec<String>> {
        let path = format!("/v1.45/tasks/{task_id}/logs?stdout=true&stderr=true&tail={tail}");
        let raw = BollardDockerEngine::raw_unix_request_bytes("GET", &path).await?;
        Ok(demux_docker_log_frames(&raw))
    }

    async fn service_logs(&self, service_id: &str, tail: usize) -> AppResult<Vec<String>> {
        let path = format!("/v1.45/services/{service_id}/logs?stdout=true&stderr=true&tail={tail}");
        let raw = BollardDockerEngine::raw_unix_request_bytes("GET", &path).await?;
        Ok(demux_docker_log_frames(&raw))
    }

    async fn ensure_swarm_task_history_limit(&self, min_limit: i64) -> AppResult<bool> {
        let body = BollardDockerEngine::raw_unix_request("GET", "/v1.45/swarm", None)
            .await
            .map_err(|e| AppError::Docker(format!("GET /swarm failed: {e}")))?;
        let v: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| AppError::Docker(format!("Failed to parse swarm response: {e}")))?;

        let Some((version, new_spec)) = bump_task_history_limit_spec(&v, min_limit) else {
            return Ok(false);
        };
        let payload = serde_json::to_string(&new_spec)
            .map_err(|e| AppError::Docker(format!("Failed to serialize swarm spec: {e}")))?;
        let path = format!("/v1.45/swarm/update?version={version}");
        BollardDockerEngine::raw_unix_request("POST", &path, Some(&payload))
            .await
            .map_err(|e| AppError::Docker(format!("POST /swarm/update failed: {e}")))?;
        Ok(true)
    }

    // ── Network management ────────────────────────────────────────────────────

    async fn create_network(&self, name: &str, driver: &str) -> AppResult<String> {
        let resp = self
            .client
            .create_network(CreateNetworkOptions {
                name: name.to_string(),
                driver: driver.to_string(),
                check_duplicate: true,
                attachable: true,
                ..Default::default()
            })
            .await
            .map_err(|e| AppError::Docker(format!("create_network failed: {e}")))?;

        resp.id
            .ok_or_else(|| AppError::Docker("create_network returned no ID".into()))
    }

    async fn remove_network(&self, id: &str) -> AppResult<()> {
        self.client
            .remove_network(id)
            .await
            .map_err(|e| AppError::Docker(format!("remove_network failed: {e}")))?;
        Ok(())
    }

    async fn ensure_overlay_network(
        &self,
        name: &str,
        labels: HashMap<String, String>,
    ) -> AppResult<()> {
        match self
            .client
            .inspect_network(name, None::<InspectNetworkOptions<String>>)
            .await
        {
            Ok(_) => return Ok(()),
            Err(BollardError::DockerResponseServerError { status_code: 404, .. }) => {}
            Err(e) => return Err(AppError::Docker(format!("inspect_network failed: {e}"))),
        }

        let result = self
            .client
            .create_network(CreateNetworkOptions {
                name: name.to_string(),
                driver: "overlay".to_string(),
                check_duplicate: true,
                attachable: true,
                labels,
                ..Default::default()
            })
            .await;

        match result {
            Ok(_) => Ok(()),
            // Another request created it between our inspect and create.
            Err(BollardError::DockerResponseServerError { status_code: 409, .. }) => Ok(()),
            Err(e) => Err(AppError::Docker(format!("create_network {name} failed: {e}"))),
        }
    }

    async fn connect_container_to_network(&self, network: &str, container: &str) -> AppResult<()> {
        let result = self
            .client
            .connect_network(
                network,
                ConnectNetworkOptions {
                    container: container.to_string(),
                    endpoint_config: EndpointSettings::default(),
                },
            )
            .await;

        match result {
            Ok(()) => Ok(()),
            // Already connected: older Docker says "already exists", newer
            // versions return 409 "is already attached to network".
            Err(BollardError::DockerResponseServerError { status_code, message })
                if status_code == 409
                    || message.contains("already exists")
                    || message.contains("already attached") =>
            {
                Ok(())
            }
            Err(e) => Err(AppError::Docker(format!(
                "connect {container} to network {network} failed: {e}"
            ))),
        }
    }

    // ── Volume management ─────────────────────────────────────────────────────

    async fn create_volume(&self, name: &str, driver: &str) -> AppResult<()> {
        self.client
            .create_volume(CreateVolumeOptions {
                name: name.to_string(),
                driver: driver.to_string(),
                ..Default::default()
            })
            .await
            .map_err(|e| AppError::Docker(format!("create_volume failed: {e}")))?;
        Ok(())
    }

    async fn remove_volume(&self, name: &str) -> AppResult<()> {
        self.client
            .remove_volume(name, None::<RemoveVolumeOptions>)
            .await
            .map_err(|e| AppError::Docker(format!("remove_volume failed: {e}")))?;
        Ok(())
    }

    // ── Plain container lifecycle (sandbox runtime, detection probes) ────────

    async fn create_container(&self, spec: ContainerSpec) -> AppResult<String> {
        let config = build_container_config(&spec);
        let result = self
            .client
            .create_container(
                Some(CreateContainerOptions { name: spec.name.clone(), platform: None }),
                config,
            )
            .await
            .map_err(|e| AppError::Docker(format!("create_container failed: {e}")))?;
        Ok(result.id)
    }

    async fn start_container(&self, container_id: &str) -> AppResult<()> {
        self.client
            .start_container::<String>(container_id, None)
            .await
            .map_err(|e| AppError::Docker(format!("start_container failed: {e}")))?;
        Ok(())
    }

    async fn remove_container(&self, container_id: &str, force: bool) -> AppResult<()> {
        match self
            .client
            .remove_container(container_id, Some(RemoveContainerOptions { force, ..Default::default() }))
            .await
        {
            Ok(()) => Ok(()),
            // Nothing to remove is not a failure for an operation whose whole
            // point is "make sure this container is gone" -- every caller in
            // this codebase already treats a missing container as success.
            Err(BollardError::DockerResponseServerError { status_code: 404, .. }) => Ok(()),
            Err(e) => Err(AppError::Docker(format!("remove_container failed: {e}"))),
        }
    }

    async fn wait_container(&self, container_id: &str) -> AppResult<i64> {
        let mut stream = self.client.wait_container(container_id, None::<WaitContainerOptions<String>>);
        match stream.next().await {
            Some(Ok(result)) => Ok(result.status_code),
            Some(Err(e)) => Err(AppError::Docker(format!("wait_container failed: {e}"))),
            None => Err(AppError::Docker("wait_container: stream ended with no result".to_string())),
        }
    }

    // ── Image management ──────────────────────────────────────────────────────

    async fn pull_image(&self, image: &str, tag: &str, auth: Option<(&str, &str, &str)>) -> AppResult<Vec<String>> {
        let docker_auth = auth.map(|(username, password, server_address)| {
            bollard::auth::DockerCredentials {
                username: Some(username.to_string()),
                password: Some(password.to_string()),
                serveraddress: Some(server_address.to_string()),
                ..Default::default()
            }
        });
        let mut stream = self.client.create_image(
            Some(CreateImageOptions {
                from_image: image,
                tag,
                ..Default::default()
            }),
            None,
            docker_auth,
        );

        let mut lines = Vec::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(info) => {
                    // Collect meaningful status lines.
                    if let Some(status) = info.status {
                        let mut line = status;
                        if let Some(progress) = info.progress {
                            line.push(' ');
                            line.push_str(&progress);
                        }
                        lines.push(line);
                    }
                }
                Err(e) => {
                    return Err(AppError::Docker(format!(
                        "pull_image failed: {}",
                        format_bollard_error(&e)
                    )));
                }
            }
        }

        Ok(lines)
    }

    async fn resolve_image_digest(&self, image: &str, tag: &str) -> AppResult<String> {
        let image_ref = if tag.is_empty() {
            image.to_string()
        } else {
            format!("{image}:{tag}")
        };
        match self.client.inspect_image(&image_ref).await {
            Ok(info) => {
                // repo_digests entries look like "repo/name@sha256:..."
                // Prefer the digest matching this exact repository; do NOT fall
                // back to `info.id` (local image config digest), which is not a
                // valid registry manifest digest and causes Swarm pulls to fail.
                if let Some(digests) = info.repo_digests {
                    if let Some(d) = select_repo_digest(image, &digests) {
                        return Ok(d);
                    }
                }
                tracing::warn!(
                    "resolve_image_digest found no matching RepoDigests for {image_ref}; using tag ref"
                );
                Ok(image_ref)
            }
            Err(e) => {
                tracing::warn!("resolve_image_digest failed for {image_ref}: {e}; using tag ref");
                Ok(image_ref)
            }
        }
    }

    async fn image_user(&self, image_ref: &str) -> AppResult<Option<String>> {
        let info = self
            .client
            .inspect_image(image_ref)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_image failed: {e}")))?;

        Ok(info
            .config
            .and_then(|c| c.user)
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty()))
    }

    async fn image_declared_volumes(&self, image_ref: &str) -> AppResult<Vec<String>> {
        let info = self
            .client
            .inspect_image(image_ref)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_image failed: {e}")))?;

        let paths = info
            .config
            .and_then(|c| c.volumes)
            .map(|v| v.into_keys().collect())
            .unwrap_or_default();
        Ok(paths)
    }

    async fn container_volume_mounts(&self, container_id: &str) -> AppResult<Vec<ContainerVolumeMount>> {
        let info = self
            .client
            .inspect_container(container_id, Some(InspectContainerOptions { size: false }))
            .await
            .map_err(|e| AppError::Docker(format!("inspect_container failed: {e}")))?;

        let mounts = info
            .mounts
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.typ == Some(bollard::models::MountPointTypeEnum::VOLUME))
            .filter_map(|m| {
                Some(ContainerVolumeMount {
                    name: m.name.filter(|n| !n.is_empty())?,
                    destination: m.destination.filter(|d| !d.is_empty())?,
                })
            })
            .collect();
        Ok(mounts)
    }

    // ── Image build ───────────────────────────────────────────────────────────

    async fn build_image(
        &self,
        tag: &str,
        context_path: &str,
        dockerfile: &str,
    ) -> AppResult<DockerBuildOutput> {
        // Shell out to `docker build` so .dockerignore and all BuildKit
        // features are handled by the Docker CLI transparently.
        // Retry bounded times on transient registry/network transport errors
        // (e.g. Docker Hub TLS handshake timeouts); cached layers make retries cheap.
        const MAX_ATTEMPTS: usize = 3;
        const RETRY_BACKOFF_SECS: [u64; 2] = [2, 5];

        let dockerfile_abs = format!("{context_path}/{dockerfile}");
        for attempt in 1..=MAX_ATTEMPTS {
            let output = tokio::process::Command::new("docker")
                .args([
                    "build",
                    "-t", tag,
                    "-f", &dockerfile_abs,
                    context_path,
                ])
                .output()
                .await
                .map_err(|e| AppError::Docker(format!("Failed to spawn docker build: {e}")))?;

            // docker build writes progress to stderr; stdout gets the image digest.
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let lines: Vec<String> = stderr
                .lines()
                .chain(stdout.lines())
                .map(strip_ansi_escapes)
                .collect();

            if output.status.success() {
                tracing::info!(%tag, attempt, "docker build completed ({} output lines)", lines.len());
                return Ok(DockerBuildOutput { lines, error: None });
            }

            if attempt < MAX_ATTEMPTS && is_transient_build_failure(&lines) {
                let delay_secs = RETRY_BACKOFF_SECS[attempt - 1];
                tracing::warn!(
                    %tag,
                    attempt,
                    max_attempts = MAX_ATTEMPTS,
                    delay_secs,
                    "docker build failed with transient registry/network error; retrying"
                );
                tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
                continue;
            }

            let stderr_str = stderr.trim();
            let stdout_str = stdout.trim();
            tracing::error!("docker build failed. Stderr: {}\nStdout: {}", stderr_str, stdout_str);

            let summary = summarize_build_failure(&lines);
            return Ok(DockerBuildOutput {
                lines,
                error: Some(format!("docker build failed: {summary}")),
            });
        }

        unreachable!("MAX_ATTEMPTS >= 1 always returns inside the loop")
    }

    async fn tag_image(
        &self,
        source_image: &str,
        target_repo: &str,
        target_tag: &str,
    ) -> AppResult<()> {
        let full_target = format!("{target_repo}:{target_tag}");
        let output = tokio::process::Command::new("docker")
            .args(["tag", source_image, &full_target])
            .output()
            .await;

        match output {
            Ok(o) if o.status.success() => {
                tracing::info!(%source_image, %full_target, "docker tag succeeded via CLI");
                Ok(())
            }
            _ => {
                self.client
                    .tag_image(
                        source_image,
                        Some(TagImageOptions {
                            repo: target_repo,
                            tag: target_tag,
                        }),
                    )
                    .await
                    .map_err(|e| AppError::Docker(format!("docker tag failed for {source_image} -> {full_target}: {e}")))
            }
        }
    }

    // ── Swarm management ──────────────────────────────────────────────────────

    async fn init_swarm(&self, advertise_addr: &str) -> AppResult<()> {
        // bollard 0.17 does not expose `init_swarm` as a public method; call
        // the Docker API directly.
        let req = SwarmInitRequest {
            advertise_addr: Some(advertise_addr.to_string()),
            listen_addr: Some("0.0.0.0:2377".to_string()),
            ..Default::default()
        };

        let body = serde_json::to_string(&req)
            .map_err(|e| AppError::Docker(format!("Serialize swarm init request: {e}")))?;

        BollardDockerEngine::raw_unix_request("POST", "/v1.45/swarm/init", Some(&body))
            .await
            .map(|_| ())
    }

    async fn swarm_info(&self) -> AppResult<SwarmInfo> {
        // `SystemInfo` (returned by `info()`) contains a `swarm` field of
        // type `bollard::models::SwarmInfo`.
        let sys = self
            .client
            .info()
            .await
            .map_err(|e| AppError::Docker(format!("docker info failed: {e}")))?;

        let si = sys
            .swarm
            .ok_or_else(|| AppError::Docker("Node is not part of a swarm".into()))?;

        let node_id = si.node_id.unwrap_or_default();
        let node_addr = si.node_addr.unwrap_or_default();
        let is_manager = si.control_available.unwrap_or(false);
        let nodes = si.nodes.unwrap_or(0) as u64;
        let managers = si.managers.unwrap_or(0) as u64;

        Ok(SwarmInfo {
            node_id,
            node_addr,
            is_manager,
            nodes,
            managers,
        })
    }

    // ── Container inspection ──────────────────────────────────────────────────

    async fn inspect_container(&self, container_id: &str) -> AppResult<ContainerDetail> {
        let resp = self
            .client
            .inspect_container(
                container_id,
                Some(InspectContainerOptions { size: false }),
            )
            .await
            .map_err(|e| match &e {
                // Preserve the underlying Docker message text AND the "404"
                // token inside the NotFound variant (rather than a fresh
                // generic message) so any existing caller doing its own
                // string-matching against this error's Display output (e.g.
                // containers/mod.rs's `msg.contains("No such container") ||
                // msg.contains("404")` fallback check) keeps working
                // unchanged on either substring it currently relies on --
                // this is additive, a new way to detect the condition by
                // type, not a replacement for the text that's already there.
                BollardError::DockerResponseServerError { status_code: 404, message } => {
                    AppError::NotFound(format!("Container not found (404): {message}"))
                }
                _ => AppError::Docker(format!("inspect_container failed: {e}")),
            })?;

        let id = resp.id.unwrap_or_default();
        let name = resp
            .name
            .map(|n| n.trim_start_matches('/').to_string())
            .unwrap_or_default();
        let image = resp.image.unwrap_or_default();
        let created = resp.created;
        let platform = resp.platform;

        let (status, state, started_at, finished_at, exit_code, restart_count) =
            if let Some(st) = resp.state {
                let state_str = st.status.map(|s| s.to_string()).unwrap_or_default();
                let running = if st.running.unwrap_or(false) { "running" } else { "stopped" };
                (
                    running.to_string(),
                    state_str,
                    st.started_at,
                    st.finished_at,
                    st.exit_code,
                    st.restarting.map(|r| if r { 1i64 } else { 0 }).unwrap_or(0),
                )
            } else {
                ("unknown".into(), "unknown".into(), None, None, None, 0)
            };

        // Extract port bindings: map "80/tcp" → [{HostIp, HostPort}, ...]
        let port_bindings = resp
            .network_settings
            .as_ref()
            .and_then(|ns| ns.ports.as_ref())
            .map(|ports| {
                let mut bindings = Vec::new();
                for (port_proto, host_bindings) in ports {
                    // port_proto is like "80/tcp"
                    let (port_str, proto) = port_proto
                        .split_once('/')
                        .unwrap_or((port_proto.as_str(), "tcp"));
                    let container_port: u16 = port_str.parse().unwrap_or(0);
                    let protocol = proto.to_string();

                    if let Some(hbs) = host_bindings {
                        for hb in hbs {
                            let host_port: u16 = hb
                                .host_port
                                .as_deref()
                                .unwrap_or("0")
                                .parse()
                                .unwrap_or(0);
                            bindings.push(PortBinding {
                                container_port,
                                protocol: protocol.clone(),
                                host_ip: hb.host_ip.clone().unwrap_or_default(),
                                host_port,
                            });
                        }
                    }
                }
                bindings
            })
            .unwrap_or_default();

        let config = resp.config.unwrap_or_default();
        let labels = config.labels.unwrap_or_default();
        let env = config.env.unwrap_or_default();

        Ok(ContainerDetail {
            id,
            name,
            image,
            status,
            state,
            created,
            started_at,
            finished_at,
            exit_code,
            restart_count,
            platform,
            port_bindings,
            env,
            labels,
        })
    }

    async fn get_container_ip(&self, container_id: &str) -> AppResult<Option<String>> {
        let resp = self
            .client
            .inspect_container(container_id, Some(InspectContainerOptions { size: false }))
            .await
            .map_err(|e| AppError::Docker(format!("inspect_container failed: {e}")))?;

        let ip = resp
            .network_settings
            .and_then(|ns| ns.networks)
            .and_then(|nets| {
                nets.into_values()
                    .find_map(|net| net.ip_address.filter(|s| !s.is_empty()))
            });

        Ok(ip)
    }

    async fn stop_container(&self, container_id: &str, timeout_secs: i64) -> AppResult<()> {
        self.client
            .stop_container(container_id, Some(StopContainerOptions { t: timeout_secs }))
            .await
            .map_err(|e| AppError::Docker(format!("stop_container failed: {e}")))?;
        Ok(())
    }

    async fn restart_container(&self, container_id: &str, timeout_secs: i64) -> AppResult<()> {
        self.client
            .restart_container(container_id, Some(RestartContainerOptions { t: timeout_secs as isize }))
            .await
            .map_err(|e| AppError::Docker(format!("restart_container failed: {e}")))?;
        Ok(())
    }

    // ── Daemon health ─────────────────────────────────────────────────────────

    async fn ping(&self) -> AppResult<()> {
        self.client
            .ping()
            .await
            .map_err(|e| AppError::Docker(format!("Docker ping failed: {e}")))?;
        Ok(())
    }

    // ── Service listing (for reconciliation) ──────────────────────────────────

    async fn list_services(&self) -> AppResult<Vec<TaskInfo>> {
        let services = self
            .client
            .list_services(None::<ListServicesOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("list_services failed: {e}")))?;

        let infos = services
            .into_iter()
            .map(|svc| {
                let docker_id = svc.id.unwrap_or_default();
                // Use the spec name (e.g. "platform-{uuid}") as the id so callers
                // can match against the name they used when creating the service.
                // Fall back to the Docker-generated ID only when the name is absent.
                let name = svc
                    .spec
                    .as_ref()
                    .and_then(|s| s.name.clone())
                    .unwrap_or_else(|| docker_id.clone());

                let image = svc
                    .spec
                    .as_ref()
                    .and_then(|s| s.task_template.as_ref())
                    .and_then(|t| t.container_spec.as_ref())
                    .and_then(|c| c.image.clone())
                    .unwrap_or_default();

                // Use the number of running replicas as a synthetic "status".
                let replicas = svc
                    .service_status
                    .as_ref()
                    .and_then(|ss| ss.running_tasks)
                    .unwrap_or(0);

                let desired = svc
                    .service_status
                    .as_ref()
                    .and_then(|ss| ss.desired_tasks)
                    .unwrap_or(0);

                let status = format!("{replicas}/{desired} replicas");

                TaskInfo {
                    id: name.clone(),
                    service_id: name,
                    node_id: None,
                    status,
                    desired_state: "running".into(),
                    container_id: None,
                    image,
                    created_at: None,
                    updated_at: None,
                    error: None,
                    exit_code: None,
                    slot: None,
                    labels: std::collections::HashMap::new(),
                }
            })
            .collect();

        Ok(infos)
    }

    async fn prune_containers(&self) -> AppResult<u64> {
        use bollard::container::PruneContainersOptions;
        let result = self.client
            .prune_containers(None::<PruneContainersOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("prune_containers failed: {e}")))?;
        Ok(result.containers_deleted.map(|v| v.len() as u64).unwrap_or(0))
    }

    async fn list_all_containers(&self) -> AppResult<Vec<ContainerSummary>> {
        use bollard::container::ListContainersOptions;
        let opts = ListContainersOptions::<String> { all: true, ..Default::default() };
        let raw = self.client
            .list_containers(Some(opts))
            .await
            .map_err(|e| AppError::Docker(format!("list_containers failed: {e}")))?;

        Ok(raw.into_iter().map(|c| {
            let ports = c.ports.unwrap_or_default().into_iter()
                .filter_map(|p| {
                    let ip      = p.ip.as_deref().unwrap_or("0.0.0.0");
                    let private = p.private_port;
                    let proto   = p.typ.as_ref().map(|t| format!("{t:?}")).unwrap_or_default().to_lowercase();
                    match p.public_port {
                        Some(pub_p) => Some(format!("{ip}:{pub_p}->{private}/{proto}")),
                        None        => Some(format!("{private}/{proto}")),
                    }
                })
                .collect();

            ContainerSummary {
                id:      c.id.unwrap_or_default(),
                names:   c.names.unwrap_or_default().into_iter().map(|n| n.trim_start_matches('/').to_string()).collect(),
                image:   c.image.unwrap_or_default(),
                status:  c.status.unwrap_or_default(),
                state:   c.state.unwrap_or_default(),
                created: c.created.unwrap_or(0),
                ports,
                labels:  c.labels.unwrap_or_default(),
            }
        }).collect())
    }

    async fn list_all_volumes(&self) -> AppResult<Vec<VolumeSummary>> {
        use bollard::volume::ListVolumesOptions;
        let result = self.client
            .list_volumes(None::<ListVolumesOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("list_volumes failed: {e}")))?;

        Ok(result.volumes.unwrap_or_default().into_iter().map(|v| {
            VolumeSummary {
                name:       v.name,
                driver:     v.driver,
                mountpoint: v.mountpoint,
                scope:      v.scope.map(|s| format!("{s:?}")).unwrap_or_default().to_lowercase().trim_matches('"').to_string(),
                labels:     v.labels,
                created_at: v.created_at,
            }
        }).collect())
    }

    async fn list_all_networks(&self) -> AppResult<Vec<NetworkSummary>> {
        use bollard::network::ListNetworksOptions;
        let raw = self.client
            .list_networks(None::<ListNetworksOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("list_networks failed: {e}")))?;

        Ok(raw.into_iter().map(|n| {
            let subnet = n.ipam
                .as_ref()
                .and_then(|ipam| ipam.config.as_ref())
                .and_then(|cfgs| cfgs.first())
                .and_then(|cfg| cfg.subnet.clone());

            let containers = n.containers.as_ref().map(|m| m.len()).unwrap_or(0);

            NetworkSummary {
                id:         n.id.unwrap_or_default(),
                name:       n.name.unwrap_or_default(),
                driver:     n.driver.unwrap_or_default(),
                scope:      n.scope.unwrap_or_default(),
                internal:   n.internal.unwrap_or(false),
                attachable: n.attachable.unwrap_or(false),
                ipam_subnet: subnet,
                labels:     n.labels.unwrap_or_default(),
                containers,
            }
        }).collect())
    }

    async fn list_nodes(&self) -> AppResult<Vec<NodeInfo>> {
        let body = BollardDockerEngine::raw_unix_request("GET", "/v1.45/nodes", None).await?;

        let nodes: Vec<serde_json::Value> = serde_json::from_str(&body)
            .map_err(|e| AppError::Docker(format!("Failed to parse node list: {e}")))?;

        Ok(nodes.into_iter().map(|n| {
            let id       = n["ID"].as_str().unwrap_or("").to_string();
            let hostname = n["Description"]["Hostname"].as_str().unwrap_or("").to_string();
            let role     = n["Spec"]["Role"].as_str().unwrap_or("worker").to_string();
            let status   = n["Status"]["State"].as_str().unwrap_or("unknown").to_string();
            let avail    = n["Spec"]["Availability"].as_str().unwrap_or("active").to_string();
            let engine_version = n["Description"]["Engine"]["EngineVersion"]
                .as_str().map(String::from);
            let addr = n["Status"]["Addr"].as_str().map(String::from);
            let cpu_cores = n["Description"]["Resources"]["NanoCPUs"]
                .as_u64()
                .filter(|&v| v > 0)
                .map(|nano| (nano / 1_000_000_000).max(1));
            let memory_total_mb = n["Description"]["Resources"]["MemoryBytes"]
                .as_u64()
                .filter(|&v| v > 0)
                .map(|bytes| bytes / 1_048_576);
            NodeInfo {
                id,
                hostname,
                role,
                status,
                availability: avail,
                engine_version,
                addr,
                cpu_cores,
                memory_total_mb,
            }
        }).collect())
    }

    async fn inspect_container_image(&self, container_name: &str) -> AppResult<Option<String>> {
        let path = format!("/v1.45/containers/{container_name}/json");
        match BollardDockerEngine::raw_unix_request("GET", &path, None).await {
            Ok(body) => {
                let v: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|e| AppError::Docker(format!("Failed to parse container inspect: {e}")))?;
                Ok(v["Config"]["Image"].as_str().map(String::from))
            }
            Err(AppError::Docker(msg)) if msg.contains("404") || msg.to_lowercase().contains("no such container") => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    async fn inspect_container_network_ip(
        &self,
        container_name: &str,
        network: &str,
    ) -> AppResult<Option<String>> {
        let path = format!("/v1.45/containers/{container_name}/json");
        match BollardDockerEngine::raw_unix_request("GET", &path, None).await {
            Ok(body) => {
                let v: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|e| AppError::Docker(format!("Failed to parse container inspect: {e}")))?;
                let ip = v["NetworkSettings"]["Networks"][network]["IPAddress"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                Ok(ip)
            }
            Err(AppError::Docker(msg))
                if msg.contains("404") || msg.to_lowercase().contains("no such container") =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    async fn ensure_global_metrics_service(
        &self,
        service_name: &str,
        image: &str,
        network: &str,
        env: Vec<String>,
        force: bool,
    ) -> AppResult<bool> {
        let mut desired_spec = serde_json::json!({
            "Name": service_name,
            "Labels": {
                "shipyard.managed": "true",
                "shipyard.component": "node-metrics"
            },
            "TaskTemplate": {
                "ContainerSpec": {
                    "Image": image,
                    "Command": ["/usr/local/bin/shipyard", "metrics-agent"],
                    "Env": env,
                    "Labels": {
                        "shipyard.managed": "true",
                        "shipyard.component": "node-metrics"
                    }
                },
                "Resources": {
                    "Limits": {
                        "NanoCPUs": 250_000_000_u64,
                        "MemoryBytes": 134_217_728_u64
                    },
                    "Reservations": {
                        "NanoCPUs": 25_000_000_u64,
                        "MemoryBytes": 33_554_432_u64
                    }
                },
                "RestartPolicy": {
                    "Condition": "any",
                    "Delay": 5_000_000_000_u64
                },
                "Networks": [
                    { "Target": network }
                ]
            },
            "Mode": {
                "Global": {}
            },
            "UpdateConfig": {
                "Parallelism": 2,
                "FailureAction": "continue",
                "Order": "start-first"
            }
        });

        let inspect_path = format!("/v1.45/services/{service_name}");
        match BollardDockerEngine::raw_unix_request("GET", &inspect_path, None).await {
            Ok(body) => {
                let existing: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|e| AppError::Docker(format!("Failed to parse service inspect: {e}")))?;

                let existing_id = existing["ID"].as_str().unwrap_or(service_name);
                let version = existing["Version"]["Index"].as_u64().unwrap_or(0);
                let existing_force = existing["Spec"]["TaskTemplate"]["ForceUpdate"].as_u64().unwrap_or(0);
                let existing_image = existing["Spec"]["TaskTemplate"]["ContainerSpec"]["Image"]
                    .as_str()
                    .unwrap_or("");
                let existing_env: Vec<String> = existing["Spec"]["TaskTemplate"]["ContainerSpec"]["Env"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let is_global = existing["Spec"]["Mode"].get("Global").is_some();

                // Strip digest suffix if Docker appended @sha256:... when comparing image tag
                let existing_image_base = existing_image.split('@').next().unwrap_or(existing_image);
                let desired_image_base = image.split('@').next().unwrap_or(image);

                if !force && is_global && existing_image_base == desired_image_base && existing_env == env {
                    return Ok(false);
                }

                desired_spec["TaskTemplate"]["ForceUpdate"] = serde_json::json!(if force {
                    existing_force.saturating_add(1)
                } else {
                    existing_force
                });

                let update_path = format!("/v1.45/services/{existing_id}/update?version={version}");
                let payload = serde_json::to_string(&desired_spec)
                    .map_err(|e| AppError::Docker(format!("Failed to serialize metrics service spec: {e}")))?;
                match BollardDockerEngine::raw_unix_request("POST", &update_path, Some(&payload)).await {
                    Ok(_) => Ok(true),
                    Err(AppError::Docker(msg))
                        if msg.to_lowercase().contains("cannot be used with services") =>
                    {
                        desired_spec["TaskTemplate"]["Networks"] = serde_json::json!([]);
                        let retry_payload = serde_json::to_string(&desired_spec)
                            .map_err(|e| AppError::Docker(format!("Failed to serialize metrics service spec: {e}")))?;
                        BollardDockerEngine::raw_unix_request("POST", &update_path, Some(&retry_payload)).await?;
                        Ok(true)
                    }
                    Err(e) => Err(e),
                }
            }
            Err(AppError::Docker(msg)) if msg.contains("404") || msg.to_lowercase().contains("not found") => {
                let payload = serde_json::to_string(&desired_spec)
                    .map_err(|e| AppError::Docker(format!("Failed to serialize metrics service spec: {e}")))?;
                match BollardDockerEngine::raw_unix_request("POST", "/v1.45/services/create", Some(&payload)).await {
                    Ok(_) => Ok(true),
                    Err(AppError::Docker(msg))
                        if msg.to_lowercase().contains("cannot be used with services") =>
                    {
                        desired_spec["TaskTemplate"]["Networks"] = serde_json::json!([]);
                        let retry_payload = serde_json::to_string(&desired_spec)
                            .map_err(|e| AppError::Docker(format!("Failed to serialize metrics service spec: {e}")))?;
                        BollardDockerEngine::raw_unix_request("POST", "/v1.45/services/create", Some(&retry_payload)).await?;
                        Ok(true)
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }

    async fn list_service_node_tasks(
        &self,
        service_name: &str,
    ) -> AppResult<std::collections::HashMap<String, (String, Option<String>)>> {
        let mut out: std::collections::HashMap<String, (bool, String, String, Option<String>)> =
            std::collections::HashMap::new();
        let filters = serde_json::json!({ "service": [service_name] }).to_string();
        let encoded = filters
            .replace('%', "%25")
            .replace('{', "%7B")
            .replace('}', "%7D")
            .replace('[', "%5B")
            .replace(']', "%5D")
            .replace('"', "%22")
            .replace(':', "%3A")
            .replace(',', "%2C")
            .replace(' ', "%20");
        let path = format!("/v1.45/tasks?filters={encoded}");
        let body = match BollardDockerEngine::raw_unix_request("GET", &path, None).await {
            Ok(b) => b,
            Err(AppError::Docker(msg))
                if msg.contains("404")
                    || msg.contains("503")
                    || msg.to_lowercase().contains("not a swarm manager")
                    || msg.to_lowercase().contains("not found") =>
            {
                return Ok(std::collections::HashMap::new());
            }
            Err(e) => return Err(e),
        };

        let tasks: Vec<serde_json::Value> = serde_json::from_str(&body)
            .map_err(|e| AppError::Docker(format!("Failed to parse task list: {e}")))?;

        for task in tasks {
            let node_id = task["NodeID"].as_str().unwrap_or("").trim();
            if node_id.is_empty() {
                continue;
            }
            let desired_running = task["DesiredState"].as_str().unwrap_or("") == "running";
            let state = task["Status"]["State"].as_str().unwrap_or("unknown").to_string();
            let updated_at = task["UpdatedAt"].as_str().unwrap_or("").to_string();
            let err = task["Status"]["Err"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);

            let should_replace = match out.get(node_id) {
                None => true,
                Some((prev_running, prev_updated, _, _)) => {
                    (desired_running, updated_at.as_str()) > (*prev_running, prev_updated.as_str())
                }
            };
            if should_replace {
                out.insert(node_id.to_string(), (desired_running, updated_at, state, err));
            }
        }

        Ok(out
            .into_iter()
            .map(|(node_id, (_, _, state, err))| (node_id, (state, err)))
            .collect())
    }

    async fn get_join_tokens(&self) -> AppResult<SwarmJoinTokens> {
        let body = BollardDockerEngine::raw_unix_request("GET", "/v1.45/swarm", None).await
            .map_err(|e| AppError::Docker(format!("GET /swarm failed: {e}")))?;

        let v: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| AppError::Docker(format!("Failed to parse swarm response: {e}")))?;

        let worker = v["JoinTokens"]["Worker"].as_str()
            .ok_or_else(|| AppError::Docker("Node is not a swarm manager or swarm not initialized".into()))?
            .to_string();
        let manager = v["JoinTokens"]["Manager"].as_str()
            .unwrap_or("")
            .to_string();

        // SwarmSpec > CAConfig > ExternalCAs is not what we want; use the node's own addr.
        let addr = v["Spec"]["CAConfig"]["ExternalCAs"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|ca| ca["URL"].as_str())
            .unwrap_or("");

        // Fall back to the node's advertised address from the swarm info.
        let addr = if addr.is_empty() {
            let sys = self.client.info().await
                .map_err(|e| AppError::Docker(format!("docker info failed: {e}")))?;
            sys.swarm
                .and_then(|s| s.node_addr)
                .map(|a| format!("{a}:2377"))
                .unwrap_or_default()
        } else {
            addr.to_string()
        };

        Ok(SwarmJoinTokens { worker, manager, addr })
    }

    async fn list_all_services(&self) -> AppResult<Vec<ServiceSummary>> {
        let raw = self.client
            .list_services(None::<ListServicesOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("list_services failed: {e}")))?;

        Ok(raw.into_iter().map(|svc| {
            let id   = svc.id.clone().unwrap_or_default();
            let spec = svc.spec.as_ref();
            let name  = spec.and_then(|s| s.name.clone()).unwrap_or_else(|| id.clone());
            let image = spec
                .and_then(|s| s.task_template.as_ref())
                .and_then(|t| t.container_spec.as_ref())
                .and_then(|c| c.image.clone())
                .unwrap_or_default();
            let labels = spec.and_then(|s| s.labels.clone()).unwrap_or_default();
            let mode = if spec.and_then(|s| s.mode.as_ref()).and_then(|m| m.global.as_ref()).is_some() {
                "global".to_string()
            } else {
                "replicated".to_string()
            };
            let replicas_running = svc.service_status.as_ref().and_then(|ss| ss.running_tasks).unwrap_or(0);
            let replicas_desired = svc.service_status.as_ref().and_then(|ss| ss.desired_tasks).unwrap_or(0);
            let ports = svc.endpoint
                .as_ref()
                .and_then(|ep| ep.ports.as_ref())
                .map(|ps| ps.iter().filter_map(|p| {
                    let target = p.target_port?;
                    let published = p.published_port?;
                    let proto = p.protocol.as_ref().map(|pr| format!("{pr:?}")).unwrap_or_default().to_lowercase().trim_matches('"').to_string();
                    Some(format!("{published}:{target}/{proto}"))
                }).collect())
                .unwrap_or_default();
            let created_at = svc.created_at.map(|dt| dt.to_string());
            let updated_at = svc.updated_at.map(|dt| dt.to_string());

            ServiceSummary { id, name, image, replicas_running, replicas_desired, mode, ports, labels, created_at, updated_at }
        }).collect())
    }

    async fn list_all_images(&self) -> AppResult<Vec<ImageSummary>> {
        use bollard::image::ListImagesOptions;
        let opts = ListImagesOptions::<String> { all: false, ..Default::default() };
        let raw = self.client
            .list_images(Some(opts))
            .await
            .map_err(|e| AppError::Docker(format!("list_images failed: {e}")))?;
        Ok(raw.into_iter().map(|img| ImageSummary {
            id:      img.id,
            tags:    img.repo_tags,
            size:    img.size,
            created: img.created,
        }).collect())
    }

    async fn prune_images(&self) -> AppResult<u64> {
        use bollard::image::PruneImagesOptions;
        let result = self.client
            .prune_images(None::<PruneImagesOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("prune_images failed: {e}")))?;
        Ok(result.images_deleted.map(|v| v.len() as u64).unwrap_or(0))
    }

    async fn remove_image(&self, id: &str) -> AppResult<()> {
        use bollard::image::RemoveImageOptions;
        self.client
            .remove_image(id, Some(RemoveImageOptions { force: false, noprune: false }), None)
            .await
            .map_err(|e| AppError::Docker(format!("remove_image failed: {e}")))?;
        Ok(())
    }

    async fn prune_unused_images_except(&self, keep_refs: &std::collections::HashSet<String>) -> AppResult<u64> {
        let images = self.list_all_images().await?;
        let containers = self.list_all_containers().await?;
        let in_use: std::collections::HashSet<String> =
            containers.into_iter().map(|c| c.image).filter(|i| !i.is_empty()).collect();
        let mut removed = 0u64;
        for id in crate::prune::images_to_remove(&images, &in_use, keep_refs) {
            match self.remove_image(&id).await {
                Ok(()) => removed += 1,
                Err(e) => tracing::warn!(image = %id, "skipping image removal: {e}"),
            }
        }
        tracing::info!(removed, "prune_unused_images_except finished");
        Ok(removed)
    }

    async fn prune_volumes(&self) -> AppResult<u64> {
        use bollard::volume::PruneVolumesOptions;
        let result = self.client
            .prune_volumes(None::<PruneVolumesOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("prune_volumes failed: {e}")))?;
        Ok(result.volumes_deleted.map(|v| v.len() as u64).unwrap_or(0))
    }

    async fn container_resource_stats(&self, container_name: &str) -> AppResult<Option<ContainerResourceStats>> {
        use bollard::container::{StatsOptions, MemoryStatsStats};
        use futures::StreamExt;

        let mut stream = self.client.stats(
            container_name,
            Some(StatsOptions { stream: false, one_shot: false }),
        );

        let raw = match stream.next().await {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                let msg = e.to_string();
                if msg.contains("No such container") || msg.contains("404") {
                    return Ok(None);
                }
                return Err(AppError::Docker(format!("stats failed for {container_name}: {msg}")));
            }
            None => return Ok(None),
        };

        // ── CPU ──────────────────────────────────────────────────────────
        let cpu_delta = raw.cpu_stats.cpu_usage.total_usage
            .saturating_sub(raw.precpu_stats.cpu_usage.total_usage);
        let sys_delta = raw.cpu_stats.system_cpu_usage.unwrap_or(0)
            .saturating_sub(raw.precpu_stats.system_cpu_usage.unwrap_or(0));
        let num_cpus = raw
            .cpu_stats
            .online_cpus
            .or_else(|| raw.cpu_stats.cpu_usage.percpu_usage.as_ref().map(|v| v.len() as u64))
            .filter(|&n| n > 0)
            .unwrap_or(1) as f64;
        let cpu_pct = if sys_delta > 0 {
            ((cpu_delta as f64 / sys_delta as f64) * num_cpus * 100.0)
                .clamp(0.0, 100.0 * num_cpus)
        } else {
            0.0
        };

        // ── Memory ───────────────────────────────────────────────────────
        let cache = match &raw.memory_stats.stats {
            Some(MemoryStatsStats::V1(v1)) => v1.cache,
            Some(MemoryStatsStats::V2(v2)) => v2.inactive_file,
            None => 0,
        };
        let mem_used_bytes = raw.memory_stats.usage.unwrap_or(0).saturating_sub(cache);
        let mem_limit_bytes = raw.memory_stats.limit.unwrap_or(0);
        let mem_used_mb   = mem_used_bytes  as f64 / 1_048_576.0;
        let mem_limit_mb  = mem_limit_bytes as f64 / 1_048_576.0;
        let mem_pct = if mem_limit_bytes > 0 {
            (mem_used_bytes as f64 / mem_limit_bytes as f64 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        // ── Block I/O ────────────────────────────────────────────────────
        let entries = raw.blkio_stats.io_service_bytes_recursive.unwrap_or_default();
        let blkio_read_bytes: u64 = entries.iter()
            .filter(|e| e.op.eq_ignore_ascii_case("read"))
            .map(|e| e.value)
            .sum();
        let blkio_write_bytes: u64 = entries.iter()
            .filter(|e| e.op.eq_ignore_ascii_case("write"))
            .map(|e| e.value)
            .sum();

        Ok(Some(ContainerResourceStats {
            cpu_pct,
            mem_used_mb,
            mem_limit_mb,
            mem_pct,
            blkio_read_bytes,
            blkio_write_bytes,
        }))
    }

    async fn exec_container(
        &self,
        container_id: &str,
        cmd: Vec<String>,
        cols: u16,
        rows: u16,
    ) -> AppResult<ExecHandle> {
        let exec_id = self.client
            .create_exec(container_id, CreateExecOptions {
                attach_stdin:  Some(true),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                tty:           Some(true),
                cmd:           Some(cmd),
                ..Default::default()
            })
            .await
            .map_err(|e| AppError::Docker(format!("create_exec failed: {e}")))?
            .id;

        let result = self.client
            .start_exec(&exec_id, Some(StartExecOptions { detach: false, tty: true, ..Default::default() }))
            .await
            .map_err(|e| AppError::Docker(format!("start_exec failed: {e}")))?;

        let (stdin, output) = match result {
            StartExecResults::Attached { input, output } => (input, output),
            StartExecResults::Detached => {
                return Err(AppError::Docker("exec started in detached mode".into()));
            }
        };

        // Resize the PTY now that we have the exec ID.
        let _ = self.client
            .resize_exec(&exec_id, ResizeExecOptions { width: cols, height: rows })
            .await;

        let byte_stream = output
            .map_ok(|log| Bytes::from(log.into_bytes()))
            .map(|r| r.unwrap_or_default())
            .boxed();

        Ok(ExecHandle {
            exec_id,
            stdin: Box::pin(stdin),
            output: Box::pin(byte_stream),
        })
    }

    async fn resize_exec(&self, exec_id: &str, cols: u16, rows: u16) -> AppResult<()> {
        self.client
            .resize_exec(exec_id, ResizeExecOptions { width: cols, height: rows })
            .await
            .map_err(|e| AppError::Docker(format!("resize_exec failed: {e}")))
    }

    async fn exec_container_oneshot(&self, container_id: &str, cmd: Vec<String>) -> AppResult<ExecOutput> {
        let exec_id = self.client
            .create_exec(container_id, CreateExecOptions {
                attach_stdin:  Some(false),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                tty:           Some(false),
                cmd:           Some(cmd),
                ..Default::default()
            })
            .await
            .map_err(|e| AppError::Docker(format!("create_exec (oneshot) failed: {e}")))?
            .id;

        let result = self.client
            .start_exec(&exec_id, Some(StartExecOptions { detach: false, tty: false, ..Default::default() }))
            .await
            .map_err(|e| AppError::Docker(format!("start_exec (oneshot) failed: {e}")))?;

        let mut output = match result {
            StartExecResults::Attached { output, .. } => output,
            StartExecResults::Detached => {
                return Err(AppError::Docker("oneshot exec started in detached mode".into()));
            }
        };

        let mut stdout = String::new();
        let mut stdout_bytes: Vec<u8> = Vec::new();
        let mut stderr = String::new();
        while let Some(chunk) = output.next().await {
            match chunk {
                Ok(bollard::container::LogOutput::StdOut { message })
                | Ok(bollard::container::LogOutput::Console { message }) => {
                    stdout_bytes.extend_from_slice(&message);
                    stdout.push_str(&String::from_utf8_lossy(&message));
                }
                Ok(bollard::container::LogOutput::StdErr { message }) => {
                    stderr.push_str(&String::from_utf8_lossy(&message));
                }
                Ok(_) => {}
                Err(e) => return Err(AppError::Docker(format!("oneshot exec stream error: {e}"))),
            }
        }

        let inspect = self.client
            .inspect_exec(&exec_id)
            .await
            .map_err(|e| AppError::Docker(format!("inspect_exec (oneshot) failed: {e}")))?;
        let exit_code = inspect.exit_code.unwrap_or(-1);

        Ok(ExecOutput { stdout, stdout_bytes, stderr, exit_code })
    }

    async fn pull_image_stream(
        &self,
        image: &str,
        tag: &str,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> AppResult<()> {
        let mut stream = self.client.create_image(
            Some(CreateImageOptions { from_image: image, tag, ..Default::default() }),
            None,
            None,
        );
        while let Some(item) = stream.next().await {
            match item {
                Ok(info) => {
                    if let Some(status) = info.status {
                        let mut line = status;
                        if let Some(progress) = info.progress {
                            line.push(' ');
                            line.push_str(&progress);
                        }
                        // If the receiver is gone (client disconnected) we can stop early.
                        if tx.send(line).await.is_err() {
                            break;
                        }
                    }
                }
                Err(e) => {
                    return Err(AppError::Docker(format!(
                        "pull_image_stream failed: {}",
                        format_bollard_error(&e)
                    )));
                }
            }
        }
        Ok(())
    }

    async fn container_logs_stream(
        &self,
        container_id: &str,
        opts: LogOpts,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> AppResult<()> {
        let log_opts = LogsOptions::<String> {
            stdout: opts.stdout,
            stderr: opts.stderr,
            follow: opts.follow,
            since: opts.since.unwrap_or(0),
            until: opts.until.unwrap_or(0),
            timestamps: opts.timestamps,
            tail: opts.tail.unwrap_or_else(|| "all".into()),
        };

        let mut stream = self.client.logs(container_id, Some(log_opts));
        while let Some(item) = stream.next().await {
            match item {
                Ok(log_output) => {
                    // If the receiver is gone (client disconnected) we can stop early.
                    if tx.send(log_output.to_string()).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    return Err(AppError::Docker(format!("container_logs_stream failed: {e}")));
                }
            }
        }
        Ok(())
    }

    async fn spawn_compose_restart(&self, compose_dir: &str) -> AppResult<()> {
        use bollard::container::{Config, CreateContainerOptions, RemoveContainerOptions, StartContainerOptions};
        use bollard::models::HostConfig;

        // Pull docker:cli so the image is available even on a fresh server.
        let mut pull_stream = self.client.create_image(
            Some(CreateImageOptions { from_image: "docker", tag: "cli", ..Default::default() }),
            None,
            None,
        );
        while let Some(item) = pull_stream.next().await {
            if let Err(e) = item {
                return Err(AppError::Docker(format!("pull docker:cli failed: {e}")));
            }
        }

        // Remove any leftover updater from a previous run (best-effort).
        let _ = self.client
            .remove_container(
                "shipyard-updater",
                Some(RemoveContainerOptions { force: true, ..Default::default() }),
            )
            .await;

        let cmd = vec![
            "sh",
            "-c",
            "sleep 5 && docker compose up -d --remove-orphans",
        ];

        let config = Config {
            image: Some("docker:cli"),
            cmd: Some(cmd),
            working_dir: Some(compose_dir),
            host_config: Some(HostConfig {
                binds: Some(vec![
                    "/var/run/docker.sock:/var/run/docker.sock".to_string(),
                    format!("{compose_dir}:{compose_dir}"),
                ]),
                auto_remove: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };

        self.client
            .create_container(
                Some(CreateContainerOptions { name: "shipyard-updater", platform: None }),
                config,
            )
            .await
            .map_err(|e| AppError::Docker(format!("create updater container: {e}")))?;

        self.client
            .start_container("shipyard-updater", None::<StartContainerOptions<String>>)
            .await
            .map_err(|e| AppError::Docker(format!("start updater container: {e}")))?;

        Ok(())
    }
}

// ─── JSON helpers for raw task responses ─────────────────────────────────────

fn task_value_to_info(v: serde_json::Value) -> TaskInfo {
    let id = v["ID"].as_str().unwrap_or("").to_string();
    let service_id = v["ServiceID"].as_str().unwrap_or("").to_string();
    let node_id = v["NodeID"].as_str().map(String::from);
    let status = v["Status"]["State"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    let desired_state = v["DesiredState"].as_str().unwrap_or("unknown").to_string();
    let container_id = v["Status"]["ContainerStatus"]["ContainerID"]
        .as_str()
        .map(String::from);
    let image = v["Spec"]["ContainerSpec"]["Image"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let created_at = v["CreatedAt"].as_str().map(String::from);
    let updated_at = v["UpdatedAt"].as_str().map(String::from);
    let error = v["Status"]["Err"].as_str().map(String::from);
    let exit_code = v["Status"]["ContainerStatus"]["ExitCode"].as_i64();
    let slot = v["Slot"].as_i64();
    let labels = v["Spec"]["ContainerSpec"]["Labels"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    TaskInfo {
        id,
        service_id,
        node_id,
        status,
        desired_state,
        container_id,
        image,
        created_at,
        updated_at,
        error,
        exit_code,
        slot,
        labels,
    }
}

fn build_http_health_config(hc: &HealthcheckSpec) -> HealthConfig {
    let url = format!("http://127.0.0.1:{}{}", hc.port, hc.path);
    let port = hc.port;
    let path = &hc.path;
    let cmd = format!(
        "if command -v curl >/dev/null 2>&1; then \
            curl -fsS --max-time {timeout} '{url}' >/dev/null; \
         elif command -v wget >/dev/null 2>&1; then \
            wget -q -T {timeout} -O /dev/null '{url}'; \
         elif command -v bash >/dev/null 2>&1; then \
            bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port} && printf \"GET {path} HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n\" >&3 && IFS= read -r line <&3 && case \"$line\" in *\" 2\"[0-9][0-9]*|*\" 3\"[0-9][0-9]*) exit 0;; *) exit 1;; esac'; \
         elif command -v node >/dev/null 2>&1; then \
            node -e \"require('http').get('{url}',r=>process.exit(r.statusCode>=200&&r.statusCode<400?0:1)).on('error',()=>process.exit(1))\"; \
         elif command -v python3 >/dev/null 2>&1; then \
            python3 -c \"import urllib.request,sys; r=urllib.request.urlopen('{url}',timeout={timeout}); sys.exit(0 if 200<=r.status<400 else 1)\"; \
         else \
            exit 0; \
         fi",
        timeout = hc.timeout_secs.max(1),
    );
    HealthConfig {
        test: Some(vec!["CMD-SHELL".to_string(), cmd]),
        interval: Some((hc.interval_secs.max(1) as i64) * 1_000_000_000),
        timeout: Some((hc.timeout_secs.max(1) as i64) * 1_000_000_000),
        retries: Some(hc.retries.max(1) as i64),
        start_period: Some((hc.start_period_secs as i64) * 1_000_000_000),
        start_interval: None,
    }
}

fn bump_task_history_limit_spec(
    swarm_json: &serde_json::Value,
    min_limit: i64,
) -> Option<(u64, serde_json::Value)> {
    let version = swarm_json["Version"]["Index"].as_u64()?;
    let mut spec = swarm_json.get("Spec")?.clone();
    let current = spec["Orchestration"]["TaskHistoryRetentionLimit"].as_i64()?;
    if current >= min_limit {
        return None;
    }
    spec["Orchestration"]["TaskHistoryRetentionLimit"] = serde_json::json!(min_limit);
    Some((version, spec))
}

fn task_value_to_detail(v: &serde_json::Value) -> TaskDetail {
    let id = v["ID"].as_str().unwrap_or("").to_string();
    let service_id = v["ServiceID"].as_str().unwrap_or("").to_string();
    let node_id = v["NodeID"].as_str().map(String::from);
    let container_id = v["Status"]["ContainerStatus"]["ContainerID"]
        .as_str()
        .map(String::from);
    let status = v["Status"]["State"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    let desired_state = v["DesiredState"].as_str().unwrap_or("unknown").to_string();
    let message = v["Status"]["Message"].as_str().map(String::from);
    let error = v["Status"]["Err"].as_str().map(String::from);
    let exit_code = v["Status"]["ContainerStatus"]["ExitCode"].as_i64();
    let image = v["Spec"]["ContainerSpec"]["Image"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let slot = v["Slot"].as_i64();

    TaskDetail {
        id,
        service_id,
        node_id,
        container_id,
        status,
        desired_state,
        message,
        error,
        exit_code,
        image,
        slot,
    }
}

/// Strip ANSI CSI / OSC escape sequences and carriage returns from build output.
pub fn strip_ansi_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    // CSI sequence: parameter bytes 0x30-0x3F, intermediate 0x20-0x2F, final 0x40-0x7E
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    // OSC sequence: terminated by BEL (\x07) or ST (\x1b\\)
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

/// Returns `true` when `docker build` failed due to a transient registry or
/// network transport error (such as a TLS handshake timeout pulling a base
/// image from Docker Hub) that is safe to retry.
pub fn is_transient_build_failure(lines: &[String]) -> bool {
    const TRANSIENT_PATTERNS: &[&str] = &[
        "tls handshake timeout",
        "httpreadseeker: failed open",
        "net/http: request canceled",
        "client.timeout exceeded",
        "i/o timeout",
        "connection reset by peer",
        "temporary failure in name resolution",
        "502 bad gateway",
        "503 service unavailable",
        "504 gateway timeout",
    ];

    lines.iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        TRANSIENT_PATTERNS.iter().any(|pat| lower.contains(pat))
    })
}

/// Build a concise, actionable failure summary from `docker build` output lines.
///
/// Filters out ANSI codes, npm update-notifier banners (`npm notice`), npm
/// debug log path trailers, legacy builder deprecation boilerplate, and divider
/// lines so the actual error (such as `npm error code EBADPLATFORM` + package
/// name + wanted/actual platform) is preserved rather than pushed out of the
/// tail window.
pub fn summarize_build_failure(lines: &[String]) -> String {
    let is_noise = |t: &str| -> bool {
        if t.is_empty() || t.contains("See 'docker") {
            return true;
        }
        // Pure horizontal divider lines (e.g. BuildKit "------")
        if t.chars().all(|c| c == '-' || c == '=') {
            return true;
        }
        // Strip optional BuildKit step prefix like "#8 1.234 " before checking boilerplate
        let body = if t.starts_with('#') {
            let mut parts = t.splitn(3, ' ');
            let _step = parts.next();
            let _ts = parts.next();
            parts.next().unwrap_or(t).trim_start()
        } else {
            t
        };
        body == "npm notice"
            || body.starts_with("npm notice ")
            || body.starts_with("npm error A complete log of this run can be found in:")
            || body.starts_with("npm ERR! A complete log of this run can be found in:")
            || body.starts_with("DEPRECATED: The legacy builder is deprecated")
            || body.starts_with("Install the buildx component to build images with BuildKit:")
            || body == "https://docs.docker.com/go/buildx/"
    };

    let filtered: Vec<String> = lines
        .iter()
        .map(|l| strip_ansi_escapes(l).trim().to_string())
        .filter(|t| !is_noise(t))
        .collect();

    const MAX_LINES: usize = 15;
    let tail = if filtered.len() > MAX_LINES {
        &filtered[filtered.len() - MAX_LINES..]
    } else {
        &filtered[..]
    };

    tail.join(" | ")
}

#[cfg(test)]
mod exec_oneshot_tests {
    use super::*;

    #[test]
    fn exec_output_carries_stdout_stderr_and_exit_code() {
        let out = ExecOutput {
            stdout: "hello\n".to_string(),
            stdout_bytes: b"hello\n".to_vec(),
            stderr: "warning: noise\n".to_string(),
            exit_code: 0,
        };
        assert_eq!(out.stdout, "hello\n");
        assert_eq!(out.stdout_bytes, b"hello\n");
        assert_eq!(out.stderr, "warning: noise\n");
        assert_eq!(out.exit_code, 0);
    }

    #[test]
    fn exec_output_stdout_bytes_preserves_non_utf8_content_the_lossy_string_would_mangle() {
        // Regression guard for the non-UTF-8 corruption bug: stdout (the
        // lossy String) is allowed to replace invalid bytes with U+FFFD, but
        // stdout_bytes must carry the exact original bytes through
        // untouched, since that's what a caller needing byte-exactness
        // (detecting or rejecting non-UTF-8 content) has to check instead.
        let raw = vec![0x68, 0x69, 0xFF, 0xFE]; // "hi" + two invalid UTF-8 bytes
        let out = ExecOutput {
            stdout: String::from_utf8_lossy(&raw).into_owned(),
            stdout_bytes: raw.clone(),
            stderr: String::new(),
            exit_code: 0,
        };
        assert_eq!(out.stdout_bytes, raw);
        assert!(String::from_utf8(out.stdout_bytes).is_err(), "raw bytes must fail strict UTF-8 decode");
    }

    #[test]
    fn strip_ansi_escapes_removes_sgr_and_cr() {
        let raw = "\x1b[0m\x1b[91mnpm error code EBADPLATFORM\x1b[0m\r";
        assert_eq!(strip_ansi_escapes(raw), "npm error code EBADPLATFORM");
        assert_eq!(strip_ansi_escapes("\x1b[0m"), "");
    }

    #[test]
    fn summarize_build_failure_preserves_ebadplatform_and_drops_npm_notice_spam() {
        let lines: Vec<String> = vec![
            "\x1b[91mnpm error code EBADPLATFORM",
            "npm error notsup Unsupported platform for @esbuild/darwin-arm64@0.25.0: wanted {\"os\":\"darwin\",\"cpu\":\"arm64\"} (current: {\"os\":\"linux\",\"cpu\":\"x64\"})",
            "npm error notsup Valid os:   darwin",
            "npm error notsup Actual os:  linux",
            "npm error notsup Valid cpu:  arm64",
            "npm error notsup Actual cpu: x64",
            "\x1b[0m\x1b[91mnpm notice",
            "npm notice New major version of npm available! 10.9.9 -> 12.2.3",
            "npm notice Changelog: https://github.com/npm/cli/releases/tag/v12.2.3",
            "npm notice To update run: npm install -g npm@12.2.3",
            "npm notice",
            "\x1b[0m\x1b[91mnpm error A complete log of this run can be found in: /root/.npm/_logs/2026-11-19T05_41_17_133Z-debug-0.log",
            "\x1b[0m",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let summary = summarize_build_failure(&lines);
        assert!(summary.contains("npm error code EBADPLATFORM"), "summary={summary}");
        assert!(
            summary.contains("Unsupported platform for @esbuild/darwin-arm64@0.25.0"),
            "summary={summary}"
        );
        assert!(summary.contains("Actual cpu: x64"), "summary={summary}");
        assert!(!summary.contains("npm notice"), "summary={summary}");
        assert!(!summary.contains("A complete log of this run"), "summary={summary}");
        assert!(!summary.contains("\x1b["), "summary={summary}");
    }

    #[test]
    fn summarize_build_failure_drops_legacy_builder_deprecation_banner() {
        let lines: Vec<String> = vec![
            "DEPRECATED: The legacy builder is deprecated and will be removed in a future release.",
            "            Install the buildx component to build images with BuildKit:",
            "            https://docs.docker.com/go/buildx/",
            "failed to copy: httpReadSeeker: failed open: failed to do request: Get \"https://registry-1.docker.io/v2/library/node/manifests/sha256:abc\": net/http: TLS handshake timeout",
            "Step 1/14 : FROM node:22-alpine AS build",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let summary = summarize_build_failure(&lines);
        assert!(!summary.contains("DEPRECATED: The legacy builder"), "summary={summary}");
        assert!(!summary.contains("docs.docker.com/go/buildx"), "summary={summary}");
        assert!(summary.contains("TLS handshake timeout"), "summary={summary}");
    }

    #[test]
    fn is_transient_build_failure_matches_registry_network_errors_only() {
        let tls_timeout = vec![
            "failed to copy: httpReadSeeker: failed open: failed to do request: Get \"https://registry-1.docker.io/v2/library/node/manifests/sha256:abc\": net/http: TLS handshake timeout".to_string(),
        ];
        assert!(is_transient_build_failure(&tls_timeout));

        let syntax_error = vec![
            "error TS2322: Type 'string' is not assignable to type 'number'.".to_string(),
            "The command '/bin/sh -c npm run build' returned a non-zero code: 2".to_string(),
        ];
        assert!(!is_transient_build_failure(&syntax_error));
    }

    #[test]
    fn format_bollard_error_surfaces_docker_stream_error_message() {
        let err = BollardError::DockerStreamError {
            error: "manifest unknown: manifest not found".to_string(),
        };
        assert_eq!(
            format_bollard_error(&err),
            "manifest unknown: manifest not found"
        );
    }

    #[test]
    fn normalize_service_image_handles_digests_ports_and_tags() {
        assert_eq!(
            normalize_service_image("registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c"),
            "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c"
        );
        assert_eq!(
            normalize_service_image("localhost:5000/nomi/backend"),
            "localhost:5000/nomi/backend:latest"
        );
        assert_eq!(
            normalize_service_image("localhost:5000/nomi/backend:v1.2.3"),
            "localhost:5000/nomi/backend:v1.2.3"
        );
        assert_eq!(normalize_service_image("nginx"), "nginx:latest");
        assert_eq!(normalize_service_image("nginx:alpine"), "nginx:alpine");
    }

    #[test]
    fn select_repo_digest_prefers_matching_repo_and_ignores_non_sha256() {
        let digests = vec![
            "other.registry/org/backend@sha256:111111".to_string(),
            "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c".to_string(),
        ];
        assert_eq!(
            select_repo_digest("registry.nomi.build/nomi/backend", &digests),
            Some("registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c".to_string())
        );

        let fallback_only = vec!["other.registry/org/backend@sha256:222222".to_string()];
        assert_eq!(
            select_repo_digest("registry.nomi.build/nomi/backend", &fallback_only),
            Some("other.registry/org/backend@sha256:222222".to_string())
        );

        assert_eq!(select_repo_digest("registry.nomi.build/nomi/backend", &[]), None);
    }

    #[test]
    fn encode_docker_filter_query_percent_encodes_json_characters() {
        let encoded = encode_docker_filter_query(r#"{"service":["platform-123"]}"#);
        assert_eq!(
            encoded,
            "%7B%22service%22%3A%5B%22platform-123%22%5D%7D"
        );
    }

    #[test]
    fn update_order_for_uses_stop_first_for_writable_mounts_or_published_ports() {
        let no_ports: Vec<PortSpec> = vec![];
        let no_mounts: Vec<MountSpec> = vec![];
        assert_eq!(
            BollardDockerEngine::update_order_for(&no_mounts, &no_ports),
            ServiceSpecUpdateConfigOrderEnum::START_FIRST
        );

        let exposed_only = vec![PortSpec {
            target: 8080,
            published: None,
            protocol: "tcp".to_string(),
        }];
        assert_eq!(
            BollardDockerEngine::update_order_for(&no_mounts, &exposed_only),
            ServiceSpecUpdateConfigOrderEnum::START_FIRST
        );

        let host_published = vec![PortSpec {
            target: 8080,
            published: Some(8080),
            protocol: "tcp".to_string(),
        }];
        assert_eq!(
            BollardDockerEngine::update_order_for(&no_mounts, &host_published),
            ServiceSpecUpdateConfigOrderEnum::STOP_FIRST
        );

        let writable_vol = vec![MountSpec {
            source: "data".to_string(),
            target: "/data".to_string(),
            mount_type: MountType::Volume,
            readonly: false,
        }];
        assert_eq!(
            BollardDockerEngine::update_order_for(&writable_vol, &no_ports),
            ServiceSpecUpdateConfigOrderEnum::STOP_FIRST
        );
    }

    #[test]
    fn demux_docker_log_frames_parses_multiplexed_stdout_and_stderr() {
        let mut raw = Vec::new();
        let line1 = b"starting server\n";
        raw.extend_from_slice(&[1, 0, 0, 0]);
        raw.extend_from_slice(&(line1.len() as u32).to_be_bytes());
        raw.extend_from_slice(line1);
        let line2 = b"Error: missing DATABASE_URL\n";
        raw.extend_from_slice(&[2, 0, 0, 0]);
        raw.extend_from_slice(&(line2.len() as u32).to_be_bytes());
        raw.extend_from_slice(line2);

        assert_eq!(
            demux_docker_log_frames(&raw),
            vec![
                "starting server".to_string(),
                "Error: missing DATABASE_URL".to_string(),
            ]
        );
        // Plain TTY fallback
        assert_eq!(
            demux_docker_log_frames(b"plain line 1\nplain line 2\n"),
            vec!["plain line 1".to_string(), "plain line 2".to_string()]
        );
    }

    #[test]
    fn task_value_to_detail_extracts_err_and_exit_code() {
        let payload = serde_json::json!({
            "ID": "task-abc123",
            "ServiceID": "svc-xyz",
            "NodeID": "node-worker-1",
            "DesiredState": "shutdown",
            "Slot": 1,
            "Spec": {
                "ContainerSpec": {
                    "Image": "registry.nomi.build/nomi/backend:latest"
                }
            },
            "Status": {
                "State": "failed",
                "Message": "started",
                "Err": "task: non-zero exit (137)",
                "ContainerStatus": {
                    "ContainerID": "container-deadbeef",
                    "ExitCode": 137
                }
            }
        });

        let detail = task_value_to_detail(&payload);
        assert_eq!(detail.id, "task-abc123");
        assert_eq!(detail.service_id, "svc-xyz");
        assert_eq!(detail.node_id.as_deref(), Some("node-worker-1"));
        assert_eq!(detail.container_id.as_deref(), Some("container-deadbeef"));
        assert_eq!(detail.status, "failed");
        assert_eq!(detail.desired_state, "shutdown");
        assert_eq!(detail.message.as_deref(), Some("started"));
        assert_eq!(detail.error.as_deref(), Some("task: non-zero exit (137)"));
        assert_eq!(detail.exit_code, Some(137));
        assert_eq!(detail.image, "registry.nomi.build/nomi/backend:latest");
        assert_eq!(detail.slot, Some(1));
    }

    #[test]
    fn build_http_health_config_and_bollard_spec_wire_readiness_and_strategy() {
        let hc = HealthcheckSpec {
            path: "/healthz".to_string(),
            port: 8080,
            interval_secs: 5,
            timeout_secs: 3,
            retries: 6,
            start_period_secs: 15,
        };
        let cfg = build_http_health_config(&hc);
        let test = cfg.test.expect("healthcheck test must be set");
        assert_eq!(test[0], "CMD-SHELL");
        assert!(test[1].contains("http://127.0.0.1:8080/healthz"));
        assert!(test[1].contains("/dev/tcp/127.0.0.1/8080"));
        assert!(test[1].contains("GET /healthz HTTP/1.0"));
        assert_eq!(cfg.interval, Some(5_000_000_000));
        assert_eq!(cfg.timeout, Some(3_000_000_000));
        assert_eq!(cfg.retries, Some(6));
        assert_eq!(cfg.start_period, Some(15_000_000_000));

        let spec = ServiceSpec {
            name: "platform-test".to_string(),
            image: "registry.nomi.build/org/app:v1".to_string(),
            replicas: 1,
            env: vec![],
            labels: HashMap::new(),
            mounts: vec![],
            networks: vec![],
            ports: vec![],
            resources: None,
            constraints: vec![],
            network_aliases: HashMap::new(),
            registry_auth: None,
            update_order: Some(DeployOrder::StopFirst),
            healthcheck: Some(hc),
            stop_grace_period_secs: Some(45),
        };
        let bspec = BollardDockerEngine::build_bollard_spec(&spec);
        let cs = bspec.task_template.unwrap().container_spec.unwrap();
        assert_eq!(cs.stop_grace_period, Some(45_000_000_000));
        assert!(cs.health_check.is_some());
        assert_eq!(
            bspec.update_config.unwrap().order,
            Some(ServiceSpecUpdateConfigOrderEnum::STOP_FIRST)
        );
        assert_eq!(
            bspec.rollback_config.unwrap().order,
            Some(ServiceSpecRollbackConfigOrderEnum::STOP_FIRST)
        );
    }

    #[test]
    fn bump_task_history_limit_spec_only_raises_limits_below_minimum() {
        let low = serde_json::json!({
            "Version": { "Index": 42 },
            "Spec": {
                "Name": "default",
                "Orchestration": { "TaskHistoryRetentionLimit": 1 }
            }
        });
        let (ver, updated) = bump_task_history_limit_spec(&low, 3).expect("should raise from 1 to 3");
        assert_eq!(ver, 42);
        assert_eq!(updated["Orchestration"]["TaskHistoryRetentionLimit"], 3);
        assert_eq!(updated["Name"], "default");

        let already_ok = serde_json::json!({
            "Version": { "Index": 43 },
            "Spec": {
                "Name": "default",
                "Orchestration": { "TaskHistoryRetentionLimit": 3 }
            }
        });
        assert!(bump_task_history_limit_spec(&already_ok, 3).is_none());

        let higher = serde_json::json!({
            "Version": { "Index": 44 },
            "Spec": {
                "Name": "default",
                "Orchestration": { "TaskHistoryRetentionLimit": 5 }
            }
        });
        assert!(bump_task_history_limit_spec(&higher, 3).is_none());

        let default_omitted = serde_json::json!({
            "Version": { "Index": 45 },
            "Spec": {
                "Name": "default",
                "Orchestration": {}
            }
        });
        assert!(bump_task_history_limit_spec(&default_omitted, 3).is_none());
    }
}

