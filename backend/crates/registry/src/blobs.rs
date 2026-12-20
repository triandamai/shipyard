use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    body::Body,
};
use bytes::Bytes;
use futures::StreamExt;
use serde::Deserialize;
use sha2::{Sha256, Digest};
use uuid::Uuid;

use crate::{
    error::{RegistryError, Result},
    storage::{blob_key, is_valid_sha256_digest, upload_key, ByteStream, StorageError},
    RegistryState,
};

fn body_to_byte_stream(body: Body) -> ByteStream {
    Box::pin(body.into_data_stream().map(|res| {
        res.map_err(|e| StorageError::Backend(format!("request body read error: {e}")))
    }))
}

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
    body: Body,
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

    let (storage_key, _bytes_received) = row;

    let new_len = state
        .storage
        .append_stream(&storage_key, body_to_byte_stream(body))
        .await?;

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
    body: Body,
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

    let (storage_key, _bytes_received) = row;

    // Stream any trailing bytes (or the full monolithic PUT payload) directly to storage.
    state
        .storage
        .append_stream(&storage_key, body_to_byte_stream(body))
        .await?;

    let (actual_digest, size_u64) = state.storage.sha256_and_size(&storage_key).await?;
    if actual_digest != q.digest {
        return Err(RegistryError::DigestMismatch { expected: q.digest, got: actual_digest });
    }

    let size = size_u64 as i64;
    let key = blob_key(&actual_digest);

    if !state.storage.exists(&key).await? {
        state.storage.move_object(&storage_key, &key).await?;
    } else {
        let _ = state.storage.delete(&storage_key).await;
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
