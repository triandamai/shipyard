use std::path::PathBuf;
use async_trait::async_trait;
use bytes::Bytes;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use futures::StreamExt;

use super::{ByteStream, StorageBackend, StorageError};

/// Local filesystem storage backend.
/// All objects are written under `base_dir` using the supplied key as a relative path.
#[derive(Debug, Clone)]
pub struct LocalStorage {
    base_dir: PathBuf,
}

impl LocalStorage {
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self { base_dir: base_dir.into() }
    }

    fn full_path(&self, key: &str) -> PathBuf {
        // Prevent path traversal: strip any leading / and collapse ..
        let safe: PathBuf = key
            .split('/')
            .filter(|s| !s.is_empty() && *s != "..")
            .collect();
        self.base_dir.join(safe)
    }
}

#[async_trait]
impl StorageBackend for LocalStorage {
    async fn put(&self, key: &str, data: Bytes) -> Result<(), StorageError> {
        let path = self.full_path(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::File::create(&path).await?;
        file.write_all(&data).await?;
        file.flush().await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<ByteStream, StorageError> {
        let path = self.full_path(key);
        if !path.exists() {
            return Err(StorageError::NotFound(key.to_string()));
        }
        let file = tokio::fs::File::open(&path).await?;
        let stream = ReaderStream::new(file)
            .map(|r| r.map_err(StorageError::Io));
        Ok(Box::pin(stream))
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        let path = self.full_path(key);
        if path.exists() {
            tokio::fs::remove_file(&path).await?;
        }
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.full_path(key).exists())
    }

    async fn size(&self, key: &str) -> Result<u64, StorageError> {
        let path = self.full_path(key);
        let meta = tokio::fs::metadata(&path).await
            .map_err(|_| StorageError::NotFound(key.to_string()))?;
        Ok(meta.len())
    }

    async fn list(&self, prefix: &str, delimiter: &str) -> Result<super::StorageListResult, StorageError> {
        let path = self.full_path(prefix);
        let mut objects = Vec::new();
        let mut common_prefixes = Vec::new();

        if path.is_dir() {
            let mut dirs_to_visit = vec![(path.clone(), prefix.trim_end_matches('/').to_string())];
            while let Some((curr_dir, curr_prefix)) = dirs_to_visit.pop() {
                let mut entries = tokio::fs::read_dir(&curr_dir).await?;
                while let Some(entry) = entries.next_entry().await? {
                    let file_type = entry.file_type().await?;
                    let file_name = entry.file_name().to_string_lossy().to_string();

                    // Construct the virtual key (relative path from root)
                    let relative_key = if curr_prefix.is_empty() {
                        file_name.clone()
                    } else {
                        format!("{}/{}", curr_prefix, file_name)
                    };

                    if file_type.is_dir() {
                        if delimiter.is_empty() {
                            dirs_to_visit.push((entry.path(), relative_key));
                        } else {
                            common_prefixes.push(format!("{}/", relative_key));
                        }
                    } else {
                        let metadata = entry.metadata().await?;
                        let size = metadata.len();
                        let last_modified = metadata.modified().ok().map(|t| {
                            let datetime: chrono::DateTime<chrono::Utc> = t.into();
                            datetime.to_rfc3339()
                        });
                        objects.push(super::StorageObject {
                            key: relative_key,
                            size,
                            last_modified,
                        });
                    }
                }
            }
        } else if path.is_file() {
            let metadata = tokio::fs::metadata(&path).await?;
            let size = metadata.len();
            let last_modified = metadata.modified().ok().map(|t| {
                let datetime: chrono::DateTime<chrono::Utc> = t.into();
                datetime.to_rfc3339()
            });
            objects.push(super::StorageObject {
                key: prefix.to_string(),
                size,
                last_modified,
            });
        }

        objects.sort_by(|a, b| a.key.cmp(&b.key));
        common_prefixes.sort();

        Ok(super::StorageListResult {
            objects,
            common_prefixes,
        })
    }

    async fn put_stream(&self, key: &str, mut stream: ByteStream) -> Result<u64, StorageError> {
        let path = self.full_path(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let file = tokio::fs::File::create(&path).await?;
        let mut writer = tokio::io::BufWriter::with_capacity(256 * 1024, file);
        let mut total: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if !chunk.is_empty() {
                writer.write_all(&chunk).await?;
                total += chunk.len() as u64;
            }
        }
        writer.flush().await?;
        Ok(total)
    }

    async fn append_stream(&self, key: &str, mut stream: ByteStream) -> Result<u64, StorageError> {
        let path = self.full_path(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        let mut writer = tokio::io::BufWriter::with_capacity(256 * 1024, file);
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if !chunk.is_empty() {
                writer.write_all(&chunk).await?;
            }
        }
        writer.flush().await?;
        let file = writer.into_inner();
        let meta = file.metadata().await?;
        Ok(meta.len())
    }

    async fn sha256_and_size(&self, key: &str) -> Result<(String, u64), StorageError> {
        let path = self.full_path(key);
        let key_owned = key.to_string();
        tokio::task::spawn_blocking(move || {
            use sha2::{Digest, Sha256};
            use std::io::Read;

            let mut file = std::fs::File::open(&path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    StorageError::NotFound(key_owned)
                } else {
                    StorageError::Io(e)
                }
            })?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            let mut total: u64 = 0;
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            Ok((format!("sha256:{}", hex::encode(hasher.finalize())), total))
        })
        .await
        .map_err(|e| StorageError::Backend(format!("sha256 task failed: {e}")))?
    }

    async fn move_object(&self, src: &str, dst: &str) -> Result<(), StorageError> {
        let src_path = self.full_path(src);
        let dst_path = self.full_path(dst);
        if let Some(parent) = dst_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        match tokio::fs::rename(&src_path, &dst_path).await {
            Ok(()) => Ok(()),
            Err(_) => {
                // Cross-filesystem fallback (EXDEV): stream copy then remove source.
                tokio::fs::copy(&src_path, &dst_path).await?;
                let _ = tokio::fs::remove_file(&src_path).await;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_local_storage_list_delimited_and_recursive() {
        let dir = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(dir.path());

        storage.put("root.txt", Bytes::from("root")).await.unwrap();
        storage.put("folder/a.txt", Bytes::from("a")).await.unwrap();
        storage.put("folder/sub/b.txt", Bytes::from("b")).await.unwrap();

        // Delimited list at root: should see root.txt in objects and folder/ in common_prefixes
        let res_delimited = storage.list("", "/").await.unwrap();
        assert_eq!(res_delimited.objects.len(), 1);
        assert_eq!(res_delimited.objects[0].key, "root.txt");
        assert_eq!(res_delimited.common_prefixes, vec!["folder/"]);

        // Recursive list at root: should see all 3 files and 0 common_prefixes
        let res_recursive = storage.list("", "").await.unwrap();
        let keys: Vec<_> = res_recursive.objects.into_iter().map(|o| o.key).collect();
        assert_eq!(keys, vec!["folder/a.txt", "folder/sub/b.txt", "root.txt"]);
        assert!(res_recursive.common_prefixes.is_empty());

        // Recursive list under "folder/": should see both files under folder
        let res_folder = storage.list("folder/", "").await.unwrap();
        let folder_keys: Vec<_> = res_folder.objects.into_iter().map(|o| o.key).collect();
        assert_eq!(folder_keys, vec!["folder/a.txt", "folder/sub/b.txt"]);
    }

    #[tokio::test]
    async fn test_local_storage_streaming_append_digest_and_move() {
        let dir = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(dir.path());

        let s1: ByteStream = Box::pin(futures::stream::iter(vec![
            Ok(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"streaming ")),
        ]));
        let len1 = storage.append_stream("uploads/sess-1", s1).await.unwrap();
        assert_eq!(len1, 16);

        let s2: ByteStream = Box::pin(futures::stream::iter(vec![
            Ok(Bytes::from_static(b"world!")),
        ]));
        let len2 = storage.append_stream("uploads/sess-1", s2).await.unwrap();
        assert_eq!(len2, 22);

        let (digest, size) = storage.sha256_and_size("uploads/sess-1").await.unwrap();
        assert_eq!(size, 22);
        assert_eq!(digest, crate::blobs::compute_digest(b"hello streaming world!"));

        let dst = super::super::blob_key(&digest);
        storage.move_object("uploads/sess-1", &dst).await.unwrap();
        assert!(!storage.exists("uploads/sess-1").await.unwrap());
        assert!(storage.exists(&dst).await.unwrap());
        assert_eq!(storage.get_bytes(&dst).await.unwrap(), Bytes::from_static(b"hello streaming world!"));
    }
}
