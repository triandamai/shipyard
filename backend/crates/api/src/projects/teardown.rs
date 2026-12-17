//! Removing a project and everything it runs.

use std::time::Duration;

use uuid::Uuid;

use crate::error::ApiAppError;
use crate::AppState;

/// What to remove besides running workloads and DB rows.
#[derive(Debug, Clone, Copy, Default)]
pub struct TeardownOptions {
    /// Remove the project's Docker volumes (all data). Dashboard deletes keep
    /// them so an accidental delete is recoverable; integration terminates
    /// remove them because the integrator asked for everything to go.
    pub remove_volumes: bool,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct TeardownReport {
    pub services: usize,
    pub domains: usize,
    pub volumes: Vec<String>,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct OrgTeardownReport {
    pub integration_apps: usize,
    pub projects: usize,
    pub services: usize,
    pub domains: usize,
    pub edge_function_groups: usize,
    pub edge_functions: usize,
    pub static_projects: usize,
    pub registry_namespaces: usize,
    pub registry_blobs_deleted: u64,
}

pub(crate) async fn cleanup_edge_groups_and_functions(
    state: &AppState,
    org_id: Uuid,
    group_ids: &[Uuid],
    fn_ids: &[Uuid],
) {
    if !fn_ids.is_empty() {
        let _ = sqlx::query("DELETE FROM edge_functions WHERE id = ANY($1)")
            .bind(fn_ids)
            .execute(&state.db)
            .await;
    }
    if !group_ids.is_empty() {
        let _ = sqlx::query("DELETE FROM edge_function_groups WHERE id = ANY($1)")
            .bind(group_ids)
            .execute(&state.db)
            .await;
    }

    if let Some(conf_dir) = state.config.traefik.dynamic_config_dir.as_deref() {
        for gid in group_ids {
            let fname = format!("efg-{}.yml", &gid.to_string()[..8]);
            let _ = tokio::fs::remove_file(std::path::Path::new(conf_dir).join(fname)).await;
        }
    }

    for fn_id in fn_ids {
        let edge_dir = format!("{}/edge/{fn_id}", state.config.data_dir);
        let _ = tokio::fs::remove_dir_all(&edge_dir).await;
    }

    if !group_ids.is_empty() || !fn_ids.is_empty() {
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM edge_functions WHERE org_id = $1")
                .bind(org_id)
                .fetch_one(&state.db)
                .await
                .unwrap_or(0);
        if remaining == 0 {
            let runtime_name = format!("shipyard-edge-{}", &org_id.to_string()[..8]);
            if let Err(e) = state.docker.remove_service(&runtime_name).await {
                tracing::debug!(%org_id, "remove edge runtime service {runtime_name}: {e}");
            }
        }
    }
}

pub(crate) async fn cleanup_registry_namespaces(state: &AppState, ns_ids: &[Uuid]) -> u64 {
    if ns_ids.is_empty() {
        return 0;
    }

    if let Err(e) = sqlx::query("DELETE FROM service_artifact_sources WHERE namespace_id = ANY($1)")
        .bind(ns_ids)
        .execute(&state.db)
        .await
    {
        tracing::warn!(?ns_ids, "cleanup_registry_namespaces: delete service_artifact_sources failed: {e}");
    }

    let digests: Vec<String> = sqlx::query_scalar(
        "DELETE FROM artifacts WHERE namespace_id = ANY($1) RETURNING manifest_digest",
    )
    .bind(ns_ids)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    if let Err(e) = sqlx::query("DELETE FROM registry_namespaces WHERE id = ANY($1)")
        .bind(ns_ids)
        .execute(&state.db)
        .await
    {
        tracing::warn!(?ns_ids, "cleanup_registry_namespaces: delete registry_namespaces failed: {e}");
    }

    if digests.is_empty() {
        return 0;
    }

    shipyard_registry::gc::gc_manifests_and_blobs(
        &state.db,
        state.registry_storage.as_ref(),
        &digests,
    )
    .await
    .map(|r| r.blobs_deleted as u64)
    .unwrap_or(0)
}

/// Stop every service, remove routes, DNS records and on-disk files, delete
/// the project rows (cascading to services, domains, envs, deployments), and
/// optionally remove volumes in the background once their containers are gone.
pub async fn teardown_project(
    state: &AppState,
    project_id: Uuid,
    opts: TeardownOptions,
) -> Result<TeardownReport, ApiAppError> {
    let mut report = TeardownReport::default();

    // Project info: org_id and directory_path for cleaning up on-disk files
    let project_meta: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "SELECT org_id, directory_path FROM projects WHERE id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(super::db_error)?;

    // Root services only: compose stacks remove their own children.
    let services: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT id, slug, type::text, COALESCE(directory_path, '')
         FROM services WHERE project_id = $1 AND service_parent_id IS NULL",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(super::db_error)?;

    // Collect volumes before the rows cascade away. Names are scoped to this
    // project's services, so another tenant's volume can't be listed here.
    let volumes: Vec<String> = sqlx::query_scalar(
        "SELECT v.name FROM volumes v
         LEFT JOIN services s ON s.id = v.service_id
         WHERE (v.project_id = $1 OR s.project_id = $1) AND v.driver = 'local'",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(super::db_error)?;

    // Project networks (Docker ids), removed once their services are gone.
    let mut networks: Vec<String> = sqlx::query_scalar(
        "SELECT docker_network_id FROM networks WHERE project_id = $1 AND docker_network_id IS NOT NULL",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(super::db_error)?;
    // The auto-created project network every service joins (see engine).
    networks.push(shipyard_docker::isolation::project_network_name(
        &state.config.docker.label_prefix,
        project_id,
    ));

    // DNS records we created for this project's domains.
    let dns: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT d.service_id, d.cloudflare_zone_id, d.cloudflare_record_id
         FROM domains d JOIN services s ON s.id = d.service_id
         WHERE s.project_id = $1 AND d.cloudflare_zone_id IS NOT NULL AND d.cloudflare_record_id IS NOT NULL",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await
    .map_err(super::db_error)?;

    for (service_id, slug, svc_type, dir) in &services {
        if let Err(e) = crate::services::teardown_service_runtime(
            state,
            project_id,
            *service_id,
            svc_type,
            slug,
            dir,
        )
        .await
        {
            tracing::warn!(%project_id, %service_id, "service teardown: {}", e.0);
        }
        if let Some(dir) = state.config.traefik.dynamic_config_dir.as_deref() {
            let _ =
                tokio::fs::remove_file(std::path::Path::new(dir).join(format!("{slug}.yml"))).await;
        }
        // Source repos written by integration publish.
        let _ = tokio::fs::remove_dir_all(format!(
            "{}/sources/{service_id}.git",
            state.config.data_dir
        ))
        .await;
    }
    report.services = services.len();

    for (service_id, zone_id, record_id) in &dns {
        crate::resources::try_delete_cloudflare_record(&state.db, *service_id, zone_id, record_id)
            .await;
    }
    report.domains = dns.len();

    // The dormant file is keyed by project id, not service slug: drop it so a
    // deleted environment doesn't keep serving the sleeping page.
    if let Some(dir) = state.config.traefik.dynamic_config_dir.as_deref() {
        if let Err(e) = shipyard_engine::dormancy::remove_dormant_file(dir, project_id).await {
            tracing::warn!(%project_id, "removing dormant file: {e}");
        }
    }

    if let Some((org_id, _)) = &project_meta {
        let proj_edge_groups: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM edge_function_groups WHERE project_id = $1")
                .bind(project_id)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
        if !proj_edge_groups.is_empty() {
            let proj_edge_fns: Vec<Uuid> =
                sqlx::query_scalar("SELECT id FROM edge_functions WHERE group_id = ANY($1)")
                    .bind(&proj_edge_groups)
                    .fetch_all(&state.db)
                    .await
                    .unwrap_or_default();
            cleanup_edge_groups_and_functions(state, *org_id, &proj_edge_groups, &proj_edge_fns)
                .await;
        }
    }
    let proj_ns_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM registry_namespaces WHERE project_id = $1")
            .bind(project_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let _ = cleanup_registry_namespaces(state, &proj_ns_ids).await;

    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(super::db_error)?;

    // Remove all on-disk directories for the project
    if let Some((org_id, dir_path)) = project_meta {
        // 1. Remove project's registered directory_path (e.g. <data_dir>/<org_id>/<project_id>)
        if let Some(dir) = dir_path.filter(|d| !d.is_empty()) {
            match tokio::fs::remove_dir_all(&dir).await {
                Ok(()) => tracing::info!(%project_id, "Removed project dir: {dir}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(%project_id, "Could not remove project dir: {e}"),
            }
        }
        // 2. Standard location <data_dir>/<org_id>/<project_id>
        let std_dir = format!("{}/{}/{}", state.config.data_dir, org_id, project_id);
        let _ = tokio::fs::remove_dir_all(&std_dir).await;

        // 3. Legacy location <data_dir>/<project_id>
        let legacy_dir = format!("{}/{}", state.config.data_dir, project_id);
        let _ = tokio::fs::remove_dir_all(&legacy_dir).await;
    }

    let volumes = if opts.remove_volumes { volumes } else { vec![] };
    report.volumes = volumes.clone();
    if !volumes.is_empty() || !networks.is_empty() {
        let docker = std::sync::Arc::clone(&state.docker);
        tokio::spawn(remove_when_free(docker, volumes, networks));
    }

    Ok(report)
}

/// Tear down an entire organization and all related resources: integration apps
/// (with dev databases), projects, services/workloads, volumes, networks,
/// edge functions, static deployment projects, registry namespaces/blobs,
/// on-disk data directory, and cascading DB rows.
pub async fn teardown_organization(
    state: &AppState,
    org_id: Uuid,
) -> Result<OrgTeardownReport, ApiAppError> {
    let org_meta: Option<(String, String)> =
        sqlx::query_as("SELECT name, slug FROM organizations WHERE id = $1")
            .bind(org_id)
            .fetch_optional(&state.db)
            .await
            .map_err(super::db_error)?;
    let Some((org_name, org_slug)) = org_meta else {
        return Err(ApiAppError(shipyard_common::error::AppError::NotFound(
            "Organization not found".to_string(),
        )));
    };

    let mut report = OrgTeardownReport::default();

    // 1. Terminate integration apps (also drops dev databases and scoped projects)
    let int_apps: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, app_key FROM integration_apps WHERE org_id = $1")
            .bind(org_id)
            .fetch_all(&state.db)
            .await
            .map_err(super::db_error)?;
    for (app_id, app_key) in &int_apps {
        let app_ref = crate::integration::AppRef {
            org_id,
            app_id: *app_id,
            app_key: app_key.clone(),
        };
        match crate::integration::apps::terminate_app(state, &app_ref).await {
            Ok(_) => report.integration_apps += 1,
            Err(e) => {
                tracing::warn!(%org_id, app_id = %app_id, "terminate_app during org deletion: {}", e.0);
            }
        }
    }

    // 2. Tear down all remaining projects in the organization
    let project_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1")
        .bind(org_id)
        .fetch_all(&state.db)
        .await
        .map_err(super::db_error)?;
    for pid in project_ids {
        match teardown_project(state, pid, TeardownOptions { remove_volumes: true }).await {
            Ok(p_rep) => {
                report.projects += 1;
                report.services += p_rep.services;
                report.domains += p_rep.domains;
            }
            Err(e) => {
                tracing::warn!(%org_id, project_id = %pid, "teardown_project during org deletion: {}", e.0);
            }
        }
    }

    // 3. Clean up remaining org-scoped edge function groups and functions
    let group_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM edge_function_groups WHERE org_id = $1")
            .bind(org_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    let fn_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM edge_functions WHERE org_id = $1")
            .bind(org_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    report.edge_function_groups = group_ids.len();
    report.edge_functions = fn_ids.len();
    cleanup_edge_groups_and_functions(state, org_id, &group_ids, &fn_ids).await;

    // 4. Remove standalone static deployment project files and Traefik configs
    let static_project_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM static_projects WHERE org_id = $1")
            .bind(org_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    for sp_id in &static_project_ids {
        let sp_dir = format!("{}/static_deployments/{sp_id}", state.config.data_dir);
        let _ = tokio::fs::remove_dir_all(&sp_dir).await;
        if let Some(conf_dir) = state.config.traefik.dynamic_config_dir.as_deref() {
            let fname = format!("static-project-{sp_id}.yml");
            let _ = tokio::fs::remove_file(std::path::Path::new(conf_dir).join(fname)).await;
        }
    }
    report.static_projects = static_project_ids.len();

    // 5. Remove registry namespaces and GC unreferenced manifests/blobs
    let ns_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM registry_namespaces WHERE org_id = $1")
            .bind(org_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    report.registry_namespaces = ns_ids.len();
    report.registry_blobs_deleted = cleanup_registry_namespaces(state, &ns_ids).await;

    // 6. Clear stale sandbox preview DNS owner config if pointing at this org
    let _ = sqlx::query(
        "DELETE FROM system_config
         WHERE key = 'sandbox_preview_cloudflare_org_id' AND value #>> '{}' = $1",
    )
    .bind(org_id.to_string())
    .execute(&state.db)
    .await;

    // 7. Emit event before deleting the org row
    shipyard_db::events::emit(
        &state.db,
        shipyard_db::events::Scope::org(org_id),
        "org.deleted",
        serde_json::json!({
            "name": org_name,
            "slug": org_slug,
            "projects_removed": report.projects,
            "integration_apps_removed": report.integration_apps,
        }),
    )
    .await;

    // 8. Delete the organization row (cascades members, permissions, quotas, etc.)
    let res = sqlx::query("DELETE FROM organizations WHERE id = $1")
        .bind(org_id)
        .execute(&state.db)
        .await
        .map_err(super::db_error)?;
    if res.rows_affected() == 0 {
        return Err(ApiAppError(shipyard_common::error::AppError::NotFound(
            "Organization not found".to_string(),
        )));
    }

    // 9. Remove <data_dir>/<org_id>
    let org_dir = format!("{}/{}", state.config.data_dir, org_id);
    match tokio::fs::remove_dir_all(&org_dir).await {
        Ok(()) => tracing::info!(%org_id, "Removed organization directory: {org_dir}"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(%org_id, "Could not remove organization directory: {e}"),
    }

    // 10. Remove org edge network once services settle
    let net = shipyard_docker::isolation::org_edge_network_name(
        &state.config.docker.label_prefix,
        org_id,
    );
    let docker = std::sync::Arc::clone(&state.docker);
    tokio::spawn(remove_when_free(docker, vec![], vec![net]));

    Ok(report)
}

/// Swarm stops tasks asynchronously, so volumes and networks stay "in use"
/// for a while after their services are removed. Retry for about two minutes.
async fn remove_when_free(
    docker: std::sync::Arc<dyn shipyard_docker::engine::DockerEngine>,
    mut volumes: Vec<String>,
    mut networks: Vec<String>,
) {
    let gone = |e: &shipyard_common::error::AppError| {
        let m = e.to_string();
        m.contains("404") || m.contains("no such") || m.contains("not found")
    };
    for attempt in 0..12 {
        tokio::time::sleep(Duration::from_secs(if attempt == 0 { 3 } else { 10 })).await;
        let mut busy_volumes = Vec::new();
        for name in volumes {
            match docker.remove_volume(&name).await {
                Ok(()) => tracing::info!("removed volume {name}"),
                Err(e) if gone(&e) => {}
                Err(e) => {
                    tracing::debug!("volume {name} not removable yet: {e}");
                    busy_volumes.push(name);
                }
            }
        }
        let mut busy_networks = Vec::new();
        for id in networks {
            match docker.remove_network(&id).await {
                Ok(()) => tracing::info!("removed network {id}"),
                Err(e) if gone(&e) => {}
                Err(e) => {
                    tracing::debug!("network {id} not removable yet: {e}");
                    busy_networks.push(id);
                }
            }
        }
        if busy_volumes.is_empty() && busy_networks.is_empty() {
            return;
        }
        volumes = busy_volumes;
        networks = busy_networks;
    }
    tracing::warn!(
        "gave up removing resources still in use: volumes [{}] networks [{}]",
        volumes.join(", "),
        networks.join(", ")
    );
}
