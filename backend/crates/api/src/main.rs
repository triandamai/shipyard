#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::sync::Arc;
use std::time::Duration;
use dashmap::DashMap;

use axum::{
    extract::State,
    http::{HeaderValue, StatusCode},
    middleware as axum_middleware,
    routing::get,
    routing::post,
    Form,
    Router,
    Json,
};
use tower_http::cors::{AllowOrigin, CorsLayer, Any};
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use shipyard_common::config::AppConfig;
use shipyard_common::types::ApiResponse;
use shipyard_docker::BollardDockerEngine;
use shipyard_docker::engine::DockerEngine;

use tokio::sync::Notify;

use shipyard_registry::{
    router::registry_router,
    storage::{local::LocalStorage, StorageBackend},
};

// Not every module below is referenced by name in this file directly — several
// are only reached indirectly (e.g. via `routes::api_router()` aggregating them).
#[allow(unused_imports)]
use shipyard_api::{
    admin, alerts, auth, cache, compose, email, error, routes, setup, orgs, projects, services,
    resources, containers, deployments, topology, logs, middleware, templates, webhooks, settings,
    shorthand, dbclient, static_site, git_providers, billing, nodes, plans, provisioning, compute,
    edge_functions, artifactory, artifact_source, sandbox_runtime, dormancy, integration, mcp, static_deployments,
    node_metrics, AppState, OAuthStates
};

fn main() {
    if std::env::args().nth(1).as_deref() == Some("metrics-agent") {
        tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "shipyard=info".into()))
            .with(tracing_subscriber::fmt::layer())
            .init();

        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .expect("failed to install rustls crypto provider");

        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_stack_size(512 * 1024)
            .enable_all()
            .build()
            .expect("tokio runtime")
            .block_on(node_metrics::run_metrics_agent());
        return;
    }

    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_stack_size(512 * 1024) // 512 KB — async tasks don't deep-recurse
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(async_main());
}

async fn async_main() {
    // Initialize tracing
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "shipyard=debug,tower_http=debug".into()))
        .with(tracing_subscriber::fmt::layer())
        .init();

    tracing::info!("Starting Shipyard PaaS Platform");

    // Install a process-wide rustls crypto provider before any TLS client or
    // server is constructed (reqwest's rustls-tls and the node-mTLS stack
    // both need one; without an explicit choice, mixing crates that default
    // to different providers — aws-lc-rs vs ring — panics at first use).
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("failed to install rustls crypto provider");

    // Load configuration
    let mut config = AppConfig::load().unwrap_or_else(|e| {
        tracing::warn!("Failed to load config, using defaults: {e}");
        AppConfig::default()
    });
    config.apply_docker_secrets();
    shipyard_docker::isolation::init(shipyard_docker::isolation::IsolationSettings::from_config(&config));

    // Before anything can deploy: the engine clears dormancy through this.
    shipyard_engine::dormancy::set_dynamic_config_dir(config.traefik.dynamic_config_dir.clone());

    // ── Security sanity checks ────────────────────────────────────────────────
    // Refuse to boot with default secrets so a misconfigured prod deploy is
    // immediately visible rather than silently exploitable.
    if config.auth.jwt_secret == "change-me-in-production" {
        tracing::error!(
            "FATAL: auth.jwt_secret is set to the default value 'change-me-in-production'. \
             Set SHIPYARD__AUTH__JWT_SECRET (or /run/secrets/shipyard_jwt_secret) to a \
             strong random value before running in production."
        );
        std::process::exit(1);
    }
    let zero_key = "0".repeat(64);
    if config.auth.secret_key == zero_key {
        tracing::error!(
            "FATAL: auth.secret_key is set to the default all-zero value. \
             Set SHIPYARD__AUTH__SECRET_KEY (or /run/secrets/shipyard_secret_key) to a \
             64-character hex string before running in production."
        );
        std::process::exit(1);
    }

    // Warn (don't exit) about wide-open CORS so dev still works out of the box.
    if config.server.cors_allowed_origins.iter().any(|o| o == "*") {
        tracing::warn!(
            "CORS is configured to allow all origins ('*'). \
             Set server.cors_allowed_origins in production."
        );
    }

    if config.redis.url.is_none() {
        tracing::warn!(
            "Redis is not configured. Refresh token revocation (logout) will not work — \
             stolen tokens remain valid until they expire. \
             Set redis.url for production use."
        );
    }

    // Ensure the data directory exists (used for git clones and compose files)
    if let Err(e) = tokio::fs::create_dir_all(&config.data_dir).await {
        tracing::error!("Failed to create data_dir '{}': {e}", config.data_dir);
        std::process::exit(1);
    }
    tracing::info!("Data directory: {}", config.data_dir);
    // Refresh the branded error pages nginx-static serves (404, 502-504, ...).
    shipyard_engine::error_pages::write_all(&format!("{}/static", config.data_dir)).await;

    // Write Traefik dynamic config (shipyard.yml) on every startup so Traefik
    // always has the global routes and middleware definitions, even after a volume wipe.
    if let Some(ref dir) = config.traefik.dynamic_config_dir {
        let effective_app_url = if config.app_url == "http://localhost:5173" {
            std::env::var("DOMAIN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(|dom| {
                    let proto = std::env::var("PROTOCOL")
                        .ok()
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| "https".to_string());
                    format!("{proto}://{dom}")
                })
                .unwrap_or_else(|| config.app_url.clone())
        } else {
            config.app_url.clone()
        };

        // Derive the API domain from config or fall back to "api-<domain>".
        let raw_domain = effective_app_url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap_or(&effective_app_url)
            .split(':')
            .next()
            .unwrap_or(&effective_app_url);
        let default_api_domain = format!("api-{raw_domain}");
        let api_domain = config.api_domain.as_deref().unwrap_or(&default_api_domain);

        write_shipyard_traefik_config(
            &effective_app_url,
            api_domain,
            &config.registry.hostname,
            dir,
            &config.traefik.entrypoint_http,
            &config.traefik.entrypoint_https,
            &config.traefik.cert_resolver,
        )
        .await;
    }

    // Connect to database
    let pool = shipyard_db::init_pool(&config.database.url, config.database.max_connections)
        .await
        .unwrap_or_else(|e| {
            tracing::error!("Failed to connect to database: {e}");
            std::process::exit(1);
        });

    // Run migrations
    shipyard_db::run_migrations(&pool)
        .await
        .unwrap_or_else(|e| {
            tracing::error!("Failed to run migrations: {e}");
            std::process::exit(1);
        });

    // Mark any deployment still in 'running' state after a restart as failed.
    // These are left over from a previous process that crashed or was killed
    // before it could persist the final status.
    match sqlx::query(
        "UPDATE deployments \
         SET status = 'failed'::deployment_status, finished_at = NOW() \
         WHERE status = 'running'::deployment_status AND finished_at IS NULL",
    )
    .execute(&pool)
    .await
    {
        Ok(r) if r.rows_affected() > 0 => tracing::warn!(
            count = r.rows_affected(),
            "Marked stuck 'running' deployments as failed on startup"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!("Failed to clean up stuck deployments: {e}"),
    }

    // Connect to Docker
    let (docker_engine, watcher_docker) = {
        let engine = match config.docker.socket_path.as_deref() {
            Some(path) => BollardDockerEngine::with_socket(path),
            None => BollardDockerEngine::new(),
        }
        .unwrap_or_else(|e| {
            tracing::error!("Failed to connect to Docker: {e}");
            std::process::exit(1);
        });

        if let Err(e) = engine.ping().await {
            tracing::warn!("Docker daemon not reachable at startup: {e}");
        }

        // Observability collector: follow container logs into log_entries and
        // keep daily partitions / retention current.
        shipyard_collector::runtime::spawn(
            engine.client().clone(),
            pool.clone(),
            config.docker.label_prefix.clone(),
        )
        .await;

        let watcher_docker = engine.client().clone();
        (Arc::new(engine) as Arc<dyn DockerEngine>, watcher_docker)
    };

    // Connect to MQTT broker
    let (mqtt_publisher, _mqtt_sub, mqtt_eventloop) = shipyard_mqtt::create_mqtt_client(
        &config.mqtt.host,
        config.mqtt.port,
        &config.mqtt.client_id,
        config.mqtt.username.as_deref(),
        config.mqtt.password.as_deref(),
    )
    .unwrap_or_else(|e| {
        tracing::error!("Failed to create MQTT client: {e}");
        std::process::exit(1);
    });

    // Spawn the MQTT event loop driver
    shipyard_mqtt::spawn_event_loop(mqtt_eventloop);

    let mqtt_publisher = Arc::new(mqtt_publisher);

    // Build the Docker Event Worker once — both the event loop and Swarm sync loop
    // share this instance so they share the same bollard connection pool.
    let event_worker = match shipyard_docker_worker::DockerEventWorker::new(
        Arc::clone(&docker_engine),
        pool.clone(),
        Arc::clone(&mqtt_publisher),
        config.docker.label_prefix.clone(),
    ) {
        Ok(w) => w
            .with_data_dir(config.data_dir.clone())
            .with_dynamic_dir(config.traefik.dynamic_config_dir.clone()),
        Err(e) => {
            tracing::error!("Failed to create Docker event worker: {e}");
            std::process::exit(1);
        }
    };

    // Spawn Docker Event Worker (with exponential backoff restart loop)
    {
        let worker = event_worker.clone();
        let history_docker = Arc::clone(&docker_engine);
        tokio::spawn(async move {
            match history_docker.ensure_swarm_task_history_limit(3).await {
                Ok(true) => tracing::info!("Raised Swarm TaskHistoryRetentionLimit to 3 for rollback diagnostics"),
                Ok(false) => {}
                Err(e) => tracing::debug!("Could not check/update Swarm TaskHistoryRetentionLimit: {e}"),
            }

            // Reconcile DB state with Docker on startup
            if let Err(e) = worker.reconcile_on_startup().await {
                tracing::warn!("Startup reconciliation failed: {e}");
            }

            // Event loop with exponential backoff restart
            let mut backoff = Duration::from_secs(1);
            loop {
                if let Err(e) = worker.run().await {
                    tracing::error!("Docker event worker crashed: {e}. Restarting in {}s...", backoff.as_secs());
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                } else {
                    backoff = Duration::from_secs(1);
                }
            }
        });
    }

    // Automatically ensure all database services have persistent volumes secured on startup.
    // This retroactively attaches named volumes to existing databases so data survives VPS reboots.
    {
        let engine = shipyard_engine::DeploymentEngine::new(
            Arc::clone(&docker_engine),
            pool.clone(),
            Arc::clone(&mqtt_publisher),
            config.docker.label_prefix.clone(),
            config.traefik.network.clone(),
            config.auth.secret_key.clone(),
            config.docker.port_proxy,
            config.data_dir.clone(),
            config.static_server.retention_versions,
        );
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            match engine.secure_all_database_services().await {
                Ok(count) => {
                    if count > 0 {
                        tracing::info!("Startup: secured persistent storage for {count} database service(s)");
                    }
                }
                Err(e) => {
                    tracing::warn!("Startup: failed to secure database storage: {e}");
                }
            }
        });
    }


    // Spawn edge function invocation log retention — purge logs older than 7 days, runs daily.
    {
        let cleanup_db = pool.clone();
        tokio::spawn(async move {
            loop {
                match sqlx::query(
                    "DELETE FROM edge_function_invocation_logs WHERE logged_at < NOW() - INTERVAL '7 days'",
                )
                .execute(&cleanup_db)
                .await
                {
                    Ok(r) => tracing::info!(
                        "edge_fn_logs cleanup: {} rows deleted",
                        r.rows_affected()
                    ),
                    Err(e) => tracing::warn!("edge_fn_logs cleanup failed: {e}"),
                }
                tokio::time::sleep(Duration::from_secs(86400)).await;
            }
        });
    }

    // Spawn docker_events retention task — purge events older than 7 days, runs daily.
    {
        let cleanup_db = pool.clone();
        tokio::spawn(async move {
            loop {
                match sqlx::query(
                    "DELETE FROM docker_events WHERE received_at < NOW() - INTERVAL '7 days'",
                )
                .execute(&cleanup_db)
                .await
                {
                    Ok(r) => tracing::info!(
                        "docker_events cleanup: {} rows deleted",
                        r.rows_affected()
                    ),
                    Err(e) => tracing::warn!("docker_events cleanup failed: {e}"),
                }
                tokio::time::sleep(Duration::from_secs(86400)).await;
            }
        });
    }

    // Connect to Redis (optional — disabled when url is not configured)
    let redis_conn = if let Some(ref url) = config.redis.url {
        match redis::Client::open(url.as_str()) {
            Ok(client) => match redis::aio::ConnectionManager::new(client).await {
                Ok(mgr) => {
                    tracing::info!("Redis connected at {url}");
                    Some(mgr)
                }
                Err(e) => {
                    tracing::warn!("Redis connection manager failed, caching disabled: {e}");
                    None
                }
            },
            Err(e) => {
                tracing::warn!("Invalid Redis URL, caching disabled: {e}");
                None
            }
        }
    } else {
        None
    };

    let addr = format!("{}:{}", config.server.host, config.server.port);
    let tls_enabled = config.tls.enabled;
    let tls_cert = config.tls.cert_path.clone();

    // ── CORS ──────────────────────────────────────────────────────────────────
    let mcp_exposed_headers = [
        axum::http::header::HeaderName::from_static("mcp-session-id"),
        axum::http::header::HeaderName::from_static("mcp-protocol-version"),
    ];
    let cors = {
        let origins = &config.server.cors_allowed_origins;
        if origins.iter().any(|o| o == "*") {
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any)
                .expose_headers(mcp_exposed_headers.clone())
        } else {
            let parsed: Vec<HeaderValue> = origins
                .iter()
                .filter_map(|o| o.parse::<HeaderValue>().ok())
                .collect();
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(parsed))
                .allow_methods(Any)
                .allow_headers(Any)
                .expose_headers(mcp_exposed_headers)
        }
    };

    // ── Registry storage ──────────────────────────────────────────────────────
    let registry_path = format!("{}/registry", config.data_dir);
    if let Err(e) = tokio::fs::create_dir_all(&registry_path).await {
        tracing::error!("Failed to create registry data dir '{registry_path}': {e}");
        std::process::exit(1);
    }

    let registry_storage: Arc<dyn StorageBackend> = {
        use shipyard_registry::storage::s3::S3Storage;
        if config.registry.storage == "s3" {
            let endpoint   = config.registry.s3_endpoint.as_deref().unwrap_or_default();
            let bucket     = config.registry.s3_bucket.as_deref().unwrap_or("shipyard-registry");
            let access_key = config.registry.s3_access_key.as_deref().unwrap_or_default();
            let secret_key = config.registry.s3_secret_key.as_deref().unwrap_or_default();
            let region     = config.registry.s3_region.as_deref().unwrap_or("us-east-1");
            let path_style = config.registry.s3_path_style;
            match S3Storage::new(endpoint, bucket, access_key, secret_key, region, path_style).await {
                Ok(s3) => {
                    tracing::info!("Registry storage: S3/MinIO at {endpoint} bucket={bucket}");
                    Arc::new(s3) as Arc<dyn StorageBackend>
                }
                Err(e) => {
                    tracing::error!("Failed to init S3 registry storage: {e}. Falling back to local disk.");
                    Arc::new(LocalStorage::new(&registry_path)) as Arc<dyn StorageBackend>
                }
            }
        } else {
            tracing::info!("Registry storage: local disk at {registry_path}");
            Arc::new(LocalStorage::new(&registry_path)) as Arc<dyn StorageBackend>
        }
    };

    let auth_limiter = middleware::rate_limit::make_auth_rate_limiter();

    let swarm_sync_trigger = Arc::new(Notify::new());
    let deployment_queue_trigger = Arc::new(Notify::new());

    let maintenance_initial = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT value FROM system_config WHERE key = 'maintenance_mode'",
    )
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten()
    .and_then(|v| {
        v.as_bool()
            .or_else(|| v.get("enabled").and_then(|b| b.as_bool()))
    })
    .unwrap_or(false);
    if maintenance_initial {
        tracing::warn!("Shipyard starting in MAINTENANCE_MODE (from system_config)");
    }

    // Start unified Shipyard Event Watcher (platform lifecycle, deployments, Docker events, spikes).
    let watcher_mqtt = Arc::clone(&mqtt_publisher);
    let watcher = Arc::new(
        shipyard_watcher::WatcherBuilder::new()
            .with_source(shipyard_watcher::PlatformEventsSource::new(pool.clone()))
            .with_source(shipyard_watcher::DockerEventsSource::new(
                watcher_docker,
                config.docker.label_prefix.clone(),
            ))
            .with_handler(shipyard_watcher::TracingHandler::new())
            .with_handler(shipyard_watcher::FnHandler::new(
                "mqtt_bridge",
                shipyard_watcher::EventFilter::all(),
                move |ev| {
                    let mqtt = Arc::clone(&watcher_mqtt);
                    let payload = shipyard_common::types::MqttPayload::new(&ev.event_type)
                        .with_meta(serde_json::to_value(ev).unwrap_or_default());
                    async move {
                        let _ = mqtt.publish_status("platform/watcher/events", &payload).await;
                        Ok(())
                    }
                },
            ))
            .build(),
    );
    watcher.start().await;

    let state = AppState {
        config: Arc::new(config),
        db: pool,
        docker: docker_engine,
        mqtt: mqtt_publisher,
        oauth_states: Arc::new(DashMap::new()),
        redis: redis_conn,
        http_client: reqwest::Client::new(),
        auth_limiter,
        swarm_sync_trigger: Arc::clone(&swarm_sync_trigger),
        deployment_queue_trigger: Arc::clone(&deployment_queue_trigger),
        registry_storage,
        node_metrics: node_metrics::new_store(),
        maintenance_mode: Arc::new(std::sync::atomic::AtomicBool::new(maintenance_initial)),
        watcher,
    };

    // ── Swarm node metrics agent reconciliation ───────────────────────────────
    // Automatically ensures the global `shipyard-node-metrics` Swarm service is
    // running on every Swarm node (manager + workers) so live host metrics are
    // collected cluster-wide without manual worker setup.
    {
        let nm_docker = Arc::clone(&state.docker);
        let nm_config = Arc::clone(&state.config);
        tokio::spawn(async move {
            // Brief delay so the HTTP listener is ready before agents post their first snapshot.
            tokio::time::sleep(Duration::from_secs(3)).await;
            loop {
                match node_metrics::reconcile_global_metrics_service(&nm_docker, &nm_config, false).await {
                    Ok(true) => tracing::info!("Reconciled global Swarm service '{}'", node_metrics::METRICS_AGENT_SERVICE_NAME),
                    Ok(false) => {}
                    Err(e) => tracing::debug!(error = %e, "Node metrics global service reconciliation skipped/failed"),
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }

    // Move slug-named route files (which two projects could share) to per-service
    // names and rebuild every route from the database.
    {
        let repair_db = state.db.clone();
        let repair_config = Arc::clone(&state.config);
        tokio::spawn(async move {
            resources::route_repair::repair_route_files(&repair_db, &repair_config).await;
        });
    }

    // ── Deployment scheduler ──────────────────────────────────────────────────
    // Wakes when a deployment is queued, with a 5 s poll as a recovery fallback.
    // It respects max_parallel_deployments when positive and drains up to the
    // batch limit when that setting is disabled.
    {
        let sched_db      = state.db.clone();
        let sched_docker  = Arc::clone(&state.docker);
        let sched_mqtt    = Arc::clone(&state.mqtt);
        let sched_config  = Arc::clone(&state.config);
        let sched_storage = Arc::clone(&state.registry_storage);
        let sched_maint   = Arc::clone(&state.maintenance_mode);
        let sched_trigger = Arc::clone(&state.deployment_queue_trigger);

        tokio::spawn(async move {
            loop {
                if sched_maint.load(std::sync::atomic::Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
                // Read current max_parallel setting first — when 0 (disabled) we
                // skip all scheduling work and back off to 60 s to avoid pointless
                // DB churn (was: 1 query every 5 s even when the feature is off).
                let max_parallel: i64 = match sqlx::query_as::<_, (String,)>(
                    "SELECT value::text FROM system_config WHERE key = 'max_parallel_deployments'",
                )
                .fetch_optional(&sched_db)
                .await
                {
                    Ok(Some((v,))) => v.trim_matches('"').parse::<i64>().unwrap_or(0),
                    _ => 0,
                };

                let slots: usize = if max_parallel > 0 {
                    let running: i64 = match sqlx::query_as::<_, (i64,)>(
                        "SELECT COUNT(*) FROM deployments WHERE status = 'running'::deployment_status",
                    )
                    .fetch_one(&sched_db)
                    .await
                    {
                        Ok((n,)) => n,
                        Err(e) => { tracing::warn!("scheduler: running count query failed: {e}"); 0 }
                    };
                    (max_parallel - running).max(0) as usize
                } else {
                    // Always drain webhook / registry-push queued rows even when
                    // max_parallel_deployments is disabled (<= 0).
                    10
                };

                if slots > 0 {
                    let queued = match sqlx::query_as::<_, (uuid::Uuid, uuid::Uuid, String, String)>(
                        "WITH queued AS (
                             SELECT id
                             FROM deployments
                             WHERE status = 'queued'::deployment_status
                             ORDER BY created_at ASC
                             LIMIT $1
                             FOR UPDATE SKIP LOCKED
                         )
                         UPDATE deployments d
                         SET status = 'running'::deployment_status
                         FROM queued
                         WHERE d.id = queued.id
                         RETURNING d.id, d.service_id, d.triggered_by, d.source_ref",
                    )
                    .bind(slots as i64)
                    .fetch_all(&sched_db)
                    .await
                    {
                        Ok(rows) => rows,
                        Err(e) => { tracing::warn!("scheduler: queued fetch failed: {e}"); vec![] }
                    };

                    for (dep_id, svc_id, triggered_by, source_ref) in queued {
                        let engine = shipyard_engine::DeploymentEngine::new(
                            Arc::clone(&sched_docker),
                            sched_db.clone(),
                            Arc::clone(&sched_mqtt),
                            sched_config.docker.label_prefix.clone(),
                            sched_config.traefik.network.clone(),
                            sched_config.auth.secret_key.clone(),
                            sched_config.docker.port_proxy,
                            sched_config.data_dir.clone(),
                            sched_config.static_server.retention_versions,
                        ).with_registry(shipyard_registry::push::ArtifactPusher::new(
                            sched_db.clone(),
                            Arc::clone(&sched_storage),
                        ))
                        .with_registry_hostname(sched_config.registry.hostname.clone());
                        let completion_trigger = Arc::clone(&sched_trigger);
                        tokio::spawn(async move {
                            if let Err(e) = engine.deploy_queued(dep_id, svc_id, &triggered_by, &source_ref).await {
                                tracing::error!(deployment_id = %dep_id, "scheduled deployment failed: {e}");
                            }
                            completion_trigger.notify_one();
                        });
                    }
                }

                tokio::select! {
                    _ = sched_trigger.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
            }
        });
    }

    // Spawn periodic Swarm task sync — keeps container records fresh for all nodes.
    // The event worker only sees events from the local Docker socket, so containers on
    // worker nodes never get events. This loop fills the gap:
    //   • runs once immediately on startup
    //   • wakes immediately when `swarm_sync_trigger` is notified (e.g. after a deploy)
    //   • falls back to a 10 s poll so orphan detection still happens on its own
    {
        let sync_worker = event_worker.clone(); // shared bollard pool — no extra connection
        let sync_notify = Arc::clone(&state.swarm_sync_trigger);

        tokio::spawn(async move {
            loop {
                if let Err(e) = sync_worker.sync_swarm_tasks().await {
                    tracing::warn!("sync_swarm_tasks failed: {e}");
                }
                // Wait for a deploy signal OR 10 s, whichever comes first.
                tokio::select! {
                    _ = sync_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                }
            }
        });
    }

    // Spawn periodic orphan directory scanner & scheduled docker image pruner —
    // walks data_dir and /shipyard to detect orphaned resources, and runs daily
    // unused Docker image pruning.
    {
        let orphan_worker = event_worker.clone();
        let orphan_data_dir = state.config.data_dir.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            loop {
                if let Err(e) = orphan_worker.scan_orphans(&orphan_data_dir).await {
                    tracing::warn!("Periodic orphan directory scan failed: {e}");
                }
                if let Err(e) = orphan_worker.prune_unused_docker_images_if_due().await {
                    tracing::warn!("Periodic Docker image prune check failed: {e}");
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
    }

    // Spawn provisioning worker — monitors compute_nodes for timed-out or advancing states.
    {
        let provision_db = state.db.clone();
        let provision_client = state.http_client.clone();
        let hetzner_key = state.config.hetzner_api_key.clone();
        let do_key = state.config.do_api_key.clone();
        let provision_mqtt = Arc::clone(&state.mqtt);
        let label_prefix = state.config.docker.label_prefix.clone();
        let worker = provisioning::ProvisioningWorker::new(
            provision_db,
            provision_client,
            hetzner_key,
            do_key,
            provision_mqtt,
            label_prefix,
            state.config.default_cloud_provider.clone(),
            state.config.hetzner_server_type.clone(),
            state.config.hetzner_region.clone(),
            state.config.do_size.clone(),
            state.config.do_region.clone(),
            state.config.node_agent_image.clone(),
            &state.config.node_mtls,
        );

        match worker {
            Ok(worker) => {
                let worker = Arc::new(worker);
                let worker_clone = Arc::clone(&worker);
                tokio::spawn(async move { worker_clone.run().await });

                // Reconciliation loop: every 5 min, detect paid orgs with no live node.
                tokio::spawn(async move { worker.run_reconciliation().await });
            }
            Err(e) => {
                tracing::error!("failed to start provisioning worker: {e}");
            }
        }
    }

    // Edge runtime worker: ensures Deno containers exist per org with active functions.
    if state.config.edge_functions.enabled {
        let edge_state = Arc::new(state.clone());
        tokio::spawn(async move {
            edge_functions::runtime_worker::run(edge_state).await;
        });
    }

    // Sandbox idle reaper: stops sandboxes past their idle timeout (backstop for
    // missed explicit-stop / tab-close signals).
    if state.config.sandbox.enabled {
        let sandbox_state = Arc::new(state.clone());
        tokio::spawn(async move {
            sandbox_runtime::reaper::run(sandbox_state).await;
        });
    }

    // App dormancy sweeper: selects free-tier environments idle past their limit.
    {
        let dormancy_state = Arc::new(state.clone());
        tokio::spawn(async move {
            dormancy::sweeper::run(dormancy_state).await;
        });
    }

    // Outbound webhooks for platform events.
    {
        let webhook_state = Arc::new(state.clone());
        tokio::spawn(async move {
            integration::webhooks::run_dispatcher(webhook_state).await;
        });
    }

    // Metrics background collector (container resource samples, error rate alerts, 7-day retention).
    {
        let metrics_state = state.clone();
        tokio::spawn(async move {
            integration::metrics::run_metrics_collector(metrics_state).await;
        });
    }

    // Build the API sub-router with the initialization & maintenance gate middlewares.
    let api = routes::api_router()
        .layer(axum_middleware::from_fn_with_state(
            state.clone(),
            middleware::maintenance::maintenance_gate_middleware,
        ))
        .layer(axum_middleware::from_fn_with_state(
            state.clone(),
            setup::require_initialized_middleware,
        ));

    // Build the Open API sub-router (separate state, separate auth model).
    let openapi_state = shipyard_openapi::OpenApiState {
        db:     state.db.clone(),
        config: Arc::clone(&state.config),
        docker: Arc::clone(&state.docker),
        mqtt:   Arc::clone(&state.mqtt),
    };
    let openapi = shipyard_openapi::routes().with_state(openapi_state);

    // Spawn a background task to periodically clean up static site access logs older than 7 days
    {
        let cleaner_config = Arc::clone(&state.config);
        tokio::spawn(async move {
            loop {
                let logs_dir = format!("{}/static/logs", cleaner_config.data_dir);
                tracing::info!("log_cleaner: scanning {logs_dir} for logs older than 7 days...");

                if let Ok(mut entries) = tokio::fs::read_dir(&logs_dir).await {
                    while let Ok(Some(log_entry)) = entries.next_entry().await {
                        if log_entry.file_type().await.map(|t| t.is_file()).unwrap_or(false) {
                            let name = log_entry.file_name().to_string_lossy().into_owned();
                            if name.starts_with("access-") && name.ends_with(".log") {
                                let name_without_ext = name.trim_end_matches(".log");
                                if name_without_ext.len() >= 10 {
                                    let date_str = &name_without_ext[name_without_ext.len() - 10..];
                                    if let Ok(date) = chrono::NaiveDate::parse_from_str(date_str, "%Y-%m-%d") {
                                        let today = chrono::Utc::now().date_naive();
                                        let days_old = (today - date).num_days();
                                        if days_old > 7 {
                                            if let Err(e) = tokio::fs::remove_file(log_entry.path()).await {
                                                tracing::warn!("log_cleaner: failed to delete old log file {:?}: {}", log_entry.path(), e);
                                            } else {
                                                tracing::info!("log_cleaner: deleted old log file {:?}", log_entry.path());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Run once every 24 hours
                tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
            }
        });
    }

    // Per-IP rate limiter shared via Extension
    let rate_limiter = middleware::rate_limit::make_rate_limiter();

    // Spawn a background task to periodically clean up expired rate limiter entries to prevent memory leak
    {
        let main_limiter = Arc::clone(&rate_limiter);
        let auth_limiter = Arc::clone(&state.auth_limiter);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                main_limiter.retain_recent();
                auth_limiter.retain_recent();
                main_limiter.shrink_to_fit();
                auth_limiter.shrink_to_fit();
            }
        });
    }

    // Build the full application router
    let app = Router::new()
        .route("/health", get(health_check))
        // Branded error pages for Traefik's errors middleware; independent of nginx-static.
        .route("/_errors/:file", get(error_page))
        // The page Traefik shows in front of a dormant environment (any method:
        // the dormant route rewrites every request's path to /_dormant).
        .route("/_dormant", axum::routing::any(dormant_page))
        .route("/metrics", get(metrics))
        // Internal MQTT auth callback — called by rmqtt-auth-http, not by clients.
        // Lives outside /api so it bypasses the init gate and rate limiter.
        .route("/internal/mqtt/auth", post(mqtt_auth))
        // Internal Swarm node metrics ingestion — called by `shipyard metrics-agent` global tasks.
        .route("/internal/node-metrics", post(node_metrics::ingest_node_metrics))
        .nest("/api", api)
        // Edge function invocations — public, no auth, routed to per-org runtime.
        // Must be outside /api so it's not behind the init gate.
        .nest("/fn", edge_functions::invoke_routes())
        // Cold-preview auto-start — public, no auth, must be outside /api so
        // an anonymous preview visitor isn't blocked by the init gate.
        .nest("/apps", sandbox_runtime::routes::public_routes())
        // Static artifact previews and aliases — public, zero Docker overhead
        .merge(static_deployments::serving_routes())
        // OCI artifact registry — nested at /registry so Traefik can route
        // registry-domain.com/* → backend:3001/registry/* with addPrefix middleware.
        // RegistryState is extracted from AppState via FromRef.
        .nest("/registry", registry_router::<AppState>())
        // Platform integrations (ship_int_ keys) — shares AppState with the dashboard API.
        .nest(
            "/openapi/v1/integration",
            integration::routes().layer(axum_middleware::from_fn_with_state(
                state.clone(),
                middleware::maintenance::maintenance_gate_middleware,
            )),
        )
        .nest(
            "/integration",
            integration::routes().layer(axum_middleware::from_fn_with_state(
                state.clone(),
                middleware::maintenance::maintenance_gate_middleware,
            )),
        )
        .nest(
            "/integrations",
            integration::routes().layer(axum_middleware::from_fn_with_state(
                state.clone(),
                middleware::maintenance::maintenance_gate_middleware,
            )),
        )
        // Merge at root for direct calls like /orgs/:org/apps/...
        .merge(
            integration::routes().layer(axum_middleware::from_fn_with_state(
                state.clone(),
                middleware::maintenance::maintenance_gate_middleware,
            )),
        )
        // Model Context Protocol (MCP) Streamable HTTP server for agents & Nomi
        .nest("/mcp", mcp::routes())
        .nest("/api/mcp", mcp::routes())
        .nest("/openapi/v1/mcp", mcp::routes())
        // Public Open API — mounted separately so it can use its own state/auth.
        .nest_service("/openapi/v1", openapi)
        .layer(axum_middleware::from_fn(middleware::rate_limit::rate_limit))
        .layer(axum::Extension(rate_limiter))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    if tls_enabled {
        tracing::warn!(
            "TLS is configured (cert={tls_cert}) but direct TLS is not supported yet. \
             Use a reverse proxy (Traefik, Nginx) for TLS termination."
        );
    }

    tracing::info!("Listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("Failed to bind listener");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .expect("Server error");
}

/// Health check endpoint — returns JSON with component statuses.
async fn health_check(State(state): State<AppState>) -> Json<ApiResponse<serde_json::Value>> {
    let db_ok = sqlx::query("SELECT 1")
        .execute(&state.db)
        .await
        .is_ok();

    let docker_ok = state.docker.ping().await.is_ok();

    let status = if db_ok && docker_ok { "ok" } else { "degraded" };

    Json(ApiResponse::ok(serde_json::json!({
        "status": status,
        "version": env!("CARGO_PKG_VERSION"),
        "components": {
            "database": if db_ok { "ok" } else { "error" },
            "docker":   if docker_ok { "ok" } else { "error" },
        }
    })))
}

/// Prometheus text format metrics endpoint.
async fn metrics(State(state): State<AppState>) -> String {
    let svc_count: i64 = sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM services")
        .fetch_one(&state.db)
        .await
        .map(|(n,)| n)
        .unwrap_or(0);

    let running_count: i64 = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM services WHERE status = 'running'",
    )
    .fetch_one(&state.db)
    .await
    .map(|(n,)| n)
    .unwrap_or(0);

    let deploy_total: i64 = sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM deployments")
        .fetch_one(&state.db)
        .await
        .map(|(n,)| n)
        .unwrap_or(0);

    let deploy_success: i64 = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM deployments WHERE status::text = 'success'",
    )
    .fetch_one(&state.db)
    .await
    .map(|(n,)| n)
    .unwrap_or(0);

    let deploy_failed: i64 = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM deployments WHERE status::text = 'failed'",
    )
    .fetch_one(&state.db)
    .await
    .map(|(n,)| n)
    .unwrap_or(0);

    let deploy_running: i64 = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM deployments WHERE status::text = 'running'",
    )
    .fetch_one(&state.db)
    .await
    .map(|(n,)| n)
    .unwrap_or(0);

    let container_running: i64 = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM containers WHERE status::text = 'running'",
    )
    .fetch_one(&state.db)
    .await
    .map(|(n,)| n)
    .unwrap_or(0);

    format!(
        "# HELP shipyard_services_total Total number of services\n\
         # TYPE shipyard_services_total gauge\n\
         shipyard_services_total {svc_count}\n\
         # HELP shipyard_services_running Number of running services\n\
         # TYPE shipyard_services_running gauge\n\
         shipyard_services_running {running_count}\n\
         # HELP shipyard_deployments_total Total deployments by status\n\
         # TYPE shipyard_deployments_total gauge\n\
         shipyard_deployments_total{{status=\"success\"}} {deploy_success}\n\
         shipyard_deployments_total{{status=\"failed\"}} {deploy_failed}\n\
         shipyard_deployments_total{{status=\"running\"}} {deploy_running}\n\
         shipyard_deployments_total{{status=\"all\"}} {deploy_total}\n\
         # HELP shipyard_containers_running Number of running containers\n\
         # TYPE shipyard_containers_running gauge\n\
         shipyard_containers_running {container_running}\n"
    )
}

// ─── MQTT internal auth callback ─────────────────────────────────────────────

#[derive(serde::Deserialize)]
struct MqttAuthForm {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

/// Called by rmqtt-auth-http for every MQTT CONNECT attempt.
///
/// Two credential types are accepted:
/// - Backend service: username = configured `SHIPYARD__MQTT__USERNAME`,
///   password = `SHIPYARD__MQTT__PASSWORD`.
/// - Browser clients: username = any `shipyard-web-*` client ID,
///   password = a valid (non-expired) JWT access token.
async fn mqtt_auth(
    State(state): State<AppState>,
    Form(body): Form<MqttAuthForm>,
) -> StatusCode {
    let cfg_user = state.config.mqtt.username.as_deref().unwrap_or("shipyard-api");
    let cfg_pass = state.config.mqtt.password.as_deref().unwrap_or("");

    // Backend MQTT client
    if body.username == cfg_user {
        return if !cfg_pass.is_empty() && body.password == cfg_pass {
            StatusCode::OK
        } else {
            tracing::warn!("MQTT auth: invalid password for backend client '{}'", body.username);
            StatusCode::UNAUTHORIZED
        };
    }

    // Browser / frontend clients use their JWT as the password
    if body.username.starts_with("shipyard-web") {
        return match auth::decode_token(&body.password, &state.config.auth.jwt_secret) {
            Ok(_) => StatusCode::OK,
            Err(_) => {
                tracing::warn!("MQTT auth: invalid JWT for frontend client '{}'", body.username);
                StatusCode::UNAUTHORIZED
            }
        };
    }

    tracing::warn!("MQTT auth: unknown username '{}'", body.username);
    StatusCode::UNAUTHORIZED
}

// ─── Traefik startup config ───────────────────────────────────────────────────

/// Writes `shipyard.yml` to the Traefik dynamic config directory on every startup.
///
/// install.sh also writes this file on first install, but if the volume is wiped
/// or the container is recreated, the file disappears and all Traefik routes break.
/// Writing it here makes startup self-healing — Traefik hot-reloads it immediately.
async fn write_shipyard_traefik_config(
    app_url: &str,
    api_domain: &str,
    registry_hostname: &str,
    dynamic_config_dir: &str,
    entrypoint_http: &str,
    entrypoint_https: &str,
    cert_resolver: &str,
) {
    // Extract bare hostname from app_url ("https://ship.example.com:8080/path" → "ship.example.com")
    let domain = app_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or(app_url)
        .split(':')
        .next()
        .unwrap_or(app_url);

    let is_https = app_url.starts_with("https://");
    let router_ep = if is_https { entrypoint_https } else { entrypoint_http };
    let router_tls = if is_https {
        format!("\n      tls:\n        certResolver: {cert_resolver}")
    } else {
        String::new()
    };
    let static_entrypoints = if is_https { entrypoint_https } else { entrypoint_http };
    let static_tls = if is_https { "      tls: {}" } else { "" };
    let anyhost_routers = render_anyhost_integration_routers(is_https, entrypoint_http, entrypoint_https);

    let content = format!(
        r#"http:
  routers:
    shipyard-frontend:
      rule: "Host(`{domain}`)"
      entryPoints: [{router_ep}]
      service: shipyard-frontend{router_tls}

    shipyard-exec-ws:
      rule: "Host(`{domain}`) && PathRegexp(`^/api/projects/[^/]+/services/[^/]+/exec$`)"
      priority: 100
      entryPoints: [{router_ep}]
      service: shipyard-backend{router_tls}

    shipyard-api:
      rule: "Host(`{api_domain}`)"
      entryPoints: [{router_ep}]
      service: shipyard-backend{router_tls}

    shipyard-registry:
      rule: "Host(`{registry_hostname}`)"
      entryPoints: [{router_ep}]
      service: shipyard-backend
      middlewares:
        - shipyard-registry-prefix{router_tls}

    shipyard-fn-invoke:
      rule: "Host(`{domain}`) && PathPrefix(`/fn/`)"
      entryPoints: [{router_ep}]
      service: shipyard-backend{router_tls}

    shipyard-openapi:
      rule: "Host(`{domain}`) && (PathPrefix(`/mcp`) || PathPrefix(`/openapi`) || PathPrefix(`/integration`) || PathPrefix(`/integrations`) || (PathPrefix(`/orgs`) && PathRegexp(`/orgs/[^/]+/apps`)) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_int_`))"
      priority: 90
      entryPoints: [{router_ep}]
      service: shipyard-backend{router_tls}

    shipyard-mqtt:
      rule: "Host(`{domain}`) && PathPrefix(`/mqtt`)"
      entryPoints: [{router_ep}]
      service: shipyard-mqtt
      middlewares:
        - shipyard-mqtt-strip{router_tls}

{anyhost_routers}    static-sites:
      rule: "HostRegexp(`.+`)"
      priority: 1
      entryPoints: [{static_entrypoints}]
      service: nginx-static
      middlewares:
        - shipyard-error-pages
{static_tls}

  services:
    shipyard-frontend:
      loadBalancer:
        servers:
          - url: "http://shipyard-frontend:3000"

    shipyard-backend:
      loadBalancer:
        servers:
          - url: "http://shipyard-backend:3001"

    shipyard-mqtt:
      loadBalancer:
        servers:
          - url: "http://shipyard-mqtt:8083"

    nginx-static:
      loadBalancer:
        servers:
          - url: "http://shipyard-nginx-static:80"

    # Serves the branded error pages even when nginx-static is down.
    shipyard-error-backend:
      loadBalancer:
        servers:
          - url: "http://shipyard-backend:3001"

  middlewares:
    shipyard-registry-prefix:
      addPrefix:
        prefix: "/registry"

    shipyard-mqtt-strip:
      stripPrefix:
        prefixes:
          - "/mqtt"

    shipyard-error-pages:
      errors:
        status:
          - "502-504"
        service: shipyard-error-backend
        query: "/_errors/{{status}}.html"
"#
    );

    if let Err(e) = tokio::fs::create_dir_all(dynamic_config_dir).await {
        tracing::warn!("Could not create traefik dynamic config dir '{dynamic_config_dir}': {e}");
        return;
    }
    let dest = format!("{dynamic_config_dir}/shipyard.yml");
    // Only write if the file is absent — install.sh writes the authoritative version
    // with the real domain. Overwriting it would replace the domain with whatever
    // app_url is set to (which may be localhost in container-internal configs).
    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        // If shipyard.yml already exists, ensure shipyard-error-pages does not intercept 404s
        // (while never leaving `errors.status:` empty, which causes Traefik v3 to reject the file).
        if let Ok(existing) = tokio::fs::read_to_string(&dest).await {
            let updated = repair_existing_traefik_config(&existing, entrypoint_http, entrypoint_https);
            if updated != existing {
                if let Err(e) = tokio::fs::write(&dest, updated).await {
                    tracing::warn!("Could not update traefik dynamic config '{dest}': {e}");
                } else {
                    tracing::info!("Repaired Traefik dynamic config in: {dest}");
                }
            }
        }
        tracing::info!("Traefik dynamic config already exists, skipping write: {dest}");
        return;
    }
    match tokio::fs::write(&dest, content).await {
        Ok(_) => tracing::info!("Traefik dynamic config written (bootstrap): {dest}"),
        Err(e) => tracing::warn!("Could not write traefik config '{dest}': {e}"),
    }
}

const ANYHOST_INTEGRATION_RULE: &str =
    r#"PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"#;

fn render_anyhost_integration_routers(
    is_https: bool,
    entrypoint_http: &str,
    entrypoint_https: &str,
) -> String {
    if is_https {
        format!(
            "    shipyard-integration-anyhost:\n      rule: \"{ANYHOST_INTEGRATION_RULE}\"\n      priority: 5\n      entryPoints: [{entrypoint_https}]\n      service: shipyard-backend\n      tls: {{}}\n\n    shipyard-integration-anyhost-http:\n      rule: \"{ANYHOST_INTEGRATION_RULE}\"\n      priority: 5\n      entryPoints: [{entrypoint_http}]\n      service: shipyard-backend\n\n"
        )
    } else {
        format!(
            "    shipyard-integration-anyhost:\n      rule: \"{ANYHOST_INTEGRATION_RULE}\"\n      priority: 5\n      entryPoints: [{entrypoint_http}]\n      service: shipyard-backend\n\n"
        )
    }
}

fn repair_existing_traefik_config(
    existing: &str,
    entrypoint_http: &str,
    entrypoint_https: &str,
) -> String {
    let mut updated = repair_existing_traefik_error_pages(existing);

    if !updated.contains("shipyard-error-backend:") && updated.contains("nginx-static:") {
        if let Some(mw_idx) = updated.find("\n  middlewares:\n") {
            let backend_svc = "\n    shipyard-error-backend:\n      loadBalancer:\n        servers:\n          - url: \"http://shipyard-backend:3001\"\n";
            updated.insert_str(mw_idx, backend_svc);
        }
    }

    if updated.contains("shipyard-error-backend:") && updated.contains("      errors:\n") {
        if let Some(err_idx) = updated.find("      errors:\n") {
            let prefix = &updated[..err_idx];
            let suffix = &updated[err_idx..];
            if suffix.contains("\n        service: nginx-static") {
                let fixed_suffix = suffix.replacen(
                    "\n        service: nginx-static",
                    "\n        service: shipyard-error-backend",
                    1,
                );
                updated = format!("{prefix}{fixed_suffix}");
            }
        }
    }

    if !updated.contains("shipyard-integration-anyhost:") && updated.contains("\n    static-sites:\n") {
        let is_https = updated.contains("certResolver:") || updated.contains(entrypoint_https);
        let routers = render_anyhost_integration_routers(is_https, entrypoint_http, entrypoint_https);
        updated = updated.replacen(
            "\n    static-sites:\n",
            &format!("\n{routers}    static-sites:\n"),
            1,
        );
    }

    updated
}

fn repair_existing_traefik_error_pages(existing: &str) -> String {
    existing
        .replace("          - \"404\"\n", "")
        .replace("          - '404'\n", "")
        .replace("          - 404\n", "")
        .replace(
            "        status:\n        service:",
            "        status:\n          - \"502-504\"\n        service:",
        )
        .replace(
            "        status: \n        service:",
            "        status:\n          - \"502-504\"\n        service:",
        )
}

#[cfg(test)]
mod traefik_repair_tests {
    use super::{repair_existing_traefik_config, repair_existing_traefik_error_pages};

    #[test]
    fn repairs_sole_404_or_empty_status_list() {
        let with_404_only = "      errors:\n        status:\n          - \"404\"\n        service: nginx-static\n";
        assert_eq!(
            repair_existing_traefik_error_pages(with_404_only),
            "      errors:\n        status:\n          - \"502-504\"\n        service: nginx-static\n"
        );

        let already_empty = "      errors:\n        status:\n        service: nginx-static\n";
        assert_eq!(
            repair_existing_traefik_error_pages(already_empty),
            "      errors:\n        status:\n          - \"502-504\"\n        service: nginx-static\n"
        );

        let with_502_and_404 = "      errors:\n        status:\n          - \"404\"\n          - \"502-504\"\n        service: shipyard-error-backend\n";
        assert_eq!(
            repair_existing_traefik_error_pages(with_502_and_404),
            "      errors:\n        status:\n          - \"502-504\"\n        service: shipyard-error-backend\n"
        );
    }

    #[test]
    fn repairs_legacy_shipyard_yml_with_anyhost_integration_and_error_backend() {
        let legacy = r#"http:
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

    shipyard-registry:
      rule: "Host(`registry.nomi.build`)"
      entryPoints: [websecure]
      service: shipyard-backend
      middlewares:
        - shipyard-registry-prefix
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

    shipyard-backend:
      loadBalancer:
        servers:
          - url: "http://shipyard-backend:3001"

    nginx-static:
      loadBalancer:
        servers:
          - url: "http://shipyard-nginx-static:80"

  middlewares:
    shipyard-registry-prefix:
      addPrefix:
        prefix: "/registry"

    shipyard-error-pages:
      errors:
        status:
        service: nginx-static
        query: "/_errors/{status}.html"
"#;

        let repaired_once = repair_existing_traefik_config(legacy, "web", "websecure");
        assert!(repaired_once.contains("shipyard-integration-anyhost:"));
        assert!(repaired_once.contains("shipyard-integration-anyhost-http:"));
        assert!(repaired_once.contains("shipyard-error-backend:"));
        assert!(repaired_once.contains("        status:\n          - \"502-504\"\n        service: shipyard-error-backend"));
        assert!(repaired_once.find("shipyard-integration-anyhost:").unwrap() < repaired_once.find("    static-sites:").unwrap());

        let repaired_twice = repair_existing_traefik_config(&repaired_once, "web", "websecure");
        assert_eq!(repaired_twice, repaired_once);
    }
}

/// GET /_dormant: the "This app is sleeping" page, as a 503 so crawlers don't
/// index it. No Retry-After: the app only wakes when its owner wakes it.
async fn dormant_page() -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
        shipyard_engine::error_pages::render_dormant(),
    )
        .into_response()
}

/// GET /_errors/<status>.html: the branded error page for `status`. Traefik's
/// errors middleware fetches this and replaces the failed response's body,
/// keeping the original status code, so it works even when nginx-static is down.
async fn error_page(axum::extract::Path(file): axum::extract::Path<String>) -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    let status = file.strip_suffix(".html").and_then(|s| s.parse::<u16>().ok());
    match status.filter(|s| shipyard_engine::error_pages::STATUSES.contains(s)) {
        Some(s) => (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
            shipyard_engine::error_pages::render(s),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
