use super::{ByteStream, StorageError};
use futures::{StreamExt, TryStreamExt};
use s3::creds::Credentials;
use s3::{Bucket, Region};

/// Trim endpoint/bucket whitespace and trailing slashes, and strip a duplicated
/// trailing `/{bucket}` path suffix from `endpoint` when the endpoint already
/// contains a path component (so `aws-region` never places `/{bucket}` into the
/// HTTP `Host` header or doubles the bucket path in path-style URLs).
pub(crate) fn normalize_s3_endpoint_and_bucket(endpoint: &str, bucket: &str) -> (String, String) {
    let mut ep = endpoint.trim().trim_end_matches('/').to_string();
    let bkt = bucket.trim().trim_matches('/').to_string();

    if !bkt.is_empty() {
        if let Some(scheme_pos) = ep.find("://") {
            let after_scheme = &ep[scheme_pos + 3..];
            let suffix = format!("/{bkt}");
            if after_scheme.contains('/') && after_scheme.ends_with(&suffix) {
                let stripped_len = ep.len() - suffix.len();
                ep.truncate(stripped_len);
                ep = ep.trim_end_matches('/').to_string();
            }
        }
    }

    (ep, bkt)
}

const S3_MAX_ATTEMPTS: usize = 5;

pub(crate) fn is_retryable_s3_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504)
}

pub(crate) fn retry_backoff(attempt: usize) -> std::time::Duration {
    let millis = 250u64.saturating_mul(1u64 << attempt.min(6));
    std::time::Duration::from_millis(millis.min(3000))
}

#[cfg(feature = "s3")]
fn is_retryable_s3_error(err: &s3::error::S3Error) -> bool {
    match err {
        s3::error::S3Error::HttpFailWithBody(code, body) => {
            is_retryable_s3_status(*code)
                || body.contains("SlowDown")
                || body.contains("ServiceUnavailable")
                || body.contains("RequestTimeout")
        }
        s3::error::S3Error::HttpFail | s3::error::S3Error::Reqwest(_) => true,
        _ => false,
    }
}

/// S3 / MinIO storage backend.
/// Requires the `s3` feature to be enabled.
#[cfg(feature = "s3")]
pub struct S3Storage {
    endpoint: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    region: String,
    /// Explicit path-style override. None = auto-detect.
    path_style: Option<bool>,
}

#[cfg(feature = "s3")]
impl S3Storage {
    /// Build from explicit credentials + endpoint (for MinIO / custom S3).
    pub async fn new(
        endpoint: &str,
        bucket: &str,
        access_key: &str,
        secret_key: &str,
        region: &str,
        path_style: Option<bool>,
    ) -> Result<Self, StorageError> {
        let raw_endpoint = endpoint.trim().trim_end_matches('/');
        let (norm_endpoint, norm_bucket) = normalize_s3_endpoint_and_bucket(endpoint, bucket);
        if norm_endpoint != raw_endpoint {
            tracing::warn!(
                raw_endpoint = %raw_endpoint,
                normalized_endpoint = %norm_endpoint,
                bucket = %norm_bucket,
                "Stripped trailing /{bucket} suffix from S3 endpoint to prevent doubled bucket paths"
            );
        }

        Ok(Self {
            endpoint: norm_endpoint,
            bucket: norm_bucket,
            access_key: access_key.to_string(),
            secret_key: secret_key.to_string(),
            region: region.to_string(),
            path_style,
        })
    }

    fn build_bucket(&self) -> Result<Bucket, StorageError> {
        let credentials = Credentials::new(
            Some(self.access_key.as_str()),
            Some(self.secret_key.as_str()),
            None,
            None,
            Some("shipyard"),
        )
        .map_err(|e| StorageError::Backend(e.to_string()))?;

        let mut bucket = Bucket::new(
            self.bucket.as_str(),
            Region::Custom {
                region: self.region.to_string(),
                endpoint: self.endpoint.to_string(),
            },
            credentials.clone(),
        )
        .map_err(|e| StorageError::Backend(e.to_string()))?;

        // Determine whether to use path-style requests.
        // Explicit config wins; otherwise auto-detect: use path-style for any
        // non-AWS custom endpoint (MinIO, NOS, Cloudflare R2, Backblaze, etc.)
        // because virtual-host style requires DNS wildcard support on the provider.
        let use_path_style = self.path_style.unwrap_or_else(|| {
            let ep = self.endpoint.to_lowercase();
            // AWS native endpoints use virtual-host style; everything else defaults to path.
            !ep.contains("amazonaws.com")
        });

        if use_path_style {
            bucket.set_path_style();
        }
        bucket.set_listobjects_v2();
        Ok(*bucket)
    }

    /// Probe an object's byte size using `HEAD`, falling back to `LIST` prefix
    /// lookup when the provider returns a non-200/404 status or rejects `rust-s3`'s
    /// `HEAD` request signature (or omits `Content-Length`).
    async fn probe_size(&self, key: &str) -> Result<Option<u64>, StorageError> {
        let bucket = self.build_bucket()?;
        for attempt in 0..S3_MAX_ATTEMPTS {
            match bucket.head_object(key.to_string()).await {
                Ok((meta, status)) if (200..300).contains(&status) => {
                    if let Some(len) = meta.content_length.and_then(|n| u64::try_from(n).ok()) {
                        return Ok(Some(len));
                    }
                    tracing::warn!(
                        key = %key,
                        status = status,
                        "S3 HEAD succeeded without Content-Length, falling back to LIST prefix lookup"
                    );
                    break;
                }
                Ok((_, 404)) | Err(s3::error::S3Error::HttpFailWithBody(404, _)) => {
                    return Ok(None);
                }
                Ok((_, status)) if is_retryable_s3_status(status) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(key = %key, status, attempt = attempt + 1, "S3 HEAD transient status, retrying in {delay:?}");
                    tokio::time::sleep(delay).await;
                }
                Ok((_, status)) => {
                    tracing::warn!(
                        key = %key,
                        status = status,
                        "S3 HEAD did not return 200/404, falling back to LIST prefix lookup"
                    );
                    break;
                }
                Err(e) if is_retryable_s3_error(&e) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(key = %key, attempt = attempt + 1, "S3 HEAD transient error ({e}), retrying in {delay:?}");
                    tokio::time::sleep(delay).await;
                }
                Err(e) => {
                    tracing::warn!(
                        key = %key,
                        "S3 HEAD failed ({e}), falling back to LIST prefix lookup"
                    );
                    break;
                }
            }
        }

        let mut last_err = None;
        for attempt in 0..S3_MAX_ATTEMPTS {
            match bucket.list(key.to_string(), None).await {
                Ok(pages) => {
                    let found = pages
                        .into_iter()
                        .flat_map(|p| p.contents)
                        .find(|obj| obj.key == key);
                    return Ok(found.map(|o| o.size));
                }
                Err(list_err) if is_retryable_s3_error(&list_err) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(key = %key, attempt = attempt + 1, "S3 LIST fallback transient error ({list_err}), retrying in {delay:?}");
                    tokio::time::sleep(delay).await;
                }
                Err(list_err) => {
                    last_err = Some(list_err);
                    break;
                }
            }
        }
        let err = last_err.unwrap();
        tracing::error!(key = %key, "S3 LIST fallback failed: {err}");
        Err(StorageError::Backend(err.to_string()))
    }
}

#[cfg(feature = "s3")]
#[async_trait::async_trait]
impl super::StorageBackend for S3Storage {
    async fn put(&self, key: &str, data: bytes::Bytes) -> Result<(), StorageError> {
        let bucket = self.build_bucket()?;
        for attempt in 0..S3_MAX_ATTEMPTS {
            match bucket.put_object(key, data.as_ref()).await {
                Ok(resp) if resp.status_code() < 400 => return Ok(()),
                Ok(resp)
                    if is_retryable_s3_status(resp.status_code())
                        && attempt + 1 < S3_MAX_ATTEMPTS =>
                {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        key = %key,
                        status = resp.status_code(),
                        attempt = attempt + 1,
                        "S3 PUT transient status, retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Ok(resp) => {
                    return Err(StorageError::Backend(format!(
                        "S3 PUT {} returned HTTP {}: {}",
                        key,
                        resp.status_code(),
                        resp.to_string().unwrap_or_default()
                    )));
                }
                Err(e) if is_retryable_s3_error(&e) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        key = %key,
                        attempt = attempt + 1,
                        "S3 PUT transient error ({e}), retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(e) => return Err(StorageError::Backend(e.to_string())),
            }
        }
        Err(StorageError::Backend(format!(
            "S3 PUT {key} exhausted {S3_MAX_ATTEMPTS} retry attempts"
        )))
    }

    async fn get(&self, key: &str) -> Result<ByteStream, StorageError> {
        let bucket = self.build_bucket()?;
        for attempt in 0..S3_MAX_ATTEMPTS {
            let mut resp_stream = match bucket.get_object_stream(key.to_string()).await {
                Ok(s) => s,
                Err(s3::error::S3Error::HttpFailWithBody(404, _)) => {
                    return Err(StorageError::NotFound(key.to_string()));
                }
                Err(e) if is_retryable_s3_error(&e) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        key = %key,
                        attempt = attempt + 1,
                        "S3 GET transient error ({e}), retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
                Err(e) => {
                    tracing::error!(key = %key, "S3 GET request failed: {e}");
                    return Err(StorageError::Backend(e.to_string()));
                }
            };

            if resp_stream.status_code == 404 {
                return Err(StorageError::NotFound(key.to_string()));
            }
            if resp_stream.status_code >= 400 {
                let mut buf = Vec::new();
                while let Some(chunk) = resp_stream.bytes.next().await {
                    let Ok(bytes) = chunk else { break };
                    let remaining = 4096usize.saturating_sub(buf.len());
                    if remaining == 0 {
                        break;
                    }
                    buf.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                }
                let err_body = String::from_utf8_lossy(&buf);
                if is_retryable_s3_status(resp_stream.status_code) && attempt + 1 < S3_MAX_ATTEMPTS {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        key = %key,
                        status = resp_stream.status_code,
                        attempt = attempt + 1,
                        "S3 GET returned retryable error status, retrying in {delay:?}: {err_body}"
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
                tracing::error!(
                    key = %key,
                    status = resp_stream.status_code,
                    body = %err_body,
                    "S3 GET returned error status"
                );
                return Err(StorageError::Backend(format!(
                    "S3 GET {} returned HTTP {}: {}",
                    key, resp_stream.status_code, err_body
                )));
            }

            let mapped_stream = resp_stream
                .bytes
                .map_err(|e| StorageError::Backend(e.to_string()));
            return Ok(Box::pin(mapped_stream));
        }
        Err(StorageError::Backend(format!(
            "S3 GET {key} exhausted {S3_MAX_ATTEMPTS} retry attempts"
        )))
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        let bucket = self.build_bucket()?;
        for attempt in 0..S3_MAX_ATTEMPTS {
            match bucket.delete_object(key.to_string()).await {
                Ok(resp) if resp.status_code() == 404 || resp.status_code() < 400 => return Ok(()),
                Ok(resp)
                    if is_retryable_s3_status(resp.status_code())
                        && attempt + 1 < S3_MAX_ATTEMPTS =>
                {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        key = %key,
                        status = resp.status_code(),
                        attempt = attempt + 1,
                        "S3 DELETE transient status, retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Ok(resp) => {
                    return Err(StorageError::Backend(format!(
                        "S3 DELETE {} returned HTTP {}",
                        key,
                        resp.status_code()
                    )));
                }
                Err(e) if is_retryable_s3_error(&e) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        key = %key,
                        attempt = attempt + 1,
                        "S3 DELETE transient error ({e}), retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(e) => return Err(StorageError::Backend(e.to_string())),
            }
        }
        Err(StorageError::Backend(format!(
            "S3 DELETE {key} exhausted {S3_MAX_ATTEMPTS} retry attempts"
        )))
    }

    async fn move_object(&self, src: &str, dst: &str) -> Result<(), StorageError> {
        let bucket = self.build_bucket()?;
        let mut copied = false;
        for attempt in 0..S3_MAX_ATTEMPTS {
            match bucket.copy_object_internal(src, dst).await {
                Ok(status) if (200..300).contains(&status) => {
                    copied = true;
                    break;
                }
                Ok(status) if is_retryable_s3_status(status) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        src = %src,
                        dst = %dst,
                        status,
                        attempt = attempt + 1,
                        "S3 COPY transient status, retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Ok(status) => {
                    tracing::warn!(
                        src = %src,
                        dst = %dst,
                        status,
                        "S3 server-side copy rejected, falling back to GET+PUT"
                    );
                    break;
                }
                Err(e) if is_retryable_s3_error(&e) && attempt + 1 < S3_MAX_ATTEMPTS => {
                    let delay = retry_backoff(attempt);
                    tracing::warn!(
                        src = %src,
                        dst = %dst,
                        attempt = attempt + 1,
                        "S3 COPY transient error ({e}), retrying in {delay:?}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(e) => {
                    tracing::warn!(
                        src = %src,
                        dst = %dst,
                        "S3 server-side copy failed ({e}), falling back to GET+PUT"
                    );
                    break;
                }
            }
        }

        if !copied {
            let data = self.get_bytes(src).await?;
            self.put(dst, data).await?;
        }
        let _ = self.delete(src).await;
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.probe_size(key).await?.is_some())
    }

    async fn size(&self, key: &str) -> Result<u64, StorageError> {
        self.probe_size(key)
            .await?
            .ok_or_else(|| StorageError::NotFound(key.to_string()))
    }

    async fn list(
        &self,
        prefix: &str,
        delimiter: &str,
    ) -> Result<super::StorageListResult, StorageError> {
        let bucket = self.build_bucket()?;
        let delimiter_opt = if delimiter.is_empty() {
            None
        } else {
            Some(delimiter.to_string())
        };

        let list_results = match bucket.list(prefix.to_string(), delimiter_opt.clone()).await {
            Ok(res) => res,
            Err(e) => {
                let err_str = e.to_string();
                if err_str.contains("serde xml") || err_str.contains("xml") || err_str.contains("DeError") {
                    // Diagnostic connection test: fetch a nonexistent dummy key to determine if it is a credential, endpoint or DNS issue.
                    match bucket.get_object("shipyard-connection-test-dummy-key-xyz").await {
                        Ok(res) => {
                            let code = res.status_code();
                            let body = res.to_string().unwrap_or_else(|_| "".into());
                            
                            // If code is 404, check if it's a valid S3 NoSuchKey response.
                            // A generic web server 404 (e.g. wrong path/endpoint routing) means path style is misconfigured.
                            if code == 404 {
                                if !body.contains("NoSuchKey") && !body.contains("NoSuchBucket") {
                                    return Err(StorageError::Backend(format!(
                                        "S3 connection failed (HTTP 404 Not Found): S3 API not found at endpoint. Please check if your S3 endpoint URL or bucket name is correct, and if virtual-host style requests are supported. Response: {}",
                                        body
                                    )));
                                }
                            } else if code >= 300 {
                                return Err(StorageError::Backend(format!(
                                    "S3 connection failed (HTTP {}): {}. Please verify your S3 credentials, bucket name, and region.",
                                    code, body
                                )));
                            } else if code == 200 {
                                let trimmed = body.trim();
                                if trimmed.starts_with("<html") || trimmed.starts_with("<!DOCTYPE") || trimmed.contains("<html") {
                                    return Err(StorageError::Backend(
                                        "S3 endpoint returned an HTML page instead of S3 API response. Please verify that your S3 endpoint URL and port are correct and pointing to the S3 API.".to_string()
                                    ));
                                }
                            }
                        }
                        Err(s3::error::S3Error::HttpFailWithBody(code, body)) => {
                            return Err(StorageError::Backend(format!(
                                "S3 connection failed (HTTP {}): {}. Please verify your S3 credentials, bucket name, and region.",
                                code, body
                            )));
                        }
                        Err(s3::error::S3Error::HttpFail) => {
                            return Err(StorageError::Backend(
                                "S3 connection failed with HTTP error. Please verify your S3 credentials and bucket name.".to_string()
                            ));
                        }
                        Err(s3::error::S3Error::Reqwest(re)) => {
                            return Err(StorageError::Backend(format!(
                                "S3 network connection failed: {}. Please check if the S3 endpoint is reachable.",
                                re
                            )));
                        }
                        Err(conn_err) => {
                            let conn_err_str = conn_err.to_string();
                            if !conn_err_str.contains("404") && !conn_err_str.contains("HttpFailWithBody(404") {
                                return Err(StorageError::Backend(format!(
                                    "S3 diagnostic connection error: {}. Please check your S3 configuration.",
                                    conn_err
                                )));
                            }
                        }
                    }
                }
                return Err(StorageError::Backend(e.to_string()));
            }
        };

        let mut objects = Vec::new();
        let mut common_prefixes = Vec::new();
        for res in list_results {
            for obj in res.contents {
                objects.push(super::StorageObject {
                    key: obj.key,
                    size: obj.size,
                    last_modified: Some(obj.last_modified),
                });
            }
            if let Some(prefixes) = res.common_prefixes {
                for pref in prefixes {
                    common_prefixes.push(pref.prefix);
                }
            }
        }

        Ok(super::StorageListResult {
            objects,
            common_prefixes,
        })
    }
}

/// Stub when s3 feature is disabled — prevents compilation errors on import.
#[cfg(not(feature = "s3"))]
pub struct S3Storage;

#[cfg(not(feature = "s3"))]
impl S3Storage {
    pub async fn new(
        _endpoint: &str,
        _bucket: &str,
        _access_key: &str,
        _secret_key: &str,
        _region: &str,
        _path_style: Option<bool>,
    ) -> Result<Self, StorageError> {
        Err(StorageError::Backend(
            "S3 support not compiled in (enable the `s3` feature)".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_s3_endpoint_and_bucket;

    #[test]
    fn normalizes_trailing_bucket_path_from_endpoint() {
        let (ep, bkt) = normalize_s3_endpoint_and_bucket(
            " https://s3.example.com/shipyard-registry/ ",
            " shipyard-registry/ ",
        );
        assert_eq!(ep, "https://s3.example.com");
        assert_eq!(bkt, "shipyard-registry");
    }

    #[test]
    fn preserves_clean_endpoint_and_subdomain_style() {
        let (ep, bkt) = normalize_s3_endpoint_and_bucket(
            "https://shipyard-registry.s3.example.com/",
            "shipyard-registry",
        );
        assert_eq!(ep, "https://shipyard-registry.s3.example.com");
        assert_eq!(bkt, "shipyard-registry");
    }

    #[test]
    fn retry_helpers_classify_statuses_and_cap_backoff() {
        assert!(super::is_retryable_s3_status(503));
        assert!(super::is_retryable_s3_status(429));
        assert!(super::is_retryable_s3_status(500));
        assert!(super::is_retryable_s3_status(502));
        assert!(super::is_retryable_s3_status(504));
        assert!(super::is_retryable_s3_status(408));
        assert!(!super::is_retryable_s3_status(400));
        assert!(!super::is_retryable_s3_status(403));
        assert!(!super::is_retryable_s3_status(404));

        assert_eq!(super::retry_backoff(0), std::time::Duration::from_millis(250));
        assert_eq!(super::retry_backoff(1), std::time::Duration::from_millis(500));
        assert_eq!(super::retry_backoff(2), std::time::Duration::from_millis(1000));
        assert_eq!(super::retry_backoff(3), std::time::Duration::from_millis(2000));
        assert_eq!(super::retry_backoff(4), std::time::Duration::from_millis(3000));
        assert_eq!(super::retry_backoff(10), std::time::Duration::from_millis(3000));
    }
}
