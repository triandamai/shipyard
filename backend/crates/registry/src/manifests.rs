use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use serde_json::Value;

use crate::{
    blobs::compute_digest,
    error::{RegistryError, Result},
    kinds,
    RegistryState,
};

// ── PUT /v2/<namespace>/<repo>/manifests/<ref> ───────────────────────────────

pub async fn put_manifest(
    State(state): State<RegistryState>,
    Path((org, project, repo, reference)): Path<(String, String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let namespace = format!("{}/{}", org, project);
    let content_type = headers
        .get("Content-Type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/vnd.oci.image.manifest.v1+json")
        .to_string();

    let digest = compute_digest(&body);
    let size = body.len() as i64;
    let content = String::from_utf8(body.to_vec())
        .map_err(|e| RegistryError::Internal(e.to_string()))?;

    // Upsert the raw manifest.
    sqlx::query(
        "INSERT INTO registry_manifests (digest, media_type, content, size_bytes)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (digest) DO UPDATE
             SET media_type = EXCLUDED.media_type,
                 content    = EXCLUDED.content",
    )
    .bind(&digest)
    .bind(&content_type)
    .bind(&content)
    .bind(size)
    .execute(&state.db)
    .await?;

    let manifest_value: Value = serde_json::from_str(&content)
        .map_err(|e| RegistryError::Internal(e.to_string()))?;

    let (kind, metadata) = kinds::extract_kind_metadata(&manifest_value);
    let is_digest_ref = reference.starts_with("sha256:");

    // Validate/resolve namespace on every manifest push (tagged or digest-addressed).
    let ns_id = resolve_or_create_namespace(&state, &org, &project, &namespace).await?;

    if !is_digest_ref {
        // Sum layer + config sizes from the manifest (or child manifests for an OCI index)
        // so artifacts.size_bytes reflects actual content rather than manifest JSON length.
        let content_size = compute_manifest_content_size(&state.db, &manifest_value, size).await?;
        let tag = reference.clone();

        sqlx::query(
            "INSERT INTO artifacts
                 (kind, namespace_id, repo, tag, manifest_digest, size_bytes, metadata, pushed_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, NOW())
             ON CONFLICT (namespace_id, repo, tag, kind) DO UPDATE
                 SET manifest_digest = EXCLUDED.manifest_digest,
                     size_bytes      = EXCLUDED.size_bytes,
                     metadata        = EXCLUDED.metadata,
                     pushed_at       = EXCLUDED.pushed_at",
        )
        .bind(&kind)
        .bind(ns_id)
        .bind(&repo)
        .bind(&tag)
        .bind(&digest)
        .bind(content_size)
        .bind(&metadata)
        .execute(&state.db)
        .await?;

        // Also update the `latest` tag for non-latest tagged pushes.
        if tag != "latest" {
            sqlx::query(
                "INSERT INTO artifacts
                     (kind, namespace_id, repo, tag, manifest_digest, size_bytes, metadata, pushed_at)
                 VALUES ($1, $2, $3, 'latest', $4, $5, $6, NOW())
                 ON CONFLICT (namespace_id, repo, tag, kind) DO UPDATE
                     SET manifest_digest = EXCLUDED.manifest_digest,
                         size_bytes      = EXCLUDED.size_bytes,
                         metadata        = EXCLUDED.metadata,
                         pushed_at       = EXCLUDED.pushed_at",
            )
            .bind(&kind)
            .bind(ns_id)
            .bind(&repo)
            .bind(&digest)
            .bind(content_size)
            .bind(&metadata)
            .execute(&state.db)
            .await?;
        }
    }

    bump_blob_refs(&state, &manifest_value).await?;

    // Fire auto-deploys for any service bound to this (namespace, repo, tag)
    // with `auto_deploy_on_push` enabled. Best-effort: the image is already
    // stored, so a queue failure must not fail the push.
    if !is_digest_ref {
        let mut deploy_tags = vec![reference.clone()];
        if reference != "latest" {
            // A `latest` alias row was just written above — deploy those too.
            deploy_tags.push("latest".to_string());
        }
        for t in deploy_tags {
            if let Err(e) =
                crate::deploy_hook::enqueue_auto_deploys_for_push(&state.db, ns_id, &repo, &t)
                    .await
            {
                tracing::warn!(
                    namespace_id = %ns_id, repo = %repo, tag = %t,
                    "auto-deploy enqueue failed after manifest push: {e}"
                );
            }
        }
    }

    Ok((
        StatusCode::CREATED,
        [
            ("Location",              format!("/v2/{}/{}/{}/manifests/{}", org, project, repo, digest)),
            ("Docker-Content-Digest", digest),
            ("Content-Length",        "0".to_string()),
        ],
    ).into_response())
}

// ── GET /v2/<namespace>/<repo>/manifests/<ref> ───────────────────────────────

pub async fn get_manifest(
    State(state): State<RegistryState>,
    Path((org, project, repo, reference)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let namespace = format!("{}/{}", org, project);
    // (digest, media_type, content, size_bytes)
    type ManifestRow = (String, String, String, i64);

    let row: Option<ManifestRow> = if reference.starts_with("sha256:") {
        sqlx::query_as::<_, ManifestRow>(
            "SELECT digest, media_type, content, size_bytes
             FROM registry_manifests WHERE digest = $1",
        )
        .bind(&reference)
        .fetch_optional(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, ManifestRow>(
            "SELECT m.digest, m.media_type, m.content, m.size_bytes
             FROM artifacts a
             JOIN registry_namespaces ns ON a.namespace_id = ns.id
             JOIN registry_manifests  m  ON a.manifest_digest = m.digest
             WHERE ns.slug = $1 AND a.repo = $2 AND a.tag = $3
             ORDER BY a.pushed_at DESC
             LIMIT 1",
        )
        .bind(&namespace)
        .bind(&repo)
        .bind(&reference)
        .fetch_optional(&state.db)
        .await?
    };

    let (digest, media_type, content, size) = row
        .ok_or_else(|| RegistryError::ManifestNotFound(reference.clone()))?;

    let accept = headers
        .get("Accept")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // Prefer the stored media type; override only when client explicitly requests a specific one.
    let content_type = if !accept.is_empty() && !accept.contains("*/*") && !accept.contains(&media_type) {
        &media_type
    } else {
        &media_type
    };

    Ok((
        StatusCode::OK,
        [
            ("Content-Type",          content_type.to_string()),
            ("Docker-Content-Digest", digest),
            ("Content-Length",        size.to_string()),
        ],
        content,
    ).into_response())
}

// ── HEAD /v2/<namespace>/<repo>/manifests/<ref> ──────────────────────────────

pub async fn head_manifest(
    state: State<RegistryState>,
    path: Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let resp = get_manifest(state, path, headers).await?;
    let (parts, _body) = resp.into_parts();
    Ok(Response::from_parts(parts, axum::body::Body::empty()))
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Resolve the `registry_namespaces` row for an `<org>/<project>` OCI path,
/// creating it on first push. Mirrors `push::ArtifactPusher::ensure_namespace`
/// for images that arrive over HTTP (`docker push` from CI) rather than through
/// the build engine.
///
/// Fails with `NAME_UNKNOWN` when the org/project slugs in the push path don't
/// correspond to a real Shipyard project — without this the push returns 201 but
/// the image never records an `artifacts` row and so never shows up in the UI.
async fn resolve_or_create_namespace(
    state: &RegistryState,
    org_slug: &str,
    project_slug: &str,
    namespace: &str,
) -> Result<uuid::Uuid> {
    if let Some((id,)) = sqlx::query_as::<_, (uuid::Uuid,)>(
        "SELECT id FROM registry_namespaces WHERE slug = $1",
    )
    .bind(namespace)
    .fetch_optional(&state.db)
    .await?
    {
        return Ok(id);
    }

    let (org_id,) = sqlx::query_as::<_, (uuid::Uuid,)>(
        "SELECT id FROM organizations WHERE slug = $1",
    )
    .bind(org_slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| RegistryError::NameUnknown(namespace.to_string()))?;

    let (project_id,) = sqlx::query_as::<_, (uuid::Uuid,)>(
        "SELECT id FROM projects WHERE slug = $1 AND org_id = $2",
    )
    .bind(project_slug)
    .bind(org_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| RegistryError::NameUnknown(namespace.to_string()))?;

    let (id,) = sqlx::query_as::<_, (uuid::Uuid,)>(
        "INSERT INTO registry_namespaces (id, org_id, project_id, slug)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (org_id, project_id) DO UPDATE SET slug = EXCLUDED.slug
         RETURNING id",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(org_id)
    .bind(project_id)
    .bind(namespace)
    .fetch_one(&state.db)
    .await?;

    Ok(id)
}

fn direct_manifest_content_size(manifest: &Value) -> i64 {
    let layer_sum: i64 = manifest
        .get("layers")
        .and_then(|l| l.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|l| l.get("size").and_then(|s| s.as_i64()))
                .sum()
        })
        .unwrap_or(0);
    let config_size: i64 = manifest
        .get("config")
        .and_then(|c| c.get("size"))
        .and_then(|s| s.as_i64())
        .unwrap_or(0);
    layer_sum + config_size
}

async fn compute_manifest_content_size(
    db: &sqlx::PgPool,
    manifest: &Value,
    fallback_size: i64,
) -> Result<i64> {
    let direct = direct_manifest_content_size(manifest);
    if direct > 0 {
        return Ok(direct);
    }

    if let Some(children) = manifest.get("manifests").and_then(|m| m.as_array()) {
        let child_digests: Vec<String> = children
            .iter()
            .filter_map(|c| c.get("digest").and_then(|d| d.as_str()).map(String::from))
            .collect();

        if !child_digests.is_empty() {
            let rows: Vec<(String,)> = sqlx::query_as(
                "SELECT content FROM registry_manifests WHERE digest = ANY($1)",
            )
            .bind(&child_digests)
            .fetch_all(db)
            .await?;

            let child_sum: i64 = rows
                .into_iter()
                .filter_map(|(content,)| serde_json::from_str::<Value>(&content).ok())
                .map(|val| direct_manifest_content_size(&val))
                .sum();
            if child_sum > 0 {
                return Ok(child_sum);
            }
        }

        let descriptor_sum: i64 = children
            .iter()
            .filter_map(|c| c.get("size").and_then(|s| s.as_i64()))
            .sum();
        if descriptor_sum > 0 {
            return Ok(descriptor_sum);
        }
    }

    Ok(fallback_size)
}

async fn bump_direct_blob_refs(db: &sqlx::PgPool, manifest: &Value) -> Result<()> {
    let layers = manifest
        .get("layers")
        .and_then(|l| l.as_array())
        .cloned()
        .unwrap_or_default();

    for layer in &layers {
        if let Some(d) = layer.get("digest").and_then(|d| d.as_str()) {
            sqlx::query(
                "UPDATE registry_blobs SET ref_count = GREATEST(ref_count, 0) + 1 WHERE digest = $1",
            )
            .bind(d)
            .execute(db)
            .await?;
        }
    }

    if let Some(d) = manifest
        .get("config")
        .and_then(|c| c.get("digest"))
        .and_then(|d| d.as_str())
    {
        sqlx::query(
            "UPDATE registry_blobs SET ref_count = GREATEST(ref_count, 0) + 1 WHERE digest = $1",
        )
        .bind(d)
        .execute(db)
        .await?;
    }

    Ok(())
}

async fn bump_blob_refs(state: &RegistryState, manifest: &Value) -> Result<()> {
    bump_direct_blob_refs(&state.db, manifest).await?;

    if let Some(children) = manifest.get("manifests").and_then(|m| m.as_array()) {
        let child_digests: Vec<String> = children
            .iter()
            .filter_map(|c| c.get("digest").and_then(|d| d.as_str()).map(String::from))
            .collect();
        if !child_digests.is_empty() {
            let rows: Vec<(String,)> = sqlx::query_as(
                "SELECT content FROM registry_manifests WHERE digest = ANY($1)",
            )
            .bind(&child_digests)
            .fetch_all(&state.db)
            .await?;
            for (content,) in rows {
                if let Ok(child_val) = serde_json::from_str::<Value>(&content) {
                    bump_direct_blob_refs(&state.db, &child_val).await?;
                }
            }
        }
    }

    Ok(())
}
