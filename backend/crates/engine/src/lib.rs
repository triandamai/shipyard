//! Core Deployment Engine

pub mod static_site;
pub mod error_pages;
pub mod dormancy;
pub mod route_files;
pub mod ssr;
pub mod edge_fn_config;
pub mod edge_fn_detector;
pub mod artifact;
pub mod sandbox_probe;
pub mod build_workspace;
pub mod node_platform;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::artifact::{ArtifactStore, StaticArtifact};

use shipyard_common::error::{AppError, AppResult};
use shipyard_common::types::{LogLevel, MqttPayload};
use shipyard_docker::engine::DockerEngine;
use shipyard_docker::types::{
    DeployOrder, HealthcheckSpec, LogOpts, MountSpec, MountType, PortSpec, RegistryAuthSpec,
    ResourceSpec, ServiceSpec, TaskInfo,
};
use shipyard_db::events;
use shipyard_db::labels;
use shipyard_docker::isolation;
use shipyard_docker::BollardDockerEngine;
use shipyard_git::GitService;
use shipyard_mqtt::publisher::MqttPublisher;
use shipyard_mqtt::topics;
use sqlx::PgPool;
use uuid::Uuid;

// ─── Image source ─────────────────────────────────────────────────────────────

/// Describes where the container image for this deployment comes from.
#[derive(Debug, Clone)]
enum ImageSource {
    /// Pull a pre-built image from a registry.
    Registry { image: String, tag: String },
    /// Clone / pull a git repo then run `docker build`.
    Git {
        repo_url: String,
        branch: String,
        /// Absolute filesystem path where the repo is (or will be) checked out.
        repo_path: String,
    },
    /// Pull a pre-built artifact blob from Shipyard's own internal OCI registry
    /// and deploy it directly, without cloning or building anything.
    ShipyardArtifact {
        namespace_id: Uuid,
        repo: String,
        tag: String,
        /// "docker_image" | "static_bundle" | "edge_function"
        kind: String,
        /// The resolved `artifacts.id` row.
        artifact_id: Uuid,
    },
}

// ─── Step metadata ────────────────────────────────────────────────────────────

const STEPS: [(i32, &str); 8] = [
    (0, "validate_config"),
    (1, "pull_image"),
    (2, "apply_env_vars"),
    (3, "configure_volumes"),
    (4, "configure_networks"),
    (5, "configure_domains"),
    (6, "create_or_update_service"),
    (7, "finalize"),
];

// ─── DeploymentEngine ────────────────────────────────────────────────────────

pub struct DeploymentEngine {
    pub docker: Arc<dyn DockerEngine>,
    /// The local engine, unchanged when `docker` is swapped for a dedicated
    /// node's; fallback for per-service resolution.
    base_docker: Arc<dyn DockerEngine>,
    pub db: PgPool,
    pub mqtt: Arc<MqttPublisher>,
    pub label_prefix: String,
    pub traefik_network: String,
    pub secret_key: String,
    /// Use a socat bridge-mode proxy container for port publishing instead of
    /// Swarm's native EndpointSpec. Set to true on macOS Docker Desktop;
    /// false on Linux where Swarm host-mode ports bind directly.
    pub port_proxy: bool,
    /// Absolute path to the data directory (e.g. /opt/shipyard/data).
    /// Static site files are stored at `{data_dir}/static/<service_id>/`.
    pub data_dir: String,
    /// How many past deploy versions to keep per static site.
    pub static_retention: usize,
    /// Optional pusher for recording built artifacts in the Shipyard registry.
    /// If None, artifact recording is skipped (no-op) without failing the build.
    pub registry: Option<shipyard_registry::push::ArtifactPusher>,
    /// Public hostname of the internal OCI registry (e.g. "registry.shipyard.local").
    /// When non-empty, git-built Docker images are tagged and pushed to this registry
    /// after a successful `docker build`, making them available for cross-node pulls.
    /// When empty, only a metadata record is written (legacy behaviour).
    pub registry_hostname: String,
}

impl Clone for DeploymentEngine {
    fn clone(&self) -> Self {
        Self {
            docker: Arc::clone(&self.docker),
            base_docker: Arc::clone(&self.base_docker),
            db: self.db.clone(),
            mqtt: Arc::clone(&self.mqtt),
            label_prefix: self.label_prefix.clone(),
            traefik_network: self.traefik_network.clone(),
            secret_key: self.secret_key.clone(),
            port_proxy: self.port_proxy,
            data_dir: self.data_dir.clone(),
            static_retention: self.static_retention,
            registry: self.registry.clone(),
            registry_hostname: self.registry_hostname.clone(),
        }
    }
}

/// Returns the DockerEngine for a service: its dedicated node's when it has
/// an active one with full TLS material, else `base`. See the method of the
/// same purpose on [`DeploymentEngine`].
pub async fn docker_for_service(
    db: &PgPool,
    base: Arc<dyn DockerEngine>,
    service_id: Uuid,
) -> Arc<dyn DockerEngine> {
    #[allow(clippy::type_complexity)]
    let row = sqlx::query_as::<_, (String, String, Option<String>, Option<String>, Option<String>)>(
        r#"
        SELECT COALESCE(cn.ip_address, cn.public_ip, ''), cn.status::text,
               cn.tls_ca_cert, cn.tls_client_cert, cn.tls_client_key
        FROM service_node_assignments sna
        JOIN compute_nodes cn ON cn.id = sna.node_id
        WHERE sna.service_id = $1
        "#,
    )
    .bind(service_id)
    .fetch_optional(db)
    .await;

    match row {
        Ok(Some((ip, status, ca, cert, key))) if status == "active" && !ip.is_empty() => {
            let (ca, cert, key) = match (ca, cert, key) {
                (Some(ca), Some(cert), Some(key)) if !ca.is_empty() && !cert.is_empty() && !key.is_empty() => {
                    (ca, cert, key)
                }
                _ => {
                    tracing::warn!(service_id = %service_id, node_ip = %ip, "active node missing TLS material — refusing plaintext fallback, using local docker");
                    return Arc::clone(&base);
                }
            };
            let addr = format!("tcp://{}:2376", ip);
            match BollardDockerEngine::with_tls(&addr, &ca, &cert, &key) {
                Ok(engine) => {
                    tracing::debug!(service_id = %service_id, node_ip = %ip, "routing deploy to dedicated node");
                    Arc::new(engine) as Arc<dyn DockerEngine>
                }
                Err(e) => {
                    tracing::warn!(service_id = %service_id, "failed to connect to node {}: {}, falling back to local", ip, e);
                    Arc::clone(&base)
                }
            }
        }
        Ok(Some((_, status, ..))) => {
            tracing::debug!(service_id = %service_id, node_status = %status, "node not active, using local docker");
            Arc::clone(&base)
        }
        Ok(None) => Arc::clone(&base),
        Err(e) => {
            tracing::warn!(service_id = %service_id, "node assignment lookup failed: {}, using local docker", e);
            Arc::clone(&base)
        }
    }
}

impl DeploymentEngine {
    pub fn new(
        docker: Arc<dyn DockerEngine>,
        db: PgPool,
        mqtt: Arc<MqttPublisher>,
        label_prefix: String,
        traefik_network: String,
        secret_key: String,
        port_proxy: bool,
        data_dir: String,
        static_retention: usize,
    ) -> Self {
        Self {
            base_docker: Arc::clone(&docker),
            docker,
            db,
            mqtt,
            label_prefix,
            traefik_network,
            secret_key,
            port_proxy,
            data_dir,
            static_retention,
            registry: None,
            registry_hostname: String::new(),
        }
    }

    /// Attach a registry pusher so builds record artifacts automatically.
    pub fn with_registry(mut self, pusher: shipyard_registry::push::ArtifactPusher) -> Self {
        self.registry = Some(pusher);
        self
    }

    /// Set the internal registry hostname so git-built Docker images are pushed
    /// to the Shipyard OCI registry after a successful `docker build`.
    pub fn with_registry_hostname(mut self, hostname: impl Into<String>) -> Self {
        self.registry_hostname = hostname.into();
        self
    }

    /// Returns the DockerEngine that should be used for a given service.
    /// Dedicated tenant nodes are reached over mTLS on port 2376 — an `active`
    /// node missing any of its TLS material falls back to the local docker
    /// engine (safe/inert: the org's node just stops being used until
    /// re-provisioned) rather than ever falling back to a plaintext connection.
    async fn resolve_docker_for_service(
        &self,
        service_id: Uuid,
    ) -> Arc<dyn DockerEngine> {
        docker_for_service(&self.db, Arc::clone(&self.docker), service_id).await
    }

    /// Entry point. Caller pre-inserts the deployment row and passes the ID so
    /// the API can return it immediately without a race-condition sleep/retry.
    pub async fn deploy(
        &self,
        deployment_id: Uuid,
        service_id: Uuid,
        triggered_by: &str,
        source_ref: &str,
    ) -> AppResult<Uuid> {
        // ── Look up the service and its project/org ──────────────────────────
        let row = sqlx::query_as::<_, (Uuid, Uuid, String, String, i32, String)>(
            "SELECT s.id, p.org_id, s.project_id::text, p.id::text, s.replicas, s.type::text
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE s.id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (_, org_id, project_id_str, _, _, svc_type) = row
            .ok_or_else(|| AppError::NotFound(format!("Service '{service_id}' not found")))?;

        let project_id: Uuid = project_id_str
            .parse()
            .map_err(|_| AppError::Internal("Invalid project_id UUID".to_string()))?;

        // ── Resolve target Docker engine ──────────────────────────────────────
        let resolved_docker = self.resolve_docker_for_service(service_id).await;
        let engine = Self { docker: resolved_docker, ..self.clone() };

        engine.execute_deployment(
            org_id, project_id, service_id, deployment_id,
            triggered_by, source_ref, &svc_type,
        )
        .await?;
        Ok(deployment_id)
    }

    /// Rollback to a specific image reference (previously recorded in `deployed_image`).
    /// Skips validate+acquire steps and uses `image_ref` directly.
    pub async fn rollback(
        &self,
        deployment_id: Uuid,
        service_id: Uuid,
        triggered_by: &str,
        image_ref: &str,
    ) -> AppResult<Uuid> {
        let row = sqlx::query_as::<_, (Uuid, Uuid, String, String, i32, String)>(
            "SELECT s.id, p.org_id, s.project_id::text, p.id::text, s.replicas, s.type::text
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE s.id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (_, org_id, project_id_str, _, _, _) = row
            .ok_or_else(|| AppError::NotFound(format!("Service '{service_id}' not found")))?;

        let project_id: Uuid = project_id_str
            .parse()
            .map_err(|_| AppError::Internal("Invalid project_id UUID".to_string()))?;

        // ── Resolve target Docker engine ──────────────────────────────────────
        let resolved_docker = self.resolve_docker_for_service(service_id).await;
        let engine = Self { docker: resolved_docker, ..self.clone() };

        engine.execute_rollback(org_id, project_id, service_id, deployment_id, triggered_by, image_ref)
            .await?;
        Ok(deployment_id)
    }

    async fn execute_rollback(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        triggered_by: &str,
        image_ref: &str,
    ) -> AppResult<()> {
        let status_topic = topics::deployment_status(org_id, project_id, service_id, deployment_id);
        let _ = self.mqtt.publish_status(
            &status_topic,
            &MqttPayload::new("deployment.started")
                .with_message(LogLevel::Info, "Rollback started")
                .with_meta(serde_json::json!({
                    "deployment_id": deployment_id,
                    "service_id": service_id,
                    "triggered_by": triggered_by,
                    "image_ref": image_ref,
                })),
        ).await;
        events::emit(
            &self.db,
            events::Scope::service(org_id, project_id, service_id),
            "deployment.started",
            serde_json::json!({
                "deployment_id": deployment_id,
                "triggered_by": triggered_by,
                "rollback_to": image_ref,
            }),
        )
        .await;

        // Pre-insert steps — steps 0+1 are immediately marked skipped.
        for (order_index, name) in &STEPS {
            sqlx::query(
                "INSERT INTO deployment_steps (id, deployment_id, name, status, order_index, started_at)
                 VALUES ($1, $2, $3, 'pending', $4, NULL)",
            )
            .bind(Uuid::now_v7())
            .bind(deployment_id)
            .bind(name)
            .bind(order_index)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        // Skip step 0 (validate) and step 1 (pull_image) — mark them skipped.
        for idx in [0i32, 1i32] {
            sqlx::query(
                "UPDATE deployment_steps
                 SET status = 'skipped', started_at = NOW(), finished_at = NOW()
                 WHERE deployment_id = $1 AND order_index = $2",
            )
            .bind(deployment_id)
            .bind(idx)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        let msg = format!("Rolling back to pinned image: {image_ref}");
        self.insert_log(deployment_id, None, "info", &msg).await;

        // Record the image being rolled back to.
        let _ = sqlx::query("UPDATE deployments SET deployed_image = $1 WHERE id = $2")
            .bind(image_ref)
            .bind(deployment_id)
            .execute(&self.db)
            .await;

        // Steps 2–7: identical to a normal deployment.
        let result = self.run_steps_from_image(
            org_id, project_id, service_id, deployment_id, image_ref,
        ).await;

        let (final_status, log_level, log_msg) = match &result {
            Ok(_) => ("success", "info", "Rollback completed successfully"),
            Err(e) => {
                tracing::error!("Rollback {deployment_id} failed: {e}");
                ("failed", "error", "Rollback failed")
            }
        };

        let _ = sqlx::query(
            "UPDATE deployments SET status = $1::deployment_status, finished_at = NOW() WHERE id = $2",
        )
        .bind(final_status)
        .bind(deployment_id)
        .execute(&self.db)
        .await;

        if result.is_ok() {
            crate::dormancy::wake_after_deploy(&self.db, Arc::clone(&self.base_docker), &self.label_prefix, project_id).await;
        }

        let _ = self.mqtt.publish_status(
            &status_topic,
            &MqttPayload::new(format!("deployment.{final_status}"))
                .with_message(
                    if log_level == "info" { LogLevel::Info } else { LogLevel::Error },
                    log_msg,
                )
                .with_meta(serde_json::json!({ "deployment_id": deployment_id, "status": final_status })),
        ).await;
        self.emit_deployment_finished(
            org_id, project_id, service_id, deployment_id, result.as_ref().err().map(|e| e.to_string()),
        )
        .await;

        result?;
        Ok(())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Static site deploy pipeline
    // ─────────────────────────────────────────────────────────────────────────

    const STATIC_GIT_STEPS: [(i32, &'static str); 7] = [
        (0, "clone_or_pull"),
        (1, "build_site"),
        (2, "parse_shipyard_config"),
        (3, "publish_files"),
        (4, "go_live"),
        (5, "write_nginx_conf"),
        (6, "finalize"),
    ];

    async fn run_static_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        _triggered_by: &str,
        source_ref: &str,
    ) -> AppResult<()> {
        // source_ref == "upload" means the artifact path is in deployment metadata;
        // a site whose config source is 'artifact' deploys the newest static_bundle
        // pushed to its bound registry repo:tag; anything else is git-based.
        if source_ref == "upload" {
            return self.run_static_upload_steps(org_id, project_id, service_id, deployment_id).await;
        }

        let config_source: Option<String> = sqlx::query_scalar(
            "SELECT source FROM static_site_configs WHERE service_id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        if config_source.as_deref() != Some("artifact") {
            return self.run_static_git_steps(org_id, project_id, service_id, deployment_id, source_ref).await;
        }

        let (artifact_id, manifest_digest) = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT a.id, a.manifest_digest
             FROM service_artifact_sources sas
             JOIN artifacts a ON a.namespace_id = sas.namespace_id
                             AND a.repo = sas.repo
                             AND a.tag  = sas.tag
                             AND a.kind = 'static_bundle'
             WHERE sas.service_id = $1
             ORDER BY a.pushed_at DESC
             LIMIT 1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?
        .ok_or_else(|| AppError::BadRequest(
            "No static_bundle artifact found for this site's registry source. \
             Push a bundle to the bound repo:tag first.".into(),
        ))?;

        let artifact_ref = format!("__ARTIFACT_STATIC__:{artifact_id}:{manifest_digest}");
        self.run_static_from_artifact_steps(org_id, project_id, service_id, deployment_id, &artifact_ref).await
    }

    /// Upload pipeline: archive already on disk, just extract → publish → nginx.
    async fn run_static_upload_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
    ) -> AppResult<()> {
        let store = StaticArtifact::new(&self.data_dir);

        // Paths that are not artifact concerns (nginx config, extract staging, upload store).
        let sites_base  = format!("{}/static", self.data_dir);
        let extract_dir = format!("{sites_base}/{service_id}/extracts/{deployment_id}");
        let conf_dir    = format!("{sites_base}/conf.d");
        let artifact    = format!("{sites_base}/uploads/{service_id}/{deployment_id}.zip");

        // Artifact paths — derived from the store.
        let version_dir = store.version_path(service_id, deployment_id);
        let public_dir  = store.make_version_dir(service_id, deployment_id)?;

        // Ensure the nginx container exists and is running before we write configs or serve files.
        self.ensure_static_nginx(&sites_base).await?;

        // Step 0: extract_archive
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 0).await?;
        let r = self.static_step_extract(&artifact, &extract_dir, deployment_id, step_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 1: parse shipyard.json + resolve serve root + validate.
        // Resolve happens here so that a zip containing `dist/ shipyard.json` is
        // automatically unwrapped: the resolved root will be `extract_dir/dist`
        // rather than `extract_dir` itself.
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 1).await?;
        let deploy_config_result = tokio::task::spawn_blocking({
            let d = extract_dir.clone();
            move || {
                let config = crate::static_site::parse_shipyard_config(std::path::Path::new(&d))?;
                let root = crate::static_site::resolve_upload_root(
                    std::path::Path::new(&d),
                    &config,
                );
                crate::static_site::validate_static_output(&root)?;
                Ok((config, root.to_string_lossy().into_owned()))
            }
        }).await.map_err(|e| AppError::Internal(format!("spawn_blocking: {e}")))?;
        let (deploy_config, upload_root) = match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, deploy_config_result).await? {
            Some(c) => c,
            None => return Err(AppError::Internal("parse_shipyard_config returned nothing".into())),
        };

        // Step 2: publish_files — copy from the resolved root into the version's public/ dir.
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 2).await?;
        let r = self.static_step_publish(
            &upload_root,
            &public_dir.to_string_lossy(),
            deployment_id, step_id,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Push static_bundle artifact to registry (best-effort, non-fatal).
        if let Some(pusher) = &self.registry {
            match tokio::fs::read(&artifact).await {
                Ok(bytes) => {
                    let zip_bytes = bytes::Bytes::from(bytes);
                    let metadata = serde_json::json!({ "source": "upload" });
                    let repo = self.service_slug_or_id(service_id).await;
                    match pusher.push_static_bundle(
                        org_id, project_id,
                        &repo, &deployment_id.to_string(),
                        zip_bytes, metadata,
                    ).await {
                        Ok(digest) => {
                            self.insert_log(deployment_id, None, "info", &format!("Pushed static bundle to registry: {digest}")).await;
                        }
                        Err(e) => {
                            tracing::warn!(deployment_id = %deployment_id, "registry push failed (non-fatal): {e}");
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(deployment_id = %deployment_id, "registry push failed (non-fatal): {e}");
                }
            }
        }

        // Clean up extract dir — files have been published.
        let _ = tokio::fs::remove_dir_all(&extract_dir).await;

        // Step 3: go_live — swap `current` symlink to the new version dir.
        // Must happen BEFORE write_nginx_conf so `current/public` exists when nginx reloads.
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 3).await?;
        let r = self.static_step_go_live(&store, service_id, &version_dir, deployment_id, step_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 4: write_nginx_conf — `current/public` now exists (go_live just ran).
        let current_public = store.current_path(service_id).join("public");
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 4).await?;
        let r = self.static_step_write_nginx_conf(
            service_id,
            &current_public.to_string_lossy(),
            &sites_base, &conf_dir, &deploy_config, deployment_id, step_id,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 5: finalize
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 5).await?;
        let r = self.static_step_finalize(service_id, &deploy_config, deployment_id, step_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Clean up the artifact zip after successful deploy.
        let _ = tokio::fs::remove_file(&artifact).await;

        Ok(())
    }

    /// Git pipeline: clone/pull → build → publish → nginx.
    async fn run_static_git_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        source_ref: &str,
    ) -> AppResult<()> {
        // Insert steps — upload path pre-inserts them; git path does it here.
        for (order_index, name) in &Self::STATIC_GIT_STEPS {
            sqlx::query(
                "INSERT INTO deployment_steps
                    (id, deployment_id, name, status, order_index, started_at)
                 VALUES ($1, $2, $3, 'pending', $4, NULL)
                 ON CONFLICT DO NOTHING",
            )
            .bind(Uuid::now_v7())
            .bind(deployment_id)
            .bind(name)
            .bind(order_index)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        // Load static config for this service (stored defaults)
        let cfg = sqlx::query_as::<_, (String, String, String, String, String, String)>(
            "SELECT source, build_command, output_dir, node_version, install_command, framework
             FROM static_site_configs WHERE service_id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (_, stored_build_cmd, stored_output_dir, stored_node_ver, stored_install_cmd, stored_framework) =
            cfg.unwrap_or_else(|| (
                "git".into(), "bun run build".into(), "dist".into(),
                "1".into(), "bun install".into(), "custom".into(),
            ));

        let store = StaticArtifact::new(&self.data_dir);

        // Paths that are not artifact concerns (nginx config).
        let sites_base = format!("{}/static", self.data_dir);
        let conf_dir   = format!("{sites_base}/conf.d");

        // Ephemeral per-deployment checkout (`<data_dir>/builds/<deployment_id>`).
        // Removed once the build output is published, or by `Drop` on any
        // error / early return — no permanent clone is kept on disk.
        let workspace = crate::build_workspace::BuildWorkspace::prepare(&self.data_dir, deployment_id)
            .await
            .map_err(|e| AppError::Internal(format!("prepare build workspace: {e}")))?;
        let repo_path = workspace.path_string();

        // Artifact paths — derived from the store.
        let version_dir = store.version_path(service_id, deployment_id);
        let public_dir  = store.make_version_dir(service_id, deployment_id)?;

        // Ensure the nginx container exists and is running before we write configs or serve files.
        self.ensure_static_nginx(&sites_base).await?;

        // Load git config from service row
        let git_row = sqlx::query_as::<_, (Option<String>, String, String)>(
            "SELECT git_repo_url, git_branch, directory_path FROM services WHERE id = $1",
        )
        .bind(service_id)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (git_repo_url, git_branch, _) = git_row;
        let repo_url = git_repo_url.filter(|u| !u.is_empty()).ok_or_else(|| {
            AppError::BadRequest("Static site has no git_repo_url configured".into())
        })?;

        // Step 0: clone_or_pull
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 0).await?;
        let target_ref = if source_ref.is_empty() || source_ref == "manual" || source_ref == "webhook" {
            &git_branch
        } else {
            source_ref
        };
        let r = self.step_clone_or_pull(
            org_id, project_id, service_id, deployment_id, step_id,
            &repo_url, &git_branch, target_ref, &repo_path,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;
        // Same version as a docker build of this commit: the short sha.
        let version = self
            .git_head_commit(&repo_path)
            .await
            .ok()
            .map(|c| c.sha[..7.min(c.sha.len())].to_string());

        // Determine build config — priority: shipyard.json > auto-detect > stored DB config.
        let (build_command, output_dir, node_version, install_command, image) = {
            let p = repo_path.clone();
            let (shipyard_cfg, detected) = tokio::task::spawn_blocking(move || {
                let dir = std::path::Path::new(&p);
                let cfg = crate::static_site::parse_shipyard_config(dir)?;
                let detected = if cfg.build.is_none() {
                    crate::static_site::detect_build_config(dir)
                } else {
                    None
                };
                Ok::<_, shipyard_common::error::AppError>((cfg, detected))
            }).await.map_err(|e| AppError::Internal(format!("spawn_blocking: {e}")))??;

            if let Some(ov) = &shipyard_cfg.build {
                self.insert_log(deployment_id, None, "info",
                    "Found shipyard.json — using its build overrides").await;
                let cmd = ov.command.as_deref().unwrap_or(&stored_build_cmd).to_string();
                let out = ov.output.as_deref().unwrap_or(&stored_output_dir).to_string();
                let nv  = ov.node_version.as_deref().unwrap_or(&stored_node_ver).to_string();
                let ic  = ov.install_command.as_deref().unwrap_or(&stored_install_cmd).to_string();
                let img = ov.image.clone().unwrap_or_else(|| {
                    let dir = std::path::Path::new(&repo_path);
                    if let Some(det) = crate::static_site::detect_build_config(dir) {
                        match det.framework {
                            "hugo" => "ghcr.io/gohugoio/hugo:latest".to_string(),
                            "jekyll" => "jekyll/builder:latest".to_string(),
                            _ => "oven/bun:1-alpine".to_string(),
                        }
                    } else {
                        "oven/bun:1-alpine".to_string()
                    }
                });
                (cmd, out, nv, ic, img)
            } else if let Some(det) = detected {
                self.insert_log(deployment_id, None, "info",
                    &format!("Auto-detected framework: {} — using defaults (build: '{}', output: '{}')",
                        det.framework, det.build_command, det.output_dir)).await;
                
                let icon_name = match det.framework {
                    "sveltekit" => Some("sveltekit"),
                    "nextjs" => Some("nextjs"),
                    "nuxt" => Some("nuxtjs"),
                    "astro" => Some("astro"),
                    "vite" => Some("vite"),
                    "vue" => Some("vue"),
                    "react" => Some("react"),
                    "angular" => Some("angular"),
                    "solid" => Some("solid"),
                    _ => None,
                };
                if let Some(ic) = icon_name {
                    sqlx::query("UPDATE services SET icon = $1 WHERE id = $2")
                        .bind(ic)
                        .bind(service_id)
                        .execute(&self.db)
                        .await
                        .ok();
                }

                let img = match det.framework {
                    "hugo" => "ghcr.io/gohugoio/hugo:latest",
                    "jekyll" => "jekyll/builder:latest",
                    _ => "oven/bun:1-alpine",
                }.to_string();
                (det.build_command.to_string(), det.output_dir.to_string(),
                 det.node_version.to_string(), det.install_command.to_string(), img)
            } else {
                self.insert_log(deployment_id, None, "info",
                    "No shipyard.json or recognised framework — using stored build config").await;
                let img = match stored_framework.as_str() {
                    "hugo" => "ghcr.io/gohugoio/hugo:latest",
                    "jekyll" => "jekyll/builder:latest",
                    _ => "oven/bun:1-alpine",
                }.to_string();
                (stored_build_cmd, stored_output_dir, stored_node_ver, stored_install_cmd, img)
            }
        };

        // Step 1: build_site — spawn ephemeral Docker container
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 1).await?;
        let built_output_path = {
            let build_result = self.static_step_build(
                &repo_path, &output_dir, &install_command, &build_command,
                &node_version, &image, deployment_id, step_id, org_id, project_id, service_id,
            ).await;
            // Validate the output is a static site (not SSR/server)
            let validated = build_result.and_then(|p| {
                crate::static_site::validate_static_output(std::path::Path::new(&p))
                    .map(|_| p)
            });
            match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, validated).await? {
                Some(p) => p,
                None => return Err(AppError::Internal("build_site returned nothing".into())),
            }
        };

        // Push static_bundle artifact to registry (best-effort, non-fatal).
        if let Some(pusher) = &self.registry {
            let zip_tmp = format!("{}/registry/tmp/{}.zip", self.data_dir, deployment_id);
            let zip_path = std::path::PathBuf::from(&zip_tmp);
            if let Some(parent) = zip_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let zip_result: AppResult<bytes::Bytes> = tokio::task::spawn_blocking({
                let src = built_output_path.clone();
                let dst = zip_path.clone();
                move || {
                    crate::static_site::zip_directory(std::path::Path::new(&src), &dst)?;
                    let bytes = std::fs::read(&dst)
                        .map_err(|e| AppError::Internal(format!("read zip: {e}")))?;
                    Ok(bytes::Bytes::from(bytes))
                }
            }).await.map_err(|e| AppError::Internal(format!("spawn_blocking zip: {e}"))).and_then(|r| r);

            match zip_result {
                Ok(zip_bytes) => {
                    let _ = tokio::fs::remove_file(&zip_path).await;
                    let tag = if source_ref.is_empty() || source_ref == "manual" || source_ref == "webhook" {
                        deployment_id.to_string()
                    } else {
                        source_ref.to_string()
                    };
                    let metadata = serde_json::json!({
                        "build_command": build_command,
                        "output_dir":    output_dir,
                    });
                    let repo = self.service_slug_or_id(service_id).await;
                    match pusher.push_static_bundle(
                        org_id, project_id,
                        &repo, &tag,
                        zip_bytes, metadata,
                    ).await {
                        Ok(digest) => {
                            let msg = format!("Pushed static bundle to registry: {digest}");
                            self.insert_log(deployment_id, None, "info", &msg).await;
                        }
                        Err(e) => {
                            tracing::warn!(deployment_id = %deployment_id, "registry push failed (non-fatal): {e}");
                        }
                    }
                }
                Err(e) => {
                    let _ = tokio::fs::remove_file(&zip_path).await;
                    tracing::warn!(deployment_id = %deployment_id, "zip for registry push failed (non-fatal): {e}");
                }
            }
        }

        // Step 2: parse shipyard.json from repo root for runtime config (spa, headers, etc.)
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 2).await?;
        let deploy_config_result = tokio::task::spawn_blocking({
            let d = repo_path.clone();
            move || crate::static_site::parse_shipyard_config(std::path::Path::new(&d))
        }).await.map_err(|e| AppError::Internal(format!("spawn_blocking: {e}")))?;
        let deploy_config = match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, deploy_config_result).await? {
            Some(c) => c,
            None => return Err(AppError::Internal("parse_shipyard_config returned nothing".into())),
        };

        // Step 3: publish_files — copy build output into the version's public/ dir.
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 3).await?;
        let r = self.static_step_publish(
            &built_output_path,
            &public_dir.to_string_lossy(),
            deployment_id, step_id,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Build output now lives in public_dir — remove the whole checkout
        // (source, node_modules, build output) so no clone stays on disk.
        if let Err(e) = workspace.cleanup().await {
            tracing::warn!(%deployment_id, path = %repo_path, "failed to remove build workspace: {e}");
        } else {
            self.insert_log(deployment_id, None, "info", "Removed build workspace (cloned source)").await;
        }

        // Step 4: go_live — swap `current` symlink (must run before write_nginx_conf so
        // `current/public` exists when nginx reloads, avoiding a transient 404 window).
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 4).await?;
        let r = self.static_step_go_live(&store, service_id, &version_dir, deployment_id, step_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 5: write_nginx_conf — `current/public` now exists (go_live just ran).
        let current_public = store.current_path(service_id).join("public");
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 5).await?;
        let r = self.static_step_write_nginx_conf(
            service_id,
            &current_public.to_string_lossy(),
            &sites_base, &conf_dir, &deploy_config, deployment_id, step_id,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 6: finalize
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 6).await?;
        let r = self.static_step_finalize(service_id, &deploy_config, deployment_id, step_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;
        self.record_version(service_id, version).await;

        Ok(())
    }

    // ── Static step helpers ───────────────────────────────────────────────────

    async fn static_step_extract(
        &self,
        artifact: &str,
        extract_dir: &str,
        deployment_id: Uuid,
        step_id: Uuid,
    ) -> AppResult<()> {
        let artifact = artifact.to_string();
        let extract_dir = extract_dir.to_string();
        let msg = format!("Extracting archive to {extract_dir}");
        self.insert_log(deployment_id, Some(step_id), "info", &msg).await;

        tokio::task::spawn_blocking(move || {
            crate::static_site::extract_zip(
                std::path::Path::new(&artifact),
                std::path::Path::new(&extract_dir),
            )
        })
        .await
        .map_err(|e| AppError::Internal(format!("spawn_blocking panicked: {e}")))??;

        self.insert_log(deployment_id, Some(step_id), "info", "Archive extracted successfully").await;
        Ok(())
    }

    async fn static_step_publish(
        &self,
        src: &str,
        dst: &str,
        deployment_id: Uuid,
        step_id: Uuid,
    ) -> AppResult<()> {
        let src = src.to_string();
        let dst = dst.to_string();
        let msg = format!("Publishing files to {dst}");
        self.insert_log(deployment_id, Some(step_id), "info", &msg).await;

        let bytes = tokio::task::spawn_blocking(move || {
            crate::static_site::copy_dir_all(
                std::path::Path::new(&src),
                std::path::Path::new(&dst),
            )
        })
        .await
        .map_err(|e| AppError::Internal(format!("spawn_blocking panicked: {e}")))??;

        self.insert_log(
            deployment_id, Some(step_id), "info",
            &format!("Published {} bytes", bytes),
        ).await;
        Ok(())
    }

    /// Ensures the `shipyard-nginx-static` container exists and is running.
    ///
    /// First call (fresh install): pulls nginx:alpine and creates the container with
    /// the data dir bind-mounted at the same host path so nginx conf `root` directives
    /// match without translation.
    ///
    /// Subsequent calls: if the container exists and is running this is a no-op;
    /// if it's stopped it is started again.


    async fn ensure_static_nginx(&self, sites_base: &str) -> AppResult<()> {
        const CONTAINER: &str = "shipyard-nginx-static";

        // Ensure conf.d dir exists so the bind mount succeeds even before first deploy.
        let conf_dir = format!("{sites_base}/conf.d");
        tokio::fs::create_dir_all(&conf_dir).await
            .map_err(|e| AppError::Internal(format!("Cannot create conf.d dir: {e}")))?;

        // Ensure logs base dir exists and is writable by containerized nginx processes.
        let logs_base_dir = format!("{sites_base}/logs");
        tokio::fs::create_dir_all(&logs_base_dir).await
            .map_err(|e| AppError::Internal(format!("Cannot create logs base dir: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(metadata) = std::fs::metadata(&logs_base_dir) {
                let mut perms = metadata.permissions();
                perms.set_mode(0o777);
                let _ = std::fs::set_permissions(&logs_base_dir, perms);
            }
        }

        // Write the custom error page and default server conf.
        // Always overwrite so the latest design is used after upgrades.
        let errors_dir = format!("{sites_base}/_errors");
        tokio::fs::create_dir_all(&errors_dir).await.ok();
        crate::error_pages::write_all(sites_base).await;
        tokio::fs::write(
            format!("{conf_dir}/_default.conf"),
            crate::static_site::render_default_nginx_conf(sites_base).as_bytes(),
        ).await.ok();

        // Check if container exists: `docker inspect --format {{.State.Running}} <name>`
        let inspect = tokio::process::Command::new("docker")
            .args(["inspect", "--format", "{{.State.Running}}", CONTAINER])
            .output().await;

        match inspect {
            Ok(o) if o.status.success() => {
                let running = String::from_utf8_lossy(&o.stdout).trim() == "true";
                if !running {
                    // Container exists but is stopped — start it.
                    let start = tokio::process::Command::new("docker")
                        .args(["start", CONTAINER])
                        .output().await
                        .map_err(|e| AppError::Internal(format!("docker start nginx: {e}")))?;
                    if !start.status.success() {
                        let err = String::from_utf8_lossy(&start.stderr);
                        return Err(AppError::Internal(format!("docker start nginx failed: {err}")));
                    }
                }
                Ok(())
            }
            _ => {
                // Container does not exist — create and start it.
                // We mount the entire sites_base at the same path inside the container so that
                // nginx `root` directives written by the engine (host paths) work as-is.
                // conf.d is also mounted to the nginx default include path.
                let traefik_network_label = format!("traefik.docker.network={}", self.traefik_network);
                let status = tokio::process::Command::new("docker")
                    .args([
                        "run", "-d",
                        "--name",    CONTAINER,
                        "--restart", "unless-stopped",
                        "--network", &self.traefik_network,
                        // Sites bind: host path → same path in container (no path translation needed)
                        "-v", &format!("{sites_base}:{sites_base}:ro"),
                        // conf.d bind: nginx reads *.conf from /etc/nginx/conf.d by default
                        "-v", &format!("{conf_dir}:/etc/nginx/conf.d:ro"),
                        // Logs bind: host logs folder mounted read-write
                        "-v", &format!("{logs_base_dir}:/var/log/nginx/shipyard:rw"),
                        // Traefik Docker-provider labels: catch-all for all unmatched domains.
                        // Priority 1 ensures explicit app routes always win.
                        "--label", "traefik.enable=true",
                        "--label", &traefik_network_label,
                        "--label", "traefik.http.routers.static-sites-http.rule=HostRegexp(`.+`)",
                        "--label", "traefik.http.routers.static-sites-http.priority=1",
                        "--label", "traefik.http.routers.static-sites-http.entrypoints=web",
                        "--label", "traefik.http.routers.static-sites-http.service=static-sites",
                        "--label", "traefik.http.routers.static-sites-https.rule=HostRegexp(`.+`)",
                        "--label", "traefik.http.routers.static-sites-https.priority=1",
                        "--label", "traefik.http.routers.static-sites-https.entrypoints=websecure",
                        "--label", "traefik.http.routers.static-sites-https.tls=true",
                        "--label", "traefik.http.routers.static-sites-https.service=static-sites",
                        "--label", "traefik.http.routers.static-sites-https.middlewares=shipyard-error-pages@file",
                        "--label", "traefik.http.services.static-sites.loadbalancer.server.port=80",
                        "nginx:alpine",
                    ])
                    .status().await
                    .map_err(|e| AppError::Internal(format!("docker run nginx: {e}")))?;

                if !status.success() {
                    return Err(AppError::Internal(
                        "Failed to create shipyard-nginx-static container".to_string(),
                    ));
                }
                Ok(())
            }
        }
    }

    async fn static_step_write_nginx_conf(
        &self,
        service_id: Uuid,
        serve_root: &str,
        sites_base: &str,
        conf_dir: &str,
        deploy_config: &crate::static_site::DeployConfig,
        deployment_id: Uuid,
        step_id: Uuid,
    ) -> AppResult<()> {
        let (project_slug, slug): (String, String) = sqlx::query_as(
            "SELECT p.slug, s.slug FROM services s JOIN projects p ON p.id = s.project_id WHERE s.id = $1",
        )
        .bind(service_id)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let domains: Vec<String> = sqlx::query_scalar::<_, String>(
            "SELECT hostname FROM domains WHERE service_id = $1 ORDER BY created_at ASC",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let conf_name = format!("{}.conf", route_files::route_file_stem(&project_slug, &slug, service_id));
        let conf_path = format!("{conf_dir}/{conf_name}");

        if domains.is_empty() {
            // No domains assigned yet — remove any stale conf so the app is not served
            // on a wildcard. The default_server block returns 404 for unrecognised hosts.
            if let Err(e) = tokio::fs::remove_file(&conf_path).await {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("Could not remove stale nginx conf {conf_path}: {e}");
                }
            }
            self.insert_log(
                deployment_id, Some(step_id), "info",
                "No domains assigned — nginx conf skipped; site is not publicly accessible yet",
            ).await;
        } else {

            let conf = crate::static_site::render_nginx_site_conf(
                &service_id.to_string(),
                &domains,
                serve_root,
                sites_base,
                deploy_config,
            );

            tokio::fs::create_dir_all(conf_dir).await
                .map_err(|e| AppError::Internal(format!("Cannot create conf.d dir: {e}")))?;

            tokio::fs::write(&conf_path, &conf).await
                .map_err(|e| AppError::Internal(format!("Cannot write nginx conf: {e}")))?;

            self.insert_log(
                deployment_id, Some(step_id), "info",
                &format!("Wrote nginx config to {conf_path} ({} domain(s))", domains.len()),
            ).await;
        }

        // Drop files left under earlier slugs (service or project was moved).
        let keep = (!domains.is_empty()).then_some(conf_name.as_str());
        if let Err(e) = route_files::remove_route_files(std::path::Path::new(conf_dir), service_id, "conf", keep).await {
            tracing::warn!(%service_id, "Could not remove old nginx confs: {e}");
        }

        // Reload nginx inside the managed container so the new server block takes effect.
        // Falls back gracefully if Docker isn't available in the current environment.
        let reload = tokio::process::Command::new("docker")
            .args(["exec", "shipyard-nginx-static", "nginx", "-s", "reload"])
            .output().await;
        match reload {
            Ok(o) if o.status.success() => {
                self.insert_log(deployment_id, Some(step_id), "info", "nginx reloaded").await;
            }
            Ok(o) => {
                let stderr = String::from_utf8_lossy(&o.stderr);
                self.insert_log(
                    deployment_id, Some(step_id), "warn",
                    &format!("nginx reload returned non-zero (config written, may need manual reload): {stderr}"),
                ).await;
            }
            Err(e) => {
                self.insert_log(
                    deployment_id, Some(step_id), "warn",
                    &format!("nginx reload skipped (docker not in PATH): {e}"),
                ).await;
            }
        }

        Ok(())
    }

    async fn static_step_go_live(
        &self,
        store: &StaticArtifact,
        service_id: Uuid,
        version_dir: &std::path::Path,
        deployment_id: Uuid,
        step_id: Uuid,
    ) -> AppResult<()> {
        let version_dir = version_dir.to_path_buf();
        let service_dir = store
            .current_path(service_id)
            .parent()
            .ok_or_else(|| AppError::Internal("static artifact path has no parent directory".to_string()))?
            .to_path_buf();

        tokio::task::spawn_blocking(move || {
            crate::static_site::atomic_swap_symlink(
                &service_dir.join("current"),
                &version_dir,
            )
        })
        .await
        .map_err(|e| AppError::Internal(format!("spawn_blocking panicked: {e}")))??;

        self.insert_log(deployment_id, Some(step_id), "info", "Symlink swapped — site is live").await;

        // Prune old versions (non-fatal).
        let pruned = {
            let data_dir = store.current_path(service_id);
            let parent = data_dir
                .parent()
                .expect("static artifact path has no parent directory")
                .to_path_buf();
            let retention = self.static_retention;
            tokio::task::spawn_blocking(move || {
                crate::static_site::prune_old_versions(&parent, retention)
            })
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or(0)
        };

        if pruned > 0 {
            self.insert_log(
                deployment_id, Some(step_id), "info",
                &format!("Pruned {pruned} old version(s)"),
            ).await;
        }

        Ok(())
    }

    async fn static_step_finalize(
        &self,
        service_id: Uuid,
        deploy_config: &crate::static_site::DeployConfig,
        _deployment_id: Uuid,
        _step_id: Uuid,
    ) -> AppResult<()> {
        // Persist the runtime deploy_config into static_site_configs for future reference.
        let config_json = serde_json::to_value(deploy_config)
            .unwrap_or(serde_json::Value::Null);
        sqlx::query(
            "UPDATE static_site_configs
             SET deploy_config = $1, updated_at = NOW()
             WHERE service_id = $2",
        )
        .bind(config_json)
        .bind(service_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        sqlx::query(
            "UPDATE services SET status = 'running', updated_at = NOW() WHERE id = $1",
        )
        .bind(service_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        Ok(())
    }

    /// Build a static site inside an ephemeral Docker container.
    /// Returns the path to the built output directory inside `repo_path`.
    #[allow(clippy::too_many_arguments)]
    async fn static_step_build(
        &self,
        repo_path: &str,
        output_dir: &str,
        install_command: &str,
        build_command: &str,
        _node_version: &str,
        image: &str,
        deployment_id: Uuid,
        step_id: Uuid,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
    ) -> AppResult<String> {
        let container_name = format!("shipyard-build-{deployment_id}");
        let repo_abs = std::fs::canonicalize(repo_path)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| repo_path.to_string());

        let run_script = if install_command.is_empty() {
            format!("set -ex && cd /src && {build_command}")
        } else {
            format!("set -ex && cd /src && {install_command} && {build_command}")
        };

        let msg = if install_command.is_empty() {
            format!("Building with {image}: {build_command}")
        } else {
            format!("Building with {image}: {install_command} && {build_command}")
        };
        self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;

        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::process::Command;
        use tokio::sync::mpsc;

        let mut user_arg = None;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = std::fs::metadata(repo_path) {
                user_arg = Some(format!("{}:{}", meta.uid(), meta.gid()));
            }
        }

        let mut docker_args = vec![
            "run".to_string(),
            "--rm".to_string(),
            "--name".to_string(),
            container_name.clone(),
        ];

        if let Some(user) = user_arg {
            docker_args.push("-u".to_string());
            docker_args.push(user);
        }

        docker_args.extend([
            "--entrypoint".to_string(),
            "".to_string(),
            "-v".to_string(),
            format!("{repo_abs}:/src"),
            image.to_string(),
            "sh".to_string(),
            "-c".to_string(),
            run_script.clone(),
        ]);

        let mut child = Command::new("docker")
            .args(&docker_args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| AppError::Internal(format!("Failed to spawn build container: {e}")))?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let stdout_reader = child.stdout.take().map(BufReader::new);
        let stderr_reader = child.stderr.take().map(BufReader::new);

        let tx_out = tx.clone();
        let stdout_task = tokio::spawn(async move {
            if let Some(reader) = stdout_reader {
                let mut lines = reader.lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx_out.send(line);
                }
            }
        });
        let stderr_task = tokio::spawn(async move {
            if let Some(reader) = stderr_reader {
                let mut lines = reader.lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(line);
                }
            }
        });

        while let Some(line) = rx.recv().await {
            let clean = strip_ansi(&line);
            if !clean.trim().is_empty() {
                self.insert_log(deployment_id, Some(step_id), "info", &clean).await;
                self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &clean).await;
            }
        }
        let _ = tokio::join!(stdout_task, stderr_task);

        let status = child.wait().await
            .map_err(|e| AppError::Internal(format!("Build container wait error: {e}")))?;
        if !status.success() {
            let code = status.code().unwrap_or(-1);
            return Err(AppError::Internal(format!("Build container exited with code {code}")));
        }

        let built_dir = format!("{repo_path}/{output_dir}");
        if !std::path::Path::new(&built_dir).exists() {
            return Err(AppError::Internal(format!(
                "Build completed but output_dir '{output_dir}' was not created (check build_command)"
            )));
        }

        self.insert_log(deployment_id, Some(step_id), "info", &format!("Build succeeded → {built_dir}")).await;
        Ok(built_dir)
    }

    /// Run deployment steps 2–7 with a pre-resolved image reference.
    /// Used by rollback (steps 0+1 already skipped).
    async fn run_steps_from_image(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        image_ref: &str,
    ) -> AppResult<()> {
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 2).await?;
        let env_result = self.step_apply_env_vars(service_id).await;
        let env_vars = match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, env_result).await? {
            Some(v) => v,
            None => return Err(AppError::Internal("apply_env_vars returned no value".into())),
        };

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 3).await?;
        let vol_result = self.step_configure_volumes(org_id, service_id, project_id, image_ref).await;
        let mounts = match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, vol_result).await? {
            Some(v) => v,
            None => return Err(AppError::Internal("configure_volumes returned no value".into())),
        };

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 4).await?;
        let net_result = self.step_configure_networks(org_id, service_id).await;
        let networks = match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, net_result).await? {
            Some(v) => v,
            None => return Err(AppError::Internal("configure_networks returned no value".into())),
        };

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 5).await?;
        let dom_result = self.step_configure_domains(service_id, project_id).await;
        let traefik_labels = match self.finish_step(org_id, project_id, service_id, deployment_id, step_id, dom_result).await? {
            Some(v) => v,
            None => return Err(AppError::Internal("configure_domains returned no value".into())),
        };

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 6).await?;
        let svc_result = self.step_create_or_update_service(
            org_id,
            project_id,
            service_id,
            Some((deployment_id, step_id)),
            image_ref,
            env_vars,
            mounts,
            networks,
            traefik_labels,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, svc_result).await?;

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 7).await?;
        let fin_result = self.step_finalize(org_id, project_id, service_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, fin_result).await?;
        self.record_version(service_id, labels::image_version(image_ref)).await;

        Ok(())
    }

    /// Resume a deployment row that is already in the DB with status='queued'.
    /// Updates the row to 'running' then executes the same steps as `deploy`.
    pub async fn deploy_queued(
        &self,
        deployment_id: Uuid,
        service_id: Uuid,
        triggered_by: &str,
        source_ref: &str,
    ) -> AppResult<Uuid> {
        let row = sqlx::query_as::<_, (Uuid, Uuid, String, String, i32, String)>(
            "SELECT s.id, p.org_id, s.project_id::text, p.id::text, s.replicas, s.type::text
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE s.id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (_, org_id, project_id_str, _, _, svc_type) = row
            .ok_or_else(|| AppError::NotFound(format!("Service '{service_id}' not found")))?;

        let project_id: Uuid = project_id_str
            .parse()
            .map_err(|_| AppError::Internal("Invalid project_id UUID".to_string()))?;

        sqlx::query(
            "UPDATE deployments SET status = 'running'::deployment_status WHERE id = $1",
        )
        .bind(deployment_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let resolved_docker = self.resolve_docker_for_service(service_id).await;
        let engine = Self { docker: resolved_docker, ..self.clone() };

        engine.execute_deployment(
            org_id, project_id, service_id, deployment_id,
            triggered_by, source_ref, &svc_type,
        )
        .await?;
        Ok(deployment_id)
    }

    async fn execute_deployment(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        triggered_by: &str,
        source_ref: &str,
        svc_type: &str,
    ) -> AppResult<()> {
        // Publish overall deployment start
        let status_topic = topics::deployment_status(org_id, project_id, service_id, deployment_id);
        let _ = self
            .mqtt
            .publish_status(
                &status_topic,
                &MqttPayload::new("deployment.started")
                    .with_message(LogLevel::Info, "Deployment started")
                    .with_meta(serde_json::json!({
                        "deployment_id": deployment_id,
                        "service_id": service_id,
                        "triggered_by": triggered_by,
                        "source_ref": source_ref,
                    })),
            )
            .await;
        events::emit(
            &self.db,
            events::Scope::service(org_id, project_id, service_id),
            "deployment.started",
            serde_json::json!({
                "deployment_id": deployment_id,
                "triggered_by": triggered_by,
                "source_ref": source_ref,
            }),
        )
        .await;

        // ── Run all steps ────────────────────────────────────────────────────
        let result = if svc_type == "docker_compose" {
            self.run_compose_steps(org_id, project_id, service_id, deployment_id, source_ref)
                .await
        } else if svc_type == "static" {
            self.run_static_steps(
                org_id, project_id, service_id, deployment_id,
                triggered_by, source_ref,
            )
            .await
        } else {
            self.run_steps(
                org_id,
                project_id,
                service_id,
                deployment_id,
                triggered_by,
                source_ref,
            )
            .await
        };

        // ── Mark deployment final status ─────────────────────────────────────
        let (final_status, log_level, log_msg) = match &result {
            Ok(_) => ("success", "info", "Deployment completed successfully"),
            Err(e) => {
                tracing::error!("Deployment {deployment_id} failed: {e}");
                ("failed", "error", "Deployment failed")
            }
        };

        if let Err(e) = sqlx::query(
            "UPDATE deployments SET status = $1::deployment_status, finished_at = NOW() WHERE id = $2",
        )
        .bind(final_status)
        .bind(deployment_id)
        .execute(&self.db)
        .await
        {
            tracing::error!(
                deployment_id = %deployment_id,
                error = %e,
                "failed to persist deployment final status"
            );
        }

        if result.is_ok() {
            crate::dormancy::wake_after_deploy(&self.db, Arc::clone(&self.base_docker), &self.label_prefix, project_id).await;
        }

        let _ = self
            .mqtt
            .publish_status(
                &status_topic,
                &MqttPayload::new(format!("deployment.{final_status}"))
                    .with_message(
                        if log_level == "info" { LogLevel::Info } else { LogLevel::Error },
                        log_msg,
                    )
                    .with_meta(serde_json::json!({
                        "deployment_id": deployment_id,
                        "status": final_status,
                    })),
            )
            .await;
        self.emit_deployment_finished(
            org_id, project_id, service_id, deployment_id, result.as_ref().err().map(|e| e.to_string()),
        )
        .await;

        let topology_topic = topics::topology(org_id, project_id);
        let _ = self
            .mqtt
            .publish_status(
                &topology_topic,
                &MqttPayload::new("topology.changed").with_meta(serde_json::json!({
                    "reason": "deployment",
                    "service_id": service_id,
                    "deployment_id": deployment_id,
                    "status": final_status,
                })),
            )
            .await;

        result?;
        Ok(())
    }

    /// Execute all 8 deployment steps in sequence.
    async fn run_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        _triggered_by: &str,
        source_ref: &str,
    ) -> AppResult<()> {
        // Pre-insert all steps with status 'pending'
        for (order_index, name) in &STEPS {
            sqlx::query(
                "INSERT INTO deployment_steps (id, deployment_id, name, status, order_index, started_at)
                 VALUES ($1, $2, $3, 'pending', $4, NULL)",
            )
            .bind(Uuid::now_v7())
            .bind(deployment_id)
            .bind(name)
            .bind(order_index)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        // Step 0: Validate config — resolves to either a registry image or a git source
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 0).await?;
        let validate_result = self.step_validate_config(service_id).await;
        let image_source = match self
            .finish_step(org_id, project_id, service_id, deployment_id, step_id, validate_result)
            .await?
        {
            Some(v) => v,
            None => return Err(AppError::Internal("validate_config returned no value".into())),
        };

        // Step 1: Acquire image — pull from registry OR clone+build from git
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 1).await?;
        let acquire_result = self.step_acquire_image(org_id, project_id, service_id, deployment_id, step_id, &image_source, source_ref).await;
        let resolved_image_ref = match self
            .finish_step(org_id, project_id, service_id, deployment_id, step_id, acquire_result)
            .await?
        {
            Some(v) => v,
            None => return Err(AppError::Internal("acquire_image returned no value".into())),
        };

        // The version this deploy ships: the tag of the image it runs (for git
        // builds, the short commit sha the build was tagged with).
        let version = match &image_source {
            ImageSource::Registry { tag, .. } | ImageSource::ShipyardArtifact { tag, .. } => Some(tag.clone()),
            ImageSource::Git { .. } => labels::image_version(&resolved_image_ref),
        };

        // ── ShipyardArtifact short-circuit ─────────────────────────────────────
        // static_bundle and edge_function artifacts don't go through Docker steps;
        // step_acquire_image returns a sentinel string that we dispatch here.
        if resolved_image_ref.starts_with("__ARTIFACT_STATIC__:") {
            self.run_static_from_artifact_steps(
                org_id, project_id, service_id, deployment_id,
                &resolved_image_ref,
            )
            .await?;
            self.record_version(service_id, version).await;
            return Ok(());
        }
        if resolved_image_ref.starts_with("__ARTIFACT_EDGE__:") {
            self.run_edge_from_artifact_steps(
                org_id, project_id, service_id, deployment_id,
                &resolved_image_ref,
            )
            .await?;
            self.record_version(service_id, version).await;
            return Ok(());
        }

        // Record the resolved image so rollback can re-use the exact artifact.
        let _ = sqlx::query("UPDATE deployments SET deployed_image = $1 WHERE id = $2")
            .bind(&resolved_image_ref)
            .bind(deployment_id)
            .execute(&self.db)
            .await;

        // Only record git-built images that were pushed to the internal registry.
        // Registry (external) and ShipyardArtifact sources are never re-recorded here:
        // external images don't belong in the artifact store, and ShipyardArtifact images
        // are already present — recording again would create spurious duplicate entries.
        if matches!(&image_source, ImageSource::Git { .. }) {
            if let Some(pusher) = &self.registry {
                let is_internal = !self.registry_hostname.is_empty() && resolved_image_ref.starts_with(&self.registry_hostname);
                if is_internal {
                    let tag = if source_ref.is_empty() || source_ref == "manual" || source_ref == "webhook" {
                        deployment_id.to_string()
                    } else {
                        source_ref.to_string()
                    };
                    let repo = self.service_slug_or_id(service_id).await;
                    if let Err(e) = pusher.record_docker_image(
                        org_id, project_id,
                        &repo, &tag,
                        &resolved_image_ref,
                    ).await {
                        tracing::warn!(deployment_id = %deployment_id, "docker image registry record failed (non-fatal): {e}");
                    }
                }
            }
        }

        // Step 2: Apply env vars — returns Vec<String> of "KEY=VALUE"
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 2).await?;
        let env_result = self.step_apply_env_vars(service_id).await;
        let env_vars = match self
            .finish_step(
                org_id,
                project_id,
                service_id,
                deployment_id,
                step_id,
                env_result,
            )
            .await?
        {
            Some(v) => v,
            None => return Err(AppError::Internal("apply_env_vars returned no value".into())),
        };

        // Step 3: Configure volumes — returns Vec<MountSpec>
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 3).await?;
        let vol_result = self
            .step_configure_volumes(org_id, service_id, project_id, &resolved_image_ref)
            .await;
        let mounts = match self
            .finish_step(
                org_id,
                project_id,
                service_id,
                deployment_id,
                step_id,
                vol_result,
            )
            .await?
        {
            Some(v) => v,
            None => return Err(AppError::Internal("configure_volumes returned no value".into())),
        };

        // Step 4: Configure networks — returns Vec<String> of network names
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 4).await?;
        let net_result = self.step_configure_networks(org_id, service_id).await;
        let networks = match self
            .finish_step(
                org_id,
                project_id,
                service_id,
                deployment_id,
                step_id,
                net_result,
            )
            .await?
        {
            Some(v) => v,
            None => return Err(AppError::Internal("configure_networks returned no value".into())),
        };

        // Step 5: Configure domains — returns HashMap<String, String> of traefik labels
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 5).await?;
        let dom_result = self
            .step_configure_domains(service_id, project_id)
            .await;
        let traefik_labels = match self
            .finish_step(
                org_id,
                project_id,
                service_id,
                deployment_id,
                step_id,
                dom_result,
            )
            .await?
        {
            Some(v) => v,
            None => return Err(AppError::Internal("configure_domains returned no value".into())),
        };

        // Step 6: Create/update swarm service
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 6).await?;
        let svc_result = self
            .step_create_or_update_service(
                org_id,
                project_id,
                service_id,
                Some((deployment_id, step_id)),
                &resolved_image_ref,
                env_vars,
                mounts,
                networks,
                traefik_labels,
            )
            .await;
        self.finish_step(
            org_id,
            project_id,
            service_id,
            deployment_id,
            step_id,
            svc_result,
        )
        .await?;

        // Step 7: Finalize — update service status
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 7).await?;
        let fin_result = self.step_finalize(org_id, project_id, service_id).await;
        self.finish_step(
            org_id,
            project_id,
            service_id,
            deployment_id,
            step_id,
            fin_result,
        )
        .await?;
        self.record_version(service_id, version).await;

        Ok(())
    }

    // ── Step lifecycle helpers ────────────────────────────────────────────────

    /// Mark a step as 'running', publish a step status event, and return (step_id, order_index).
    async fn begin_step(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        order_index: i32,
    ) -> AppResult<(Uuid, i32)> {
        let row = sqlx::query_as::<_, (Uuid, String)>(
            "UPDATE deployment_steps
             SET status = 'running', started_at = NOW()
             WHERE deployment_id = $1 AND order_index = $2
             RETURNING id, name",
        )
        .bind(deployment_id)
        .bind(order_index)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (step_id, step_name) = row;
        events::emit(
            &self.db,
            events::Scope::service(org_id, project_id, service_id),
            "deployment.step_started",
            serde_json::json!({ "deployment_id": deployment_id, "step": step_name, "order_index": order_index }),
        )
        .await;
        let topic = topics::deployment_step_status(org_id, project_id, service_id, deployment_id, step_id);
        let _ = self.mqtt.publish_status(
            &topic,
            &MqttPayload::new("deployment.step.status").with_meta(serde_json::json!({
                "step_id": step_id,
                "order_index": order_index,
                "status": "running",
            })),
        ).await;

        Ok((step_id, order_index))
    }

    /// Finish a step: update its status, log the outcome, and propagate errors.
    ///
    /// If the step result is `Err`, the step is marked failed and the error is
    /// re-wrapped so the caller can bail the whole deployment.
    async fn finish_step<T>(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        step_id: Uuid,
        result: AppResult<T>,
    ) -> AppResult<Option<T>> {
        match result {
            Ok(val) => {
                let step_name: Option<String> = sqlx::query_scalar(
                    "UPDATE deployment_steps
                     SET status = 'success', finished_at = NOW()
                     WHERE id = $1
                     RETURNING name",
                )
                .bind(step_id)
                .fetch_optional(&self.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;
                events::emit(
                    &self.db,
                    events::Scope::service(org_id, project_id, service_id),
                    "deployment.step_succeeded",
                    serde_json::json!({ "deployment_id": deployment_id, "step": step_name }),
                )
                .await;

                self.insert_log(deployment_id, Some(step_id), "info", "Step completed successfully")
                    .await;
                self.publish_step_log(
                    org_id,
                    project_id,
                    service_id,
                    deployment_id,
                    step_id,
                    "info",
                    "Step completed successfully",
                )
                .await;
                let _ = self.mqtt.publish_status(
                    &topics::deployment_step_status(org_id, project_id, service_id, deployment_id, step_id),
                    &MqttPayload::new("deployment.step.status").with_meta(serde_json::json!({
                        "step_id": step_id,
                        "status": "success",
                    })),
                ).await;

                Ok(Some(val))
            }
            Err(e) => {
                let msg = e.to_string();

                let step_name: Option<String> = sqlx::query_scalar(
                    "UPDATE deployment_steps
                     SET status = 'failed', finished_at = NOW()
                     WHERE id = $1
                     RETURNING name",
                )
                .bind(step_id)
                .fetch_optional(&self.db)
                .await
                .ok()
                .flatten();
                events::emit(
                    &self.db,
                    events::Scope::service(org_id, project_id, service_id),
                    "deployment.step_failed",
                    serde_json::json!({ "deployment_id": deployment_id, "step": step_name, "error": msg }),
                )
                .await;

                self.insert_log(deployment_id, Some(step_id), "error", &msg)
                    .await;
                self.publish_step_log(
                    org_id,
                    project_id,
                    service_id,
                    deployment_id,
                    step_id,
                    "error",
                    &msg,
                )
                .await;
                let _ = self.mqtt.publish_status(
                    &topics::deployment_step_status(org_id, project_id, service_id, deployment_id, step_id),
                    &MqttPayload::new("deployment.step.status").with_meta(serde_json::json!({
                        "step_id": step_id,
                        "status": "failed",
                    })),
                ).await;

                Err(e)
            }
        }
    }

    /// Emit `deployment.succeeded` (with the service's public URLs) or
    /// `deployment.failed` (with the error).
    async fn emit_deployment_finished(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        error: Option<String>,
    ) {
        let urls: Vec<String> = sqlx::query_as::<_, (String, bool)>(
            "SELECT hostname, tls_enabled FROM domains WHERE service_id = $1 ORDER BY created_at",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(host, tls)| format!("{}://{host}", if tls { "https" } else { "http" }))
        .collect();
        let image: Option<String> = sqlx::query_scalar("SELECT deployed_image FROM deployments WHERE id = $1")
            .bind(deployment_id)
            .fetch_optional(&self.db)
            .await
            .ok()
            .flatten()
            .flatten();

        let (event_type, data) = match error {
            None => (
                "deployment.succeeded",
                serde_json::json!({ "deployment_id": deployment_id, "urls": urls, "image": image }),
            ),
            Some(error) => (
                "deployment.failed",
                serde_json::json!({ "deployment_id": deployment_id, "error": error, "urls": urls }),
            ),
        };
        events::emit(&self.db, events::Scope::service(org_id, project_id, service_id), event_type, data).await;
    }

    // ── MQTT helpers ──────────────────────────────────────────────────────────

    async fn publish_step_log(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        step_id: Uuid,
        level: &str,
        msg: &str,
    ) {
        let topic =
            topics::deployment_step_log(org_id, project_id, service_id, deployment_id, step_id);
        let log_level = match level {
            "warn" => LogLevel::Warn,
            "error" => LogLevel::Error,
            "debug" => LogLevel::Debug,
            _ => LogLevel::Info,
        };
        let payload = MqttPayload::new("deployment.step.log")
            .with_message(log_level, msg)
            .with_meta(serde_json::json!({
                "step_id": step_id,
                "deployment_id": deployment_id,
            }));
        let _ = self.mqtt.publish_log(&topic, &payload).await;
    }

    // ── DB log helper ─────────────────────────────────────────────────────────

    /// Return the service's slug for use as a registry repo name.
    /// Falls back to the UUID string if the slug can't be fetched.
    async fn service_slug_or_id(&self, service_id: Uuid) -> String {
        sqlx::query_scalar::<_, String>("SELECT slug FROM services WHERE id = $1")
            .bind(service_id)
            .fetch_optional(&self.db)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| service_id.to_string())
    }

    async fn insert_log(
        &self,
        deployment_id: Uuid,
        step_id: Option<Uuid>,
        level: &str,
        message: &str,
    ) {
        let _ = sqlx::query(
            "INSERT INTO deployment_logs (id, deployment_id, step_id, level, message, timestamp)
             VALUES ($1, $2, $3, $4::log_level, $5, NOW())",
        )
        .bind(Uuid::now_v7())
        .bind(deployment_id)
        .bind(step_id)
        .bind(level)
        .bind(message)
        .execute(&self.db)
        .await;
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Docker Compose deploy path
    // ─────────────────────────────────────────────────────────────────────────

    const COMPOSE_STEPS: [(i32, &'static str); 4] = [
        (0, "validate_compose_file"),
        (1, "docker_compose_up"),
        (2, "sync_containers"),
        (3, "update_child_statuses"),
    ];

    const GIT_COMPOSE_STEPS: [(i32, &'static str); 6] = [
        (0, "validate_git_config"),
        (1, "clone_or_pull_repo"),
        (2, "sync_compose_children"),
        (3, "docker_compose_up"),
        (4, "sync_containers"),
        (5, "update_child_statuses"),
    ];

    /// Compose-specific deploy pipeline.
    /// Routes to the git-compose path when `git_repo_url` is set, otherwise uses
    /// the stored `docker-compose.yml` that was written at import time.
    async fn run_compose_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        source_ref: &str,
    ) -> AppResult<()> {
        let (directory_path, git_repo_url, git_branch): (String, Option<String>, String) =
            sqlx::query_as(
                "SELECT directory_path, git_repo_url, git_branch
                 FROM services WHERE id = $1",
            )
            .bind(service_id)
            .fetch_one(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;

        if let Some(repo_url) = git_repo_url.filter(|u| !u.is_empty()) {
            self.run_git_compose_steps(
                org_id, project_id, service_id, deployment_id,
                directory_path, repo_url, git_branch, source_ref,
            )
            .await
        } else {
            self.run_stored_compose_steps(
                org_id, project_id, service_id, deployment_id, directory_path,
            )
            .await
        }
    }

    /// Stored-compose path (YAML was written to disk at import time).
    async fn run_stored_compose_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        directory_path: String,
    ) -> AppResult<()> {
        for (order_index, name) in &Self::COMPOSE_STEPS {
            sqlx::query(
                "INSERT INTO deployment_steps (id, deployment_id, name, status, order_index, started_at)
                 VALUES ($1, $2, $3, 'pending', $4, NULL)",
            )
            .bind(Uuid::now_v7())
            .bind(deployment_id)
            .bind(name)
            .bind(order_index)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        let compose_file = self.find_compose_file(&directory_path)?;

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 0).await?;
        let r = self.step_validate_compose_file(&compose_file).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 1).await?;
        let r = self.step_compose_up(
            org_id, project_id, service_id, deployment_id, step_id, &directory_path, &compose_file,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 2).await?;
        let r = self.step_compose_sync_containers(service_id, &directory_path, &compose_file).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 3).await?;
        let r = self.step_compose_finalize(org_id, project_id, service_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        Ok(())
    }

    /// Git-compose path: clone/pull the repo, sync DB children from the compose
    /// file in the repo, then run `docker compose up -d`.
    async fn run_git_compose_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        directory_path: String,
        repo_url: String,
        git_branch: String,
        source_ref: &str,
    ) -> AppResult<()> {
        for (order_index, name) in &Self::GIT_COMPOSE_STEPS {
            sqlx::query(
                "INSERT INTO deployment_steps (id, deployment_id, name, status, order_index, started_at)
                 VALUES ($1, $2, $3, 'pending', $4, NULL)",
            )
            .bind(Uuid::now_v7())
            .bind(deployment_id)
            .bind(name)
            .bind(order_index)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        // Step 0: validate git config
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 0).await?;
        let r = self.step_validate_git_compose(&repo_url, &directory_path).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 1: clone or pull repo into directory_path
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 1).await?;
        let target_ref = if source_ref.is_empty() || source_ref == "manual" || source_ref == "webhook" {
            &git_branch
        } else {
            source_ref
        };
        let r = self.step_clone_or_pull(
            org_id, project_id, service_id, deployment_id, step_id,
            &repo_url, &git_branch, target_ref, &directory_path,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 2: parse compose file and sync child services in DB
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 2).await?;
        let r = self.step_sync_compose_children(
            org_id, project_id, service_id, deployment_id, step_id, &directory_path,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 3: docker compose up -d
        let compose_file = self.find_compose_file(&directory_path)?;
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 3).await?;
        let r = self.step_compose_up(
            org_id, project_id, service_id, deployment_id, step_id, &directory_path, &compose_file,
        ).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 4: sync containers created by compose into the DB
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 4).await?;
        let r = self.step_compose_sync_containers(service_id, &directory_path, &compose_file).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        // Step 5: mark root + children as running, emit topology update
        let (step_id, _) = self.begin_step(org_id, project_id, service_id, deployment_id, 5).await?;
        let r = self.step_compose_finalize(org_id, project_id, service_id).await;
        self.finish_step(org_id, project_id, service_id, deployment_id, step_id, r).await?;

        Ok(())
    }

    /// Find the compose file in a directory, checking common filenames.
    fn find_compose_file(&self, directory_path: &str) -> AppResult<String> {
        for name in &[
            "docker-compose.yml",
            "docker-compose.yaml",
            "compose.yml",
            "compose.yaml",
        ] {
            let path = format!("{directory_path}/{name}");
            if std::path::Path::new(&path).exists() {
                return Ok(path);
            }
        }
        Err(AppError::BadRequest(format!(
            "No compose file found in '{directory_path}'. \
             Expected docker-compose.yml, docker-compose.yaml, compose.yml, or compose.yaml."
        )))
    }

    /// Rewrites any overlay networks in the compose YAML to include `attachable: true`
    /// so that `docker compose up -d` (standalone containers) can join them in Swarm mode.
    /// Writes a `.shipyard-compose.yml` alongside the original when a change is needed,
    /// and returns the path of the file to actually pass to `docker compose -f`.
    async fn preprocess_compose_for_deploy(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        directory_path: &str,
        compose_file: &str,
    ) -> AppResult<String> {
        let content = tokio::fs::read_to_string(compose_file).await.map_err(|e| {
            AppError::Internal(format!("Cannot read compose file: {e}"))
        })?;

        let mut doc: serde_yaml::Value =
            serde_yaml::from_str(&content).map_err(|e| AppError::BadRequest(format!("Invalid compose YAML: {e}")))?;

        let iso = isolation::settings();
        let mut modified = if iso.tenant_isolation {
            let changed = isolate_compose_networks(&mut doc, iso, org_id)?;
            if changed {
                isolation::tenant_network(&*self.docker, org_id).await?;
            }
            changed
        } else {
            false
        };

        // Inject DB-configured CPU / memory limits into matching compose services.
        let limit_rows: Vec<(String, String, Option<f64>, Option<i64>)> = sqlx::query_as(
            "SELECT name, slug, cpu_limit, memory_limit_mb
             FROM services
             WHERE (id = $1 OR service_parent_id = $1)
               AND (cpu_limit IS NOT NULL OR memory_limit_mb IS NOT NULL)",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .unwrap_or_default();

        if !limit_rows.is_empty() {
            let mut limits_map: HashMap<String, (Option<f64>, Option<i64>)> = HashMap::new();
            for (name, slug, cpu, mem) in limit_rows {
                limits_map.insert(name, (cpu, mem));
                limits_map.insert(slug, (cpu, mem));
            }
            if apply_compose_resource_limits(&mut doc, &limits_map) {
                modified = true;
            }
        }

        // Join the project network so compose services and regular services
        // in the same project reach each other by service name.
        let project_net = shipyard_docker::isolation::project_network_name(&self.label_prefix, project_id);
        if attach_compose_project_network(&mut doc, &project_net) {
            self.docker
                .ensure_overlay_network(
                    &project_net,
                    HashMap::from([
                        (format!("{}.managed", self.label_prefix), "true".to_string()),
                        (format!("{}.project_id", self.label_prefix), project_id.to_string()),
                    ]),
                )
                .await?;
            modified = true;
        }

        if let Some(networks) = doc.get_mut("networks").and_then(|v| v.as_mapping_mut()) {
            for (_, net_val) in networks.iter_mut() {
                if let serde_yaml::Value::Mapping(ref mut map) = net_val {
                    let driver = map
                        .get(&serde_yaml::Value::String("driver".to_string()))
                        .and_then(|v| v.as_str())
                        .unwrap_or("bridge");

                    if driver == "overlay" {
                        let already = map
                            .get(&serde_yaml::Value::String("attachable".to_string()))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);

                        if !already {
                            map.insert(
                                serde_yaml::Value::String("attachable".to_string()),
                                serde_yaml::Value::Bool(true),
                            );
                            modified = true;
                        }
                    }
                }
            }
        }

        if !modified {
            return Ok(compose_file.to_string());
        }

        let new_content = serde_yaml::to_string(&doc)
            .map_err(|e| AppError::Internal(format!("Failed to serialize preprocessed compose: {e}")))?;

        let out = format!("{directory_path}/.shipyard-compose.yml");
        tokio::fs::write(&out, new_content).await.map_err(|e| {
            AppError::Internal(format!("Failed to write preprocessed compose: {e}"))
        })?;

        tracing::info!("Preprocessed compose: added attachable:true to overlay networks → {out}");
        Ok(out)
    }

    async fn step_validate_git_compose(&self, repo_url: &str, directory_path: &str) -> AppResult<()> {
        if repo_url.is_empty() {
            return Err(AppError::BadRequest(
                "Git repo URL is not set on this service.".to_string(),
            ));
        }
        // Pre-create the checkout directory so clone has a place to go.
        tokio::fs::create_dir_all(directory_path).await.map_err(|e| {
            AppError::Internal(format!("Failed to create checkout directory: {e}"))
        })?;
        // Check git CLI is available.
        let check = tokio::process::Command::new("git")
            .arg("--version")
            .output()
            .await
            .map_err(|e| AppError::Internal(format!("'git' not found: {e}")))?;
        if !check.status.success() {
            return Err(AppError::Internal("'git' command failed".to_string()));
        }
        tracing::info!("Git compose validated: repo={repo_url} dir={directory_path}");
        Ok(())
    }

    /// Parse the compose file in `directory_path` and create/update child services in the DB.
    /// Existing children (matched by slug) are updated in-place; new ones are inserted.
    async fn step_sync_compose_children(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        step_id: Uuid,
        directory_path: &str,
    ) -> AppResult<()> {
        let compose_file = self.find_compose_file(directory_path)?;
        let content = tokio::fs::read_to_string(&compose_file).await.map_err(|e| {
            AppError::Internal(format!("Failed to read compose file: {e}"))
        })?;

        let doc: serde_yaml::Value = serde_yaml::from_str(&content)
            .map_err(|e| AppError::BadRequest(format!("Invalid compose YAML: {e}")))?;

        let services = match doc.get("services").and_then(|v| v.as_mapping()) {
            Some(m) => m.clone(),
            None => {
                let msg = "Compose file has no 'services:' section — nothing to sync";
                self.insert_log(deployment_id, Some(step_id), "warn", msg).await;
                return Ok(());
            }
        };

        let mut created = 0usize;
        let mut updated = 0usize;

        for (name_val, svc_val) in &services {
            let name = match name_val.as_str() {
                Some(s) => s,
                None => continue,
            };
            let image = svc_val
                .get("image")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let slug: String = name
                .to_lowercase()
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { '-' })
                .collect();

            // Does this child already exist?
            let existing: Option<(Uuid,)> = sqlx::query_as(
                "SELECT id FROM services WHERE service_parent_id = $1 AND slug = $2",
            )
            .bind(service_id)
            .bind(&slug)
            .fetch_optional(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;

            let child_id = if let Some((id,)) = existing {
                sqlx::query(
                    "UPDATE services SET image = $1, updated_at = NOW() WHERE id = $2",
                )
                .bind(&image)
                .bind(id)
                .execute(&self.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;
                updated += 1;
                id
            } else {
                let id = Uuid::now_v7();
                let child_dir = format!("{directory_path}/{id}/{slug}");
                let replicas = svc_val
                    .get("replicas")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1) as i32;

                sqlx::query(
                    r#"INSERT INTO services
                           (id, project_id, name, slug, type, image, directory_path, ports,
                            status, replicas, service_parent_id, created_at, updated_at)
                       VALUES ($1, $2, $3, $4, 'docker'::service_type, $5, $6, '[]'::jsonb,
                               'stopped', $7, $8, NOW(), NOW())"#,
                )
                .bind(id)
                .bind(project_id)
                .bind(name)
                .bind(&slug)
                .bind(&image)
                .bind(&child_dir)
                .bind(replicas)
                .bind(service_id)
                .execute(&self.db)
                .await
                .map_err(|e| AppError::Database(format!("Failed to create child '{name}': {e}")))?;

                created += 1;
                id
            };

            // Sync environment variables for this child.
            let env_vars = self.extract_compose_envs(svc_val);
            for (key, value) in &env_vars {
                sqlx::query(
                    "INSERT INTO service_envs
                         (id, service_id, key, value_encrypted, is_secret, created_at)
                     VALUES ($1, $2, $3, $4, FALSE, NOW())
                     ON CONFLICT (service_id, key)
                     DO UPDATE SET value_encrypted = EXCLUDED.value_encrypted",
                )
                .bind(Uuid::now_v7())
                .bind(child_id)
                .bind(key)
                .bind(value)
                .execute(&self.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;
            }

            // Link child to its compose networks in service_networks.
            let svc_net_names: Vec<String> = match svc_val.get("networks") {
                Some(serde_yaml::Value::Sequence(arr)) => arr
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(String::from)
                    .collect(),
                Some(serde_yaml::Value::Mapping(map)) => map
                    .keys()
                    .filter_map(|k| k.as_str())
                    .map(String::from)
                    .collect(),
                _ => {
                    // No explicit networks: query all non-external networks for this project
                    // that belong to this compose stack (share project_id).
                    sqlx::query_as::<_, (String,)>(
                        "SELECT name FROM networks WHERE project_id = $1 ORDER BY created_at ASC",
                    )
                    .bind(project_id)
                    .fetch_all(&self.db)
                    .await
                    .map_err(|e| AppError::Database(e.to_string()))?
                    .into_iter()
                    .map(|(n,)| n)
                    .collect()
                }
            };

            for net_name in &svc_net_names {
                let net_row: Option<(Uuid,)> = sqlx::query_as(
                    "SELECT id FROM networks WHERE project_id = $1 AND name = $2",
                )
                .bind(project_id)
                .bind(net_name)
                .fetch_optional(&self.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;

                if let Some((net_id,)) = net_row {
                    sqlx::query(
                        "INSERT INTO service_networks (service_id, network_id)
                         VALUES ($1, $2) ON CONFLICT DO NOTHING",
                    )
                    .bind(child_id)
                    .bind(net_id)
                    .execute(&self.db)
                    .await
                    .map_err(|e| AppError::Database(e.to_string()))?;
                }
            }

            let msg = format!(
                "{}: {} child '{}' (image: {})",
                if created > 0 && updated == 0 { "Created" } else { "Synced" },
                if existing.is_some() { "updated" } else { "created" },
                name,
                if image.is_empty() { "not set" } else { &image }
            );
            self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;
        }

        let summary = format!(
            "Compose sync complete — {created} created, {updated} updated"
        );
        self.insert_log(deployment_id, Some(step_id), "info", &summary).await;
        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &summary).await;
        Ok(())
    }

    /// Extract environment variables from a compose service YAML node.
    /// Handles both list format (`- KEY=value`) and map format (`KEY: value`).
    fn extract_compose_envs(&self, svc: &serde_yaml::Value) -> Vec<(String, String)> {
        match svc.get("environment") {
            Some(serde_yaml::Value::Mapping(map)) => map
                .iter()
                .filter_map(|(k, v)| {
                    Some((
                        k.as_str()?.to_string(),
                        v.as_str().unwrap_or("").to_string(),
                    ))
                })
                .collect(),
            Some(serde_yaml::Value::Sequence(seq)) => seq
                .iter()
                .filter_map(|v| v.as_str())
                .filter_map(|s| {
                    let mut parts = s.splitn(2, '=');
                    Some((
                        parts.next()?.to_string(),
                        parts.next().unwrap_or("").to_string(),
                    ))
                })
                .collect(),
            _ => vec![],
        }
    }

    async fn step_validate_compose_file(&self, compose_file: &str) -> AppResult<()> {
        if !tokio::fs::metadata(compose_file).await.is_ok() {
            return Err(AppError::BadRequest(format!(
                "Compose file not found at '{compose_file}'. \
                 Re-import the stack to restore it."
            )));
        }
        // Verify `docker compose` CLI is available
        let check = tokio::process::Command::new("docker")
            .args(["compose", "version"])
            .output()
            .await
            .map_err(|e| AppError::Internal(format!("Failed to run 'docker compose': {e}")))?;

        if !check.status.success() {
            return Err(AppError::Internal(
                "'docker compose' command failed — ensure Docker Compose v2 is installed".to_string(),
            ));
        }
        tracing::info!("Compose file validated: {compose_file}");
        Ok(())
    }

    async fn step_compose_up(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        step_id: Uuid,
        directory_path: &str,
        compose_file: &str,
    ) -> AppResult<()> {
        // Collect env vars from the root service itself and all child services,
        // then write a .env file so docker compose can substitute ${VAR} in YAML.
        // Root service vars take lowest priority; child vars (deduplicated by key) win.
        let all_envs = sqlx::query_as::<_, (String, String)>(
            "SELECT e.key, e.value_encrypted
             FROM service_envs e
             JOIN services s ON s.id = e.service_id
             WHERE (s.id = $1 OR s.service_parent_id = $1)
               AND e.key NOT LIKE '__\\_%' ESCAPE '\\'
             ORDER BY (s.id = $1)::int ASC, e.key ASC",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        if !all_envs.is_empty() {
            // Deduplicate: last writer wins (child entries come after root entries due to ORDER BY).
            let mut env_map: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for (k, v) in all_envs {
                let plain = shipyard_common::crypto::decrypt_or_passthrough(&self.secret_key, &v);
                env_map.insert(k, plain);
            }
            let env_content: String = env_map
                .into_iter()
                .map(|(k, v)| format!("{k}={v}\n"))
                .collect();

            tokio::fs::write(format!("{directory_path}/.env"), env_content)
                .await
                .map_err(|e| {
                    AppError::Internal(format!("Failed to write .env file: {e}"))
                })?;

            let msg = "Wrote service env vars to .env for ${VAR} substitution in compose YAML";
            self.insert_log(deployment_id, Some(step_id), "info", msg).await;
            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", msg).await;
        }

        // Preprocess: overlay networks need attachable:true and resource limits for compose services.
        let effective_file = self
            .preprocess_compose_for_deploy(org_id, project_id, service_id, directory_path, compose_file)
            .await?;

        let msg = format!("Running: docker compose -f {effective_file} up -d --remove-orphans");
        self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;

        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::process::Command;
        use tokio::sync::mpsc;

        let mut child = Command::new("docker")
            .args(["compose", "-f", &effective_file, "up", "-d", "--remove-orphans"])
            .current_dir(directory_path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| AppError::Internal(format!("Failed to spawn docker compose: {e}")))?;

        // Read stdout and stderr concurrently — docker compose writes image pull
        // progress to stderr, so sequential reading would block on stdout first.
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        let stdout_reader = child.stdout.take().map(BufReader::new);
        let stderr_reader = child.stderr.take().map(BufReader::new);

        let tx_out = tx.clone();
        let stdout_task = tokio::spawn(async move {
            if let Some(reader) = stdout_reader {
                let mut lines = reader.lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx_out.send(line);
                }
            }
        });

        let stderr_task = tokio::spawn(async move {
            if let Some(reader) = stderr_reader {
                let mut lines = reader.lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(line);
                }
            }
        });

        // Forward lines to deployment logs as they arrive from either stream.
        while let Some(line) = rx.recv().await {
            if !line.trim().is_empty() {
                // Strip ANSI escape codes (docker compose uses them for colour output).
                let clean: String = strip_ansi(&line);
                if !clean.trim().is_empty() {
                    self.insert_log(deployment_id, Some(step_id), "info", &clean).await;
                    self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &clean).await;
                }
            }
        }

        let _ = tokio::join!(stdout_task, stderr_task);

        let status = child
            .wait()
            .await
            .map_err(|e| AppError::Internal(format!("docker compose wait error: {e}")))?;

        if !status.success() {
            let code = status.code().unwrap_or(-1);
            return Err(AppError::Internal(format!(
                "'docker compose up -d' exited with code {code}"
            )));
        }

        tracing::info!("docker compose up -d completed for service {service_id}");
        Ok(())
    }

    async fn step_compose_finalize(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        root_service_id: Uuid,
    ) -> AppResult<()> {
        // Mark the root service as running
        sqlx::query(
            "UPDATE services SET status = 'running', updated_at = NOW() WHERE id = $1",
        )
        .bind(root_service_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        // Mark all child services as running
        sqlx::query(
            "UPDATE services SET status = 'running', updated_at = NOW()
             WHERE service_parent_id = $1",
        )
        .bind(root_service_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        tracing::info!("Compose stack {root_service_id}: root + children marked running");

        // Notify the frontend to refresh the topology (new containers are now in the DB).
        let topic = topics::topology(org_id, project_id);
        let payload = MqttPayload::new("topology.changed")
            .with_meta(serde_json::json!({ "source": "compose_deploy" }));
        let _ = self.mqtt.publish_status(&topic, &payload).await;

        Ok(())
    }

    /// Query `docker compose ps` after a successful deploy and upsert the
    /// container rows into the DB so the topology shows live replica nodes.
    async fn step_compose_sync_containers(
        &self,
        root_service_id: Uuid,
        directory_path: &str,
        compose_file: &str,
    ) -> AppResult<()> {
        let output = tokio::process::Command::new("docker")
            .args(["compose", "-f", compose_file, "ps", "--format", "json"])
            .current_dir(directory_path)
            .output()
            .await
            .map_err(|e| AppError::Internal(format!("docker compose ps failed: {e}")))?;

        if !output.status.success() {
            // Non-fatal — containers may still be starting up.
            tracing::warn!("docker compose ps returned non-zero; skipping container sync");
            return Ok(());
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let text = stdout.trim();
        if text.is_empty() {
            return Ok(());
        }

        // `docker compose ps --format json` outputs either a JSON array (newer
        // Compose versions) or one JSON object per line (NDJSON, older versions).
        let items: Vec<serde_json::Value> = if text.starts_with('[') {
            serde_json::from_str(text).unwrap_or_default()
        } else {
            text.lines()
                .filter_map(|l| serde_json::from_str(l.trim()).ok())
                .collect()
        };

        // Build a compose-service-name → child_service_id map.
        let children: Vec<(String, Uuid)> = sqlx::query_as::<_, (String, Uuid)>(
            "SELECT name, id FROM services WHERE service_parent_id = $1",
        )
        .bind(root_service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let name_to_id: HashMap<String, Uuid> = children.into_iter().collect();

        for item in &items {
            let svc_name = item.get("Service").and_then(|v| v.as_str()).unwrap_or("");
            let container_id = item
                .get("ID")
                .or_else(|| item.get("Id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let state_str = item
                .get("State")
                .or_else(|| item.get("Status"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let image = item
                .get("Image")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            if container_id.is_empty() {
                continue;
            }
            let Some(&child_svc_id) = name_to_id.get(svc_name) else {
                continue;
            };

            let db_status = compose_state_to_container_status(state_str);

            sqlx::query(
                "INSERT INTO containers
                     (id, service_id, docker_container_id, status, image, replica_index,
                      created_at, updated_at)
                 VALUES ($1, $2, $3, $4::container_status, $5, 0, NOW(), NOW())
                 ON CONFLICT (docker_container_id) DO UPDATE
                   SET status     = EXCLUDED.status::container_status,
                       service_id = EXCLUDED.service_id,
                       image      = EXCLUDED.image,
                       updated_at = NOW()",
            )
            .bind(Uuid::now_v7())
            .bind(child_svc_id)
            .bind(container_id)
            .bind(db_status)
            .bind(&image)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        }

        tracing::info!("Synced {} container(s) for compose stack {root_service_id}", items.len());
        Ok(())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Individual Step implementations
    // ─────────────────────────────────────────────────────────────────────────

    /// Step 0: Validate config and resolve where the image comes from.
    ///
    /// For `git` services: validates `git_repo_url` is set; returns `ImageSource::Git`.
    /// For all other types: resolves the Docker image from `services.image` or the
    /// `__IMAGE__` env var; returns `ImageSource::Registry`.
    async fn step_validate_config(&self, service_id: Uuid) -> AppResult<ImageSource> {
        let row = sqlx::query_as::<_, (String, String, Option<String>, String, String)>(
            "SELECT type::text, COALESCE(image, ''), git_repo_url, git_branch, directory_path
             FROM services WHERE id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?
        .ok_or_else(|| AppError::NotFound(format!("Service '{service_id}' not found")))?;

        let (svc_type, image_col, git_repo_url, git_branch, directory_path) = row;

        // If this service has a managed source repo, it is always a git-managed service.
        let is_managed_git = git_repo_url
            .as_deref()
            .map(|u| u == managed_source_repo(&self.data_dir, service_id))
            .unwrap_or(false);

        if is_managed_git {
            let _ = sqlx::query("DELETE FROM service_artifact_sources WHERE service_id = $1")
                .bind(service_id)
                .execute(&self.db)
                .await;
            let _ = sqlx::query("UPDATE services SET type = 'git'::service_type WHERE id = $1 AND type <> 'git'::service_type")
                .bind(service_id)
                .execute(&self.db)
                .await;
            let repo_url = git_repo_url.unwrap();
            tracing::info!("Validated managed git service: repo={repo_url} branch={git_branch}");
            return Ok(ImageSource::Git {
                repo_url,
                branch: git_branch,
                repo_path: directory_path,
            });
        }

        if svc_type == "git" {
            // ── Git service ──────────────────────────────────────────────────
            let repo_url = git_repo_url.filter(|u| !u.is_empty()).ok_or_else(|| {
                AppError::BadRequest(
                    "Git service has no repository URL configured. \
                     Set git_repo_url on the service.".to_string(),
                )
            })?;

            tracing::info!("Validated git service: repo={repo_url} branch={git_branch}");
            return Ok(ImageSource::Git {
                repo_url,
                branch: git_branch,
                repo_path: directory_path,
            });
        }

        // ── Shipyard internal artifact source (highest priority for non-git services) ──
        let artifact_source = sqlx::query_as::<_, (Uuid, String, String, String)>(
            "SELECT sas.namespace_id, rn.slug, sas.repo, sas.tag
             FROM service_artifact_sources sas
             JOIN registry_namespaces rn ON rn.id = sas.namespace_id
             WHERE sas.service_id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        // Only treat the service as bound to the internal artifact when `image` is empty
        // or actually points to this service's internal registry repository path.
        let is_artifact = if let Some((_, ref ns_slug, ref repo, _)) = artifact_source {
            is_internal_artifact_image(&image_col, &self.registry_hostname, ns_slug, repo)
        } else {
            false
        };

        if let (true, Some((namespace_id, _ns_slug, repo, mut tag))) = (is_artifact, artifact_source) {
            // Check if user manually updated the tag in image_col (skip digest-pinned refs and host:port prefixes).
            if !image_col.is_empty() && !image_col.contains('@') {
                let last_slash = image_col.rfind('/').unwrap_or(0);
                if let Some(pos) = image_col.rfind(':') {
                    if pos > last_slash {
                        let img_tag = &image_col[pos + 1..];
                        if !img_tag.is_empty() && img_tag != tag {
                            tag = img_tag.to_string();
                            let _ = sqlx::query("UPDATE service_artifact_sources SET tag = $1, updated_at = NOW() WHERE service_id = $2")
                                .bind(&tag)
                                .bind(service_id)
                                .execute(&self.db)
                                .await;
                        }
                    }
                }
            }

            // Resolve to an artifact row (latest pushed, matching namespace/repo/tag),
            // falling back to `latest` or newest pushed tag for that repo after migration.
            let exact_art = sqlx::query_as::<_, (Uuid, String)>(
                "SELECT id, kind
                 FROM artifacts
                 WHERE namespace_id = $1 AND repo = $2 AND tag = $3
                 ORDER BY pushed_at DESC
                 LIMIT 1",
            )
            .bind(namespace_id)
            .bind(&repo)
            .bind(&tag)
            .fetch_optional(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;

            let art = match exact_art {
                Some((id, kind)) => Some((id, kind, tag.clone())),
                None => {
                    let fallback = sqlx::query_as::<_, (Uuid, String, String)>(
                        "SELECT id, kind, tag
                         FROM artifacts
                         WHERE namespace_id = $1 AND repo = $2
                         ORDER BY (tag = 'latest') DESC, pushed_at DESC
                         LIMIT 1",
                    )
                    .bind(namespace_id)
                    .bind(&repo)
                    .fetch_optional(&self.db)
                    .await
                    .map_err(|e| AppError::Database(e.to_string()))?;

                    if let Some((_, _, ref fallback_tag)) = fallback {
                        if fallback_tag != &tag {
                            let _ = sqlx::query(
                                "UPDATE service_artifact_sources SET tag = $1, updated_at = NOW() WHERE service_id = $2",
                            )
                            .bind(fallback_tag)
                            .bind(service_id)
                            .execute(&self.db)
                            .await;
                        }
                    }
                    fallback
                }
            };

            if let Some((artifact_id, kind, resolved_tag)) = art {
                tracing::info!(
                    "Validated artifact source: namespace={namespace_id} repo={repo} tag={resolved_tag} kind={kind}"
                );
                return Ok(ImageSource::ShipyardArtifact {
                    namespace_id,
                    repo,
                    tag: resolved_tag,
                    kind,
                    artifact_id,
                });
            } else {
                return Err(AppError::BadRequest(format!(
                    "No artifact found for {repo}:{tag} in namespace {namespace_id}. \
                     Push an artifact to the registry first."
                )));
            }
        } else {
            // Service was switched away from internal artifact to an external image
            if !is_artifact {
                let _ = sqlx::query("DELETE FROM service_artifact_sources WHERE service_id = $1")
                    .bind(service_id)
                    .execute(&self.db)
                    .await;
            }

            // ── Image-based service ──────────────────────────────────────────
            let image_full = if !image_col.is_empty() {
                image_col
            } else if svc_type == "static" {
                // Static services default to nginx:alpine when no image is configured.
                "nginx:alpine".to_string()
            } else {
                let row = sqlx::query_as::<_, (String,)>(
                    "SELECT value_encrypted FROM service_envs \
                     WHERE service_id = $1 AND key = '__IMAGE__'",
                )
                .bind(service_id)
                .fetch_optional(&self.db)
                .await
                .map_err(|e| AppError::Database(e.to_string()))?;

                row.map(|(v,)| v)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| {
                        AppError::BadRequest(
                            "Service has no image configured. \
                             Set the image field or add a __IMAGE__ env var.".to_string(),
                        )
                    })?
            };

            // Split "image:tag" preserving registry host:port and digest-pinned refs.
            let (image, tag) = split_image_repo_tag(&image_full);
            let image = image.to_string();
            let tag = tag.to_string();

            tracing::info!("Validated config: image={image}:{tag}");
            Ok(ImageSource::Registry { image, tag })
        }
    }

    /// Step 1: Acquire the container image.
    ///
    /// Returns the resolved image reference to use in the service spec.
    /// For `Registry` sources: pulls from Docker Hub / registry, returns `"image:tag"`.
    /// For `Git` sources: clones/pulls the repo, builds with `docker build`, returns
    ///   `"shipyard/{slug}:{short_sha}"`.
    /// Load DOCKER_REGISTRY / DOCKER_USERNAME / DOCKER_PASSWORD for a service.
    fn internal_registry_auth_for(&self, image_ref: &str) -> Option<RegistryAuthSpec> {
        build_internal_registry_auth(&self.registry_hostname, &self.secret_key, image_ref)
    }

    async fn load_registry_credentials(&self, service_id: Uuid) -> (String, String, String) {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value_encrypted FROM service_envs
             WHERE service_id = $1 AND key IN ('DOCKER_REGISTRY','DOCKER_USERNAME','DOCKER_PASSWORD')",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .unwrap_or_default();

        let mut registry = String::new();
        let mut username = String::new();
        let mut password = String::new();
        for (k, v) in rows {
            let plain = shipyard_common::crypto::decrypt_or_passthrough(&self.secret_key, &v);
            match k.as_str() {
                "DOCKER_REGISTRY" => registry = plain,
                "DOCKER_USERNAME" => username = plain,
                "DOCKER_PASSWORD" => password = plain,
                _ => {}
            }
        }
        (registry, username, password)
    }

    async fn step_acquire_image(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        step_id: Uuid,
        source: &ImageSource,
        source_ref: &str,
    ) -> AppResult<String> {
        match source {
            ImageSource::Registry { image, tag } => {
                tracing::info!("Pulling image: {image}:{tag}");
                let (registry, username, password) = self.load_registry_credentials(service_id).await;
                let full_ref = format!("{image}:{tag}");
                let auth = if !username.is_empty() && !password.is_empty() {
                    let server = if registry.is_empty() { "https://index.docker.io/v1/".to_string() } else { registry.clone() };
                    tracing::info!("Using registry credentials for user '{username}' at '{server}'");
                    Some((username, password, server))
                } else {
                    self.internal_registry_auth_for(&full_ref)
                        .map(|a| (a.username, a.password, a.server_address))
                };
                let lines = self.docker.pull_image(image, tag, auth.as_ref().map(|(u, p, s)| (u.as_str(), p.as_str(), s.as_str()))).await?;
                for line in &lines {
                    self.insert_log(deployment_id, Some(step_id), "info", line).await;
                    self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", line).await;
                }
                // Resolve the pulled image to its digest so Docker Swarm sees
                // a real change on each redeploy (tag strings like `:latest` are
                // static and Swarm won't restart containers if the ref is unchanged).
                let resolved = self.docker.resolve_image_digest(image, tag).await?;
                tracing::info!("Resolved image digest: {resolved}");
                let resolved_msg = format!("Resolved: {resolved}");
                self.insert_log(deployment_id, Some(step_id), "info", &resolved_msg).await;
                self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &resolved_msg).await;
                Ok(resolved)
            }

            ImageSource::Git { repo_url, branch, repo_path: service_dir, .. } => {
                let target_ref = if source_ref.is_empty() || source_ref == "manual" || source_ref == "webhook" {
                    branch
                } else {
                    source_ref
                };

                // Clone into an ephemeral per-deployment workspace
                // (`<data_dir>/builds/<deployment_id>`) instead of keeping a
                // permanent checkout in the service directory. The workspace is
                // removed when this arm finishes — explicitly on success, or by
                // `Drop` on any error / early return.
                let workspace = crate::build_workspace::BuildWorkspace::prepare(&self.data_dir, deployment_id)
                    .await
                    .map_err(|e| AppError::Internal(format!("prepare build workspace: {e}")))?;
                let workspace_path = workspace.path_string();
                let repo_path = workspace_path.as_str();

                self.step_clone_or_pull(
                    org_id, project_id, service_id, deployment_id, step_id,
                    repo_url, branch, target_ref, repo_path,
                ).await?;

                // Resolve HEAD commit to finalize the image tag
                let commit_info = self.git_head_commit(repo_path).await?;
                let sha_len = 7.min(commit_info.sha.len());
                let short_sha = &commit_info.sha[..sha_len];

                // Image name comes from the service directory (its slug), not the
                // ephemeral workspace, so tags stay stable across deployments.
                let slug = std::path::Path::new(service_dir)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("service")
                    .to_string();
                let local_tag = format!("shipyard/{slug}:{short_sha}");

                let msg = format!("Building image {local_tag} from commit {}", commit_info.sha);
                self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
                self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;

                let dockerfile_path = format!("{repo_path}/Dockerfile");
                let dockerfile = if std::path::Path::new(&dockerfile_path).exists() {
                    // Check if service has ports configured, if not extract EXPOSE from Dockerfile
                    if let Ok(df_content) = tokio::fs::read_to_string(&dockerfile_path).await {
                        let (upgraded_df, upgraded) = upgrade_dockerfile_node_version(&df_content);
                        if upgraded {
                            let upgrade_log = "Detected outdated Node base image in Dockerfile; automatically upgraded to node:22 for ES2024 / Promise.withResolvers compatibility.".to_string();
                            self.insert_log(deployment_id, Some(step_id), "info", &upgrade_log).await;
                            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &upgrade_log).await;
                            let _ = tokio::fs::write(&dockerfile_path, &upgraded_df).await;
                        }
                        let effective_df = if upgraded { &upgraded_df } else { &df_content };
                        if let Some(port) = detect_dockerfile_port(effective_df) {
                            let ports_json: serde_json::Value = sqlx::query_scalar(
                                "SELECT ports FROM services WHERE id = $1"
                            )
                            .bind(service_id)
                            .fetch_one(&self.db)
                            .await
                            .unwrap_or(serde_json::Value::Array(vec![]));

                            let is_ports_empty = match &ports_json {
                                serde_json::Value::Array(arr) => arr.is_empty(),
                                _ => true,
                            };

                            if is_ports_empty {
                                let default_ports = serde_json::json!([port.to_string()]);
                                if let Err(e) = sqlx::query("UPDATE services SET ports = $1 WHERE id = $2")
                                    .bind(default_ports)
                                    .bind(service_id)
                                    .execute(&self.db)
                                    .await
                                {
                                    tracing::error!("Failed to update service default ports from Dockerfile EXPOSE: {e}");
                                } else {
                                    let port_log = format!("Detected port {port} from Dockerfile EXPOSE; set routing port.");
                                    self.insert_log(deployment_id, Some(step_id), "info", &port_log).await;
                                    self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &port_log).await;
                                }
                            }
                        }
                    }
                    "Dockerfile".to_string()
                } else {
                    let search_path = std::path::Path::new(repo_path);
                    if let Some(ssr_detect) = crate::ssr::detect_ssr_framework(search_path) {
                        let auto_dockerfile_path = format!("{repo_path}/Dockerfile.shipyard-auto");
                        tokio::fs::write(&auto_dockerfile_path, &ssr_detect.dockerfile_content)
                            .await
                            .map_err(|e| AppError::Internal(format!("Failed to write auto-generated Dockerfile: {e}")))?;

                        let log_msg = format!(
                            "Auto-detected {} SSR framework. Generated optimized Dockerfile at Dockerfile.shipyard-auto.",
                            ssr_detect.framework.name()
                        );
                        self.insert_log(deployment_id, Some(step_id), "info", &log_msg).await;
                        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &log_msg).await;

                        let icon_name = match ssr_detect.framework {
                            crate::ssr::SsrFramework::NextJs        => Some("nextjs"),
                            crate::ssr::SsrFramework::SvelteKit     => Some("sveltekit"),
                            crate::ssr::SsrFramework::Nuxt          => Some("nuxtjs"),
                            crate::ssr::SsrFramework::Angular       => Some("angular"),
                            crate::ssr::SsrFramework::TanStackStart => Some("tanstack"),
                        };
                        if let Some(ic) = icon_name {
                            sqlx::query("UPDATE services SET icon = $1 WHERE id = $2")
                                .bind(ic)
                                .bind(service_id)
                                .execute(&self.db)
                                .await
                                .ok();
                        }

                        // If no port is set on the service, default it to 3000 in the DB so Traefik routes to it
                        let ports_json: serde_json::Value = sqlx::query_scalar(
                            "SELECT ports FROM services WHERE id = $1"
                        )
                        .bind(service_id)
                        .fetch_one(&self.db)
                        .await
                        .unwrap_or(serde_json::Value::Array(vec![]));

                        let is_ports_empty = match &ports_json {
                            serde_json::Value::Array(arr) => arr.is_empty(),
                            _ => true,
                        };

                        if is_ports_empty {
                            let default_ports = serde_json::json!([ssr_detect.default_port.to_string()]);
                            if let Err(e) = sqlx::query("UPDATE services SET ports = $1 WHERE id = $2")
                                .bind(default_ports)
                                .bind(service_id)
                                .execute(&self.db)
                                .await
                            {
                                tracing::error!("Failed to update service default ports for SSR: {e}");
                            } else {
                                let port_log = format!(
                                    "Defaulted routing port to {} for {} SSR application.",
                                    ssr_detect.default_port,
                                    ssr_detect.framework.name()
                                );
                                self.insert_log(deployment_id, Some(step_id), "info", &port_log).await;
                                self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &port_log).await;
                            }
                        }

                        "Dockerfile.shipyard-auto".to_string()
                    } else {
                        return Err(AppError::BadRequest(
                            "No Dockerfile found in repository root, and no supported SSR framework (Next.js, SvelteKit, Nuxt.js) was detected.".to_string(),
                        ));
                    }
                };

                if let Some((target, report)) = crate::node_platform::sanitize_node_platform_for_build(
                    std::path::Path::new(repo_path),
                    &dockerfile,
                ) {
                    let sanitize_msg = report.summary_message(&target);
                    tracing::info!(%deployment_id, %sanitize_msg);
                    self.insert_log(deployment_id, Some(step_id), "info", &sanitize_msg).await;
                    self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &sanitize_msg).await;
                }

                let build_output = self.docker.build_image(&local_tag, repo_path, &dockerfile).await?;
                let log_level = if build_output.error.is_some() { "warn" } else { "info" };

                for line in &build_output.lines {
                    if !line.trim().is_empty() {
                        self.insert_log(deployment_id, Some(step_id), log_level, line).await;
                        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, log_level, line).await;
                    }
                }

                if let Some(err_msg) = build_output.error {
                    return Err(AppError::Docker(err_msg));
                }

                // The image is built — the source checkout is no longer needed.
                match workspace.cleanup().await {
                    Ok(()) => {
                        let msg = "Removed build workspace (cloned source)".to_string();
                        self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
                        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;
                    }
                    Err(e) => {
                        tracing::warn!(%deployment_id, path = %workspace_path, "failed to remove build workspace: {e}");
                    }
                }

                // Push to internal registry whenever configured so Docker Swarm
                // (manager AND worker nodes) pulls the pushed registry image
                // (`registry.../ns/repo:<sha>`) rather than an unpushed local tag.
                let final_ref = if !self.registry_hostname.is_empty() && self.registry.is_some() {
                    let sha_len = 7.min(commit_info.sha.len());
                    let tag = &commit_info.sha[..sha_len];
                    let repo = self.service_slug_or_id(service_id).await;

                    let push_msg = format!("Saving and pushing Docker image to internal registry: {local_tag}");
                    self.insert_log(deployment_id, Some(step_id), "info", &push_msg).await;
                    self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &push_msg).await;

                    let pusher = self.registry.as_ref().ok_or_else(|| {
                        AppError::Internal("internal registry not configured".to_string())
                    })?;
                    let push_result = pusher.push_docker_image(
                        org_id,
                        project_id,
                        &repo,
                        tag,
                        &local_tag,
                    ).await;

                    match push_result {
                        Ok(manifest_digest) => {
                            // Resolve namespace id and slug for this project
                            let ns_row: Option<(Uuid, String)> = sqlx::query_as(
                                "SELECT id, slug FROM registry_namespaces WHERE org_id = $1 AND project_id = $2",
                            )
                            .bind(org_id)
                            .bind(project_id)
                            .fetch_optional(&self.db)
                            .await
                            .map_err(|e| AppError::Database(e.to_string()))?;

                            let (_ns_id, ns_slug) = ns_row.ok_or_else(|| {
                                AppError::Internal(format!(
                                    "Internal registry namespace not found after pushing image for project {project_id}"
                                ))
                            })?;

                            let host = self.registry_hostname.trim_end_matches('/');
                            let canonical_base = format!("{host}/{ns_slug}/{repo}");
                            let canonical_ref = canonical_internal_image_ref(host, &ns_slug, &repo, tag);

                            // Tag in local docker daemon so both canonical reference and latest are present locally
                            if let Err(e) = self.docker.tag_image(&local_tag, &canonical_base, tag).await {
                                tracing::warn!("Failed to tag image as {canonical_ref}: {e}");
                            }
                            if let Err(e) = self.docker.tag_image(&local_tag, &canonical_base, "latest").await {
                                tracing::warn!("Failed to tag image as {canonical_base}:latest: {e}");
                            }

                            let pushed_msg = format!(
                                "Pushed Docker image to internal registry: {canonical_ref} ({manifest_digest})"
                            );
                            self.insert_log(deployment_id, Some(step_id), "info", &pushed_msg).await;
                            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &pushed_msg).await;

                            // Return the pushed internal registry reference so Swarm
                            // creates/updates the service with a pullable image across all nodes.
                            canonical_ref
                        }
                        Err(e) => {
                            let err_msg = format!("Failed to push Docker image to internal registry storage: {e}");
                            tracing::error!(deployment_id = %deployment_id, "{err_msg}");
                            self.insert_log(deployment_id, Some(step_id), "error", &err_msg).await;
                            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "error", &err_msg).await;
                            return Err(AppError::Internal(err_msg));
                        }
                    }
                } else {
                    local_tag
                };

                // Store the final deployed image reference so the UI displays what's running.
                sqlx::query("UPDATE services SET image = $1 WHERE id = $2")
                    .bind(&final_ref)
                    .bind(service_id)
                    .execute(&self.db)
                    .await
                    .map_err(|e| AppError::Database(e.to_string()))?;

                tracing::info!("Git build complete: {final_ref}");
                Ok(final_ref)
            }

            ImageSource::ShipyardArtifact { namespace_id, repo, tag, kind, artifact_id } => {
                let msg = format!(
                    "Deploying from Shipyard artifact: {repo}:{tag} (kind={kind}, id={artifact_id})"
                );
                self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
                self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;

                // Fetch manifest digest so we can pass it to kind-specific handlers.
                let manifest_digest: String = sqlx::query_scalar(
                    "SELECT manifest_digest FROM artifacts WHERE id = $1",
                )
                .bind(artifact_id)
                .fetch_one(&self.db)
                .await
                .map_err(|e| AppError::Database(format!("artifact not found: {e}")))?;

                match kind.as_str() {
                    "docker_image" => {
                        if self.registry_hostname.is_empty() {
                            return Err(AppError::Internal(
                                "Cannot deploy docker_image artifact: \
                                 registry_hostname is not configured in [registry] config."
                                    .into(),
                            ));
                        }
                        // Resolve namespace slug (org-slug/project-slug) for a readable image ref.
                        let ns_slug: String = sqlx::query_scalar(
                            "SELECT slug FROM registry_namespaces WHERE id = $1",
                        )
                        .bind(namespace_id)
                        .fetch_one(&self.db)
                        .await
                        .map_err(|e| AppError::Database(format!("namespace not found: {e}")))?;

                        // Pull the image from the internal registry.
                        let image_base = format!(
                            "{}/{}/{}",
                            self.registry_hostname, ns_slug, repo
                        );
                        let image_ref = format!("{image_base}:{tag}");
                        let _ = sqlx::query(
                            "UPDATE services SET image = $1, updated_at = NOW()
                             WHERE id = $2 AND COALESCE(image, '') <> $1",
                        )
                        .bind(&image_ref)
                        .bind(service_id)
                        .execute(&self.db)
                        .await;
                        let pull_msg = format!("Pulling image from internal registry: {image_ref}");
                        self.insert_log(deployment_id, Some(step_id), "info", &pull_msg).await;
                        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &pull_msg).await;

                        let (registry, username, password) = self.load_registry_credentials(service_id).await;
                        let auth = if !username.is_empty() && !password.is_empty() {
                            let server = if registry.is_empty() {
                                self.registry_hostname.clone()
                            } else {
                                registry
                            };
                            Some((username, password, server))
                        } else {
                            self.internal_registry_auth_for(&image_ref)
                                .map(|a| (a.username, a.password, a.server_address))
                        };

                        let lines = self
                            .docker
                            .pull_image(
                                &image_base,
                                tag,
                                auth.as_ref().map(|(u, p, s)| (u.as_str(), p.as_str(), s.as_str())),
                            )
                            .await?;
                        for line in &lines {
                            if !line.trim().is_empty() {
                                self.insert_log(deployment_id, Some(step_id), "info", line).await;
                            }
                        }

                        // Resolve to an immutable digest ref so Swarm sees a real
                        // change when a moving tag like `:latest` is re-pushed —
                        // otherwise the unchanged `:latest` ref won't restart the
                        // running containers. Fall back to the artifact's recorded
                        // manifest_digest if Docker didn't report RepoDigests.
                        let mut resolved = self.docker.resolve_image_digest(&image_base, tag).await?;
                        if !resolved.contains("@sha256:") && manifest_digest.starts_with("sha256:") {
                            resolved = format!("{image_base}@{manifest_digest}");
                        }
                        let resolved_msg = format!("Resolved: {resolved}");
                        self.insert_log(deployment_id, Some(step_id), "info", &resolved_msg).await;
                        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &resolved_msg).await;
                        Ok(resolved)
                    }
                    "static_bundle" => {
                        // Sentinel: the execute_deployment caller will short-circuit
                        // to run_static_from_artifact_steps.
                        Ok(format!("__ARTIFACT_STATIC__:{artifact_id}:{manifest_digest}"))
                    }
                    "edge_function" => {
                        // Sentinel: the execute_deployment caller will short-circuit
                        // to run_edge_from_artifact_steps.
                        Ok(format!("__ARTIFACT_EDGE__:{artifact_id}:{manifest_digest}"))
                    }
                    other => Err(AppError::Internal(format!(
                        "Unsupported artifact kind '{other}'. \
                         Supported: docker_image, static_bundle, edge_function."
                    ))),
                }
            }
        }
    }

    /// Clone the repo if it doesn't exist yet, otherwise checkout specific target_ref.
    async fn step_clone_or_pull(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        step_id: Uuid,
        repo_url: &str,
        default_branch: &str,
        target_ref: &str,
        repo_path: &str,
    ) -> AppResult<()> {
        // A local path would read the Shipyard host's filesystem (including
        // other tenants' sources). Only a service's own managed repo is allowed.
        if !is_remote_git_url(repo_url) && repo_url != managed_source_repo(&self.data_dir, service_id) {
            return Err(AppError::BadRequest(
                "Git repository must be a remote URL (https://, ssh:// or git@host:path)".to_string(),
            ));
        }
        let repo_path = repo_path.to_string();
        let repo_url = repo_url.to_string();
        let default_branch = default_branch.to_string();
        let target_ref = target_ref.to_string();

        let mut authenticated_url = repo_url.clone();
        
        let git_provider_row = sqlx::query_as::<_, (Option<Uuid>,)>(
            "SELECT git_provider_id FROM services WHERE id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .ok()
        .flatten();

        let git_provider_id = git_provider_row.and_then(|r| r.0);

        if let Some(prov_id) = git_provider_id {
            let prov_row = sqlx::query_as::<_, (String, String)>(
                "SELECT provider_type, token FROM git_providers WHERE id = $1",
            )
            .bind(prov_id)
            .fetch_optional(&self.db)
            .await
            .ok()
            .flatten();

            if let Some((provider_type, token)) = prov_row {
                if repo_url.starts_with("https://") {
                    let domain_part = repo_url.strip_prefix("https://").unwrap_or(&repo_url);
                    let clean_domain = if let Some(idx) = domain_part.find('@') {
                        &domain_part[idx + 1..]
                    } else {
                        domain_part
                    };

                    match provider_type.as_str() {
                        "github" => {
                            authenticated_url = format!("https://x-access-token:{}@{}", token, clean_domain);
                        }
                        "gitlab" => {
                            authenticated_url = format!("https://oauth2:{}@{}", token, clean_domain);
                        }
                        "bitbucket" => {
                            authenticated_url = format!("https://x-token-auth:{}@{}", token, clean_domain);
                        }
                        _ => {
                            authenticated_url = format!("https://{}@{}", token, clean_domain);
                        }
                    }
                }
            }
        } else {
            // Backward compatibility fallback to global tokens
            if repo_url.starts_with("https://") {
                let domain_part = repo_url.strip_prefix("https://").unwrap_or(&repo_url);
                let clean_domain = if let Some(idx) = domain_part.find('@') {
                    &domain_part[idx + 1..]
                } else {
                    domain_part
                };

                let global_token = if repo_url.contains("github.com") {
                    sqlx::query_as::<_, (serde_json::Value,)>(
                        "SELECT value FROM system_config WHERE key = 'git_github_token' LIMIT 1"
                    )
                    .fetch_optional(&self.db)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|v| v.0.as_str().map(str::to_string))
                } else if repo_url.contains("gitlab.com") {
                    sqlx::query_as::<_, (serde_json::Value,)>(
                        "SELECT value FROM system_config WHERE key = 'git_gitlab_token' LIMIT 1"
                    )
                    .fetch_optional(&self.db)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|v| v.0.as_str().map(str::to_string))
                } else if repo_url.contains("bitbucket.org") {
                    sqlx::query_as::<_, (serde_json::Value,)>(
                        "SELECT value FROM system_config WHERE key = 'git_bitbucket_token' LIMIT 1"
                    )
                    .fetch_optional(&self.db)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|v| v.0.as_str().map(str::to_string))
                } else {
                    None
                };

                if let Some(token) = global_token {
                    if repo_url.contains("github.com") {
                        authenticated_url = format!("https://x-access-token:{}@{}", token, clean_domain);
                    } else if repo_url.contains("gitlab.com") {
                        authenticated_url = format!("https://oauth2:{}@{}", token, clean_domain);
                    } else if repo_url.contains("bitbucket.org") {
                        authenticated_url = format!("https://x-token-auth:{}@{}", token, clean_domain);
                    }
                }
            }
        }

        let path_exists = tokio::fs::metadata(&repo_path).await.is_ok();

        if path_exists {
            let msg = format!("Checking out reference '{target_ref}'");
            self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;

            let auth_url_cp = authenticated_url.clone();
            tokio::task::spawn_blocking(move || {
                let git = GitService::new(&repo_path);
                git.checkout_ref(&repo_path, &target_ref, Some(&auth_url_cp))
            })
            .await
            .map_err(|e| AppError::Internal(format!("spawn_blocking panicked: {e}")))?
            .map_err(|e| AppError::Git(format!("checkout failed: {e}")))?;
        } else {
            // Ensure parent directory exists
            if let Some(parent) = std::path::Path::new(&repo_path).parent() {
                tokio::fs::create_dir_all(parent).await
                    .map_err(|e| AppError::Internal(format!("mkdir failed: {e}")))?;
            }

            let msg = format!("Cloning {repo_url} and checking out '{target_ref}'");
            self.insert_log(deployment_id, Some(step_id), "info", &msg).await;
            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &msg).await;

            let deployment_id_cp = deployment_id;
            let step_id_cp = step_id;
            let db = self.db.clone();
            let path_cp = repo_path.clone();
            let target_ref_cp = target_ref.clone();
            let authenticated_url_cp = authenticated_url.clone();

            let last_log = std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now() - std::time::Duration::from_secs(5)));
            let last_log_cp = std::sync::Arc::clone(&last_log);

            tokio::task::spawn_blocking(move || {
                let git = GitService::new(&path_cp);
                // Clone default branch first, then checkout the specific ref
                git.clone_repo(&authenticated_url_cp, &path_cp, Some(&default_branch), move |progress| {
                    if let Ok(mut last) = last_log_cp.lock() {
                        let is_important = progress.contains("100%") || progress.contains("Resolving deltas");
                        if last.elapsed() < std::time::Duration::from_millis(500) && !is_important {
                            return;
                        }
                        *last = std::time::Instant::now();
                    }
                    let db2 = db.clone();
                    let msg = progress.to_string();
                    tokio::spawn(async move {
                        let _ = sqlx::query(
                            "INSERT INTO deployment_logs (id, deployment_id, step_id, level, message, timestamp)
                             VALUES ($1, $2, $3, 'info'::log_level, $4, NOW())",
                        )
                        .bind(uuid::Uuid::now_v7())
                        .bind(deployment_id_cp)
                        .bind(step_id_cp)
                        .bind(msg)
                        .execute(&db2)
                        .await;
                    });
                })?;

                git.checkout_ref(&path_cp, &target_ref_cp, Some(&authenticated_url_cp))
            })
            .await
            .map_err(|e| AppError::Internal(format!("spawn_blocking panicked: {e}")))?
            .map_err(|e| AppError::Git(format!("clone/checkout failed: {e}")))?;
        }

        Ok(())
    }

    /// Get the HEAD commit of a repository (blocking, called via spawn_blocking).
    async fn git_head_commit(&self, repo_path: &str) -> AppResult<shipyard_git::CommitInfo> {
        let path = repo_path.to_string();
        tokio::task::spawn_blocking(move || {
            let git = GitService::new(&path);
            git.head_commit(&path)
        })
        .await
        .map_err(|e| AppError::Internal(format!("spawn_blocking panicked: {e}")))?
    }

    /// Step 2: Read non-secret env vars, return as `KEY=VALUE` strings.
    async fn step_apply_env_vars(&self, service_id: Uuid) -> AppResult<Vec<String>> {
        // Fetch ALL env vars (including secrets) — secrets are encrypted and
        // must be decrypted before being injected into the container spec.
        // Internal vars (prefixed `__`) are excluded — they're platform metadata.
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT key, value_encrypted
             FROM service_envs
             WHERE service_id = $1
               AND key NOT LIKE '\\_\\_%' ESCAPE '\\'
             ORDER BY key ASC",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let env: Vec<String> = rows
            .into_iter()
            .map(|(k, v)| {
                let plaintext = shipyard_common::crypto::decrypt_or_passthrough(&self.secret_key, &v);
                format!("{k}={plaintext}")
            })
            .collect();

        tracing::info!("Applied {} env vars (including secrets)", env.len());
        Ok(env)
    }

    /// Step 3: Build MountSpec list from the volumes table, supplemented by any
    /// `__VOLUME_MOUNTS__` env var that was stored during service creation.
    /// Step 3: the service's configured mounts, plus a durable named volume for
    /// every `VOLUME` path the image declares that nothing else covers.
    ///
    /// Without the latter, Docker gives each new task container a fresh,
    pub async fn finalize_host_mounts(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        mounts: &mut [MountSpec],
    ) {
        for m in mounts.iter_mut() {
            if m.source.starts_with('/') || m.source.starts_with('.') {
                m.mount_type = MountType::Bind;
                continue;
            }

            let host_dir = resolve_volume_host_path(
                &self.data_dir,
                org_id,
                project_id,
                service_id,
                &m.source,
            );

            if let Err(e) = tokio::fs::create_dir_all(&host_dir).await {
                tracing::error!(%service_id, path = %host_dir.display(), "failed to create volume directory: {e}");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = tokio::fs::set_permissions(&host_dir, std::fs::Permissions::from_mode(0o777)).await;
            }

            // Best-effort data migration from old Docker local volume
            let docker_vol_path = format!("/var/lib/docker/volumes/{}/_data", m.source);
            let docker_path = std::path::Path::new(&docker_vol_path);
            if docker_path.is_dir() {
                if is_dir_empty(&host_dir).await {
                    let src = docker_path.to_path_buf();
                    let dst = host_dir.clone();
                    tracing::info!(%service_id, from = %src.display(), to = %dst.display(), "migrating existing docker volume data to host directory");
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = copy_dir_all_sync(&src, &dst);
                    }).await;
                }
            }

            tracing::info!(%service_id, volume = %m.source, host_dir = %host_dir.display(), target = %m.target, "mapping named volume to host bind mount");
            m.source = host_dir.to_string_lossy().to_string();
            m.mount_type = MountType::Bind;
        }
    }

    /// Step 3: Build MountSpec list from the volumes table, supplemented by any
    /// `__VOLUME_MOUNTS__` env var that was stored during service creation.
    /// Step 3: the service's configured mounts, plus a durable named volume for
    /// every `VOLUME` path the image declares that nothing else covers.
    ///
    /// Without the latter, Docker gives each new task container a fresh,
    /// empty anonymous volume — so a database loses all its data whenever
    /// Swarm replaces its container (redeploy, daemon restart, platform
    /// update, OOM kill).
    async fn repair_non_root_volume_ownership(
        &self,
        docker: &dyn shipyard_docker::engine::DockerEngine,
        service_id: Uuid,
        image_ref: &str,
        mounts: &[MountSpec],
    ) {
        if !cfg!(unix) {
            return;
        }
        let host_paths: Vec<std::path::PathBuf> = mounts
            .iter()
            .filter(|m| matches!(m.mount_type, MountType::Bind) && !m.readonly)
            .map(|m| std::path::PathBuf::from(&m.source))
            .filter(|p| p.is_dir())
            .collect();
        if host_paths.is_empty() {
            return;
        }

        // Only inspect image / resolve UID if a mounted directory contains root-owned
        // files or subdirectories (e.g. extracted from a migration archive as UID 0).
        let candidate_paths: Vec<std::path::PathBuf> = host_paths
            .into_iter()
            .filter(|p| dir_has_root_owned_children(p))
            .collect();
        if candidate_paths.is_empty() {
            return;
        }

        let config_user = match docker.image_user(image_ref).await {
            Ok(u) => u,
            Err(e) => {
                tracing::debug!(
                    %service_id,
                    image = %image_ref,
                    error = %e,
                    "Skipping non-root volume ownership repair: image inspection unavailable"
                );
                return;
            }
        };

        let Some(run_as) = parse_non_root_image_user(config_user.as_deref()) else {
            return;
        };

        let Some((uid, gid)) = resolve_non_root_image_uid_gid(image_ref, &run_as).await else {
            tracing::warn!(
                %service_id,
                image = %image_ref,
                ?run_as,
                "Could not resolve UID/GID for non-root container image"
            );
            return;
        };
        if uid == 0 {
            return;
        }

        let repaired = tokio::task::spawn_blocking(move || {
            let mut count = 0usize;
            for path in candidate_paths {
                count += repair_root_owned_children_sync(&path, uid, gid);
            }
            count
        })
        .await
        .unwrap_or(0);

        if repaired > 0 {
            tracing::info!(
                %service_id,
                image = %image_ref,
                uid,
                gid,
                repaired_entries = repaired,
                "Repaired root-owned volume entries for non-root container user"
            );
        }
    }

    async fn step_configure_volumes(
        &self,
        org_id: Uuid,
        service_id: Uuid,
        project_id: Uuid,
        image_ref: &str,
    ) -> AppResult<Vec<MountSpec>> {
        let mut mounts = self.configured_mounts(service_id).await?;
        let added = self
            .persist_declared_volumes(&*self.docker, service_id, project_id, image_ref, &mounts)
            .await;
        mounts.extend(added);

        // Query the service record to get its configured image and icon
        let (svc_image, svc_icon): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT image, icon FROM services WHERE id = $1"
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .ok()
        .flatten()
        .map(|(i, ic)| (i, ic))
        .unwrap_or((None, None));

        let db_default_path = default_database_volume_path_with_icon(image_ref, svc_icon.as_deref())
            .or_else(|| svc_image.as_deref().and_then(|img| default_database_volume_path_with_icon(img, svc_icon.as_deref())));

        // If a canonical database path is mounted (e.g. /var/lib/postgresql/data),
        // clean up any spurious auto-generated /data mount that was previously injected by mistake.
        if let Some(canonical) = db_default_path {
            if canonical != "/data" && mounts.iter().any(|m| normalize_mount_target(&m.target) == canonical) {
                let spurious_prefix = format!("{}-", self.label_prefix);
                if let Some(pos) = mounts.iter().position(|m| {
                    normalize_mount_target(&m.target) == "/data"
                        && m.source.starts_with(&spurious_prefix)
                }) {
                    let spurious = mounts.remove(pos);
                    tracing::info!(%service_id, volume = %spurious.source, "pruning spurious /data volume for database");
                    let _ = sqlx::query("DELETE FROM volumes WHERE service_id = $1 AND mount_path = '/data'")
                        .bind(service_id)
                        .execute(&self.db)
                        .await;
                    let _ = self.docker.remove_volume(&spurious.source).await;
                }
            }
        }

        self.finalize_host_mounts(org_id, project_id, service_id, &mut mounts).await;
        self.repair_non_root_volume_ownership(&*self.docker, service_id, image_ref, &mounts).await;

        tracing::info!("Configured {} mounts", mounts.len());
        Ok(mounts)
    }

    /// Mounts the user configured: rows in `volumes` plus `__VOLUME_MOUNTS__`.
    async fn configured_mounts(&self, service_id: Uuid) -> AppResult<Vec<MountSpec>> {
        let rows = sqlx::query_as::<_, (String, String, String)>(
            "SELECT name, mount_path, driver
             FROM volumes
             WHERE service_id = $1
             ORDER BY created_at ASC",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let mut mounts: Vec<MountSpec> = rows
            .into_iter()
            .map(|(name, mount_path, driver)| MountSpec {
                source: name,
                target: mount_path,
                mount_type: if driver == "local" || driver == "volume" {
                    MountType::Volume
                } else {
                    MountType::Bind
                },
                readonly: false,
            })
            .collect();

        // Also consume the __VOLUME_MOUNTS__ env var written by the creation form.
        // Each entry is { "source": "<name|path>", "target": "<path>", "read_only": bool }.
        if let Ok(Some((raw,))) = sqlx::query_as::<_, (String,)>(
            "SELECT value_encrypted FROM service_envs
             WHERE service_id = $1 AND key = '__VOLUME_MOUNTS__'",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        {
            let decrypted = shipyard_common::crypto::decrypt_or_passthrough(&self.secret_key, &raw);
            if let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&decrypted) {
                for entry in entries {
                    let source = entry.get("source").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let target = entry.get("target").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let readonly = entry.get("read_only").and_then(|v| v.as_bool()).unwrap_or(false);
                    if source.is_empty() || target.is_empty() { continue; }
                    let norm_target = normalize_mount_target(&target);

                    // If target is already present, user explicitly overrode or configured it
                    if let Some(existing_mount) = mounts.iter_mut().find(|m| normalize_mount_target(&m.target) == norm_target) {
                        existing_mount.source = source.clone();
                        existing_mount.readonly = readonly;
                        let is_bind = source.starts_with('/') || source.starts_with('.');
                        existing_mount.mount_type = if is_bind { MountType::Bind } else { MountType::Volume };
                        let _ = sqlx::query(
                            "UPDATE volumes SET name = $1, driver = $2 WHERE service_id = $3 AND mount_path = $4",
                        )
                        .bind(&source)
                        .bind(if is_bind { "bind" } else { "local" })
                        .bind(service_id)
                        .bind(&target)
                        .execute(&self.db)
                        .await;
                        continue;
                    }

                    let is_bind = source.starts_with('/') || source.starts_with('.');
                    mounts.push(MountSpec {
                        source: source.clone(),
                        target: target.clone(),
                        mount_type: if is_bind { MountType::Bind } else { MountType::Volume },
                        readonly,
                    });
                    if !is_bind {
                        let _ = sqlx::query(
                            "INSERT INTO volumes (service_id, project_id, name, mount_path, driver)
                             VALUES ($1, (SELECT project_id FROM services WHERE id = $1), $2, $3, 'local')",
                        )
                        .bind(service_id)
                        .bind(&source)
                        .bind(&target)
                        .execute(&self.db)
                        .await;
                    }
                }
            }
        }

        Ok(mounts)
    }

    /// For each `VOLUME` path declared by `image_ref` that `existing` doesn't
    /// cover, choose a durable named volume, record it in `volumes` (so it is
    /// visible in the UI and reused by every later deploy), and return the
    /// new mounts.
    ///
    /// If the service's running task already holds data at that path in an
    /// anonymous volume, that volume is adopted by name so the data carries
    /// over; otherwise a deterministic `<prefix>-<service_id>-<path>` name is
    /// used. Best-effort: an image that can't be inspected adds nothing.
    async fn persist_declared_volumes(
        &self,
        docker: &dyn DockerEngine,
        service_id: Uuid,
        project_id: Uuid,
        image_ref: &str,
        existing: &[MountSpec],
    ) -> Vec<MountSpec> {
        let mut declared = match docker.image_declared_volumes(image_ref).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(%service_id, "could not inspect image {image_ref} for VOLUME paths: {e}");
                vec![]
            }
        };

        // Query the service record to get its configured image, icon, and type
        let (svc_type, svc_image, svc_icon): (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT type::text, image, icon FROM services WHERE id = $1"
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .ok()
        .flatten()
        .map(|(t, i, ic)| (Some(t), i, ic))
        .unwrap_or((None, None, None));

        // Fallback for well-known database engines or database service types:
        // ensure their canonical persistent data path is included even if image inspection
        // failed (e.g. image wasn't pulled yet or digest reference lookup failed).
        let db_default_path = default_database_volume_path_with_icon(image_ref, svc_icon.as_deref())
            .or_else(|| svc_image.as_deref().and_then(|img| default_database_volume_path_with_icon(img, svc_icon.as_deref())));

        if let Some(default_path) = db_default_path {
            if !declared.iter().any(|p| normalize_mount_target(p) == default_path) {
                declared.push(default_path.to_string());
            }
        } else if svc_type.as_deref() == Some("database") && declared.is_empty() && existing.is_empty() {
            // Only fall back to generic /data if NO mounts are configured at all
            declared.push("/data".to_string());
        }

        let covered: Vec<&str> = existing.iter().map(|m| normalize_mount_target(&m.target)).collect();
        let missing: Vec<&String> = declared
            .iter()
            .filter(|p| !covered.contains(&normalize_mount_target(p)))
            .collect();
        if missing.is_empty() {
            return vec![];
        }

        // Volumes currently held by the running task, keyed by mount path.
        let docker_svc_name = format!("{}-{}", self.label_prefix, service_id);
        let live = match running_task(docker, &docker_svc_name).await {
            Some((_, Some(container_id))) => docker
                .container_volume_mounts(&container_id)
                .await
                .unwrap_or_default(),
            _ => vec![],
        };

        let mut added = Vec::new();
        for path in missing {
            let target = normalize_mount_target(path).to_string();
            let source = match live.iter().find(|m| normalize_mount_target(&m.destination) == target) {
                Some(m) => {
                    tracing::info!(%service_id, volume = %m.name, %target, "adopting existing volume to keep its data");
                    m.name.clone()
                }
                None => persistent_volume_name(&self.label_prefix, service_id, &target),
            };

            let _ = docker.create_volume(&source, "local").await;

            if let Err(e) = sqlx::query(
                "INSERT INTO volumes (service_id, project_id, name, mount_path, driver)
                 VALUES ($1, $2, $3, $4, 'local')",
            )
            .bind(service_id)
            .bind(project_id)
            .bind(&source)
            .bind(&target)
            .execute(&self.db)
            .await
            {
                // Still mount it — persistence matters more than the UI row.
                tracing::warn!(%service_id, "failed to record auto volume {source}: {e}");
            }
            events::emit_for_service(
                &self.db,
                service_id,
                "volume.attached",
                serde_json::json!({ "volume": source, "mount_path": target, "automatic": true }),
            )
            .await;

            added.push(MountSpec {
                source,
                target,
                mount_type: MountType::Volume,
                readonly: false,
            });
        }
        added
    }

    /// Make a running service's image-declared data paths persistent in place,
    /// without a full redeploy. Called before a platform update so that if the
    /// update causes Swarm to replace task containers (daemon restart, memory
    /// pressure), project data survives.
    ///
    /// Returns the number of mounts added (0 when already safe or not running).
    pub async fn secure_service_storage(&self, service_id: Uuid) -> AppResult<usize> {
        let (project_id, db_image, db_icon, _svc_type): (Uuid, Option<String>, Option<String>, String) = sqlx::query_as(
            "SELECT project_id, image, icon, type::text FROM services WHERE id = $1"
        )
        .bind(service_id)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let org_id: Option<Uuid> = sqlx::query_scalar("SELECT org_id FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(&self.db)
            .await
            .ok()
            .flatten();
        let org_id = org_id.unwrap_or(project_id);

        let docker = self.resolve_docker_for_service(service_id).await;
        let docker_svc_name = format!("{}-{}", self.label_prefix, service_id);

        let tasks = docker.list_tasks(&docker_svc_name).await.unwrap_or_default();
        let running_image = tasks.iter().find(|t| t.desired_state == "running" && t.status == "running").map(|t| t.image.clone());
        let image = match running_image.or(db_image.clone()) {
            Some(img) if !img.is_empty() => img,
            _ => return Ok(0),
        };

        let existing = self.configured_mounts(service_id).await?;
        let added = self
            .persist_declared_volumes(&*docker, service_id, project_id, &image, &existing)
            .await;

        let mut all_mounts = existing;
        all_mounts.extend(added.clone());

        let db_default_path = default_database_volume_path_with_icon(&image, db_icon.as_deref())
            .or_else(|| db_image.as_deref().and_then(|img| default_database_volume_path_with_icon(img, db_icon.as_deref())));

        if let Some(canonical) = db_default_path {
            if canonical != "/data" && all_mounts.iter().any(|m| normalize_mount_target(&m.target) == canonical) {
                let spurious_prefix = format!("{}-", self.label_prefix);
                if let Some(pos) = all_mounts.iter().position(|m| {
                    normalize_mount_target(&m.target) == "/data"
                        && m.source.starts_with(&spurious_prefix)
                }) {
                    let spurious = all_mounts.remove(pos);
                    tracing::info!(%service_id, volume = %spurious.source, "pruning spurious /data volume for database");
                    let _ = sqlx::query("DELETE FROM volumes WHERE service_id = $1 AND mount_path = '/data'")
                        .bind(service_id)
                        .execute(&self.db)
                        .await;
                    let _ = docker.remove_volume(&spurious.source).await;
                }
            }
        }

        self.finalize_host_mounts(org_id, project_id, service_id, &mut all_mounts).await;
        self.repair_non_root_volume_ownership(&*docker, service_id, &image, &all_mounts).await;

        if all_mounts.is_empty() {
            return Ok(0);
        }

        let count = all_mounts.len();
        let constraint = node_pin_constraint(&*docker, &docker_svc_name).await;
        if let Err(e) = docker.secure_service_mounts(&docker_svc_name, all_mounts, constraint).await {
            tracing::debug!(%service_id, "secure_service_mounts note (service may not be deployed in Swarm yet): {e}");
        }
        tracing::info!(%service_id, "secured persistent storage for service {docker_svc_name}");
        Ok(count)
    }

    /// Retroactively ensure all database services in the system have persistent
    /// named volumes configured in the DB and attached to their Swarm specs.
    /// This prevents data loss across VPS restarts and host reboots.
    pub async fn secure_all_database_services(&self) -> AppResult<usize> {
        let rows = sqlx::query_as::<_, (Uuid, String, String, Option<String>)>(
            "SELECT id, name, type::text, image
             FROM services
             WHERE type = 'database'
                OR image ILIKE '%postgres%'
                OR image ILIKE '%mysql%'
                OR image ILIKE '%mariadb%'
                OR image ILIKE '%redis%'
                OR image ILIKE '%mongo%'"
        )
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let mut secured_count = 0;
        for (id, name, _svc_type, _image) in rows {
            match self.secure_service_storage(id).await {
                Ok(n) if n > 0 => {
                    tracing::info!(service_id = %id, service_name = %name, "secured {n} persistent volume(s) for database");
                    secured_count += 1;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(service_id = %id, service_name = %name, "failed to secure database storage: {e}");
                }
            }
        }

        Ok(secured_count)
    }

    /// Step 4: Collect network names from service_networks + networks tables.
    /// Always includes a network Traefik is on so it can reach the service via
    /// its file-provider backend URL regardless of domain config: the shared
    /// Traefik network, or the org's own edge network when tenant isolation is
    /// on (see `shipyard_docker::isolation`).
    async fn step_configure_networks(&self, org_id: Uuid, service_id: Uuid) -> AppResult<Vec<String>> {
        let rows = sqlx::query_as::<_, (String,)>(
            "SELECT n.name
             FROM service_networks sn
             JOIN networks n ON n.id = sn.network_id
             WHERE sn.service_id = $1
             ORDER BY n.name ASC",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let iso = isolation::settings();
        let mut networks: Vec<String> = Vec::new();
        for (name,) in rows {
            if iso.tenant_may_join(org_id, &name) {
                networks.push(name);
            } else {
                tracing::warn!(%service_id, "skipping network {name}: reserved for the platform or another org");
            }
        }

        // Always attach a Traefik network so the service is reachable by its
        // DNS name from Traefik, even before domains are configured.
        let edge = if iso.tenant_isolation {
            isolation::tenant_network(&*self.docker, org_id).await?
        } else {
            self.traefik_network.clone()
        };
        if !networks.contains(&edge) {
            networks.push(edge);
        }

        tracing::info!("Configured networks: {:?}", networks);
        Ok(networks)
    }

    /// Step 5: Build Traefik labels from the domains table.
    async fn step_configure_domains(
        &self,
        service_id: Uuid,
        _project_id: Uuid,
    ) -> AppResult<HashMap<String, String>> {
        let rows = sqlx::query_as::<_, (String, bool)>(
            "SELECT hostname, tls_enabled
             FROM domains
             WHERE service_id = $1
             ORDER BY created_at ASC",
        )
        .bind(service_id)
        .fetch_all(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let mut labels: HashMap<String, String> = HashMap::new();

        if rows.is_empty() {
            tracing::info!("No domains configured — skipping Traefik labels");
            return Ok(labels);
        }

        // Query the service's ports and readiness probe so we can set an explicit
        // Traefik backend port and healthcheck labels.
        // Without this label Traefik auto-detects the port after each restart, which
        // is unreliable when the container image has no EXPOSE or has multiple ports —
        // the root cause of the 521 after a Shipyard update.
        let svc_domain_cfg: Option<(
            Option<serde_json::Value>,
            Option<String>,
            Option<i32>,
            i32,
            i32,
        )> = sqlx::query_as(
            "SELECT ports, healthcheck_path, healthcheck_port, healthcheck_interval_secs, healthcheck_timeout_secs \
             FROM services WHERE id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (ports_json, hc_path, hc_port, hc_interval, hc_timeout) =
            svc_domain_cfg.unwrap_or((None, None, None, 5, 3));

        let backend_port: Option<u16> = ports_json
            .as_ref()
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_str())
            .and_then(|s| Self::parse_port_spec(s))
            .map(|ps| ps.target);

        // Stable named service that all routers for this Shipyard service share.
        // Using the full service UUID keeps it unique across UUIDv7s created in the same minute.
        let svc_name = format!("svc{}", service_id.simple());

        labels.insert("traefik.enable".to_string(), "true".to_string());

        if let Some(port) = backend_port {
            labels.insert(
                format!("traefik.http.services.{svc_name}.loadbalancer.server.port"),
                port.to_string(),
            );
            tracing::info!("Traefik backend port explicitly set to {port} (service {svc_name})");
        } else {
            tracing::warn!("No port configured for service {service_id} — Traefik will auto-detect (may be unreliable)");
        }

        if let Some(path) = hc_path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
            let interval = hc_interval.max(1);
            let timeout = hc_timeout.max(1);
            labels.insert(
                format!("traefik.http.services.{svc_name}.loadbalancer.healthcheck.path"),
                path.clone(),
            );
            labels.insert(
                format!("traefik.http.services.{svc_name}.loadbalancer.healthcheck.interval"),
                format!("{interval}s"),
            );
            labels.insert(
                format!("traefik.http.services.{svc_name}.loadbalancer.healthcheck.timeout"),
                format!("{timeout}s"),
            );
            if let Some(p) = hc_port.filter(|&p| (1..=65535).contains(&p)) {
                let probe_port = p as u16;
                if Some(probe_port) != backend_port {
                    labels.insert(
                        format!("traefik.http.services.{svc_name}.loadbalancer.healthcheck.port"),
                        probe_port.to_string(),
                    );
                }
            }
            tracing::info!("Traefik healthcheck enabled for {svc_name}: path={path} interval={interval}s timeout={timeout}s");
        }

        for (hostname, tls_enabled) in &rows {
            // Derive a unique router name from the hostname so that two different
            // domains on the same service never share the same YAML/label key.
            let rn = hostname_to_router_name(hostname);
            let convenience = is_convenience_domain(hostname);

            if convenience {
                // Convenience domains (nip.io / traefik.me): HTTPS with self-signed cert.
                // The `web` entrypoint has a global HTTP→HTTPS redirect, so a service
                // router on `web` is redundant and gives Traefik extra ambiguous backend
                // auto-detection to do — skip it entirely for nip.io domains.
                let tls_rn = format!("{rn}-tls");
                labels.insert(
                    format!("traefik.http.routers.{tls_rn}.rule"),
                    format!("Host(`{hostname}`)"),
                );
                labels.insert(
                    format!("traefik.http.routers.{tls_rn}.entrypoints"),
                    "websecure".to_string(),
                );
                labels.insert(
                    format!("traefik.http.routers.{tls_rn}.tls"),
                    "true".to_string(),
                );
                labels.insert(
                    format!("traefik.http.routers.{tls_rn}.service"),
                    svc_name.clone(),
                );
            } else {
                // HTTP router (the global entrypoint redirect forwards HTTP → HTTPS
                // when TLS is active, so we don't need an explicit redirect middleware).
                labels.insert(
                    format!("traefik.http.routers.{rn}.rule"),
                    format!("Host(`{hostname}`)"),
                );
                labels.insert(
                    format!("traefik.http.routers.{rn}.entrypoints"),
                    "web".to_string(),
                );
                labels.insert(
                    format!("traefik.http.routers.{rn}.service"),
                    svc_name.clone(),
                );

                if *tls_enabled {
                    // Real domain with TLS: use Let's Encrypt.
                    let tls_rn = format!("{rn}-tls");
                    labels.insert(
                        format!("traefik.http.routers.{tls_rn}.rule"),
                        format!("Host(`{hostname}`)"),
                    );
                    labels.insert(
                        format!("traefik.http.routers.{tls_rn}.entrypoints"),
                        "websecure".to_string(),
                    );
                    labels.insert(
                        format!("traefik.http.routers.{tls_rn}.tls"),
                        "true".to_string(),
                    );
                    labels.insert(
                        format!("traefik.http.routers.{tls_rn}.tls.certresolver"),
                        "letsencrypt".to_string(),
                    );
                    labels.insert(
                        format!("traefik.http.routers.{tls_rn}.service"),
                        svc_name.clone(),
                    );
                }
            }
        }

        tracing::info!("Configured {} domain(s), {} traefik labels", rows.len(), labels.len());
        Ok(labels)
    }

    /// Parse a port string ("3000", "8080:3000", "3000/udp", "8080:3000/tcp")
    /// into a `PortSpec`.
    fn parse_port_spec(s: &str) -> Option<PortSpec> {
        let s = s.trim();
        if s.is_empty() { return None; }
        let (mapping, proto) = if let Some(pos) = s.rfind('/') {
            (&s[..pos], s[pos + 1..].to_string())
        } else {
            (s, "tcp".to_string())
        };
        if let Some(pos) = mapping.find(':') {
            let published: u16 = mapping[..pos].trim().parse().ok()?;
            let target: u16 = mapping[pos + 1..].trim().parse().ok()?;
            Some(PortSpec { target, published: Some(published), protocol: proto })
        } else {
            let target: u16 = mapping.trim().parse().ok()?;
            Some(PortSpec { target, published: None, protocol: proto })
        }
    }

    /// Step 6: Create or update the Docker Swarm service.
    #[allow(clippy::too_many_arguments)]
    async fn step_create_or_update_service(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deploy_ctx: Option<(Uuid, Uuid)>,
        image_ref: &str,
        env_vars: Vec<String>,
        mounts: Vec<MountSpec>,
        networks: Vec<String>,
        traefik_labels: HashMap<String, String>,
    ) -> AppResult<()> {
        let docker_svc_name = format!("{}-{}", self.label_prefix, service_id);

        // Services sit on several networks (project, edge, user-defined), and
        // Traefik is only on the edge/shared one. Without an explicit network
        // label Traefik may pick an IP it can't reach, so pin it.
        let mut traefik_labels = traefik_labels;
        if !traefik_labels.is_empty() {
            let edge = if isolation::settings().tenant_isolation {
                isolation::settings().org_network(org_id)
            } else {
                self.traefik_network.clone()
            };
            traefik_labels.insert("traefik.swarm.network".to_string(), edge.clone());
            traefik_labels.insert("traefik.docker.network".to_string(), edge);
        }

        // Read the intended replica count, port config, resource limits, deploy strategy,
        // readiness probe settings, and graceful shutdown period from the DB.
        #[allow(clippy::type_complexity)]
        let svc_row = sqlx::query_as::<
            _,
            (
                i32,
                Option<serde_json::Value>,
                Option<f64>,
                Option<i64>,
                String,
                Option<String>,
                Option<i32>,
                i32,
                i32,
                i32,
                i32,
                i32,
            ),
        >(
            "SELECT replicas, ports, cpu_limit, memory_limit_mb,
                    deploy_strategy, healthcheck_path, healthcheck_port,
                    healthcheck_interval_secs, healthcheck_timeout_secs,
                    healthcheck_retries, healthcheck_start_period_secs,
                    stop_grace_period_secs
             FROM services WHERE id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        let (
            db_replicas,
            db_ports_json,
            db_cpu_limit,
            db_mem_limit,
            db_deploy_strategy,
            db_hc_path,
            db_hc_port,
            db_hc_interval,
            db_hc_timeout,
            db_hc_retries,
            db_hc_start_period,
            db_stop_grace_period,
        ) = svc_row.unwrap_or((1, None, None, None, "auto".to_string(), None, None, 5, 3, 6, 15, 30));
        let intended_replicas = (db_replicas.max(1)) as u64;

        // Look up the org's billing tier to apply free-tier resource caps.
        let billing_tier: Option<String> = sqlx::query_scalar(
            r#"SELECT ob.tier::text
               FROM services s
               JOIN projects p ON p.id = s.project_id
               LEFT JOIN org_billing ob ON ob.org_id = p.org_id
               WHERE s.id = $1"#,
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .ok()
        .flatten();

        // Only cap resources when billing tier is explicitly "free".
        // No billing row (self-hosted / admin orgs) = uncapped.
        let is_free_tier = billing_tier.as_deref() == Some("free");

        // Free tier: cap at 0.5 vCPU and 512 MB. Pro/Max: use the service config as-is.
        let (effective_cpu, effective_mem): (Option<f64>, Option<i64>) = if is_free_tier {
            (
                Some(db_cpu_limit.map(|c| c.min(0.5_f64)).unwrap_or(0.5_f64)),
                Some(db_mem_limit.map(|m| m.min(512)).unwrap_or(512)),
            )
        } else {
            (db_cpu_limit, db_mem_limit)
        };

        // Parse port strings into PortSpec structs.
        let ports: Vec<PortSpec> = db_ports_json
            .as_ref()
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .filter_map(Self::parse_port_spec)
                    .collect()
            })
            .unwrap_or_default();

        let port_summary = if ports.is_empty() {
            "none".to_string()
        } else {
            ports.iter().map(|p| {
                let host = p.published.map(|h| format!("{h}:")).unwrap_or_default();
                format!("{host}{}/{}", p.target, p.protocol)
            }).collect::<Vec<_>>().join(", ")
        };
        tracing::info!("Configured {} port(s): [{}]", ports.len(), port_summary);

        // Build labels: platform labels + traefik labels
        let mut labels: HashMap<String, String> = HashMap::new();
        labels.insert(
            format!("{}.managed", self.label_prefix),
            "true".to_string(),
        );
        labels.insert(
            format!("{}.service_id", self.label_prefix),
            service_id.to_string(),
        );
        labels.insert(
            format!("{}.project_id", self.label_prefix),
            project_id.to_string(),
        );
        labels.insert(
            format!("{}.org_id", self.label_prefix),
            org_id.to_string(),
        );

        // Merge traefik labels
        for (k, v) in traefik_labels {
            labels.insert(k, v);
        }

        // On macOS Docker Desktop (port_proxy=true) the socat proxy handles port
        // binding; Swarm must not publish any ports itself or it locks them via
        // iptables before the proxy container can bind.
        // On Linux (port_proxy=false) Swarm host-mode publishing works natively.
        let proxy_ports = if self.port_proxy { ports.clone() } else { vec![] };
        let swarm_ports = if self.port_proxy { vec![] } else { ports };

        let resources = if effective_cpu.is_some() || effective_mem.is_some() {
            tracing::info!(
                %service_id,
                cpu_limit = ?effective_cpu,
                memory_limit_mb = ?effective_mem,
                "Configured resource limits for service"
            );
            Some(ResourceSpec {
                cpu_limit: effective_cpu,
                memory_limit_mb: effective_mem.map(|m| m as u64),
                cpu_reservation: None,
                memory_reservation_mb: None,
            })
        } else {
            None
        };

        // Local volumes and bind mounts live on one node: keep the service on
        // the node it already runs on, or Swarm could move it to a node where
        // the volume is empty.
        let has_local_data = mounts
            .iter()
            .any(|m| !m.readonly && matches!(m.mount_type, MountType::Volume | MountType::Bind));
        let node_pin = if has_local_data {
            node_pin_constraint(&*self.docker, &docker_svc_name).await
        } else {
            None
        };
        let constraints = placement_constraints(node_pin, isolation::settings().pool_constraint());

        // Project network: every service in the project joins it and is
        // reachable there by its slug, e.g. http://backend:3000.
        let mut networks = networks;
        let project_net = shipyard_docker::isolation::project_network_name(&self.label_prefix, project_id);
        self.docker
            .ensure_overlay_network(
                &project_net,
                HashMap::from([
                    (format!("{}.managed", self.label_prefix), "true".to_string()),
                    (format!("{}.project_id", self.label_prefix), project_id.to_string()),
                ]),
            )
            .await?;
        if !networks.contains(&project_net) {
            networks.push(project_net.clone());
        }
        let slug: Option<String> = sqlx::query_scalar("SELECT slug FROM services WHERE id = $1")
            .bind(service_id)
            .fetch_optional(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;
        let mut network_aliases: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(slug) = slug.filter(|s| !s.is_empty()) {
            network_aliases.insert(project_net, vec![slug]);
        }

        let (reg_server, reg_user, reg_pass) = self.load_registry_credentials(service_id).await;
        let registry_auth = if !reg_user.is_empty() && !reg_pass.is_empty() {
            let server_address = if !reg_server.is_empty() {
                reg_server
            } else if !self.registry_hostname.is_empty() && image_ref.starts_with(&self.registry_hostname) {
                self.registry_hostname.clone()
            } else {
                "https://index.docker.io/v1/".to_string()
            };
            Some(RegistryAuthSpec {
                username: reg_user,
                password: reg_pass,
                server_address,
            })
        } else {
            self.internal_registry_auth_for(image_ref)
        };

        let update_order = match db_deploy_strategy.as_str() {
            "start_first" => Some(DeployOrder::StartFirst),
            "stop_first" => Some(DeployOrder::StopFirst),
            _ => None,
        };
        let healthcheck: Option<HealthcheckSpec> = match db_hc_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(path) => {
                let resolved_port = db_hc_port
                    .filter(|&p| (1..=65535).contains(&p))
                    .map(|p| p as u16)
                    .or_else(|| swarm_ports.first().or_else(|| proxy_ports.first()).map(|p| p.target));
                if let Some(port) = resolved_port {
                    Some(HealthcheckSpec {
                        path: path.to_string(),
                        port,
                        interval_secs: db_hc_interval.max(1) as u64,
                        timeout_secs: db_hc_timeout.max(1) as u64,
                        retries: db_hc_retries.max(1) as u32,
                        start_period_secs: db_hc_start_period.max(0) as u64,
                    })
                } else {
                    let warn_msg = format!(
                        "Readiness probe path '{path}' is configured, but no probe port or service port is set — skipping healthcheck"
                    );
                    tracing::warn!(%service_id, "{warn_msg}");
                    if let Some((deployment_id, step_id)) = deploy_ctx {
                        self.insert_log(deployment_id, Some(step_id), "warn", &warn_msg).await;
                        self.publish_step_log(
                            org_id,
                            project_id,
                            service_id,
                            deployment_id,
                            step_id,
                            "warn",
                            &warn_msg,
                        )
                        .await;
                    }
                    None
                }
            }
            None => None,
        };
        let stop_grace_period_secs = db_stop_grace_period.max(1) as u64;
        let max_wait_secs = convergence_timeout_secs(healthcheck.as_ref());
        let strategy_summary = {
            let order_label = match update_order {
                Some(DeployOrder::StartFirst) => "start_first",
                Some(DeployOrder::StopFirst) => "stop_first",
                None => "auto",
            };
            let probe_label = match healthcheck {
                Some(ref hc) => format!("http:{}:{}/{}", hc.port, hc.path.trim_start_matches('/'), hc.retries),
                None => "none".to_string(),
            };
            format!("strategy={order_label}, probe={probe_label}, stop_grace={stop_grace_period_secs}s")
        };

        let spec = ServiceSpec {
            name: docker_svc_name.clone(),
            image: image_ref.to_string(),
            replicas: intended_replicas,
            env: env_vars,
            labels,
            mounts,
            networks,
            ports: swarm_ports,
            resources,
            constraints,
            network_aliases,
            registry_auth,
            update_order,
            healthcheck,
            stop_grace_period_secs: Some(stop_grace_period_secs),
        };

        // Snapshot existing task IDs and UpdateStatus before updating so convergence
        // verification only counts newly scheduled tasks with the target image/digest
        // and never trips on a stale rollback/paused UpdateStatus from a prior deploy.
        // If a prior update or rollback is still in flight, wait up to 15s for it to settle first.
        let (pre_update_task_ids, pre_update_status) =
            self.snapshot_and_settle_service_state(&docker_svc_name).await;

        // Upsert: try update first; create when the service doesn't exist yet.
        // This avoids the name-vs-ID mismatch that plagued the old list+check approach.
        let update_result = self.docker.update_service(&docker_svc_name, spec.clone()).await;
        let is_update = match update_result {
            Ok(()) => {
                tracing::info!("Updated existing swarm service: {docker_svc_name}");
                true
            }
            Err(e) if {
                let s = e.to_string().to_ascii_lowercase();
                s.contains("not found") || s.contains("no such service")
            } => {
                tracing::info!("Creating new swarm service: {docker_svc_name}");
                let svc_id = self.docker.create_service(spec.clone()).await?;
                tracing::info!("Created swarm service with Docker ID: {svc_id}");
                false
            }
            Err(e) => return Err(e),
        };

        let conv_result = self
            .wait_for_service_convergence(
                org_id,
                project_id,
                service_id,
                deploy_ctx,
                &docker_svc_name,
                image_ref,
                intended_replicas,
                is_update,
                &pre_update_task_ids,
                pre_update_status.as_ref(),
                max_wait_secs,
                &strategy_summary,
            )
            .await;

        if let Err(err) = conv_result {
            if is_update && is_retryable_swarm_rejection(&err.to_string()) {
                let retry_msg = "Swarm task was rejected; retrying service update once...";
                tracing::warn!(service = %docker_svc_name, "{retry_msg}");
                if let Some((deployment_id, step_id)) = deploy_ctx {
                    self.insert_log(deployment_id, Some(step_id), "warn", retry_msg).await;
                    self.publish_step_log(
                        org_id,
                        project_id,
                        service_id,
                        deployment_id,
                        step_id,
                        "warn",
                        retry_msg,
                    )
                    .await;
                }
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let (retry_pre_task_ids, retry_pre_status) =
                    self.snapshot_and_settle_service_state(&docker_svc_name).await;
                self.docker.update_service(&docker_svc_name, spec.clone()).await?;
                self.wait_for_service_convergence(
                    org_id,
                    project_id,
                    service_id,
                    deploy_ctx,
                    &docker_svc_name,
                    image_ref,
                    intended_replicas,
                    true,
                    &retry_pre_task_ids,
                    retry_pre_status.as_ref(),
                    max_wait_secs,
                    &strategy_summary,
                )
                .await?;
            } else {
                return Err(err);
            }
        }

        // Create bridge-mode socat proxy containers for each mapped port.
        // Swarm iptables-based port forwarding is not proxied by Docker Desktop
        // on macOS; standard docker-run bridge bindings are. The proxy connects
        // to the same overlay network so it can resolve the service by DNS name.
        let proxy_network = if isolation::settings().tenant_isolation {
            isolation::settings().org_network(org_id)
        } else {
            self.traefik_network.clone()
        };
        self.manage_port_proxies(&docker_svc_name, &proxy_network, &proxy_ports).await?;

        Ok(())
    }

    /// Snapshot current task IDs and `UpdateStatus` for a Swarm service. If a
    /// prior `rollback_started` or `updating` is still active, polls every 1s
    /// for up to 15s until it settles before returning a fresh snapshot.
    async fn snapshot_and_settle_service_state(
        &self,
        docker_svc_name: &str,
    ) -> (HashSet<String>, Option<(String, String)>) {
        let is_in_flight = |st: &Option<(String, String)>| {
            st.as_ref()
                .is_some_and(|(state, _)| matches!(state.as_str(), "rollback_started" | "updating"))
        };
        let mut status = self
            .docker
            .service_update_status(docker_svc_name)
            .await
            .ok()
            .flatten();
        if is_in_flight(&status) {
            tracing::info!(
                service = %docker_svc_name,
                state = status.as_ref().map(|(s, _)| s.as_str()).unwrap_or(""),
                "Prior Swarm update/rollback still in flight; waiting up to 15s for it to settle"
            );
            for _ in 0..15 {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                status = self
                    .docker
                    .service_update_status(docker_svc_name)
                    .await
                    .ok()
                    .flatten();
                if !is_in_flight(&status) {
                    break;
                }
            }
        }
        let task_ids: HashSet<String> = self
            .docker
            .list_tasks(docker_svc_name)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|t| t.id)
            .collect();
        (task_ids, status)
    }

    /// Poll Docker Swarm until newly scheduled tasks matching `image_ref` reach
    /// `running` (and for updates, `UpdateStatus.State == "completed"` after the
    /// monitor/healthcheck window). Fails with the container's startup logs if
    /// Swarm rolls back, pauses, rejects/crashes the task, or times out.
    #[allow(clippy::too_many_arguments)]
    async fn wait_for_service_convergence(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deploy_ctx: Option<(Uuid, Uuid)>,
        docker_svc_name: &str,
        image_ref: &str,
        intended_replicas: u64,
        is_update: bool,
        pre_update_task_ids: &HashSet<String>,
        pre_update_status: Option<&(String, String)>,
        max_wait_secs: u64,
        strategy_summary: &str,
    ) -> AppResult<()> {
        let wait_msg = format!(
            "Waiting for Swarm service {docker_svc_name} to converge on {image_ref} ({intended_replicas} replica(s), {strategy_summary}, timeout={max_wait_secs}s)..."
        );
        tracing::info!("{wait_msg}");
        if let Some((deployment_id, step_id)) = deploy_ctx {
            self.insert_log(deployment_id, Some(step_id), "info", &wait_msg).await;
            self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &wait_msg).await;
        }

        let mut saw_updating = false;
        let mut last_tasks: Vec<TaskInfo> = Vec::new();
        let mut seen_tasks: HashMap<String, TaskInfo> = HashMap::new();
        let mut last_status: Option<(String, String)> = None;

        for attempt in 0..max_wait_secs {
            let update_status = if is_update {
                self.docker.service_update_status(docker_svc_name).await.ok().flatten()
            } else {
                None
            };
            if let Some((ref state, _)) = update_status {
                if state == "updating" {
                    saw_updating = true;
                }
            }
            let tasks = match self.docker.list_tasks(docker_svc_name).await {
                Ok(t) => t,
                Err(e) => {
                    if attempt == 0 {
                        tracing::warn!(service = %docker_svc_name, "list_tasks failed during convergence check: {e}");
                    }
                    Vec::new()
                }
            };
            merge_seen_tasks(&mut seen_tasks, &tasks);

            let decision = evaluate_convergence(
                &tasks,
                pre_update_task_ids,
                image_ref,
                intended_replicas,
                is_update,
                update_status.as_ref(),
                pre_update_status,
                saw_updating,
            );

            last_tasks = tasks;
            last_status = update_status;

            match decision {
                ConvergenceDecision::Converged => {
                    // Initial service creation has no Swarm UpdateConfig.Monitor
                    // window — wait briefly and re-verify once to catch instant
                    // crash-on-boot containers.
                    if !is_update {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        let recheck_tasks = self
                            .docker
                            .list_tasks(docker_svc_name)
                            .await
                            .unwrap_or_default();
                        let still_running = recheck_tasks
                            .iter()
                            .filter(|t| {
                                !pre_update_task_ids.contains(&t.id)
                                    && task_matches_target_image(&t.image, image_ref)
                                    && t.desired_state == "running"
                                    && t.status == "running"
                            })
                            .count() as u64;
                        if still_running < intended_replicas {
                            let failed = latest_failed_new_task(&recheck_tasks, pre_update_task_ids, image_ref);
                            return Err(
                                self.format_convergence_failure(
                                    org_id,
                                    project_id,
                                    service_id,
                                    deploy_ctx,
                                    docker_svc_name,
                                    &format!("New container for {docker_svc_name} exited shortly after startup"),
                                    failed,
                                )
                                .await,
                            );
                        }
                    }

                    let ok_msg = format!(
                        "Swarm service {docker_svc_name} converged: {intended_replicas} running task(s) on {image_ref}"
                    );
                    tracing::info!("{ok_msg}");
                    if let Some((deployment_id, step_id)) = deploy_ctx {
                        self.insert_log(deployment_id, Some(step_id), "info", &ok_msg).await;
                        self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "info", &ok_msg).await;
                    }
                    return Ok(());
                }
                ConvergenceDecision::Failed { reason, failed_task } => {
                    let mut resolved_failed_task = failed_task;
                    if resolved_failed_task.as_ref().is_none_or(is_incomplete_task) {
                        if let Some(tid) = extract_task_id_from_message(&reason) {
                            if !pre_update_task_ids.contains(tid) {
                                if let Some(seen) = seen_tasks.get(tid) {
                                    if resolved_failed_task.is_none()
                                        || !is_incomplete_task(seen)
                                        || is_terminated_task(seen)
                                    {
                                        resolved_failed_task = Some(seen.clone());
                                    }
                                }
                            }
                        }
                    }
                    return Err(
                        self.format_convergence_failure(
                            org_id,
                            project_id,
                            service_id,
                            deploy_ctx,
                            docker_svc_name,
                            &reason,
                            resolved_failed_task.as_ref(),
                        )
                        .await,
                    );
                }
                ConvergenceDecision::Pending => {
                    if attempt + 1 < max_wait_secs {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    }
                }
            }
        }

        let state_summary = last_status
            .as_ref()
            .map(|(s, m)| format!("update_status={s} ({m})"))
            .unwrap_or_else(|| "update_status=none".to_string());
        let failed = latest_failed_new_task(&last_tasks, pre_update_task_ids, image_ref)
            .or_else(|| {
                last_tasks
                    .iter()
                    .filter(|t| !pre_update_task_ids.contains(&t.id) && task_matches_target_image(&t.image, image_ref))
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
            });
        let timeout_reason = format!(
            "Timed out after {max_wait_secs}s waiting for {docker_svc_name} to converge on {image_ref} ({state_summary})"
        );
        Err(
            self.format_convergence_failure(
                org_id,
                project_id,
                service_id,
                deploy_ctx,
                docker_svc_name,
                &timeout_reason,
                failed,
            )
            .await,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn format_convergence_failure(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deploy_ctx: Option<(Uuid, Uuid)>,
        docker_svc_name: &str,
        reason: &str,
        failed_task: Option<&TaskInfo>,
    ) -> AppError {
        let mut details = reason.to_string();
        let named_tid = extract_task_id_from_message(reason);
        let mut task_id_opt: Option<String> = failed_task.map(|t| t.id.clone());
        let mut status_opt: Option<String> =
            failed_task.map(|t| t.status.clone()).filter(|s| !s.is_empty());
        let mut desired_state_opt: Option<String> =
            failed_task.map(|t| t.desired_state.clone()).filter(|s| !s.is_empty());
        let mut error_opt: Option<String> = failed_task
            .and_then(|t| t.error.clone())
            .filter(|s| !s.trim().is_empty());
        let mut message_opt: Option<String> = None;
        let mut exit_code_opt: Option<i64> = failed_task.and_then(|t| t.exit_code);
        let mut node_id_opt: Option<String> = failed_task
            .and_then(|t| t.node_id.clone())
            .filter(|s| !s.trim().is_empty());
        let mut container_id_opt: Option<String> = failed_task
            .and_then(|t| t.container_id.clone())
            .filter(|s| !s.is_empty());

        // When Swarm reports rollback/failure before Status.Err or ExitCode settles,
        // inspect immediately to beat task-history eviction; if the task is still
        // non-terminal without an error/exit code, wait 1s and inspect once more.
        let needs_inspect = failed_task.is_none_or(is_incomplete_task);
        let mut note_opt: Option<&'static str> = None;
        if needs_inspect {
            let inspect_tid = named_tid
                .map(String::from)
                .or_else(|| failed_task.map(|t| t.id.clone()));
            if let Some(tid) = inspect_tid {
                task_id_opt = Some(tid.clone());
                let mut any_inspect_ok = false;
                let apply_detail = |detail: shipyard_docker::types::TaskDetail,
                                    status_opt: &mut Option<String>,
                                    desired_state_opt: &mut Option<String>,
                                    error_opt: &mut Option<String>,
                                    message_opt: &mut Option<String>,
                                    exit_code_opt: &mut Option<i64>,
                                    node_id_opt: &mut Option<String>,
                                    container_id_opt: &mut Option<String>| {
                    if !detail.status.is_empty()
                        && (status_opt.is_none() || detail.status != "unknown")
                    {
                        *status_opt = Some(detail.status);
                    }
                    if !detail.desired_state.is_empty() && detail.desired_state != "unknown" {
                        *desired_state_opt = Some(detail.desired_state);
                    }
                    if let Some(err) = detail.error.filter(|s| !s.trim().is_empty()) {
                        *error_opt = Some(err);
                    }
                    if let Some(msg) = detail.message.filter(|s| !s.trim().is_empty()) {
                        *message_opt = Some(msg);
                    }
                    if detail.exit_code.is_some() {
                        *exit_code_opt = detail.exit_code;
                    }
                    if let Some(nid) = detail.node_id.filter(|s| !s.trim().is_empty()) {
                        *node_id_opt = Some(nid);
                    }
                    if let Some(cid) = detail.container_id.filter(|s| !s.is_empty()) {
                        *container_id_opt = Some(cid);
                    }
                };

                match self.docker.inspect_task(&tid).await {
                    Ok(detail) => {
                        any_inspect_ok = true;
                        apply_detail(
                            detail,
                            &mut status_opt,
                            &mut desired_state_opt,
                            &mut error_opt,
                            &mut message_opt,
                            &mut exit_code_opt,
                            &mut node_id_opt,
                            &mut container_id_opt,
                        );
                    }
                    Err(e) => {
                        tracing::debug!(service = %docker_svc_name, task_id = %tid, "immediate inspect_task failed: {e}");
                    }
                }

                let still_unsettled = status_opt.as_deref().is_none_or(|s| {
                    matches!(
                        s,
                        "new" | "pending" | "assigned" | "accepted" | "preparing" | "ready" | "starting" | "running"
                    )
                }) && error_opt.is_none()
                    && exit_code_opt.unwrap_or(0) == 0;

                if still_unsettled {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    match self.docker.inspect_task(&tid).await {
                        Ok(detail) => {
                            any_inspect_ok = true;
                            apply_detail(
                                detail,
                                &mut status_opt,
                                &mut desired_state_opt,
                                &mut error_opt,
                                &mut message_opt,
                                &mut exit_code_opt,
                                &mut node_id_opt,
                                &mut container_id_opt,
                            );
                        }
                        Err(e) => {
                            tracing::debug!(service = %docker_svc_name, task_id = %tid, "follow-up inspect_task failed: {e}");
                        }
                    }
                }

                if !any_inspect_ok && error_opt.is_none() && message_opt.is_none() {
                    note_opt = Some("task evicted by Swarm before inspect");
                }
            }
        }

        if let Some(ref status) = status_opt {
            details.push_str(&format!(" | task status: {status}"));
        }
        if let Some(ref desired) = desired_state_opt {
            if !desired.trim().is_empty() && desired != "running" {
                details.push_str(&format!(" | desired: {}", desired.trim()));
            }
        }
        if let Some(ref err) = error_opt {
            details.push_str(&format!(" | task error: {}", err.trim()));
        }
        if let Some(ref msg) = message_opt {
            let trimmed_msg = msg.trim();
            if error_opt.as_deref().map(str::trim) != Some(trimmed_msg) {
                details.push_str(&format!(" | task message: {trimmed_msg}"));
            }
        }
        if let Some(code) = exit_code_opt {
            details.push_str(&format!(" | exit code: {code}"));
        }
        if let Some(ref node_id) = node_id_opt {
            details.push_str(&format!(" | node: {}", node_id.trim()));
        }
        if let Some(note) = note_opt {
            details.push_str(&format!(" | note: {note}"));
        }

        // Fetch container startup logs: try local container_logs first, then fall back
        // to Swarm's cluster-wide task_logs endpoint (which works when the task ran on a
        // worker node or when list_tasks didn't return a container ID).
        let mut raw_logs: Vec<String> = Vec::new();
        if let Some(ref cid) = container_id_opt {
            if let Ok(lines) = self
                .docker
                .container_logs(
                    cid,
                    LogOpts {
                        stdout: true,
                        stderr: true,
                        tail: Some("50".to_string()),
                        ..Default::default()
                    },
                )
                .await
            {
                raw_logs = lines;
            }
        }
        if raw_logs.is_empty() {
            if let Some(ref tid) = task_id_opt {
                match self.docker.task_logs(tid, 50).await {
                    Ok(lines) => raw_logs = lines,
                    Err(e) => {
                        tracing::debug!(service = %docker_svc_name, task_id = %tid, "task_logs failed: {e}");
                    }
                }
            }
        }
        if raw_logs.is_empty() {
            match self.docker.service_logs(docker_svc_name, 40).await {
                Ok(lines) => raw_logs = lines,
                Err(e) => {
                    tracing::debug!(service = %docker_svc_name, "service_logs fallback failed: {e}");
                }
            }
        }

        let cleaned: Vec<String> = raw_logs
            .into_iter()
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if !cleaned.is_empty() {
            if let Some((deployment_id, step_id)) = deploy_ctx {
                let header = format!("--- Container startup logs ({docker_svc_name}) ---");
                self.insert_log(deployment_id, Some(step_id), "error", &header).await;
                self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "error", &header).await;
                for line in &cleaned {
                    self.insert_log(deployment_id, Some(step_id), "error", line).await;
                    self.publish_step_log(org_id, project_id, service_id, deployment_id, step_id, "error", line).await;
                }
            }
            let tail_start = cleaned.len().saturating_sub(15);
            let snippet = cleaned[tail_start..].join("\n");
            details.push_str(&format!("\nContainer startup logs:\n{snippet}"));
        }
        AppError::Docker(details)
    }

    /// Create or replace socat proxy containers that bridge-bind each published port.
    ///
    /// Docker Desktop for macOS only proxies standard bridge-mode port bindings to
    /// macOS localhost; Swarm iptables rules are invisible to its proxy. We run one
    /// `alpine/socat` container per port in bridge mode (`-p host:container`) so
    /// Docker Desktop forwards the binding, and connect it to the same Swarm overlay
    /// so DNS resolution for the service name works inside the proxy container.
    async fn manage_port_proxies(
        &self,
        svc_name: &str,
        network: &str,
        ports: &[PortSpec],
    ) -> AppResult<()> {
        if !self.port_proxy {
            return Ok(());
        }

        let published_ports: Vec<(&PortSpec, u16)> =
            ports.iter().filter_map(|p| p.published.map(|hp| (p, hp))).collect();
        if published_ports.is_empty() {
            return Ok(());
        }

        // Pull socat image; ignore error if already present or if offline
        let _ = self.docker.pull_image("alpine/socat", "latest", None).await;

        for (p, host_port) in published_ports {
            let container_port = p.target;
            let proxy_name = format!("proxy-{svc_name}-{host_port}");

            // Force-remove existing container for this port (404 = fine, we ignore errors)
            let delete_path = format!("/v1.45/containers/{proxy_name}?force=true");
            let _ = shipyard_docker::raw_request("DELETE", &delete_path, None).await;
            tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

            // PortBindings: container port → host port
            let mut port_bindings = serde_json::Map::new();
            port_bindings.insert(
                format!("{host_port}/tcp"),
                serde_json::json!([{"HostIp": "0.0.0.0", "HostPort": host_port.to_string()}]),
            );

            // Attach proxy to the same overlay so it can resolve the service by name
            let mut endpoints_config = serde_json::Map::new();
            endpoints_config.insert(network.to_string(), serde_json::json!({}));

            let mut exposed_ports = serde_json::Map::new();
            exposed_ports.insert(format!("{host_port}/tcp"), serde_json::json!({}));

            let body = serde_json::json!({
                "Image": "alpine/socat:latest",
                "Cmd": [
                    format!("TCP-LISTEN:{host_port},fork,reuseaddr"),
                    format!("TCP:{svc_name}:{container_port}")
                ],
                "ExposedPorts": serde_json::Value::Object(exposed_ports),
                "HostConfig": {
                    "PortBindings": serde_json::Value::Object(port_bindings),
                    "RestartPolicy": {"Name": "unless-stopped"}
                },
                "NetworkingConfig": {
                    "EndpointsConfig": serde_json::Value::Object(endpoints_config)
                }
            });

            let create_path = format!("/v1.45/containers/create?name={proxy_name}");
            let resp = shipyard_docker::raw_request("POST", &create_path, Some(&body.to_string()))
                .await
                .map_err(|e| AppError::Docker(format!("create proxy {proxy_name}: {e}")))?;

            let v: serde_json::Value = serde_json::from_str(&resp)
                .map_err(|e| AppError::Docker(format!("parse proxy create response: {e}")))?;
            let container_id = v["Id"].as_str().unwrap_or(&proxy_name).to_string();

            let start_path = format!("/v1.45/containers/{container_id}/start");
            shipyard_docker::raw_request("POST", &start_path, None)
                .await
                .map_err(|e| AppError::Docker(format!("start proxy {proxy_name}: {e}")))?;

            tracing::info!(
                "Port proxy started: *:{host_port} -> {svc_name}:{container_port} [{proxy_name}]"
            );
        }

        Ok(())
    }

    /// Step 7: Finalize — mark the service as 'running' and restore replica count.
    ///
    /// If `stop_service` set `replicas = 0` before this deploy, GREATEST(replicas,1)
    /// resets it to 1 so the topology shows the correct count immediately.
    /// Label the service with the version it now runs. Best-effort: a missing
    /// label never fails a deploy that already went out.
    async fn record_version(&self, service_id: Uuid, version: Option<String>) {
        let Some(version) = version else { return };
        if let Err(e) = labels::set_version(&self.db, service_id, &version).await {
            tracing::warn!(service_id = %service_id, "failed to record service version: {e}");
        }
    }

    async fn step_finalize(&self, org_id: Uuid, project_id: Uuid, service_id: Uuid) -> AppResult<()> {
        sqlx::query(
            "UPDATE services
             SET status = 'running', replicas = GREATEST(replicas, 1), updated_at = NOW()
             WHERE id = $1",
        )
        .bind(service_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        tracing::info!("Service {service_id} marked as running");

        // Publish topology.changed immediately so the canvas reflects the new state
        // without waiting for the Docker container-start event.
        let topic = topics::topology(org_id, project_id);
        let _ = self.mqtt.publish_status(
            &topic,
            &MqttPayload::new("topology.changed")
                .with_meta(serde_json::json!({ "reason": "deploy_finalized", "service_id": service_id })),
        ).await;

        Ok(())
    }

    // ── Shipyard Artifact deploy pipelines ────────────────────────────────────

    /// Deploy a static site from a pre-built artifact blob stored in the
    /// Shipyard internal OCI registry (Case 1 — static_bundle kind).
    ///
    /// Fetches the zip blob from storage, writes it to the standard upload path,
    /// then delegates to `run_static_upload_steps` for extraction and serving.
    async fn run_static_from_artifact_steps(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        artifact_ref: &str,
    ) -> AppResult<()> {
        // sentinel: __ARTIFACT_STATIC__:<artifact_id>:<manifest_digest>
        let parts: Vec<&str> = artifact_ref.splitn(3, ':').collect();
        if parts.len() < 3 {
            return Err(AppError::Internal("invalid artifact ref format".into()));
        }
        let manifest_digest = parts[2];

        let storage = self.registry.as_ref()
            .map(|p| std::sync::Arc::clone(&p.storage))
            .ok_or_else(|| AppError::Internal(
                "registry storage not configured; cannot deploy static artifact".into(),
            ))?;

        // Resolve manifest → blob digest → storage key.
        let manifest_json: String = sqlx::query_scalar(
            "SELECT content FROM registry_manifests WHERE digest = $1",
        )
        .bind(manifest_digest)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(format!("manifest not found: {e}")))?;

        let manifest: serde_json::Value = serde_json::from_str(&manifest_json)
            .map_err(|e| AppError::Internal(format!("invalid manifest JSON: {e}")))?;

        let blob_digest = manifest["layers"][0]["digest"]
            .as_str()
            .ok_or_else(|| AppError::Internal("manifest has no blob layer".into()))?
            .to_string();

        let storage_key: String = sqlx::query_scalar(
            "SELECT storage_key FROM registry_blobs WHERE digest = $1",
        )
        .bind(&blob_digest)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(format!("blob record not found: {e}")))?;

        // Fetch zip bytes from storage.
        let zip_bytes = storage.get_bytes(&storage_key).await
            .map_err(|e| AppError::Internal(format!("fetch artifact blob: {e}")))?;

        self.insert_log(deployment_id, None, "info",
            &format!("Fetched static bundle from registry ({} bytes)", zip_bytes.len())).await;

        // Write to the upload path that run_static_upload_steps reads from.
        let upload_path = format!("{}/static/uploads/{}/{}.zip", self.data_dir, service_id, deployment_id);
        let upload_dir  = format!("{}/static/uploads/{}", self.data_dir, service_id);
        tokio::fs::create_dir_all(&upload_dir).await
            .map_err(|e| AppError::Internal(format!("create upload dir: {e}")))?;
        tokio::fs::write(&upload_path, &zip_bytes[..]).await
            .map_err(|e| AppError::Internal(format!("write artifact zip: {e}")))?;

        self.run_static_upload_steps(org_id, project_id, service_id, deployment_id).await
    }

    /// Deploy an edge function from a pre-built artifact blob stored in the
    /// Shipyard internal OCI registry (Case 1 — edge_function kind).
    ///
    /// Fetches the JS bundle from storage, writes it via `EdgeArtifact`, and
    /// activates the new version.  Runtime container reload is NOT performed
    /// here — trigger a reload via the edge function API after this completes.
    async fn run_edge_from_artifact_steps(
        &self,
        _org_id: Uuid,
        _project_id: Uuid,
        service_id: Uuid,
        deployment_id: Uuid,
        artifact_ref: &str,
    ) -> AppResult<()> {
        use crate::artifact::{ArtifactStore, EdgeArtifact};

        // sentinel: __ARTIFACT_EDGE__:<artifact_id>:<manifest_digest>
        let parts: Vec<&str> = artifact_ref.splitn(3, ':').collect();
        if parts.len() < 3 {
            return Err(AppError::Internal("invalid artifact ref format".into()));
        }
        let manifest_digest = parts[2];

        let storage = self.registry.as_ref()
            .map(|p| std::sync::Arc::clone(&p.storage))
            .ok_or_else(|| AppError::Internal(
                "registry storage not configured; cannot deploy edge artifact".into(),
            ))?;

        // Resolve manifest → blob digest → storage key.
        let manifest_json: String = sqlx::query_scalar(
            "SELECT content FROM registry_manifests WHERE digest = $1",
        )
        .bind(manifest_digest)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(format!("manifest not found: {e}")))?;

        let manifest: serde_json::Value = serde_json::from_str(&manifest_json)
            .map_err(|e| AppError::Internal(format!("invalid manifest JSON: {e}")))?;

        let blob_digest = manifest["layers"][0]["digest"]
            .as_str()
            .ok_or_else(|| AppError::Internal("manifest has no blob layer".into()))?
            .to_string();

        let entry_point = manifest["annotations"]["org.shipyard.entry_point"]
            .as_str()
            .unwrap_or("index.js")
            .to_string();

        let storage_key: String = sqlx::query_scalar(
            "SELECT storage_key FROM registry_blobs WHERE digest = $1",
        )
        .bind(&blob_digest)
        .fetch_one(&self.db)
        .await
        .map_err(|e| AppError::Database(format!("blob record not found: {e}")))?;

        let bundle_bytes = storage.get_bytes(&storage_key).await
            .map_err(|e| AppError::Internal(format!("fetch artifact blob: {e}")))?;
        let code = String::from_utf8(bundle_bytes.to_vec())
            .map_err(|e| AppError::Internal(format!("edge bundle is not valid UTF-8: {e}")))?;

        self.insert_log(deployment_id, None, "info",
            &format!("Fetched edge function bundle from registry ({} bytes, entry={entry_point})", code.len())).await;

        // Write bundle to disk and activate — service_id is used as fn_id.
        let fn_id = service_id;
        let data_dir = self.data_dir.clone();
        let entry_owned = entry_point.clone();
        let code_owned = code.clone();
        let version_dir = tokio::task::spawn_blocking(move || -> AppResult<std::path::PathBuf> {
            let store = EdgeArtifact::new(&data_dir);
            let vd = store.write_version(fn_id, deployment_id, &[(entry_owned, code_owned)])?;
            store.update_current(fn_id, &vd)?;
            Ok(vd)
        })
        .await
        .map_err(|e| AppError::Internal(format!("spawn_blocking: {e}")))??;

        tracing::info!(
            deployment_id = %deployment_id,
            fn_id = %fn_id,
            version_dir = %version_dir.display(),
            "edge function artifact deployed to disk",
        );

        sqlx::query(
            "UPDATE edge_functions \
             SET status = 'active', last_deployed_at = NOW(), updated_at = NOW() \
             WHERE id = $1",
        )
        .bind(fn_id)
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?;

        self.insert_log(deployment_id, None, "info",
            "Edge function artifact deployed. Trigger a runtime reload via the edge function API to activate.").await;

        Ok(())
    }

    /// Reconcile a migrated/restored service against live Docker Swarm on this host.
    ///
    /// Preserves dormant and stopped state (never wakes dormant projects), skips compose
    /// children, clears stale Swarm `node.id==` pins, ensures volumes/networks/domains,
    /// and optionally rebuilds missing git images.
    pub async fn reconcile_service(
        &self,
        service_id: Uuid,
        dry_run: bool,
        rebuild_missing_git_images: bool,
    ) -> AppResult<ReconcileServiceReport> {
        self.reconcile_service_with_source(service_id, dry_run, rebuild_missing_git_images, None)
            .await
    }

    /// Reconcile a single service, optionally pulling missing images from `source_registry`
    /// and mirroring them into this server's internal registry.
    pub async fn reconcile_service_with_source(
        &self,
        service_id: Uuid,
        dry_run: bool,
        rebuild_missing_git_images: bool,
        source_registry: Option<&SourceRegistrySync>,
    ) -> AppResult<ReconcileServiceReport> {
        let row = sqlx::query_as::<
            _,
            (
                String,
                String,
                String,
                i32,
                Option<Uuid>,
                Uuid,
                Uuid,
                Option<chrono::DateTime<chrono::Utc>>,
                String,
                String,
                Option<String>,
                String,
            ),
        >(
            "SELECT s.name, s.type::text, s.status, s.replicas, s.service_parent_id,
                    s.project_id, p.org_id, p.dormant_at, COALESCE(s.image, ''),
                    s.directory_path, s.git_repo_url, COALESCE(s.git_branch, 'main')
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE s.id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::Database(e.to_string()))?
        .ok_or_else(|| AppError::NotFound(format!("Service '{service_id}' not found")))?;

        let (
            service_name,
            service_type,
            status,
            replicas,
            service_parent_id,
            project_id,
            org_id,
            dormant_at,
            image_col,
            directory_path,
            git_repo_url,
            git_branch,
        ) = row;

        let make_report = |action: &str, image: Option<String>, message: Option<String>| {
            ReconcileServiceReport {
                service_id,
                project_id,
                service_name: service_name.clone(),
                service_type: service_type.clone(),
                action: action.to_string(),
                image,
                message,
            }
        };

        if service_parent_id.is_some() {
            return Ok(make_report(
                "skipped_child",
                None,
                Some("Compose child service is reconciled with its parent stack".into()),
            ));
        }

        if dormant_at.is_some() {
            if !dry_run && status != "stopped" {
                let _ = sqlx::query(
                    "UPDATE services SET status = 'stopped', updated_at = NOW() WHERE id = $1",
                )
                .bind(service_id)
                .execute(&self.db)
                .await;
            }
            return Ok(make_report(
                "skipped_dormant",
                None,
                Some("Project is dormant; kept stopped and preserved dormant routing".into()),
            ));
        }

        if status == "stopped" && replicas == 0 {
            return Ok(make_report(
                "skipped_stopped",
                None,
                Some("Service was stopped prior to migration; left stopped".into()),
            ));
        }

        if service_type == "static" {
            return Ok(make_report(
                "static_synced",
                None,
                Some("Static site served via shared nginx; config synced".into()),
            ));
        }

        if service_type == "docker_compose" {
            let compose_candidates = [
                "docker-compose.yml",
                "docker-compose.yaml",
                "compose.yml",
                "compose.yaml",
            ];
            let compose_file = compose_candidates
                .iter()
                .find(|name| std::path::Path::new(&directory_path).join(name).exists())
                .map(|s| (*s).to_string());

            let Some(compose_file) = compose_file else {
                return Ok(make_report(
                    "failed",
                    None,
                    Some(format!(
                        "Compose directory or manifest missing at '{directory_path}'"
                    )),
                ));
            };

            if dry_run {
                return Ok(make_report(
                    "would_reconcile_compose",
                    None,
                    Some(format!("Would run docker compose up for {compose_file}")),
                ));
            }

            let all_envs = sqlx::query_as::<_, (String, String)>(
                "SELECT e.key, e.value_encrypted
                 FROM service_envs e
                 JOIN services s ON s.id = e.service_id
                 WHERE (s.id = $1 OR s.service_parent_id = $1)
                   AND e.key NOT LIKE '__\\_%' ESCAPE '\\'
                 ORDER BY (s.id = $1)::int ASC, e.key ASC",
            )
            .bind(service_id)
            .fetch_all(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;

            if !all_envs.is_empty() {
                let mut env_map: HashMap<String, String> = HashMap::new();
                for (k, v) in all_envs {
                    let plain =
                        shipyard_common::crypto::decrypt_or_passthrough(&self.secret_key, &v);
                    env_map.insert(k, plain);
                }
                let env_content: String =
                    env_map.into_iter().map(|(k, v)| format!("{k}={v}\n")).collect();
                tokio::fs::write(format!("{directory_path}/.env"), env_content)
                    .await
                    .map_err(|e| AppError::Internal(format!("Failed to write .env file: {e}")))?;
            }

            let effective_file = self
                .preprocess_compose_for_deploy(org_id, project_id, service_id, &directory_path, &compose_file)
                .await?;

            let output = tokio::process::Command::new("docker")
                .args(["compose", "-f", &effective_file, "up", "-d", "--remove-orphans"])
                .current_dir(&directory_path)
                .output()
                .await
                .map_err(|e| AppError::Internal(format!("Failed to run docker compose: {e}")))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Ok(make_report(
                    "failed",
                    None,
                    Some(format!("docker compose up failed: {stderr}")),
                ));
            }

            if let Err(e) = self
                .step_compose_sync_containers(service_id, &directory_path, &effective_file)
                .await
            {
                tracing::warn!(%service_id, "compose container sync warning during reconcile: {e}");
            }
            self.step_compose_finalize(org_id, project_id, service_id)
                .await?;

            return Ok(make_report(
                "reconciled_compose",
                None,
                Some(format!("Compose stack reconciled from {compose_file}")),
            ));
        }

        if matches!(
            service_type.as_str(),
            "git" | "docker" | "database" | "manual"
        ) {
            let resolved_docker = self.resolve_docker_for_service(service_id).await;
            let engine = Self {
                docker: resolved_docker,
                ..self.clone()
            };

            let deployed_image: Option<String> = sqlx::query_scalar(
                "SELECT deployed_image
                 FROM deployments
                 WHERE service_id = $1
                   AND status = 'success'
                   AND deployed_image IS NOT NULL
                   AND deployed_image <> ''
                 ORDER BY created_at DESC
                 LIMIT 1",
            )
            .bind(service_id)
            .fetch_optional(&self.db)
            .await
            .map_err(|e| AppError::Database(e.to_string()))?;

            let reg_host = self.registry_hostname.trim_end_matches('/').to_string();
            let artifact_binding: Option<(String, String, String)> = sqlx::query_as(
                "SELECT ns.slug, sas.repo, sas.tag
                 FROM service_artifact_sources sas
                 JOIN registry_namespaces ns ON ns.id = sas.namespace_id
                 WHERE sas.service_id = $1",
            )
            .bind(service_id)
            .fetch_optional(&self.db)
            .await
            .ok()
            .flatten();

            let mut candidates: Vec<String> = Vec::new();
            let push_unique = |list: &mut Vec<String>, val: String| {
                let trimmed = val.trim().to_string();
                if !trimmed.is_empty() && !list.iter().any(|existing| existing == &trimmed) {
                    list.push(trimmed);
                }
            };

            if let Some((ref ns_slug, ref repo, ref tag)) = artifact_binding {
                if !reg_host.is_empty() {
                    push_unique(&mut candidates, format!("{reg_host}/{ns_slug}/{repo}:{tag}"));
                    if tag != "latest" {
                        push_unique(&mut candidates, format!("{reg_host}/{ns_slug}/{repo}:latest"));
                    }
                }
            }

            if let Some(dep_img) = deployed_image.filter(|s| !s.is_empty()) {
                push_unique(&mut candidates, dep_img.clone());
                if !reg_host.is_empty() && dep_img.starts_with(&format!("{reg_host}/")) {
                    if let Some(at_pos) = dep_img.find('@') {
                        push_unique(&mut candidates, format!("{}:latest", &dep_img[..at_pos]));
                    } else if let Some(colon_pos) = dep_img.rfind(':') {
                        let slash_pos = dep_img.rfind('/').unwrap_or(0);
                        if colon_pos > slash_pos && &dep_img[colon_pos + 1..] != "latest" {
                            push_unique(&mut candidates, format!("{}:latest", &dep_img[..colon_pos]));
                        }
                    }
                }
            }

            if !image_col.is_empty() {
                push_unique(&mut candidates, image_col.clone());
                if !reg_host.is_empty() && image_col.starts_with(&format!("{reg_host}/")) {
                    if let Some(at_pos) = image_col.find('@') {
                        push_unique(&mut candidates, format!("{}:latest", &image_col[..at_pos]));
                    }
                }
            }

            let candidate_image = candidates.first().cloned();

            if dry_run {
                return match candidate_image {
                    Some(img) => Ok(make_report(
                        "would_reconcile",
                        Some(img),
                        Some("Would ensure volumes, networks, domains, and Swarm service".into()),
                    )),
                    None if service_type == "git" => Ok(make_report(
                        "missing_image",
                        None,
                        Some("No deployed git image found; enable rebuild_missing_git_images to rebuild".into()),
                    )),
                    None => Ok(make_report(
                        "failed",
                        None,
                        Some("Service has no image or successful deployment to reconcile".into()),
                    )),
                };
            }

            if candidates.is_empty() {
                if service_type == "git" && rebuild_missing_git_images && git_repo_url.is_some() {
                    let dep_id = Uuid::now_v7();
                    sqlx::query(
                        "INSERT INTO deployments (id, service_id, triggered_by, source_ref, status, created_at)
                         VALUES ($1, $2, 'migration_reconcile', $3, 'running'::deployment_status, NOW())",
                    )
                    .bind(dep_id)
                    .bind(service_id)
                    .bind(&git_branch)
                    .execute(&self.db)
                    .await
                    .map_err(|e| AppError::Database(e.to_string()))?;

                    self.deploy(dep_id, service_id, "migration_reconcile", &git_branch)
                        .await?;
                    return Ok(make_report(
                        "rebuilt_git",
                        None,
                        Some("Rebuilt missing git image from repository".into()),
                    ));
                }
                let _ = sqlx::query("DELETE FROM containers WHERE service_id = $1")
                    .bind(service_id)
                    .execute(&self.db)
                    .await;
                let _ = sqlx::query(
                    "UPDATE services SET status = 'stopped', updated_at = NOW() WHERE id = $1",
                )
                .bind(service_id)
                .execute(&self.db)
                .await;
                return Ok(make_report(
                    "missing_image",
                    None,
                    Some("No built/deployed image found for service; push to S3 registry or pass rebuild_missing_git_images=true".into()),
                ));
            }

            // Ensure an image exists locally or can be pulled onto this cluster.
            let local_imgs = engine.docker.list_all_images().await.unwrap_or_default();
            let (reg, user, pass) = engine.load_registry_credentials(service_id).await;
            let auth = if !user.is_empty() && !pass.is_empty() {
                let server = if reg.is_empty() {
                    "https://index.docker.io/v1/".to_string()
                } else {
                    reg.clone()
                };
                Some((user, pass, server))
            } else {
                None
            };
            let auth_ref = auth
                .as_ref()
                .map(|(u, p, s)| (u.as_str(), p.as_str(), s.as_str()));

            let mut resolved_image: Option<String> = None;
            let mut mirrored_from_source = false;
            let mut last_pull_err = String::new();

            for cand in &candidates {
                let has_local = local_imgs.iter().any(|img| {
                    img.tags.iter().any(|t| t == cand) || (cand.contains('@') && img.id == *cand)
                });
                if has_local {
                    resolved_image = Some(cand.clone());
                    break;
                }
                let (repo, tag) = split_image_repo_tag(cand);
                let is_internal = !reg_host.is_empty() && cand.starts_with(&format!("{reg_host}/"));
                let eff_auth = if is_internal { None } else { auth_ref };
                match engine.docker.pull_image(repo, tag, eff_auth).await {
                    Ok(_) => {
                        resolved_image = Some(cand.clone());
                        break;
                    }
                    Err(e) => {
                        last_pull_err = e.to_string();
                    }
                }
            }

            // Source registry mirror fallback: pull from old server's registry and mirror into ours.
            if resolved_image.is_none() {
                if let Some(src) = source_registry {
                    let src_host = src
                        .registry_url
                        .trim()
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .trim_end_matches('/');
                    if !src_host.is_empty() {
                        let source_img = if let Some((ref ns_slug, ref repo, ref tag)) = artifact_binding {
                            Some(format!("{src_host}/{ns_slug}/{repo}:{tag}"))
                        } else {
                            candidates.iter().find_map(|c| {
                                if !reg_host.is_empty() && c.starts_with(&format!("{reg_host}/")) {
                                    Some(rewrite_image_registry_host(c, &reg_host, src_host))
                                } else {
                                    None
                                }
                            })
                        };

                        if let Some(source_ref) = source_img {
                            let src_auth = match (&src.username, &src.password) {
                                (Some(u), Some(p)) if !u.is_empty() && !p.is_empty() => {
                                    Some((u.as_str(), p.as_str(), src_host))
                                }
                                _ => None,
                            };
                            let (s_repo, s_tag) = split_image_repo_tag(&source_ref);
                            match engine.docker.pull_image(s_repo, s_tag, src_auth).await {
                                Ok(_) => {
                                    mirrored_from_source = true;
                                    let mut final_ref = source_ref.clone();
                                    if let Some(pusher) = &self.registry {
                                        let (repo_name, tag_name) = if let Some((_, ref r, ref t)) = artifact_binding {
                                            (r.clone(), t.clone())
                                        } else {
                                            (self.service_slug_or_id(service_id).await, "latest".to_string())
                                        };
                                        if let Err(push_err) = pusher
                                            .push_docker_image(
                                                org_id,
                                                project_id,
                                                &repo_name,
                                                &tag_name,
                                                &source_ref,
                                            )
                                            .await
                                        {
                                            tracing::warn!(
                                                service_id = %service_id,
                                                "Mirrored image from {source_ref} but failed pushing to internal registry: {push_err}"
                                            );
                                        } else if !reg_host.is_empty() {
                                            let ns_slug: Option<String> = if let Some((ref ns, _, _)) = artifact_binding {
                                                Some(ns.clone())
                                            } else {
                                                sqlx::query_scalar(
                                                    "SELECT slug FROM registry_namespaces WHERE org_id = $1 AND project_id = $2",
                                                )
                                                .bind(org_id)
                                                .bind(project_id)
                                                .fetch_optional(&self.db)
                                                .await
                                                .ok()
                                                .flatten()
                                            };
                                            if let Some(ns) = ns_slug {
                                                let internal_ref = format!("{reg_host}/{ns}/{repo_name}:{tag_name}");
                                                let (i_repo, i_tag) = split_image_repo_tag(&internal_ref);
                                                if engine.docker.pull_image(i_repo, i_tag, None).await.is_ok() {
                                                    final_ref = internal_ref;
                                                }
                                            }
                                        }
                                    }
                                    resolved_image = Some(final_ref);
                                }
                                Err(e) => {
                                    last_pull_err = format!(
                                        "{last_pull_err}; source registry mirror pull ({source_ref}) failed: {e}"
                                    );
                                }
                            }
                        }
                    }
                }
            }

            let image_ref = match resolved_image {
                Some(img) => img,
                None => {
                    if service_type == "git" && rebuild_missing_git_images && git_repo_url.is_some()
                    {
                        let dep_id = Uuid::now_v7();
                        sqlx::query(
                            "INSERT INTO deployments (id, service_id, triggered_by, source_ref, status, created_at)
                             VALUES ($1, $2, 'migration_reconcile', $3, 'running'::deployment_status, NOW())",
                        )
                        .bind(dep_id)
                        .bind(service_id)
                        .bind(&git_branch)
                        .execute(&self.db)
                        .await
                        .map_err(|e| AppError::Database(e.to_string()))?;

                        self.deploy(dep_id, service_id, "migration_reconcile", &git_branch)
                            .await?;
                        return Ok(make_report(
                            "rebuilt_git",
                            candidate_image,
                            Some("Pull failed; rebuilt git image from source".into()),
                        ));
                    }

                    let _ = sqlx::query("DELETE FROM containers WHERE service_id = $1")
                        .bind(service_id)
                        .execute(&self.db)
                        .await;
                    let _ = sqlx::query(
                        "UPDATE services SET status = 'stopped', updated_at = NOW() WHERE id = $1",
                    )
                    .bind(service_id)
                    .execute(&self.db)
                    .await;

                    return Ok(make_report(
                        "missing_image",
                        candidate_image,
                        Some(format!(
                            "Failed to pull image ({last_pull_err}). Include registry images during migration export, provide source_registry_url to mirror from the old server, or enable rebuild_missing_git_images for Git services."
                        )),
                    ));
                }
            };

            // Clear stale Swarm node pins (e.g., node.id== from the old Swarm) and prune stale container rows.
            let docker_svc_name = format!("{}-{}", engine.label_prefix, service_id);
            let live_node_ids: std::collections::HashSet<String> = engine
                .docker
                .list_nodes()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|n| n.id)
                .collect();

            if !live_node_ids.is_empty() {
                if let Ok(tasks) = engine.docker.list_tasks(&docker_svc_name).await {
                    let has_stale_node = tasks.iter().any(|t| {
                        t.node_id
                            .as_deref()
                            .map(|nid| !live_node_ids.contains(nid))
                            .unwrap_or(false)
                    });
                    if has_stale_node {
                        let _ = engine.docker.remove_service(&docker_svc_name).await;
                    }
                }
                let live_vec: Vec<String> = live_node_ids.into_iter().collect();
                let _ = sqlx::query(
                    "DELETE FROM containers
                     WHERE service_id = $1
                       AND (node_id IS NULL OR NOT (node_id = ANY($2)))",
                )
                .bind(service_id)
                .bind(&live_vec)
                .execute(&engine.db)
                .await;
            }

            let env_vars = engine.step_apply_env_vars(service_id).await?;
            let mounts = engine
                .step_configure_volumes(org_id, service_id, project_id, &image_ref)
                .await?;
            let networks = engine.step_configure_networks(org_id, service_id).await?;
            let traefik_labels = engine.step_configure_domains(service_id, project_id).await?;
            engine
                .step_create_or_update_service(
                    org_id,
                    project_id,
                    service_id,
                    None,
                    &image_ref,
                    env_vars,
                    mounts,
                    networks,
                    traefik_labels,
                )
                .await?;
            engine.step_finalize(org_id, project_id, service_id).await?;

            return Ok(make_report(
                if mirrored_from_source { "mirrored_from_source" } else { "reconciled" },
                Some(image_ref),
                None,
            ));
        }

        Ok(make_report(
            "skipped_unsupported",
            None,
            Some(format!(
                "Service type '{service_type}' does not require Swarm reconciliation"
            )),
        ))
    }
}

#[derive(Debug, Clone, Default)]
pub struct SourceRegistrySync {
    pub registry_url: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReconcileServiceReport {
    pub service_id: Uuid,
    pub project_id: Uuid,
    pub service_name: String,
    pub service_type: String,
    pub action: String,
    pub image: Option<String>,
    pub message: Option<String>,
}

/// Normalize and rewrite a leading internal registry hostname in `image_ref`.
pub fn rewrite_image_registry_host(image_ref: &str, old_host: &str, new_host: &str) -> String {
    let normalize = |h: &str| {
        h.trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string()
    };
    let old_h = normalize(old_host);
    let new_h = normalize(new_host);
    if !old_h.is_empty() && !new_h.is_empty() && old_h != new_h {
        let prefix = format!("{old_h}/");
        if let Some(rest) = image_ref.strip_prefix(&prefix) {
            return format!("{new_h}/{rest}");
        }
    }
    image_ref.to_string()
}

fn split_image_repo_tag(image_ref: &str) -> (&str, &str) {
    if image_ref.contains('@') {
        return (image_ref, "");
    }
    let last_slash = image_ref.rfind('/');
    let last_colon = image_ref.rfind(':');
    match (last_colon, last_slash) {
        (Some(c), Some(s)) if c > s => (&image_ref[..c], &image_ref[c + 1..]),
        (Some(c), None) => (&image_ref[..c], &image_ref[c + 1..]),
        _ => (image_ref, "latest"),
    }
}

/// Sanitize a hostname into a valid Traefik router/service name (ASCII alphanum + hyphens).
/// Must be unique per hostname so no two domains share the same YAML key.
fn hostname_to_router_name(hostname: &str) -> String {
    hostname
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .to_ascii_lowercase()
}

fn is_convenience_domain(hostname: &str) -> bool {
    hostname.ends_with(".nip.io") || hostname.ends_with(".traefik.me")
}

/// Inject DB-configured `cpu_limit` and `memory_limit_mb` into a Docker Compose YAML
/// document (`cpus` and `mem_limit`, plus `deploy.resources.limits` if `deploy` is already present).
fn apply_compose_resource_limits(
    doc: &mut serde_yaml::Value,
    limits: &HashMap<String, (Option<f64>, Option<i64>)>,
) -> bool {
    let Some(services) = doc.get_mut("services").and_then(|v| v.as_mapping_mut()) else {
        return false;
    };
    let mut modified = false;
    for (svc_key, svc_val) in services.iter_mut() {
        let Some(svc_name) = svc_key.as_str() else {
            continue;
        };
        let Some(&(cpu_opt, mem_opt)) = limits.get(svc_name) else {
            continue;
        };
        let Some(svc_map) = svc_val.as_mapping_mut() else {
            continue;
        };

        let valid_cpu = cpu_opt.filter(|c| c.is_finite() && *c > 0.0);
        let valid_mem = mem_opt.filter(|m| *m > 0);

        if let Some(cpus) = valid_cpu {
            svc_map.insert(
                serde_yaml::Value::String("cpus".to_string()),
                serde_yaml::Value::Number(serde_yaml::Number::from(cpus)),
            );
            modified = true;
        }
        if let Some(mem_mb) = valid_mem {
            svc_map.insert(
                serde_yaml::Value::String("mem_limit".to_string()),
                serde_yaml::Value::String(format!("{mem_mb}m")),
            );
            modified = true;
        }

        // Mirror into `deploy.resources.limits` when a `deploy` block is present.
        if let Some(serde_yaml::Value::Mapping(deploy_map)) =
            svc_map.get_mut(&serde_yaml::Value::String("deploy".to_string()))
        {
            if valid_cpu.is_some() || valid_mem.is_some() {
                let resources_val = deploy_map
                    .entry(serde_yaml::Value::String("resources".to_string()))
                    .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
                if let serde_yaml::Value::Mapping(res_map) = resources_val {
                    let limits_val = res_map
                        .entry(serde_yaml::Value::String("limits".to_string()))
                        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
                    if let serde_yaml::Value::Mapping(lim_map) = limits_val {
                        if let Some(cpus) = valid_cpu {
                            lim_map.insert(
                                serde_yaml::Value::String("cpus".to_string()),
                                serde_yaml::Value::String(format!("{cpus}")),
                            );
                        }
                        if let Some(mem_mb) = valid_mem {
                            lim_map.insert(
                                serde_yaml::Value::String("memory".to_string()),
                                serde_yaml::Value::String(format!("{mem_mb}M")),
                            );
                        }
                    }
                }
            }
        }
    }
    modified
}

/// Remove ANSI escape sequences from a string (colour codes, cursor moves, etc.).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // ESC [ ... final-byte  (CSI sequences)
            if chars.peek() == Some(&'[') {
                chars.next();
                for ch in chars.by_ref() {
                    if ch.is_ascii_alphabetic() { break; }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn compose_state_to_container_status(state: &str) -> &'static str {
    let lower = state.to_lowercase();
    if lower.contains("running") {
        "running"
    } else if lower.contains("exit") || lower.contains("stopped") {
        "shutdown"
    } else if lower.contains("dead") || lower.contains("failed") {
        "failed"
    } else if lower.contains("paused") {
        "shutdown"
    } else {
        "pending"
    }
}


// ─── Persistent volume helpers ───────────────────────────────────────────────

/// `/var/lib/postgresql/data/` → `/var/lib/postgresql/data` (root stays `/`).
fn normalize_mount_target(t: &str) -> &str {
    let t = t.trim();
    if t.len() > 1 { t.trim_end_matches('/') } else { t }
}

/// Canonical data directory for standard database engines.
pub fn default_database_volume_path(image_ref: &str) -> Option<&'static str> {
    let lower = image_ref.to_ascii_lowercase();
    if lower.contains("postgres")
        || lower.contains("pgvector")
        || lower.contains("timescale")
        || lower.contains("postgis")
        || lower.contains("citus")
        || lower.contains("paradedb")
        || lower.contains("supabase")
    {
        Some("/var/lib/postgresql/data")
    } else if lower.contains("mysql") || lower.contains("mariadb") || lower.contains("percona") {
        Some("/var/lib/mysql")
    } else if lower.contains("redis") || lower.contains("valkey") || lower.contains("keydb") || lower.contains("dragonfly") {
        Some("/data")
    } else if lower.contains("mongo") || lower.contains("ferretdb") {
        Some("/data/db")
    } else if lower.contains("clickhouse") {
        Some("/var/lib/clickhouse")
    } else if lower.contains("elasticsearch") || lower.contains("opensearch") {
        Some("/usr/share/elasticsearch/data")
    } else if lower.contains("cockroach") {
        Some("/cockroach/cockroach-data")
    } else {
        None
    }
}

/// Resolve canonical data path considering both image name and UI icon hint.
pub fn default_database_volume_path_with_icon(image_ref: &str, icon: Option<&str>) -> Option<&'static str> {
    if let Some(path) = default_database_volume_path(image_ref) {
        return Some(path);
    }
    match icon {
        Some("postgresql") | Some("postgres") => Some("/var/lib/postgresql/data"),
        Some("mysql") | Some("mariadb") => Some("/var/lib/mysql"),
        Some("redis") => Some("/data"),
        Some("mongodb") | Some("mongo") => Some("/data/db"),
        Some("clickhouse") => Some("/var/lib/clickhouse"),
        Some("elasticsearch") => Some("/usr/share/elasticsearch/data"),
        _ => None,
    }
}

pub fn is_database_service(svc_type: &str, image_ref: &str) -> bool {
    svc_type == "database" || default_database_volume_path(image_ref).is_some()
}

/// Deterministic Docker volume name for an image-declared path, e.g.
/// `platform-<service_id>-var-lib-postgresql-data`.
pub fn persistent_volume_name(label_prefix: &str, service_id: Uuid, target: &str) -> String {
    let slug: String = target
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() { "data".to_string() } else { slug };
    format!("{label_prefix}-{service_id}-{slug}")
}

/// Derives a clean directory name for a service's volume under `<org_id>/<project_id>/`.
/// The directory name format is: `<service_id>-<clean_volume_name>`.
///
/// If `volume_name` already starts with `<service_id>-` or `platform-<service_id>-`,
/// the duplicated prefix is stripped to keep the path tidy.
pub fn volume_unique_dir_name(service_id: Uuid, volume_name: &str) -> String {
    let clean_name = volume_name
        .trim()
        .trim_start_matches('/')
        .replace(['/', '\\', ' '], "-");

    let sid_str = service_id.to_string();
    let stripped = if let Some(idx) = clean_name.find(&sid_str) {
        &clean_name[idx..]
    } else {
        &clean_name
    };

    if stripped.starts_with(&sid_str) {
        stripped.to_string()
    } else {
        format!("{}-{}", service_id, stripped)
    }
}

/// Resolves the absolute host directory for a volume.
/// Returns `<data_dir>/<org_id>/<project_id>/<service_id>-<volume_name>`.
pub fn resolve_volume_host_path(
    data_dir: &str,
    org_id: Uuid,
    project_id: Uuid,
    service_id: Uuid,
    volume_name: &str,
) -> std::path::PathBuf {
    if volume_name.starts_with('/') || volume_name.starts_with('.') {
        return std::path::PathBuf::from(volume_name);
    }
    let dir_name = volume_unique_dir_name(service_id, volume_name);
    std::path::PathBuf::from(data_dir)
        .join(org_id.to_string())
        .join(project_id.to_string())
        .join(dir_name)
}

/// Remove all volume directories on disk matching `<data_dir>/<org_id>/<project_id>/<service_id>-*`.
pub async fn remove_service_volume_dirs(
    data_dir: &str,
    org_id: Uuid,
    project_id: Uuid,
    service_id: Uuid,
) {
    let project_dir = std::path::PathBuf::from(data_dir)
        .join(org_id.to_string())
        .join(project_id.to_string());
    if let Ok(mut entries) = tokio::fs::read_dir(&project_dir).await {
        let prefix = format!("{}-", service_id);
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Ok(name) = entry.file_name().into_string() {
                if name.starts_with(&prefix) {
                    let path = entry.path();
                    tracing::info!(%service_id, path = %path.display(), "removing service volume directory");
                    let _ = tokio::fs::remove_dir_all(&path).await;
                }
            }
        }
    }
}

pub async fn is_dir_empty(path: &std::path::Path) -> bool {
    if let Ok(mut entries) = tokio::fs::read_dir(path).await {
        entries.next_entry().await.ok().flatten().is_none()
    } else {
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImageRunAs {
    Numeric { uid: u32, gid: u32 },
    Named(String),
}

/// Returns `Some` only when `Config.User` explicitly configures a non-root user.
/// Images with empty/`0`/`root` `Config.User` (such as postgres/mysql/redis/mongo/nginx)
/// run their entrypoint as root and manage ownership/permissions themselves, so we leave
/// them untouched (`None`).
fn parse_non_root_image_user(config_user: Option<&str>) -> Option<ImageRunAs> {
    let raw = config_user?.trim();
    if raw.is_empty() {
        return None;
    }
    let (user_part, group_part) = match raw.split_once(':') {
        Some((u, g)) => (u.trim(), Some(g.trim())),
        None => (raw, None),
    };
    if user_part.is_empty() || user_part == "0" || user_part.eq_ignore_ascii_case("root") {
        return None;
    }
    if let Ok(uid) = user_part.parse::<u32>() {
        if uid == 0 {
            return None;
        }
        let gid = match group_part {
            Some(g) if g.eq_ignore_ascii_case("root") => 0,
            Some(g) => match g.parse::<u32>() {
                Ok(parsed) => parsed,
                Err(_) => return Some(ImageRunAs::Named(raw.to_string())),
            },
            None => uid,
        };
        return Some(ImageRunAs::Numeric { uid, gid });
    }
    Some(ImageRunAs::Named(raw.to_string()))
}

fn parse_id_command_output(output: &str) -> Option<(u32, u32)> {
    let uid = output
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("uid="))
        .and_then(|rest| rest.split('(').next())
        .and_then(|num| num.parse::<u32>().ok())?;
    let gid = output
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("gid="))
        .and_then(|rest| rest.split('(').next())
        .and_then(|num| num.parse::<u32>().ok())
        .unwrap_or(uid);
    Some((uid, gid))
}

fn parse_numeric_id(output: &str) -> Option<u32> {
    output.trim().parse::<u32>().ok()
}

async fn resolve_non_root_image_uid_gid(image_ref: &str, run_as: &ImageRunAs) -> Option<(u32, u32)> {
    match run_as {
        ImageRunAs::Numeric { uid, gid } => Some((*uid, *gid)),
        ImageRunAs::Named(_) => {
            // Pass `-c id` after the image ref so Docker overrides the image's default CMD
            // (e.g. EMQX's `/opt/emqx/bin/emqx foreground` would otherwise be passed to `id`).
            let sh_err = match tokio::process::Command::new("docker")
                .args(["run", "--rm", "--entrypoint", "sh", image_ref, "-c", "id"])
                .output()
                .await
            {
                Ok(output) if output.status.success() => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    if let Some(ids) = parse_id_command_output(&stdout) {
                        return Some(ids);
                    }
                    format!("unexpected `sh -c id` output: {}", stdout.trim())
                }
                Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_string(),
                Err(e) => e.to_string(),
            };

            // Fallback for minimal/distroless images without `/bin/sh`:
            // pass `-u` / `-g` as CMD arguments to `--entrypoint id`.
            let uid_out = tokio::process::Command::new("docker")
                .args(["run", "--rm", "--entrypoint", "id", image_ref, "-u"])
                .output()
                .await;
            match uid_out {
                Ok(out) if out.status.success() => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(uid) = parse_numeric_id(&stdout) {
                        let gid = match tokio::process::Command::new("docker")
                            .args(["run", "--rm", "--entrypoint", "id", image_ref, "-g"])
                            .output()
                            .await
                        {
                            Ok(gout) if gout.status.success() => {
                                parse_numeric_id(&String::from_utf8_lossy(&gout.stdout)).unwrap_or(uid)
                            }
                            _ => uid,
                        };
                        return Some((uid, gid));
                    }
                    tracing::warn!(
                        image = %image_ref,
                        sh_err = %sh_err,
                        id_stdout = %stdout.trim(),
                        "Failed to parse numeric UID from `id -u` for non-root image"
                    );
                }
                Ok(out) => {
                    let id_err = String::from_utf8_lossy(&out.stderr);
                    tracing::warn!(
                        image = %image_ref,
                        sh_err = %sh_err,
                        id_err = %id_err.trim(),
                        "Failed to resolve UID/GID for non-root image via `sh -c id` and `id -u`"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        image = %image_ref,
                        sh_err = %sh_err,
                        id_err = %e,
                        "Failed to execute `docker run` to resolve UID/GID for non-root image"
                    );
                }
            }
            None
        }
    }
}

fn is_root_owned_restricted_dir(uid: u32, mode: u32) -> bool {
    uid == 0 && (mode & 0o007) != 0o007
}

fn dir_has_root_owned_children(dir: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(dir) {
            if is_root_owned_restricted_dir(meta.uid(), meta.mode()) {
                return true;
            }
        }
        for entry in walkdir::WalkDir::new(dir).follow_links(false).min_depth(1) {
            let Ok(entry) = entry else {
                continue;
            };
            if entry.path_is_symlink() {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(entry.path()) {
                if meta.uid() == 0 {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

fn repair_root_owned_children_sync(dir: &std::path::Path, uid: u32, gid: u32) -> usize {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut repaired = 0usize;
        for entry in walkdir::WalkDir::new(dir).follow_links(false) {
            let Ok(entry) = entry else {
                continue;
            };
            if entry.path_is_symlink() {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(entry.path()) {
                if meta.uid() == 0
                    && std::os::unix::fs::chown(entry.path(), Some(uid), Some(gid)).is_ok()
                {
                    repaired += 1;
                }
            }
        }
        repaired
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, uid, gid);
        0
    }
}

pub fn copy_dir_all_sync(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    copy_unix_metadata_best_effort(src, dst);
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all_sync(&src_path, &target)?;
        } else {
            std::fs::copy(&src_path, &target)?;
            copy_unix_metadata_best_effort(&src_path, &target);
        }
    }
    Ok(())
}

fn copy_unix_metadata_best_effort(src: &std::path::Path, dst: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Ok(meta) = std::fs::symlink_metadata(src) {
            let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(meta.mode()));
            let _ = std::os::unix::fs::chown(dst, Some(meta.uid()), Some(meta.gid()));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (src, dst);
    }
}

/// The service's currently running task as `(node_id, container_id)`.
async fn running_task(
    docker: &dyn DockerEngine,
    docker_svc_name: &str,
) -> Option<(Option<String>, Option<String>)> {
    let tasks = docker.list_tasks(docker_svc_name).await.ok()?;
    tasks
        .into_iter()
        .find(|t| t.desired_state == "running" && t.status == "running")
        .map(|t| (t.node_id, t.container_id.filter(|c| !c.is_empty())))
}

/// `node.id==<id>` for the node the service currently runs on, when the swarm
/// has more than one node. `None` on single-node swarms (nothing to pin to)
/// and for services that aren't running yet.
///
/// Add the external project network to a compose doc and attach every
/// service to it. Services without an explicit `networks:` key also keep
/// `default`, since declaring any network drops the implicit one. Services
/// using `network_mode` are left alone. Returns whether anything changed.
fn attach_compose_project_network(doc: &mut serde_yaml::Value, project_net: &str) -> bool {
    use serde_yaml::{Mapping, Value};
    const KEY: &str = "shipyard_project";

    let Some(root) = doc.as_mapping_mut() else { return false };
    let mut changed = false;

    if let Some(services) = root.get_mut("services").and_then(|v| v.as_mapping_mut()) {
        for (_, svc) in services.iter_mut() {
            let Value::Mapping(svc) = svc else { continue };
            if svc.contains_key("network_mode") {
                continue;
            }
            match svc.get_mut("networks") {
                Some(Value::Sequence(seq)) => {
                    if !seq.iter().any(|v| v.as_str() == Some(KEY)) {
                        seq.push(Value::String(KEY.into()));
                        changed = true;
                    }
                }
                Some(Value::Mapping(map)) => {
                    if !map.contains_key(KEY) {
                        map.insert(Value::String(KEY.into()), Value::Null);
                        changed = true;
                    }
                }
                _ => {
                    svc.insert(
                        Value::String("networks".into()),
                        Value::Sequence(vec![Value::String("default".into()), Value::String(KEY.into())]),
                    );
                    changed = true;
                }
            }
        }
    }

    if changed {
        let nets = root
            .entry(Value::String("networks".into()))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        if !nets.is_mapping() {
            *nets = Value::Mapping(Mapping::new());
        }
        if let Some(nets) = nets.as_mapping_mut() {
            let mut def = Mapping::new();
            def.insert(Value::String("external".into()), Value::Bool(true));
            def.insert(Value::String("name".into()), Value::String(project_net.into()));
            nets.insert(Value::String(KEY.into()), Value::Mapping(def));
        }
    }
    changed
}

/// Apply tenant isolation to a compose file: references to the shared Traefik
/// network are pointed at the org's edge network, and a stack may not join
/// another org's edge network or use host / another container's networking.
/// Returns whether the document changed.
fn isolate_compose_networks(
    doc: &mut serde_yaml::Value,
    iso: &isolation::IsolationSettings,
    org_id: Uuid,
) -> AppResult<bool> {
    use serde_yaml::Value;

    if let Some(services) = doc.get("services").and_then(|v| v.as_mapping()) {
        for (svc_name, svc) in services {
            let mode = svc.get("network_mode").and_then(|v| v.as_str()).unwrap_or("");
            if mode == "host" || mode.starts_with("container:") {
                return Err(AppError::BadRequest(format!(
                    "Service {} uses network_mode '{mode}', which isn't allowed on this Shipyard.",
                    svc_name.as_str().unwrap_or("?")
                )));
            }
        }
    }

    let org_net = iso.org_network(org_id);
    let mut changed = false;
    let Some(networks) = doc.get_mut("networks").and_then(|v| v.as_mapping_mut()) else {
        return Ok(false);
    };
    for (key, net) in networks.iter_mut() {
        let key = key.as_str().unwrap_or_default().to_string();
        let Value::Mapping(map) = net else { continue };
        let name_key = Value::String("name".into());
        let external = match map.get(Value::String("external".into())) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Mapping(_)) => true,
            _ => false,
        };
        // Effective Docker network name. Non-external networks without `name`
        // are prefixed with the compose project, so they can't collide.
        let legacy_name = map
            .get(Value::String("external".into()))
            .and_then(|e| e.get("name"))
            .and_then(|n| n.as_str())
            .map(String::from);
        let effective = map
            .get(&name_key)
            .and_then(|n| n.as_str())
            .map(String::from)
            .or(legacy_name)
            .or_else(|| external.then(|| key.clone()));
        let Some(effective) = effective else { continue };

        if effective == iso.shared_network {
            map.insert(name_key, Value::String(org_net.clone()));
            map.insert(Value::String("external".into()), Value::Bool(true));
            changed = true;
        } else if !iso.tenant_may_join(org_id, &effective) {
            return Err(AppError::BadRequest(format!(
                "Network '{key}' refers to '{effective}', which belongs to the platform or another organization."
            )));
        }
    }
    Ok(changed)
}

/// URLs git fetches over the network. Anything else (a path, `file://`) reads
/// the Shipyard host's filesystem.
fn is_remote_git_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("ssh://") || lower.starts_with("git://") {
        return true;
    }
    // scp-style `user@host:path`, but not a Windows-ish or local path.
    match url.split_once(':') {
        Some((host, _)) => host.contains('@') && !host.contains('/'),
        None => false,
    }
}

/// The only local repository a service may build from: the one integration
/// publish writes for it.
pub fn managed_source_repo(data_dir: &str, service_id: Uuid) -> String {
    format!("{data_dir}/sources/{service_id}.git")
}

/// Combine the data-volume node pin with the app node pool. A pinned service
/// keeps only its pin: its volumes live on that node, and adding a pool
/// constraint the node may not match would leave it unschedulable. It moves
/// into the pool when its data is migrated.
fn placement_constraints(node_pin: Option<String>, pool: Option<String>) -> Vec<String> {
    match (node_pin, pool) {
        (Some(pin), _) => vec![pin],
        (None, Some(pool)) => vec![pool],
        (None, None) => vec![],
    }
}

async fn node_pin_constraint(docker: &dyn DockerEngine, docker_svc_name: &str) -> Option<String> {
    let nodes = docker.swarm_info().await.map(|i| i.nodes).unwrap_or(1);
    if nodes <= 1 {
        return None;
    }
    if let Some((node_id, _)) = running_task(docker, docker_svc_name).await {
        if let Some(nid) = node_id.filter(|n| !n.is_empty()) {
            return Some(format!("node.id=={nid}"));
        }
    }
    // For a brand new service with local storage in a multi-node cluster,
    // schedule it on the manager node where Shipyard created the host directory.
    Some("node.role==manager".to_string())
}

/// Parse an `EXPOSE <port>` instruction from a Dockerfile.
/// Returns the first valid port found (1-65535).
pub fn detect_dockerfile_port(content: &str) -> Option<u16> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.to_ascii_uppercase().starts_with("EXPOSE ") {
            let part = trimmed["EXPOSE ".len()..].trim();
            let port_str = part.split(|c: char| c == '/' || c.is_whitespace()).next()?;
            if let Ok(p) = port_str.parse::<u16>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Upgrades outdated Node.js base images (e.g. node:18, node:20) in a Dockerfile
/// to node:22, ensuring compatibility with modern frameworks (SvelteKit 2, Vite 6,
/// Rolldown) and ES2024 features like `Promise.withResolvers`.
pub fn upgrade_dockerfile_node_version(content: &str) -> (String, bool) {
    let mut modified = false;
    let mut new_lines = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.to_ascii_uppercase().starts_with("FROM ") {
            let words: Vec<&str> = trimmed.split_whitespace().collect();
            let mut changed_line = false;
            let mut rebuilt_words = Vec::new();

            for word in words {
                let lower = word.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("node:") {
                    let (version_str, flavor) = match rest.find('-') {
                        Some(idx) => (&rest[..idx], &rest[idx..]),
                        None => (rest, ""),
                    };
                    let major: Option<u32> = version_str.split('.').next().and_then(|v| v.parse().ok());
                    if let Some(m) = major {
                        if m > 0 && m <= 20 {
                            rebuilt_words.push(format!("node:22{flavor}"));
                            changed_line = true;
                            modified = true;
                            continue;
                        }
                    }
                }
                rebuilt_words.push(word.to_string());
            }

            if changed_line {
                new_lines.push(rebuilt_words.join(" "));
                continue;
            }
        }
        new_lines.push(line.to_string());
    }

    let mut result = new_lines.join("\n");
    if content.ends_with('\n') {
        result.push('\n');
    }
    (result, modified)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConvergenceDecision {
    Pending,
    Converged,
    Failed {
        reason: String,
        failed_task: Option<TaskInfo>,
    },
}

/// Returns `true` if `task_image` (from `Task.Spec.ContainerSpec.Image`) matches
/// the `target_image` we just deployed.
///
/// - When `target_image` is digest-pinned (`repo@sha256:...` or `repo:tag@sha256:...`),
///   requires the exact `@sha256:...` digest to appear in `task_image`.
/// - When `target_image` is tag-only (e.g. a local git build tag), matches either
///   the exact normalized tag or `normalized@sha256:...` (Docker Swarm appends the
///   resolved digest to task specs).
fn task_matches_target_image(task_image: &str, target_image: &str) -> bool {
    if let Some(at_pos) = target_image.find("@sha256:") {
        let digest_suffix = &target_image[at_pos..];
        return task_image.contains(digest_suffix);
    }

    let last_slash = target_image.rfind('/').unwrap_or(0);
    let normalized = if target_image[last_slash..].contains(':') {
        target_image.to_string()
    } else {
        format!("{target_image}:latest")
    };

    task_image == normalized || task_image.starts_with(&format!("{normalized}@"))
}

fn build_internal_registry_auth(
    registry_hostname: &str,
    secret_key: &str,
    image_ref: &str,
) -> Option<RegistryAuthSpec> {
    let host = registry_hostname.trim().trim_end_matches('/');
    if host.is_empty() || secret_key.is_empty() {
        return None;
    }
    if !image_ref.starts_with(&format!("{host}/")) {
        return None;
    }
    Some(RegistryAuthSpec {
        username: "shipyard-swarm".to_string(),
        password: shipyard_registry::auth::internal_swarm_pull_token(secret_key),
        server_address: host.to_string(),
    })
}

fn canonical_internal_image_ref(
    registry_hostname: &str,
    ns_slug: &str,
    repo: &str,
    tag: &str,
) -> String {
    let host = registry_hostname.trim_end_matches('/');
    format!("{host}/{ns_slug}/{repo}:{tag}")
}

fn extract_task_id_from_message(message: &str) -> Option<&str> {
    let idx = message.find("of task ")?;
    let rest = &message[idx + "of task ".len()..];
    let tid = rest
        .split(|c: char| c.is_whitespace() || c == ',' || c == '.' || c == ')' || c == ':')
        .next()
        .unwrap_or("")
        .trim();
    (!tid.is_empty()).then_some(tid)
}

fn is_internal_artifact_image(
    image_col: &str,
    registry_hostname: &str,
    ns_slug: &str,
    repo: &str,
) -> bool {
    let trimmed = image_col.trim();
    if trimmed.is_empty() {
        return true;
    }

    let without_digest = trimmed.split('@').next().unwrap_or(trimmed);
    let repo_path = match without_digest.rfind('/') {
        Some(slash_pos) => match without_digest[slash_pos..].rfind(':') {
            Some(offset) => &without_digest[..slash_pos + offset],
            None => without_digest,
        },
        None => match without_digest.rfind(':') {
            Some(colon_pos) => &without_digest[..colon_pos],
            None => without_digest,
        },
    };

    let host = registry_hostname.trim().trim_end_matches('/');
    let ns = ns_slug.trim_matches('/');
    let r = repo.trim_matches('/');

    if !host.is_empty() {
        repo_path == format!("{host}/{ns}/{r}") || repo_path == format!("{host}/{r}")
    } else {
        repo_path == format!("{ns}/{r}") || repo_path == r
    }
}

fn is_failed_task(task: &TaskInfo) -> bool {
    matches!(task.status.as_str(), "failed" | "rejected")
        || (task.desired_state == "shutdown"
            && (task.exit_code.unwrap_or(0) != 0
                || task.error.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)))
}

fn is_terminated_task(task: &TaskInfo) -> bool {
    matches!(
        task.status.as_str(),
        "failed" | "rejected" | "complete" | "shutdown" | "orphaned" | "remove"
    ) || is_failed_task(task)
}

fn convergence_timeout_secs(healthcheck: Option<&HealthcheckSpec>) -> u64 {
    match healthcheck {
        Some(hc) => {
            let probe_budget = hc
                .start_period_secs
                .saturating_add(hc.interval_secs.saturating_mul(hc.retries as u64))
                .saturating_add(30);
            180u64.max(probe_budget)
        }
        // A newly built image may still need to be pulled by a remote Swarm
        // worker. Allow for a cold pull before declaring the service update
        // stuck; the old 90s budget expired while valid images were still
        // downloading on slower or intermittently connected nodes.
        None => 180,
    }
}

fn is_incomplete_task(task: &TaskInfo) -> bool {
    matches!(
        task.status.as_str(),
        "new" | "pending" | "assigned" | "accepted" | "preparing" | "ready" | "starting" | "running"
    ) && task.error.as_deref().is_none_or(|s| s.trim().is_empty())
        && task.exit_code.unwrap_or(0) == 0
}

fn merge_seen_tasks(seen: &mut HashMap<String, TaskInfo>, tasks: &[TaskInfo]) {
    for task in tasks {
        match seen.get_mut(&task.id) {
            None => {
                seen.insert(task.id.clone(), task.clone());
            }
            Some(existing) => {
                let existing_terminated = is_terminated_task(existing);
                let incoming_terminated = is_terminated_task(task);
                if existing_terminated && !incoming_terminated {
                    // Never regress a terminated task back to a non-terminal state,
                    // but still fill in any missing diagnostic metadata.
                    if existing.error.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        if let Some(ref err) = task.error {
                            if !err.trim().is_empty() {
                                existing.error = Some(err.clone());
                            }
                        }
                    }
                    if existing.exit_code.is_none() && task.exit_code.is_some() {
                        existing.exit_code = task.exit_code;
                    }
                    if existing.container_id.as_deref().is_none_or(str::is_empty) {
                        if let Some(ref cid) = task.container_id {
                            if !cid.is_empty() {
                                existing.container_id = Some(cid.clone());
                            }
                        }
                    }
                    if existing.node_id.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        if let Some(ref nid) = task.node_id {
                            if !nid.trim().is_empty() {
                                existing.node_id = Some(nid.clone());
                            }
                        }
                    }
                } else {
                    let mut merged = task.clone();
                    if merged.error.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        if let Some(ref err) = existing.error {
                            if !err.trim().is_empty() {
                                merged.error = Some(err.clone());
                            }
                        }
                    }
                    if merged.exit_code.is_none() && existing.exit_code.is_some() {
                        merged.exit_code = existing.exit_code;
                    }
                    if merged.container_id.as_deref().is_none_or(str::is_empty) {
                        if let Some(ref cid) = existing.container_id {
                            if !cid.is_empty() {
                                merged.container_id = Some(cid.clone());
                            }
                        }
                    }
                    if merged.node_id.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        if let Some(ref nid) = existing.node_id {
                            if !nid.trim().is_empty() {
                                merged.node_id = Some(nid.clone());
                            }
                        }
                    }
                    *existing = merged;
                }
            }
        }
    }
}

fn is_retryable_swarm_rejection(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    if !lower.contains("task status: rejected") {
        return false;
    }
    if let Some(idx) = lower.find("exit code:") {
        let after = lower[idx + "exit code:".len()..].trim_start();
        let num_str: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        if let Ok(code) = num_str.parse::<i64>() {
            if code != 0 {
                return false;
            }
        }
    }
    true
}

fn latest_failed_new_task<'a>(
    tasks: &'a [TaskInfo],
    pre_update_task_ids: &HashSet<String>,
    target_image: &str,
) -> Option<&'a TaskInfo> {
    tasks
        .iter()
        .filter(|t| {
            !pre_update_task_ids.contains(&t.id)
                && task_matches_target_image(&t.image, target_image)
                && is_failed_task(t)
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.created_at.cmp(&b.created_at)))
}

#[allow(clippy::too_many_arguments)]
fn evaluate_convergence(
    tasks: &[TaskInfo],
    pre_update_task_ids: &HashSet<String>,
    target_image: &str,
    intended_replicas: u64,
    is_update: bool,
    update_status: Option<&(String, String)>,
    pre_update_status: Option<&(String, String)>,
    saw_updating: bool,
) -> ConvergenceDecision {
    let new_tasks: Vec<&TaskInfo> = tasks
        .iter()
        .filter(|t| {
            !pre_update_task_ids.contains(&t.id)
                && task_matches_target_image(&t.image, target_image)
        })
        .collect();

    let running_new = new_tasks
        .iter()
        .filter(|t| t.desired_state == "running" && t.status == "running")
        .count() as u64;

    let failed_new: Vec<&TaskInfo> = new_tasks
        .iter()
        .copied()
        .filter(|t| is_failed_task(t))
        .collect();

    let latest_failure = failed_new
        .iter()
        .copied()
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.created_at.cmp(&b.created_at)))
        .cloned();

    if is_update {
        if let Some((state, message)) = update_status {
            match state.as_str() {
                "rollback_started" | "rollback_completed" | "rollback_paused" | "paused" => {
                    let msg_task_id = extract_task_id_from_message(message);
                    let pre_msg_task_id = pre_update_status
                        .and_then(|(_, pre_msg)| extract_task_id_from_message(pre_msg));

                    // Ignore stale rollback/paused status left over from a prior deploy.
                    let is_stale = msg_task_id.is_some_and(|tid| pre_update_task_ids.contains(tid))
                        || (!saw_updating && pre_update_status == update_status)
                        || (!saw_updating
                            && msg_task_id.is_some()
                            && msg_task_id == pre_msg_task_id)
                        || (!saw_updating && new_tasks.is_empty());

                    if is_stale {
                        return ConvergenceDecision::Pending;
                    }

                    // Prefer the exact new task named in Swarm's rollback message,
                    // then latest_failure, then newest terminated new task.
                    // Never attach a healthy/ready/starting task as `failed_task`.
                    let named_task = msg_task_id.and_then(|tid| {
                        tasks
                            .iter()
                            .find(|t| t.id == tid && !pre_update_task_ids.contains(&t.id))
                            .cloned()
                    });
                    let terminated_new = new_tasks
                        .iter()
                        .copied()
                        .filter(|t| is_terminated_task(t))
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at).then_with(|| a.created_at.cmp(&b.created_at)))
                        .cloned();
                    return ConvergenceDecision::Failed {
                        reason: format!(
                            "Docker Swarm rolled back or paused update (state={state}): {message}"
                        ),
                        failed_task: named_task.or(latest_failure).or(terminated_new),
                    };
                }
                "updating" => {
                    // Still rolling out or within Swarm's 5s monitor window.
                    return ConvergenceDecision::Pending;
                }
                "completed" => {
                    // Require newly scheduled tasks on the target image/digest to be
                    // running so a stale `completed` status from the previous deploy
                    // cannot short-circuit convergence.
                    if running_new >= intended_replicas {
                        return ConvergenceDecision::Converged;
                    }
                    return ConvergenceDecision::Pending;
                }
                _ => {
                    if running_new >= intended_replicas {
                        return ConvergenceDecision::Converged;
                    }
                    return ConvergenceDecision::Pending;
                }
            }
        }

        if running_new >= intended_replicas {
            return ConvergenceDecision::Converged;
        }
        if running_new == 0
            && (failed_new.iter().any(|t| t.status == "rejected") || failed_new.len() >= 2)
        {
            return ConvergenceDecision::Failed {
                reason: "New Swarm task failed to start".to_string(),
                failed_task: latest_failure,
            };
        }
        ConvergenceDecision::Pending
    } else {
        if running_new >= intended_replicas {
            return ConvergenceDecision::Converged;
        }
        if running_new == 0
            && (failed_new.iter().any(|t| t.status == "rejected") || failed_new.len() >= 2)
        {
            return ConvergenceDecision::Failed {
                reason: "Initial Swarm task failed to start".to_string(),
                failed_task: latest_failure,
            };
        }
        ConvergenceDecision::Pending
    }
}

#[cfg(test)]
mod persistent_volume_tests {
    use super::*;

    #[test]
    fn volume_name_is_deterministic_and_docker_safe() {
        let id = Uuid::parse_str("0190a4b2-0000-7000-8000-000000000001").unwrap();
        assert_eq!(
            persistent_volume_name("platform", id, "/var/lib/postgresql/data"),
            "platform-0190a4b2-0000-7000-8000-000000000001-var-lib-postgresql-data"
        );
        assert_eq!(
            persistent_volume_name("platform", id, "/"),
            "platform-0190a4b2-0000-7000-8000-000000000001-data"
        );
    }

    #[test]
    fn volume_unique_dir_name_and_host_path_resolution() {
        let sid = Uuid::parse_str("0190a4b2-0000-7000-8000-000000000001").unwrap();
        let pid = Uuid::parse_str("0190a4b2-0000-7000-8000-000000000002").unwrap();
        let oid = Uuid::parse_str("0190a4b2-0000-7000-8000-000000000003").unwrap();

        // Standard custom-named volume
        assert_eq!(
            volume_unique_dir_name(sid, "mydb-data"),
            "0190a4b2-0000-7000-8000-000000000001-mydb-data"
        );
        let path = resolve_volume_host_path("/data", oid, pid, sid, "mydb-data");
        assert_eq!(
            path.to_str().unwrap(),
            "/data/0190a4b2-0000-7000-8000-000000000003/0190a4b2-0000-7000-8000-000000000002/0190a4b2-0000-7000-8000-000000000001-mydb-data"
        );

        // Auto-generated platform volume name strips duplicate prefix
        let plat_name = format!("platform-{}-var-lib-postgresql-data", sid);
        assert_eq!(
            volume_unique_dir_name(sid, &plat_name),
            "0190a4b2-0000-7000-8000-000000000001-var-lib-postgresql-data"
        );

        // Explicit host bind path is preserved as-is
        let explicit = resolve_volume_host_path("/data", oid, pid, sid, "/var/run/docker.sock");
        assert_eq!(explicit.to_str().unwrap(), "/var/run/docker.sock");
    }

    fn iso_on() -> isolation::IsolationSettings {
        isolation::IsolationSettings {
            tenant_isolation: true,
            label_prefix: "platform".into(),
            shared_network: "platform_proxy".into(),
            traefik_container: "shipyard-traefik".into(),
            backend_container: "shipyard-backend".into(),
            app_node_pool: None,
        }
    }

    #[test]
    fn compose_shared_network_is_pointed_at_org_network() {
        let org = Uuid::now_v7();
        let mut doc: serde_yaml::Value = serde_yaml::from_str(
            "services:\n  web:\n    image: nginx\n    networks: [proxy, default]\nnetworks:\n  proxy:\n    external: true\n    name: platform_proxy\n  platform_proxy:\n    external: true\n",
        )
        .unwrap();
        assert!(isolate_compose_networks(&mut doc, &iso_on(), org).unwrap());
        let org_net = iso_on().org_network(org);
        assert_eq!(doc["networks"]["proxy"]["name"].as_str(), Some(org_net.as_str()));
        assert_eq!(doc["networks"]["platform_proxy"]["name"].as_str(), Some(org_net.as_str()));
    }

    #[test]
    fn compose_other_org_network_and_host_mode_are_rejected() {
        let org = Uuid::now_v7();
        let other = iso_on().org_network(Uuid::now_v7());
        let mut doc: serde_yaml::Value = serde_yaml::from_str(&format!(
            "services:\n  web:\n    image: nginx\nnetworks:\n  x:\n    external: true\n    name: {other}\n"
        ))
        .unwrap();
        assert!(isolate_compose_networks(&mut doc, &iso_on(), org).is_err());

        let mut doc: serde_yaml::Value =
            serde_yaml::from_str("services:\n  web:\n    image: nginx\n    network_mode: host\n").unwrap();
        assert!(isolate_compose_networks(&mut doc, &iso_on(), org).is_err());

        let mut doc: serde_yaml::Value = serde_yaml::from_str(
            "services:\n  web:\n    image: nginx\nnetworks:\n  backend: {}\n",
        )
        .unwrap();
        assert!(!isolate_compose_networks(&mut doc, &iso_on(), org).unwrap());
    }

    #[test]
    fn only_remote_or_own_managed_repos_are_buildable() {
        assert!(is_remote_git_url("https://github.com/a/b.git"));
        assert!(is_remote_git_url("git@github.com:a/b.git"));
        assert!(is_remote_git_url("ssh://git@host/a.git"));
        assert!(!is_remote_git_url("/opt/shipyard/data/sources/x.git"));
        assert!(!is_remote_git_url("file:///etc"));
        assert!(!is_remote_git_url("../other"));
        let id = Uuid::now_v7();
        assert_eq!(managed_source_repo("/d", id), format!("/d/sources/{id}.git"));
    }

    #[test]
    fn node_pin_wins_over_pool() {
        assert_eq!(
            placement_constraints(Some("node.id==n1".into()), Some("node.labels.pool==apps".into())),
            vec!["node.id==n1".to_string()]
        );
        assert_eq!(
            placement_constraints(None, Some("node.labels.pool==apps".into())),
            vec!["node.labels.pool==apps".to_string()]
        );
        assert!(placement_constraints(None, None).is_empty());
    }

    #[test]
    fn mount_targets_compare_without_trailing_slash() {
        assert_eq!(normalize_mount_target("/data/"), "/data");
        assert_eq!(normalize_mount_target("/"), "/");
    }

    #[test]
    fn attach_compose_project_network_injects_into_implicit_and_explicit_services() {
        let mut doc: serde_yaml::Value = serde_yaml::from_str(
            "services:\n  web:\n    image: nginx\n  api:\n    image: node\n    networks:\n      - backend\n  db:\n    image: postgres\n    networks:\n      custom:\n        aliases: [db]\n  ignored:\n    image: agent\n    network_mode: host\n",
        )
        .unwrap();

        let changed = attach_compose_project_network(&mut doc, "platform-proj-test123");
        assert!(changed);

        // web had no networks: -> gets ["default", "shipyard_project"]
        let web_nets: Vec<String> = doc["services"]["web"]["networks"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(web_nets, vec!["default", "shipyard_project"]);

        // api had sequence networks: -> retains "backend" and adds "shipyard_project"
        let api_nets: Vec<String> = doc["services"]["api"]["networks"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(api_nets, vec!["backend", "shipyard_project"]);

        // db had map networks: -> adds "shipyard_project"
        assert!(doc["services"]["db"]["networks"].as_mapping().unwrap().contains_key(&serde_yaml::Value::String("shipyard_project".into())));

        // ignored had network_mode: -> completely untouched
        assert!(doc["services"]["ignored"].get("networks").is_none());

        // Top-level networks has shipyard_project pointing to external project network
        assert_eq!(
            doc["networks"]["shipyard_project"]["external"].as_bool(),
            Some(true)
        );
        assert_eq!(
            doc["networks"]["shipyard_project"]["name"].as_str(),
            Some("platform-proj-test123")
        );

        // Calling it again should be idempotent and return false
        assert!(!attach_compose_project_network(&mut doc, "platform-proj-test123"));
    }

    #[test]
    fn detect_dockerfile_port_works() {
        let df1 = "FROM node:20-alpine\nWORKDIR /app\nEXPOSE 3000\nCMD [\"node\", \"build\"]";
        assert_eq!(detect_dockerfile_port(df1), Some(3000));

        let df2 = "FROM nginx:alpine\nexpose 8080/tcp\n";
        assert_eq!(detect_dockerfile_port(df2), Some(8080));

        let df3 = "FROM alpine\nEXPOSE 80 443\n";
        assert_eq!(detect_dockerfile_port(df3), Some(80));

        let df4 = "FROM python:3.11\nCMD [\"python\", \"app.py\"]";
        assert_eq!(detect_dockerfile_port(df4), None);
    }

    #[test]
    fn test_default_database_volume_paths() {
        assert_eq!(default_database_volume_path("postgres:16"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("postgres:alpine"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("timescale/timescaledb:latest-pg15"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("pgvector/pgvector:pg16"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("ankane/pgvector:latest"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("citusdata/citus:12.1"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("paradedb/paradedb:latest"), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path("mysql:8.0"), Some("/var/lib/mysql"));
        assert_eq!(default_database_volume_path("mariadb:10.5"), Some("/var/lib/mysql"));
        assert_eq!(default_database_volume_path("redis:7-alpine"), Some("/data"));
        assert_eq!(default_database_volume_path("valkey/valkey:8"), Some("/data"));
        assert_eq!(default_database_volume_path("mongo:7"), Some("/data/db"));
        assert_eq!(default_database_volume_path("node:20"), None);
        assert_eq!(default_database_volume_path("nginx:alpine"), None);

        // Test icon fallback
        assert_eq!(default_database_volume_path_with_icon("custom-image:latest", Some("postgresql")), Some("/var/lib/postgresql/data"));
        assert_eq!(default_database_volume_path_with_icon("custom-image:latest", Some("mysql")), Some("/var/lib/mysql"));
        assert_eq!(default_database_volume_path_with_icon("custom-image:latest", Some("redis")), Some("/data"));
        assert_eq!(default_database_volume_path_with_icon("custom-image:latest", Some("mongodb")), Some("/data/db"));
        assert_eq!(default_database_volume_path_with_icon("custom-image:latest", None), None);
    }

    #[test]
    fn test_is_database_service() {
        assert!(is_database_service("database", "custom-db:latest"));
        assert!(is_database_service("docker", "postgres:16"));
        assert!(is_database_service("docker", "mysql:8.0"));
        assert!(is_database_service("docker", "redis:7-alpine"));
        assert!(is_database_service("docker", "mongo:7"));
        assert!(!is_database_service("docker", "node:20-alpine"));
        assert!(!is_database_service("git", "nginx:alpine"));
    }

    #[test]
    fn test_upgrade_dockerfile_node_version() {
        let df_node20 = "FROM node:20-alpine AS build\nWORKDIR /app\nRUN npm run build\nFROM node:20-alpine\nCMD [\"node\", \"build\"]";
        let (upgraded, modified) = upgrade_dockerfile_node_version(df_node20);
        assert!(modified);
        assert_eq!(
            upgraded,
            "FROM node:22-alpine AS build\nWORKDIR /app\nRUN npm run build\nFROM node:22-alpine\nCMD [\"node\", \"build\"]"
        );

        let df_node18_slim = "FROM node:18-slim\nEXPOSE 3000\n";
        let (upgraded, modified) = upgrade_dockerfile_node_version(df_node18_slim);
        assert!(modified);
        assert_eq!(upgraded, "FROM node:22-slim\nEXPOSE 3000\n");

        let df_platform = "FROM --platform=linux/amd64 node:20.11-alpine AS builder\n";
        let (upgraded, modified) = upgrade_dockerfile_node_version(df_platform);
        assert!(modified);
        assert_eq!(upgraded, "FROM --platform=linux/amd64 node:22-alpine AS builder\n");

        let df_already_node22 = "FROM node:22-alpine\nEXPOSE 3000\n";
        let (upgraded, modified) = upgrade_dockerfile_node_version(df_already_node22);
        assert!(!modified);
        assert_eq!(upgraded, df_already_node22);

        let df_python = "FROM python:3.12-slim\n";
        let (upgraded, modified) = upgrade_dockerfile_node_version(df_python);
        assert!(!modified);
        assert_eq!(upgraded, df_python);
    }

    #[test]
    fn split_image_repo_tag_preserves_digests_and_ports() {
        assert_eq!(
            split_image_repo_tag("registry.nomi.build/org/proj/app@sha256:abcdef0123"),
            ("registry.nomi.build/org/proj/app@sha256:abcdef0123", "")
        );
        assert_eq!(
            split_image_repo_tag("localhost:5000/org/app"),
            ("localhost:5000/org/app", "latest")
        );
        assert_eq!(
            split_image_repo_tag("localhost:5000/org/app:v1.2"),
            ("localhost:5000/org/app", "v1.2")
        );
        assert_eq!(split_image_repo_tag("nginx:alpine"), ("nginx", "alpine"));
    }

    #[test]
    fn rewrite_image_registry_host_rewrites_matching_prefix_only() {
        assert_eq!(
            rewrite_image_registry_host(
                "registry.old.com/nomi/app/backend:latest",
                "https://registry.old.com/",
                "registry.new.com"
            ),
            "registry.new.com/nomi/app/backend:latest"
        );
        assert_eq!(
            rewrite_image_registry_host(
                "ghcr.io/org/app:1.0",
                "registry.old.com",
                "registry.new.com"
            ),
            "ghcr.io/org/app:1.0"
        );
    }

    #[test]
    fn parse_non_root_image_user_handles_root_numeric_and_named_users() {
        assert_eq!(parse_non_root_image_user(None), None);
        assert_eq!(parse_non_root_image_user(Some("")), None);
        assert_eq!(parse_non_root_image_user(Some("0")), None);
        assert_eq!(parse_non_root_image_user(Some("0:0")), None);
        assert_eq!(parse_non_root_image_user(Some("root")), None);
        assert_eq!(parse_non_root_image_user(Some("ROOT:root")), None);

        assert_eq!(
            parse_non_root_image_user(Some("1000")),
            Some(ImageRunAs::Numeric { uid: 1000, gid: 1000 })
        );
        assert_eq!(
            parse_non_root_image_user(Some("472:0")),
            Some(ImageRunAs::Numeric { uid: 472, gid: 0 })
        );
        assert_eq!(
            parse_non_root_image_user(Some("emqx")),
            Some(ImageRunAs::Named("emqx".to_string()))
        );
        assert_eq!(
            parse_non_root_image_user(Some("1000:staff")),
            Some(ImageRunAs::Named("1000:staff".to_string()))
        );
    }

    #[test]
    fn parse_id_command_output_extracts_uid_and_gid() {
        assert_eq!(
            parse_id_command_output("uid=1000(emqx) gid=1000(emqx) groups=1000(emqx)\n"),
            Some((1000, 1000))
        );
        assert_eq!(
            parse_id_command_output("uid=472(grafana) gid=0(root)\n"),
            Some((472, 0))
        );
        assert_eq!(parse_id_command_output("unexpected output"), None);
    }

    #[test]
    fn parse_numeric_id_and_restricted_dir_helpers() {
        assert_eq!(parse_numeric_id("1000\n"), Some(1000));
        assert_eq!(parse_numeric_id(" 472 "), Some(472));
        assert_eq!(parse_numeric_id("emqx"), None);

        assert!(is_root_owned_restricted_dir(0, 0o040755));
        assert!(!is_root_owned_restricted_dir(0, 0o040777));
        assert!(!is_root_owned_restricted_dir(1000, 0o040755));
    }

    #[cfg(unix)]
    #[test]
    fn dir_has_root_owned_children_handles_empty_non_root_dir() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("vol");
        std::fs::create_dir_all(&sub).unwrap();
        if std::fs::metadata(&sub).unwrap().uid() != 0 {
            assert!(!dir_has_root_owned_children(&sub));
        }
    }

    #[cfg(unix)]
    #[test]
    fn copy_dir_all_sync_preserves_unix_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let sub = src.join("configs");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("app.config");
        std::fs::write(&file, b"ok").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o750)).unwrap();

        let dst = tmp.path().join("dst");
        copy_dir_all_sync(&src, &dst).unwrap();

        let dst_sub_mode = std::fs::metadata(dst.join("configs")).unwrap().permissions().mode() & 0o777;
        let dst_file_mode = std::fs::metadata(dst.join("configs/app.config"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dst_sub_mode, 0o750);
        assert_eq!(dst_file_mode, 0o640);
    }

    #[test]
    fn apply_compose_resource_limits_sets_cpus_and_mem_limit() {
        let yaml = r#"
services:
  api:
    image: my-api:latest
  worker:
    image: my-worker:latest
    deploy:
      replicas: 1
"#;
        let mut doc: serde_yaml::Value = serde_yaml::from_str(yaml).unwrap();
        let mut limits = HashMap::new();
        limits.insert("api".to_string(), (Some(0.5), Some(512)));
        limits.insert("worker".to_string(), (Some(1.5), Some(1024)));

        assert!(apply_compose_resource_limits(&mut doc, &limits));

        let api = doc["services"]["api"].as_mapping().unwrap();
        assert_eq!(api["cpus"].as_f64(), Some(0.5));
        assert_eq!(api["mem_limit"].as_str(), Some("512m"));

        let worker = doc["services"]["worker"].as_mapping().unwrap();
        assert_eq!(worker["cpus"].as_f64(), Some(1.5));
        assert_eq!(worker["mem_limit"].as_str(), Some("1024m"));
        assert_eq!(worker["deploy"]["resources"]["limits"]["cpus"].as_str(), Some("1.5"));
        assert_eq!(worker["deploy"]["resources"]["limits"]["memory"].as_str(), Some("1024M"));
    }

    fn sample_task(
        id: &str,
        image: &str,
        desired_state: &str,
        status: &str,
        error: Option<&str>,
        exit_code: Option<i64>,
    ) -> TaskInfo {
        TaskInfo {
            id: id.to_string(),
            service_id: "svc-1".to_string(),
            node_id: Some("node-1".to_string()),
            status: status.to_string(),
            desired_state: desired_state.to_string(),
            container_id: Some(format!("cid-{id}")),
            image: image.to_string(),
            created_at: Some("2026-12-20T10:00:00Z".to_string()),
            updated_at: Some("2026-12-20T10:00:05Z".to_string()),
            error: error.map(String::from),
            exit_code,
            slot: Some(1),
            labels: HashMap::new(),
        }
    }

    #[test]
    fn task_matches_target_image_checks_exact_digest_when_pinned() {
        let target = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        assert!(task_matches_target_image(
            "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c",
            target
        ));
        assert!(task_matches_target_image(
            "registry.nomi.build/nomi/backend:latest@sha256:3d5f1ed2955c",
            target
        ));
        // Old digest must NOT match even if repo matches
        assert!(!task_matches_target_image(
            "registry.nomi.build/nomi/backend@sha256:a86a7d9f9b7e",
            target
        ));
        // Tag-only target matches both exact tag and Swarm-resolved tag@digest
        assert!(task_matches_target_image(
            "shipyard/my-svc:abc1234@sha256:9999",
            "shipyard/my-svc:abc1234"
        ));
        assert!(task_matches_target_image(
            "shipyard/my-svc:abc1234",
            "shipyard/my-svc:abc1234"
        ));
    }

    #[test]
    fn evaluate_convergence_rejects_stale_completed_status_from_previous_deploy() {
        let old_img = "registry.nomi.build/nomi/backend@sha256:a86a7d9f9b7e";
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::from(["task-old".to_string()]);
        let tasks = vec![sample_task("task-old", old_img, "running", "running", None, None)];
        let stale_completed = ("completed".to_string(), "update completed".to_string());

        // Must stay Pending — old task is still running, no new task with new digest yet.
        assert_eq!(
            evaluate_convergence(&tasks, &pre, new_img, 1, true, Some(&stale_completed), None, false),
            ConvergenceDecision::Pending
        );
    }

    #[test]
    fn evaluate_convergence_waits_through_updating_then_converges_on_new_digest() {
        let old_img = "registry.nomi.build/nomi/backend@sha256:a86a7d9f9b7e";
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::from(["task-old".to_string()]);
        let tasks = vec![
            sample_task("task-old", old_img, "shutdown", "shutdown", None, Some(0)),
            sample_task("task-new", new_img, "running", "running", None, None),
        ];

        // While Swarm is still in monitor window (`updating`), remain Pending.
        let updating = ("updating".to_string(), "update in progress".to_string());
        assert_eq!(
            evaluate_convergence(&tasks, &pre, new_img, 1, true, Some(&updating), None, true),
            ConvergenceDecision::Pending
        );

        // Once Swarm reports `completed` AND the new task on the new digest is running -> Converged.
        let completed = ("completed".to_string(), "update completed".to_string());
        assert_eq!(
            evaluate_convergence(&tasks, &pre, new_img, 1, true, Some(&completed), None, true),
            ConvergenceDecision::Converged
        );
    }

    #[test]
    fn evaluate_convergence_fails_on_rollback_with_failed_task_info() {
        let old_img = "registry.nomi.build/nomi/backend@sha256:a86a7d9f9b7e";
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::from(["task-old".to_string()]);
        let tasks = vec![
            sample_task("task-old", old_img, "running", "running", None, None),
            sample_task(
                "task-new",
                new_img,
                "shutdown",
                "failed",
                Some("task: non-zero exit (1)"),
                Some(1),
            ),
        ];
        let rolled_back = (
            "rollback_completed".to_string(),
            "rolled back to previous version".to_string(),
        );

        match evaluate_convergence(&tasks, &pre, new_img, 1, true, Some(&rolled_back), None, true) {
            ConvergenceDecision::Failed { reason, failed_task } => {
                assert!(reason.contains("rollback_completed"));
                let ft = failed_task.expect("should attach failed new task");
                assert_eq!(ft.id, "task-new");
                assert_eq!(ft.exit_code, Some(1));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_convergence_ignores_stale_rollback_status_when_new_task_is_ready() {
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::from(["old-failed-task".to_string()]);
        let tasks = vec![sample_task("new-ready-task", new_img, "running", "ready", None, None)];
        let stale_rollback = (
            "rollback_started".to_string(),
            "update rolled back due to failure or early termination of task old-failed-task".to_string(),
        );

        assert_eq!(
            evaluate_convergence(
                &tasks,
                &pre,
                new_img,
                1,
                true,
                Some(&stale_rollback),
                Some(&stale_rollback),
                false
            ),
            ConvergenceDecision::Pending
        );
    }

    #[test]
    fn evaluate_convergence_ignores_stale_rollback_progressing_for_same_old_task() {
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::from(["other-task".to_string()]);
        let tasks = vec![sample_task("new-ready-task", new_img, "running", "ready", None, None)];
        let pre_status = (
            "rollback_started".to_string(),
            "update rolled back due to failure or early termination of task evicted-old-tid".to_string(),
        );
        let cur_status = (
            "rollback_completed".to_string(),
            "update rolled back due to failure or early termination of task evicted-old-tid".to_string(),
        );

        assert_eq!(
            evaluate_convergence(
                &tasks,
                &pre,
                new_img,
                1,
                true,
                Some(&cur_status),
                Some(&pre_status),
                false
            ),
            ConvergenceDecision::Pending
        );
    }

    #[test]
    fn evaluate_convergence_does_not_attach_ready_task_as_failed_task() {
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::from(["task-old".to_string()]);
        let tasks = vec![sample_task("new-ready-task", new_img, "running", "ready", None, None)];
        let rollback = (
            "rollback_started".to_string(),
            "update rolled back due to failure or early termination of task missing-new-tid".to_string(),
        );

        match evaluate_convergence(&tasks, &pre, new_img, 1, true, Some(&rollback), None, true) {
            ConvergenceDecision::Failed { reason, failed_task } => {
                assert!(reason.contains("missing-new-tid"));
                assert!(failed_task.is_none(), "must not misattribute a ready task as failed");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn is_internal_artifact_image_distinguishes_internal_vs_external_registries() {
        assert!(is_internal_artifact_image("", "registry.nomi.build", "nomi/app", "backend"));
        assert!(is_internal_artifact_image(
            "registry.nomi.build/nomi/app/backend:v1.2.3",
            "registry.nomi.build",
            "nomi/app",
            "backend"
        ));
        assert!(is_internal_artifact_image(
            "registry.nomi.build/nomi/app/backend@sha256:abcdef",
            "registry.nomi.build",
            "nomi/app",
            "backend"
        ));
        assert!(!is_internal_artifact_image(
            "ghcr.io/user/backend:v2",
            "registry.nomi.build",
            "nomi/app",
            "backend"
        ));
        assert!(!is_internal_artifact_image(
            "registry.other.com/nomi/app/backend:v2",
            "registry.nomi.build",
            "nomi/app",
            "backend"
        ));
    }

    #[test]
    fn evaluate_convergence_fails_on_initial_create_rejected_task() {
        let new_img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let pre = HashSet::new();
        let tasks = vec![sample_task(
            "task-1",
            new_img,
            "shutdown",
            "rejected",
            Some("No such image"),
            None,
        )];

        match evaluate_convergence(&tasks, &pre, new_img, 1, false, None, None, false) {
            ConvergenceDecision::Failed { failed_task, .. } => {
                assert_eq!(failed_task.unwrap().id, "task-1");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn extract_task_id_from_message_parses_swarm_rollback_message() {
        let msg = "update rolled back due to failure or early termination of task pjt0ypeilh3xk4p0azojvnv39";
        assert_eq!(
            extract_task_id_from_message(msg),
            Some("pjt0ypeilh3xk4p0azojvnv39")
        );
        assert_eq!(extract_task_id_from_message("update completed"), None);
    }

    #[test]
    fn canonical_internal_image_ref_formats_clean_registry_ref() {
        assert_eq!(
            canonical_internal_image_ref(
                "registry.nomi.build/",
                "nomi/nomi-dock-production",
                "builder",
                "33fcc5f"
            ),
            "registry.nomi.build/nomi/nomi-dock-production/builder:33fcc5f"
        );
    }

    #[test]
    fn merge_seen_tasks_retains_evicted_failed_task_and_never_regresses_status() {
        let img = "registry.nomi.build/nomi/backend@sha256:3d5f1ed2955c";
        let mut seen: HashMap<String, TaskInfo> = HashMap::new();

        // Tick 1: task fails with error, exit code, and container_id.
        let failed = TaskInfo {
            container_id: Some("cid-fail".to_string()),
            node_id: Some("node-1".to_string()),
            ..sample_task("task-fail", img, "shutdown", "failed", Some("non-zero exit (1)"), Some(1))
        };
        merge_seen_tasks(&mut seen, &[failed]);

        // Tick 2: failed task is evicted from list_tasks; only a replacement ready task appears.
        let replacement = sample_task("task-next", img, "running", "ready", None, None);
        merge_seen_tasks(&mut seen, &[replacement]);
        assert!(seen.contains_key("task-fail"));
        assert_eq!(seen["task-fail"].status, "failed");
        assert_eq!(seen["task-fail"].error.as_deref(), Some("non-zero exit (1)"));
        assert_eq!(seen["task-fail"].exit_code, Some(1));
        assert_eq!(seen["task-fail"].container_id.as_deref(), Some("cid-fail"));

        // Tick 3: stale non-terminal snapshot for task-fail must not regress status/metadata.
        let stale_ready = sample_task("task-fail", img, "running", "ready", None, None);
        merge_seen_tasks(&mut seen, &[stale_ready]);
        assert_eq!(seen["task-fail"].status, "failed");
        assert_eq!(seen["task-fail"].error.as_deref(), Some("non-zero exit (1)"));
        assert_eq!(seen["task-fail"].exit_code, Some(1));
        assert_eq!(seen["task-fail"].container_id.as_deref(), Some("cid-fail"));
    }

    #[test]
    fn is_retryable_swarm_rejection_matches_rejected_without_nonzero_exit() {
        assert!(is_retryable_swarm_rejection(
            "Docker Swarm rolled back or paused update (state=rollback_started): update rolled back | task status: rejected | node: node-1"
        ));
        assert!(is_retryable_swarm_rejection(
            "Docker Swarm rolled back or paused update | task status: rejected | exit code: 0"
        ));
        assert!(!is_retryable_swarm_rejection(
            "Docker Swarm rolled back or paused update | task status: rejected | exit code: 137"
        ));
        assert!(!is_retryable_swarm_rejection(
            "Docker Swarm rolled back or paused update | task status: failed | exit code: 1"
        ));
    }

    #[test]
    fn is_incomplete_task_treats_running_exit_zero_as_unsettled() {
        let img = "registry.nomi.build/nomi/backend@sha256:547942";
        let running_zero = sample_task("t1", img, "running", "running", None, Some(0));
        assert!(is_incomplete_task(&running_zero));

        let running_err = sample_task("t2", img, "running", "running", Some("oom"), Some(0));
        assert!(!is_incomplete_task(&running_err));

        let running_nonzero = sample_task("t3", img, "running", "running", None, Some(137));
        assert!(!is_incomplete_task(&running_nonzero));

        let failed_zero = sample_task("t4", img, "shutdown", "failed", None, Some(0));
        assert!(!is_incomplete_task(&failed_zero));
    }

    #[test]
    fn convergence_timeout_secs_expands_for_readiness_probe() {
        assert_eq!(convergence_timeout_secs(None), 180);

        let short_hc = HealthcheckSpec {
            path: "/health".to_string(),
            port: 3000,
            interval_secs: 5,
            timeout_secs: 3,
            retries: 6,
            start_period_secs: 15,
        };
        assert_eq!(convergence_timeout_secs(Some(&short_hc)), 180);

        let slow_hc = HealthcheckSpec {
            path: "/ready".to_string(),
            port: 8080,
            interval_secs: 10,
            timeout_secs: 5,
            retries: 10,
            start_period_secs: 60,
        };
        assert_eq!(convergence_timeout_secs(Some(&slow_hc)), 190);
    }

    #[test]
    fn build_internal_registry_auth_matches_only_internal_host_prefix() {
        let auth = build_internal_registry_auth(
            "registry.nomi.build/",
            "super-secret",
            "registry.nomi.build/nomi/app/functions:914b504",
        )
        .expect("should return internal pull-only auth");
        assert_eq!(auth.username, "shipyard-swarm");
        assert_eq!(auth.server_address, "registry.nomi.build");
        assert!(shipyard_registry::auth::verify_internal_swarm_pull_token(
            &auth.password,
            "super-secret"
        ));

        assert!(build_internal_registry_auth(
            "registry.nomi.build",
            "super-secret",
            "ghcr.io/org/app:latest"
        )
        .is_none());
        assert!(build_internal_registry_auth(
            "",
            "super-secret",
            "registry.nomi.build/org/app:latest"
        )
        .is_none());
        assert!(build_internal_registry_auth(
            "registry.nomi.build",
            "",
            "registry.nomi.build/org/app:latest"
        )
        .is_none());
    }
}

