use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Result;

/// Bytes to store plus descriptive metadata. The domain-level `Media` record
/// is created only after a successful `put`.
#[derive(Debug, Clone)]
pub struct PutMedia {
    pub file_name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredObject {
    /// Opaque provider key. Never a client-supplied path.
    pub key: String,
    pub content_hash: String,
    pub byte_size: u64,
    pub mime_type: String,
}

/// Binary media storage, separate from the genealogical repository.
#[async_trait]
pub trait MediaStore: Send + Sync {
    async fn put(&self, media: PutMedia) -> Result<StoredObject>;
    async fn get(&self, key: &str) -> Result<Vec<u8>>;
    async fn delete(&self, key: &str) -> Result<bool>;
    async fn exists(&self, key: &str) -> Result<bool>;
    /// Every key currently held by the store. Without enumeration, bytes
    /// that no record references could never be found, backed up or
    /// collected.
    async fn list_keys(&self) -> Result<Vec<String>>;
    async fn health_check(&self) -> Result<()>;
}

/// Optional semantic index. Deliberately not implemented in the MVP; the
/// trait documents the expected shape for future providers.
#[async_trait]
pub trait EmbeddingStore: Send + Sync {
    async fn upsert(
        &self,
        entity_kind: &str,
        entity_id: &str,
        text: &str,
        vector: Vec<f32>,
    ) -> Result<()>;
    async fn search(&self, vector: &[f32], limit: u32) -> Result<Vec<EmbeddingHit>>;
    async fn delete(&self, entity_kind: &str, entity_id: &str) -> Result<bool>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingHit {
    pub entity_kind: String,
    pub entity_id: String,
    pub score: f32,
}
