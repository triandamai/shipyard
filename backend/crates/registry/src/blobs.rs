use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    body::Body,
};
use bytes::Bytes;
use serde::Deserialize;
use sha2::{Sha256, Digest};
use uuid::Uuid;

use crate::{
    error::{RegistryError, Result},
    storage::{blob_key, is_valid_sha256_digest, upload_key, StorageError},
    RegistryState,
};

// ── POST /v2/<name>/blobs/uploads/ ──────────────────────────────────────────

pub async fn initiate_upload(
    State(state): State<RegistryState>,
    Path((org, project, repo)): Path<(String, String, String)>,
) -> Result<Response> {
    let session_id = Uuid::new_v4().to_string();
    let key = upload_key(&session_id);

    state.storage.put(&key, Bytes::new()).await?;

    sqlx::query(
        "INSERT INTO registry_upload_sessions (id, storage_key) VALUES ($1, $2)",
    )
    .bind(Uuid::parse_str(&session_id).expect("session_id is a freshly generated UUID"))
    .bind(&key)
    .execute(&state.db)
    .await?;

    let location = format!("/v2/{}/{}/{}/blobs/uploads/{}", org, project, repo, session_id);
    Ok((
        StatusCode::ACCEPTED,
        [
            ("Location", location),
            ("Docker-Upload-UUID", session_id),
        ],
    ).into_response())
}

// ── PATCH /v2/<name>/blobs/uploads/<uuid> ───────────────────────────────────

pub async fn patch_upload(
    State(state): State<RegistryState>,
    Path((org, project, repo, session_id)): Path<(String, String, String, String)>,
    body: Bytes,
) -> Result<Response> {
    let session_uuid = Uuid::parse_str(&session_id)
        .map_err(|_| RegistryError::UploadNotFound(session_id.clone()))?;

    let row = sqlx::query_as::<_, (String, i64)>(
        "SELECT storage_key, bytes_received FROM registry_upload_sessions WHERE id = $1",
    )
    .bind(session_uuid)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| RegistryError::UploadNotFound(session_id.clone()))?;

    let (storage_key, bytes_received) = row;

    let existing = if bytes_received > 0 {
        state.storage.get_bytes(&storage_key).await.unwrap_or_default()
    } else {
        Bytes::new()
    };

    let new_len = existing.len() + body.len();
    let mut combined = bytes::BytesMut::with_capacity(new_len);
    combined.extend_from_slice(&existing);
    combined.extend_from_slice(&body);
    state.storage.put(&storage_key, combined.freeze()).await?;

    sqlx::query("UPDATE registry_upload_sessions SET bytes_received = $1 WHERE id = $2")
        .bind(new_len as i64)
        .bind(session_uuid)
        .execute(&state.db)
        .await?;

    let location = format!("/v2/{}/{}/{}/blobs/uploads/{}", org, project, repo, session_id);
    let range = format!("0-{}", new_len.saturating_sub(1));
    Ok((
        StatusCode::ACCEPTED,
        [
            ("Location", location),
            ("Range", range),
            ("Docker-Upload-UUID", session_id),
        ],
    ).into_response())
}

// ── PUT /v2/<name>/blobs/uploads/<uuid>?digest=sha256:<hex> ─────────────────

#[derive(Deserialize)]
pub struct FinaliseQuery {
    pub digest: String,
}

pub async fn finalise_upload(
    State(state): State<RegistryState>,
    Path((org, project, repo, session_id)): Path<(String, String, String, String)>,
    Query(q): Query<FinaliseQuery>,
    body: Bytes,
) -> Result<Response> {
    let session_uuid = Uuid::parse_str(&session_id)
        .map_err(|_| RegistryError::UploadNotFound(session_id.clone()))?;

    let row = sqlx::query_as::<_, (String, i64)>(
        "SELECT storage_key, bytes_received FROM registry_upload_sessions WHERE id = $1",
    )
    .bind(session_uuid)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| RegistryError::UploadNotFound(session_id.clone()))?;

    let (storage_key, bytes_received) = row;

    let existing = if bytes_received > 0 {
        state.storage.get_bytes(&storage_key).await.unwrap_or_default()
    } else {
        Bytes::new()
    };

    let mut combined = bytes::BytesMut::with_capacity(existing.len() + body.len());
    combined.extend_from_slice(&existing);
    combined.extend_from_slice(&body);
    let blob_bytes = combined.freeze();

    let actual_digest = compute_digest(&blob_bytes);
    if actual_digest != q.digest {
        return Err(RegistryError::DigestMismatch { expected: q.digest, got: actual_digest });
    }

    let size = blob_bytes.len() as i64;
    let key = blob_key(&actual_digest);

    if !state.storage.exists(&key).await? {
        state.storage.put(&key, blob_bytes).await?;
    }

    sqlx::query(
        "INSERT INTO registry_blobs (digest, size_bytes, storage_key, ref_count)
         VALUES ($1, $2, $3, 0)
         ON CONFLICT (digest) DO UPDATE
             SET size_bytes = EXCLUDED.size_bytes,
                 storage_key = EXCLUDED.storage_key",
    )
    .bind(&actual_digest)
    .bind(size)
    .bind(&key)
    .execute(&state.db)
    .await?;

    let _ = state.storage.delete(&storage_key).await;
    sqlx::query("DELETE FROM registry_upload_sessions WHERE id = $1")
        .bind(session_uuid)
        .execute(&state.db)
        .await?;

    let location = format!("/v2/{}/{}/{}/blobs/{}", org, project, repo, actual_digest);
    Ok((
        StatusCode::CREATED,
        [
            ("Location", location),
            ("Docker-Content-Digest", actual_digest),
        ],
    ).into_response())
}

async fn heal_blob_row(db: &sqlx::PgPool, digest: &str, size: i64, key: &str) {
    if let Err(e) = sqlx::query(
        "INSERT INTO registry_blobs (digest, size_bytes, storage_key, ref_count)
         VALUES ($1, $2, $3, 1)
         ON CONFLICT (digest) DO UPDATE
             SET size_bytes = EXCLUDED.size_bytes,
                 storage_key = EXCLUDED.storage_key,
                 ref_count = GREATEST(registry_blobs.ref_count, 1)",
    )
    .bind(digest)
    .bind(size)
    .bind(key)
    .execute(db)
    .await
    {
        tracing::warn!(digest = %digest, storage_key = %key, "failed to self-heal registry_blobs row: {e}");
    }
}

fn head_blob_response(digest: String, size: u64) -> Response {
    (
        StatusCode::OK,
        [
            ("Content-Length", size.to_string()),
            ("Docker-Content-Digest", digest),
            ("Content-Type", "application/octet-stream".to_string()),
        ],
    )
        .into_response()
}

fn stream_blob_response(
    digest: &str,
    size: u64,
    stream: crate::storage::ByteStream,
) -> Result<Response> {
    let digest_header = HeaderValue::from_str(digest)
        .map_err(|_| RegistryError::InvalidDigest(digest.to_string()))?;

    let mut headers = HeaderMap::new();
    headers.insert("Content-Length", HeaderValue::from(size));
    headers.insert("Docker-Content-Digest", digest_header);
    headers.insert(
        "Content-Type",
        HeaderValue::from_static("application/octet-stream"),
    );

    Ok((StatusCode::OK, headers, Body::from_stream(stream)).into_response())
}

// ── HEAD /v2/<name>/blobs/<digest> ──────────────────────────────────────────

pub async fn head_blob(
    State(state): State<RegistryState>,
    Path((_org, _project, _repo, digest)): Path<(String, String, String, String)>,
) -> Result<Response> {
    let row = sqlx::query_as::<_, (i64, String)>(
        "SELECT size_bytes, storage_key FROM registry_blobs WHERE digest = $1",
    )
    .bind(&digest)
    .fetch_optional(&state.db)
    .await?;

    if let Some((size, storage_key)) = row {
        if state.storage.exists(&storage_key).await? {
            let size_u64 = u64::try_from(size).unwrap_or(0);
            return Ok(head_blob_response(digest, size_u64));
        }
        if is_valid_sha256_digest(&digest) {
            let canonical = blob_key(&digest);
            if canonical != storage_key {
                match state.storage.size(&canonical).await {
                    Ok(sz) => {
                        heal_blob_row(&state.db, &digest, sz as i64, &canonical).await;
                        return Ok(head_blob_response(digest, sz));
                    }
                    Err(StorageError::NotFound(_)) => {}
                    Err(e) => return Err(RegistryError::Storage(e)),
                }
            }
        }
        return Err(RegistryError::BlobNotFound(digest));
    }

    if !is_valid_sha256_digest(&digest) {
        return Err(RegistryError::BlobNotFound(digest));
    }

    let key = blob_key(&digest);
    match state.storage.size(&key).await {
        Ok(sz) => {
            heal_blob_row(&state.db, &digest, sz as i64, &key).await;
            tracing::info!(
                digest = %digest,
                size_bytes = sz,
                "self-healed missing registry_blobs row on HEAD"
            );
            Ok(head_blob_response(digest, sz))
        }
        Err(StorageError::NotFound(_)) => Err(RegistryError::BlobNotFound(digest)),
        Err(e) => {
            tracing::error!(digest = %digest, "storage probe failed on HEAD: {e}");
            Err(RegistryError::Storage(e))
        }
    }
}

// ── GET /v2/<name>/blobs/<digest> ───────────────────────────────────────────

pub async fn get_blob(
    State(state): State<RegistryState>,
    Path((_org, _project, _repo, digest)): Path<(String, String, String, String)>,
) -> Result<Response> {
    let row = sqlx::query_as::<_, (i64, String)>(
        "SELECT size_bytes, storage_key FROM registry_blobs WHERE digest = $1",
    )
    .bind(&digest)
    .fetch_optional(&state.db)
    .await?;

    if let Some((size, storage_key)) = row {
        match state.storage.get(&storage_key).await {
            Ok(stream) => {
                let size_u64 = u64::try_from(size).unwrap_or(0);
                return stream_blob_response(&digest, size_u64, stream);
            }
            Err(StorageError::NotFound(_)) => {
                if is_valid_sha256_digest(&digest) {
                    let canonical = blob_key(&digest);
                    if canonical != storage_key {
                        match state.storage.size(&canonical).await {
                            Ok(sz) => {
                                let stream = state.storage.get(&canonical).await?;
                                heal_blob_row(&state.db, &digest, sz as i64, &canonical).await;
                                return stream_blob_response(&digest, sz, stream);
                            }
                            Err(StorageError::NotFound(_)) => {}
                            Err(e) => return Err(RegistryError::Storage(e)),
                        }
                    }
                }
                tracing::warn!(
                    digest = %digest,
                    storage_key = %storage_key,
                    "registry_blobs row exists in DB but object is missing in storage"
                );
                return Err(RegistryError::BlobNotFound(digest));
            }
            Err(e) => {
                tracing::error!(
                    digest = %digest,
                    storage_key = %storage_key,
                    "storage read error on GET: {e}"
                );
                return Err(RegistryError::Storage(e));
            }
        }
    }

    if !is_valid_sha256_digest(&digest) {
        return Err(RegistryError::BlobNotFound(digest));
    }

    let key = blob_key(&digest);
    match state.storage.size(&key).await {
        Ok(sz) => {
            let stream = state.storage.get(&key).await?;
            heal_blob_row(&state.db, &digest, sz as i64, &key).await;
            tracing::info!(
                digest = %digest,
                size_bytes = sz,
                "self-healed missing registry_blobs row on GET"
            );
            stream_blob_response(&digest, sz, stream)
        }
        Err(StorageError::NotFound(_)) => Err(RegistryError::BlobNotFound(digest)),
        Err(e) => {
            tracing::error!(digest = %digest, "storage probe failed on GET: {e}");
            Err(RegistryError::Storage(e))
        }
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

pub fn compute_digest(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("sha256:{}", hex::encode(hasher.finalize()))
}
