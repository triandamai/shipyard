//! Mark-and-sweep garbage collection for registry manifests and blobs.
//!
//! When an artifact tag, repository, or namespace is deleted, we know the exact
//! `manifest_digest` values that were removed. We mark every manifest and blob
//! still reachable from remaining `artifacts` rows, then sweep only the
//! candidate manifests and blobs that became unreachable — deleting their
//! backing objects from `StorageBackend` (S3 or local disk) before removing the
//! `registry_blobs` rows.
//!
//! Scoping the sweep to blobs owned by the deleted manifests guarantees we
//! never race with an in-flight `docker push` that has uploaded a blob before
//! submitting its manifest.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::Serialize;
use serde_json::Value;

use crate::storage::StorageBackend;

#[derive(Debug, Default, Clone, Serialize)]
pub struct GcReport {
    pub manifests_deleted: u64,
    pub blobs_deleted: u64,
    pub bytes_reclaimed: i64,
    pub storage_errors: u64,
}

#[derive(Debug, Default)]
pub struct ManifestRefs {
    /// Content-addressed blob digests (`config.digest`, `layers[].digest`).
    pub blob_digests: Vec<String>,
    /// Child manifest digests for OCI image indexes / Docker manifest lists (`manifests[].digest`).
    pub child_manifest_digests: Vec<String>,
}

/// Extract blob and child-manifest digests referenced by an OCI or Docker manifest JSON document.
pub fn extract_manifest_refs(content: &str) -> ManifestRefs {
    let mut refs = ManifestRefs::default();
    let Ok(val) = serde_json::from_str::<Value>(content) else {
        return refs;
    };

    if let Some(d) = val
        .get("config")
        .and_then(|c| c.get("digest"))
        .and_then(|d| d.as_str())
    {
        if !d.is_empty() {
            refs.blob_digests.push(d.to_string());
        }
    }

    if let Some(layers) = val.get("layers").and_then(|l| l.as_array()) {
        for layer in layers {
            if let Some(d) = layer.get("digest").and_then(|d| d.as_str()) {
                if !d.is_empty() {
                    refs.blob_digests.push(d.to_string());
                }
            }
        }
    }

    if let Some(manifests) = val.get("manifests").and_then(|m| m.as_array()) {
        for child in manifests {
            if let Some(d) = child.get("digest").and_then(|d| d.as_str()) {
                if !d.is_empty() {
                    refs.child_manifest_digests.push(d.to_string());
                }
            }
        }
    }

    refs
}

/// Sweep unreferenced manifests and blobs originating from `candidate_manifest_digests`.
///
/// Deletes unreferenced blob objects from `storage` (S3 or local disk) and removes
/// their `registry_blobs` and `registry_manifests` rows from PostgreSQL.
pub async fn gc_manifests_and_blobs(
    db: &sqlx::PgPool,
    storage: &dyn StorageBackend,
    candidate_manifest_digests: &[String],
) -> Result<GcReport, sqlx::Error> {
    let mut report = GcReport::default();
    if candidate_manifest_digests.is_empty() {
        return Ok(report);
    }

    // 1. Load all manifests currently in the database so we can build the exact
    //    reachability graph from surviving `artifacts` rows.
    let manifest_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT digest, content FROM registry_manifests")
            .fetch_all(db)
            .await?;
    let all_manifests: HashMap<String, String> = manifest_rows.into_iter().collect();

    // 2. Mark phase: every manifest referenced by any surviving `artifacts` row
    //    (plus any child manifests in OCI indexes) and all of their blobs are live.
    let root_digests: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT manifest_digest FROM artifacts")
            .fetch_all(db)
            .await?;

    let mut live_manifests: HashSet<String> = HashSet::new();
    let mut live_blobs: HashSet<String> = HashSet::new();
    let mut mark_queue: VecDeque<String> = root_digests.into_iter().map(|(d,)| d).collect();

    while let Some(digest) = mark_queue.pop_front() {
        if !live_manifests.insert(digest.clone()) {
            continue;
        }
        if let Some(content) = all_manifests.get(&digest) {
            let refs = extract_manifest_refs(content);
            for b in refs.blob_digests {
                live_blobs.insert(b);
            }
            for child in refs.child_manifest_digests {
                if !live_manifests.contains(&child) {
                    mark_queue.push_back(child);
                }
            }
        }
    }

    // 3. Sweep candidate manifests that are no longer live, collecting their blobs
    //    and any nested child manifests.
    let mut sweep_queue: VecDeque<String> = candidate_manifest_digests
        .iter()
        .filter(|d| !d.is_empty())
        .cloned()
        .collect();
    let mut visited_candidates: HashSet<String> = HashSet::new();
    let mut candidate_blobs: HashSet<String> = HashSet::new();

    while let Some(digest) = sweep_queue.pop_front() {
        if !visited_candidates.insert(digest.clone()) {
            continue;
        }
        if live_manifests.contains(&digest) {
            continue;
        }

        if let Some(content) = all_manifests.get(&digest) {
            let refs = extract_manifest_refs(content);
            for b in refs.blob_digests {
                candidate_blobs.insert(b);
            }
            for child in refs.child_manifest_digests {
                if !visited_candidates.contains(&child) {
                    sweep_queue.push_back(child);
                }
            }

            let res = sqlx::query("DELETE FROM registry_manifests WHERE digest = $1")
                .bind(&digest)
                .execute(db)
                .await?;
            report.manifests_deleted += res.rows_affected();
        }
    }

    // 4. Sweep candidate blobs that are not referenced by any surviving manifest.
    for blob_digest in candidate_blobs {
        if live_blobs.contains(&blob_digest) {
            continue;
        }

        let row: Option<(String, i64)> = sqlx::query_as(
            "SELECT storage_key, size_bytes FROM registry_blobs WHERE digest = $1",
        )
        .bind(&blob_digest)
        .fetch_optional(db)
        .await?;

        let Some((storage_key, size_bytes)) = row else {
            continue;
        };

        match storage.delete(&storage_key).await {
            Ok(()) => {
                let res = sqlx::query("DELETE FROM registry_blobs WHERE digest = $1")
                    .bind(&blob_digest)
                    .execute(db)
                    .await?;
                if res.rows_affected() > 0 {
                    report.blobs_deleted += 1;
                    report.bytes_reclaimed += size_bytes;
                }
            }
            Err(e) => {
                tracing::warn!(
                    digest = %blob_digest,
                    storage_key = %storage_key,
                    "failed to delete registry blob from storage: {e}"
                );
                report.storage_errors += 1;
            }
        }
    }

    Ok(report)
}

/// Full mark-and-sweep across the entire registry.
///
/// Removes all `registry_manifests` and `registry_blobs` no longer reachable
/// from any row in `artifacts` (including child manifests in OCI image indexes),
/// deleting backing objects from `storage` (S3 or local disk).
///
/// `grace_minutes` protects blobs/manifests created within the last N minutes
/// so an in-flight `docker push` (which uploads blobs before submitting its
/// manifest) is never raced.
pub async fn gc_all_unreferenced(
    db: &sqlx::PgPool,
    storage: &dyn StorageBackend,
    grace_minutes: i32,
) -> Result<GcReport, sqlx::Error> {
    let mut report = GcReport::default();

    let manifest_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT digest, content FROM registry_manifests")
            .fetch_all(db)
            .await?;
    let all_manifests: HashMap<String, String> = manifest_rows.into_iter().collect();

    let root_digests: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT manifest_digest FROM artifacts")
            .fetch_all(db)
            .await?;

    let mut live_manifests: HashSet<String> = HashSet::new();
    let mut live_blobs: HashSet<String> = HashSet::new();
    let mut mark_queue: VecDeque<String> = root_digests.into_iter().map(|(d,)| d).collect();

    while let Some(digest) = mark_queue.pop_front() {
        if !live_manifests.insert(digest.clone()) {
            continue;
        }
        if let Some(content) = all_manifests.get(&digest) {
            let refs = extract_manifest_refs(content);
            for b in refs.blob_digests {
                live_blobs.insert(b);
            }
            for child in refs.child_manifest_digests {
                if !live_manifests.contains(&child) {
                    mark_queue.push_back(child);
                }
            }
        }
    }

    // Delete unreferenced manifests older than grace window.
    let old_manifests: Vec<(String,)> = sqlx::query_as(
        "SELECT digest FROM registry_manifests
         WHERE created_at < NOW() - make_interval(mins => $1)",
    )
    .bind(grace_minutes.max(0))
    .fetch_all(db)
    .await?;

    for (digest,) in old_manifests {
        if live_manifests.contains(&digest) {
            continue;
        }
        let res = sqlx::query("DELETE FROM registry_manifests WHERE digest = $1")
            .bind(&digest)
            .execute(db)
            .await?;
        report.manifests_deleted += res.rows_affected();
    }

    // Delete unreferenced blobs older than grace window from storage and DB.
    let old_blobs: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT digest, storage_key, size_bytes FROM registry_blobs
         WHERE created_at < NOW() - make_interval(mins => $1)",
    )
    .bind(grace_minutes.max(0))
    .fetch_all(db)
    .await?;

    let mut deleted_keys: HashSet<String> = HashSet::new();

    for (digest, storage_key, size_bytes) in old_blobs {
        if live_blobs.contains(&digest) {
            continue;
        }
        match storage.delete(&storage_key).await {
            Ok(()) => {
                deleted_keys.insert(storage_key);
                let res = sqlx::query("DELETE FROM registry_blobs WHERE digest = $1")
                    .bind(&digest)
                    .execute(db)
                    .await?;
                if res.rows_affected() > 0 {
                    report.blobs_deleted += 1;
                    report.bytes_reclaimed += size_bytes;
                }
            }
            Err(e) => {
                tracing::warn!(
                    digest = %digest,
                    storage_key = %storage_key,
                    "failed to delete unreferenced registry blob from storage: {e}"
                );
                report.storage_errors += 1;
            }
        }
    }

    // Also sweep any dangling objects under `blobs/sha256/` in S3/local storage
    // that have no corresponding row in `registry_blobs` (e.g. left behind by
    // earlier versions that deleted DB rows without calling storage.delete).
    let remaining_keys: Vec<(String,)> =
        sqlx::query_as("SELECT storage_key FROM registry_blobs")
            .fetch_all(db)
            .await?;
    let mut keep_keys: HashSet<String> = remaining_keys.into_iter().map(|(k,)| k).collect();
    for d in &live_blobs {
        keep_keys.insert(crate::storage::blob_key(d));
    }

    let cutoff = chrono::Utc::now() - chrono::Duration::minutes(i64::from(grace_minutes.max(0)));
    match storage.list("blobs/sha256/", "").await {
        Ok(list_res) => {
            for obj in list_res.objects {
                if keep_keys.contains(&obj.key) || deleted_keys.contains(&obj.key) {
                    continue;
                }
                // Respect grace window if last_modified is present and newer than cutoff.
                if let Some(ref lm) = obj.last_modified {
                    if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(lm) {
                        if ts.with_timezone(&chrono::Utc) >= cutoff {
                            continue;
                        }
                    }
                }
                match storage.delete(&obj.key).await {
                    Ok(()) => {
                        report.blobs_deleted += 1;
                        report.bytes_reclaimed += obj.size as i64;
                    }
                    Err(e) => {
                        tracing::warn!(
                            storage_key = %obj.key,
                            "failed to delete dangling registry blob from storage: {e}"
                        );
                        report.storage_errors += 1;
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!("failed to list storage blobs during registry GC: {e}");
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_config_and_layers_from_oci_manifest() {
        let manifest = r#"{
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": { "digest": "sha256:cfg111", "size": 123 },
            "layers": [
                { "digest": "sha256:layer1", "size": 456 },
                { "digest": "sha256:layer2", "size": 789 }
            ]
        }"#;
        let refs = extract_manifest_refs(manifest);
        assert_eq!(refs.blob_digests, vec!["sha256:cfg111", "sha256:layer1", "sha256:layer2"]);
        assert!(refs.child_manifest_digests.is_empty());
    }

    #[test]
    fn extracts_child_manifests_from_image_index() {
        let index = r#"{
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.index.v1+json",
            "manifests": [
                { "digest": "sha256:amd64manifest", "size": 500 },
                { "digest": "sha256:arm64manifest", "size": 500 }
            ]
        }"#;
        let refs = extract_manifest_refs(index);
        assert!(refs.blob_digests.is_empty());
        assert_eq!(refs.child_manifest_digests, vec!["sha256:amd64manifest", "sha256:arm64manifest"]);
    }

    #[test]
    fn ignores_malformed_manifest_json() {
        let refs = extract_manifest_refs("not json");
        assert!(refs.blob_digests.is_empty());
        assert!(refs.child_manifest_digests.is_empty());
    }
}
