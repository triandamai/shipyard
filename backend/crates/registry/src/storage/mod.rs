use std::pin::Pin;
use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use thiserror::Error;

pub mod local;
pub mod s3;

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, StorageError>> + Send>>;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("object not found: {0}")]
    NotFound(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("storage backend error: {0}")]
    Backend(String),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StorageObject {
    pub key: String,
    pub size: u64,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StorageListResult {
    pub objects: Vec<StorageObject>,
    pub common_prefixes: Vec<String>,
}

#[async_trait]
pub trait StorageBackend: Send + Sync {
    /// Write bytes to the given key. Overwrites if key already exists.
    async fn put(&self, key: &str, data: Bytes) -> Result<(), StorageError>;

    /// Stream bytes from the given key.
    async fn get(&self, key: &str) -> Result<ByteStream, StorageError>;

    /// Read entire object into memory. Convenience wrapper over `get`.
    async fn get_bytes(&self, key: &str) -> Result<Bytes, StorageError> {
        use futures::TryStreamExt;
        let stream = self.get(key).await?;
        let chunks: Vec<Bytes> = stream.try_collect().await?;
        let total: usize = chunks.iter().map(|b| b.len()).sum();
        let mut out = bytes::BytesMut::with_capacity(total);
        for chunk in chunks {
            out.extend_from_slice(&chunk);
        }
        Ok(out.freeze())
    }

    /// Delete the object at the given key. No-op if not found.
    async fn delete(&self, key: &str) -> Result<(), StorageError>;

    /// Return true if the key exists.
    async fn exists(&self, key: &str) -> Result<bool, StorageError>;

    /// Return the size in bytes of the object at the given key.
    async fn size(&self, key: &str) -> Result<u64, StorageError>;

    /// List objects/common prefixes under a prefix with delimiter.
    async fn list(&self, prefix: &str, delimiter: &str) -> Result<StorageListResult, StorageError>;

    /// Write all bytes from `stream` to `key`, overwriting any existing object,
    /// and return the total bytes written. Unlike `append_stream`, this never
    /// reads an existing object first.
    async fn put_stream(&self, key: &str, mut stream: ByteStream) -> Result<u64, StorageError> {
        use futures::StreamExt;
        let mut buf = bytes::BytesMut::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if !chunk.is_empty() {
                buf.extend_from_slice(&chunk);
            }
        }
        let total = buf.len() as u64;
        self.put(key, buf.freeze()).await?;
        Ok(total)
    }

    /// Append all bytes from `stream` to `key` (creating it if missing) and
    /// return the resulting total size in bytes.
    ///
    /// Local filesystem backends override this to stream directly to disk in
    /// constant memory instead of buffering the entire object in RAM.
    async fn append_stream(&self, key: &str, mut stream: ByteStream) -> Result<u64, StorageError> {
        use futures::StreamExt;
        let mut incoming = bytes::BytesMut::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if !chunk.is_empty() {
                incoming.extend_from_slice(&chunk);
            }
        }
        if incoming.is_empty() {
            return match self.size(key).await {
                Ok(sz) => Ok(sz),
                Err(StorageError::NotFound(_)) => Ok(0),
                Err(e) => Err(e),
            };
        }

        let existing = match self.get_bytes(key).await {
            Ok(b) => b,
            Err(StorageError::NotFound(_)) => Bytes::new(),
            Err(e) => return Err(e),
        };
        let mut combined = bytes::BytesMut::with_capacity(existing.len() + incoming.len());
        combined.extend_from_slice(&existing);
        combined.extend_from_slice(&incoming);
        let total = combined.len() as u64;
        self.put(key, combined.freeze()).await?;
        Ok(total)
    }

    /// Compute `("sha256:<hex>", size_bytes)` for `key` without loading the
    /// entire object into memory.
    async fn sha256_and_size(&self, key: &str) -> Result<(String, u64), StorageError> {
        use futures::StreamExt;
        use sha2::{Digest, Sha256};

        let mut stream = self.get(key).await?;
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            total += chunk.len() as u64;
            hasher.update(&chunk);
        }
        Ok((format!("sha256:{}", hex::encode(hasher.finalize())), total))
    }

    /// Move `src` to `dst` (overwriting `dst` if needed and removing `src`).
    ///
    /// Local filesystem backends override this to perform an O(1) atomic rename.
    async fn move_object(&self, src: &str, dst: &str) -> Result<(), StorageError> {
        let data = self.get_bytes(src).await?;
        self.put(dst, data).await?;
        let _ = self.delete(src).await;
        Ok(())
    }
}

/// Returns `true` iff `digest` is a valid `sha256:<64-hex-chars>` digest.
pub fn is_valid_sha256_digest(digest: &str) -> bool {
    let Some(hex) = digest.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Canonical storage key for a content-addressed blob.
/// Format: `blobs/<algo>/<first2>/<hex>`
/// The first2 prefix shards large local directories.
pub fn blob_key(digest: &str) -> String {
    // digest is "sha256:<hex>" — strip the algo prefix
    let hex = digest.splitn(2, ':').nth(1).unwrap_or(digest);
    let prefix = hex.get(..2).unwrap_or(hex);
    format!("blobs/sha256/{}/{}", prefix, hex)
}

/// Temporary key for an in-progress chunked upload session.
pub fn upload_key(session_id: &str) -> String {
    format!("uploads/{}", session_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_key_shards_by_first_two_hex_chars() {
        let digest = "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        assert_eq!(
            blob_key(digest),
            "blobs/sha256/ab/abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        );
    }

    #[test]
    fn blob_key_strips_only_the_algo_prefix() {
        // rfind-free splitn(2, ':') means only the FIRST colon is treated as the
        // algo separator — the hex payload itself never contains one, but this
        // documents that a second colon (if it ever appeared) would stay in the key.
        let digest = "sha256:aa11";
        assert_eq!(blob_key(digest), "blobs/sha256/aa/aa11");
    }

    #[test]
    fn blob_key_handles_short_digest_without_panicking() {
        assert_eq!(blob_key("sha256:a"), "blobs/sha256/a/a");
        assert_eq!(blob_key("sha256:"), "blobs/sha256//");
        assert_eq!(blob_key(""), "blobs/sha256//");
    }

    #[test]
    fn validates_sha256_digests() {
        let valid = "sha256:c006b9f61294d288bbcbcc49afd610d6dbf50f445aec5894c38de8e0eb8b3895";
        assert!(is_valid_sha256_digest(valid));
        assert!(is_valid_sha256_digest(&valid.to_uppercase().replace("SHA256:", "sha256:")));
        assert!(!is_valid_sha256_digest("sha256:c006b9f6"));
        assert!(!is_valid_sha256_digest("md5:c006b9f61294d288bbcbcc49afd610d6dbf50f445aec5894c38de8e0eb8b3895"));
        assert!(!is_valid_sha256_digest("sha256:g006b9f61294d288bbcbcc49afd610d6dbf50f445aec5894c38de8e0eb8b3895"));
        assert!(!is_valid_sha256_digest("latest"));
    }

    #[test]
    fn upload_key_prefixes_the_session_id() {
        assert_eq!(upload_key("abc-123"), "uploads/abc-123");
    }
}
