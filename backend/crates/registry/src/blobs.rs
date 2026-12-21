use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    body::Body,
};
use std::sync::{Arc, Mutex};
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

const EMPTY_SHA256_DIGEST: &str =
    "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn body_to_byte_stream(body: Body) -> ByteStream {
    Box::pin(body.into_data_stream().map(|res| {
        res.map_err(|e| StorageError::Backend(format!("request body read error: {e}")))
    }))
}

fn parse_content_range(headers: &HeaderMap) -> Option<(u64, u64)> {
    let raw = headers.get("Content-Range")?.to_str().ok()?.trim();
    let (start_s, end_s) = raw.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    (end >= start).then_some((start, end))
}

type HashTapHandle = Arc<Mutex<(Sha256, u64)>>;

fn hash_tap_stream(stream: ByteStream) -> (ByteStream, HashTapHandle) {
    let handle: HashTapHandle = Arc::new(Mutex::new((Sha256::new(), 0u64)));
    let handle_clone = Arc::clone(&handle);
    let tapped = stream.map(move |item| {
        if let Ok(ref chunk) = item {
            if !chunk.is_empty() {
                if let Ok(mut guard) = handle_clone.lock() {
                    guard.0.update(chunk);
                    guard.1 += chunk.len() as u64;
                }
            }
        }
        item
    });
    (Box::pin(tapped), handle)
}

fn finish_hash_tap(handle: HashTapHandle) -> (String, u64) {
    let guard = handle.lock().expect("hash tap mutex poisoned");
    let digest = format!("sha256:{}", hex::encode(guard.0.clone().finalize()));
    (digest, guard.1)
}

// ── POST /v2/<name>/blobs/uploads/ ──────────────────────────────────────────

pub async fn initiate_upload(
    State(state): State<RegistryState>,
    Path((org, project, repo)): Path<(String, String, String)>,
) -> Result<Response> {
    let session_id = Uuid::new_v4().to_string();
    let key = upload_key(&session_id);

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
    headers: HeaderMap,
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

    let (storage_key, bytes_received) = row;
    let prev_bytes = bytes_received.max(0) as u64;
    let range = parse_content_range(&headers);

    let new_len = if let Some((start, end)) = range {
        if end.saturating_add(1) <= prev_bytes {
            prev_bytes
        } else if start == 0 {
            state
                .storage
                .put_stream(&storage_key, body_to_byte_stream(body))
                .await?
        } else {
            state
                .storage
                .append_stream(&storage_key, body_to_byte_stream(body))
                .await?
        }
    } else if prev_bytes == 0 {
        state
            .storage
            .put_stream(&storage_key, body_to_byte_stream(body))
            .await?
    } else {
        state
            .storage
            .append_stream(&storage_key, body_to_byte_stream(body))
            .await?
    };

    if new_len != prev_bytes {
        sqlx::query("UPDATE registry_upload_sessions SET bytes_received = $1 WHERE id = $2")
            .bind(new_len as i64)
            .bind(session_uuid)
            .execute(&state.db)
            .await?;
    }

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
    headers: HeaderMap,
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

    let (storage_key, bytes_received) = row;
    let prev_bytes = bytes_received.max(0) as u64;
    let range = parse_content_range(&headers);

    let mut rest = body_to_byte_stream(body);
    let mut first_non_empty: Option<Bytes> = None;
    while let Some(item) = rest.next().await {
        let chunk = item?;
        if !chunk.is_empty() {
            first_non_empty = Some(chunk);
            break;
        }
    }

    let (actual_digest, size_u64, wrote_directly_to_blob) = match first_non_empty {
        None => {
            // Standard chunked upload finalisation (empty PUT body) — skip any redundant
            // append_stream/GET+PUT cycle.
            if prev_bytes == 0 && q.digest == EMPTY_SHA256_DIGEST {
                let key = blob_key(&q.digest);
                if !state.storage.exists(&key).await? {
                    state.storage.put(&key, Bytes::new()).await?;
                }
                (EMPTY_SHA256_DIGEST.to_string(), 0, true)
            } else {
                let (d, sz) = state.storage.sha256_and_size(&storage_key).await?;
                (d, sz, false)
            }
        }
        Some(first) => {
            let combined: ByteStream =
                Box::pin(futures::stream::once(async move { Ok(first) }).chain(rest));
            let is_monolithic_overwrite =
                prev_bytes == 0 || range.is_some_and(|(start, _)| start == 0);
            if is_monolithic_overwrite {
                // Overwrite idempotently and hash inline so retries never double the blob
                // and finalisation skips the extra S3 GET.
                let (tapped, handle) = hash_tap_stream(combined);
                state.storage.put_stream(&storage_key, tapped).await?;
                let (d, sz) = finish_hash_tap(handle);
                (d, sz, false)
            } else {
                let already_received = range.is_some_and(|(_, end)| end.saturating_add(1) <= prev_bytes);
                if !already_received {
                    state.storage.append_stream(&storage_key, combined).await?;
                }
                let (d, sz) = state.storage.sha256_and_size(&storage_key).await?;
                (d, sz, false)
            }
        }
    };

    if actual_digest != q.digest {
        return Err(RegistryError::DigestMismatch { expected: q.digest, got: actual_digest });
    }

    let size = size_u64 as i64;
    let key = blob_key(&actual_digest);

    if !wrote_directly_to_blob {
        if !state.storage.exists(&key).await? {
            state.storage.move_object(&storage_key, &key).await?;
        } else {
            let _ = state.storage.delete(&storage_key).await;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn parse_content_range_handles_valid_and_invalid_headers() {
        let mut h = HeaderMap::new();
        assert_eq!(parse_content_range(&h), None);

        h.insert("Content-Range", HeaderValue::from_static("0-1048575"));
        assert_eq!(parse_content_range(&h), Some((0, 1048575)));

        h.insert("Content-Range", HeaderValue::from_static("1024 - 2047"));
        assert_eq!(parse_content_range(&h), Some((1024, 2047)));

        h.insert("Content-Range", HeaderValue::from_static("200-100"));
        assert_eq!(parse_content_range(&h), None);

        h.insert("Content-Range", HeaderValue::from_static("bytes 0-10/20"));
        assert_eq!(parse_content_range(&h), None);
    }

    #[tokio::test]
    async fn hash_tap_stream_computes_exact_sha256_and_size() {
        let stream: ByteStream = Box::pin(futures::stream::iter(vec![
            Ok(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"")),
            Ok(Bytes::from_static(b"registry")),
        ]));
        let (mut tapped, handle) = hash_tap_stream(stream);
        let mut collected = Vec::new();
        while let Some(chunk) = tapped.next().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(collected, b"hello registry");
        let (digest, size) = finish_hash_tap(handle);
        assert_eq!(size, 14);
        assert_eq!(digest, compute_digest(b"hello registry"));
    }
}
