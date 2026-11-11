//! Local filesystem media store.
//!
//! Objects are stored content-addressed under `<root>/<first two hash chars>/<sha256>`.
//! No user-supplied path ever reaches the filesystem: keys are validated as
//! lowercase SHA-256 prefixes. Writes go through a temporary file and an
//! atomic rename.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use genea_storage_api::{MediaStore, PutMedia, Result, StorageError, StoredObject};
use sha2::{Digest, Sha256};
use tracing::{debug, info};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct LocalMediaStore {
    root: PathBuf,
}

impl LocalMediaStore {
    pub async fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        tokio::fs::create_dir_all(root.join("tmp")).await?;
        info!(path = %root.display(), "opened local media store");
        Ok(Self { root })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn object_path(&self, key: &str) -> Result<PathBuf> {
        let (prefix, hash) = key.split_once('/').ok_or_else(|| {
            StorageError::invalid("media key must have the form <2 hex>/<64 hex>")
        })?;
        if prefix.len() != 2
            || !prefix
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(StorageError::invalid(
                "media key must be a lowercase content hash",
            ));
        }
        Ok(self.root.join(prefix).join(hash))
    }

    fn make_key(hash: &str) -> String {
        format!("{}/{}", &hash[..2], hash)
    }
}

#[async_trait]
impl MediaStore for LocalMediaStore {
    async fn put(&self, media: PutMedia) -> Result<StoredObject> {
        if media.mime_type.trim().is_empty() || !media.mime_type.contains('/') {
            return Err(StorageError::invalid("invalid media MIME type"));
        }
        let hash = hex::encode(Sha256::digest(&media.bytes));
        let key = Self::make_key(&hash);
        let destination = self.object_path(&key)?;
        let byte_size = u64::try_from(media.bytes.len()).unwrap_or(u64::MAX);

        if destination.exists() {
            debug!(key, "media object already exists (deduplicated)");
            return Ok(StoredObject {
                key,
                content_hash: hash,
                byte_size,
                mime_type: media.mime_type,
            });
        }

        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let temp_name = format!(
            "{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos()),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let temporary = self.root.join("tmp").join(temp_name);
        if let Err(error) = tokio::fs::write(&temporary, &media.bytes).await {
            let _ = tokio::fs::remove_file(&temporary).await;
            return Err(StorageError::Io(error));
        }
        match tokio::fs::rename(&temporary, &destination).await {
            Ok(()) => {}
            Err(error) if destination.exists() => {
                // Another writer stored the same content concurrently.
                let _ = tokio::fs::remove_file(&temporary).await;
                debug!(key, %error, "concurrent media write resolved by existing object");
            }
            Err(error) => {
                let _ = tokio::fs::remove_file(&temporary).await;
                return Err(StorageError::Io(error));
            }
        }

        debug!(key, byte_size, "stored media object");
        Ok(StoredObject {
            key,
            content_hash: hash,
            byte_size,
            mime_type: media.mime_type,
        })
    }

    async fn get(&self, key: &str) -> Result<Vec<u8>> {
        let path = self.object_path(key)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(StorageError::not_found("media object", key))
            }
            Err(error) => Err(StorageError::Io(error)),
        }
    }

    async fn delete(&self, key: &str) -> Result<bool> {
        let path = self.object_path(key)?;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(StorageError::Io(error)),
        }
    }

    async fn exists(&self, key: &str) -> Result<bool> {
        let path = self.object_path(key)?;
        path.try_exists().map_err(StorageError::Io)
    }

    async fn health_check(&self) -> Result<()> {
        let probe = self.root.join("tmp").join(".genea-health-check");
        tokio::fs::write(&probe, b"ok").await?;
        tokio::fs::remove_file(&probe).await?;
        Ok(())
    }
}
