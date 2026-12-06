//! Storage provider contracts for genea.
//!
//! The contracts are split by concern on purpose: genealogical data, media
//! bytes, conversation history, proposals and search. A provider may implement
//! several of them (the `SQLite` provider does), but no consumer depends on a
//! monolith.

#![forbid(unsafe_code)]

pub mod conformance;
pub mod conversation;
pub mod error;
pub mod media;
pub mod page;
pub mod proposal;
pub mod repository;
pub mod search;

pub use conversation::{Conversation, ConversationStore, Message, MessageRole};
pub use error::{Result, StorageError};
pub use media::{EmbeddingHit, EmbeddingStore, MediaStore, PutMedia, StoredObject};
pub use page::{Page, PageRequest};
pub use proposal::{Proposal, ProposalStatus, ProposalStore};
pub use repository::{
    ArchivedEntity, AuditEntry, AuditRecord, EventFilter, GenealogyRepository, MediaLink,
    PersonFilter, ReindexReport, StoreSnapshot, StoreStats, WriteBatch, WriteOp,
};
pub use search::{SearchHit, SearchProvider, SearchRequest};
