use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use genea_domain::{
    Assertion, AssertionId, EntityKind, Event, EventId, Media, MediaId, MediaTarget, Person,
    PersonId, Relationship, RelationshipId, Sex, Source, SourceId, SubjectRef,
};
use serde::{Deserialize, Serialize};

use crate::error::{Result, StorageError};
use crate::page::{Page, PageRequest};

/// A single atomic write applied by a provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WriteOp {
    InsertPerson(Person),
    UpdatePerson {
        person: Person,
        expected_revision: u64,
    },
    DeletePerson {
        id: PersonId,
        expected_revision: u64,
    },
    InsertEvent(Event),
    UpdateEvent {
        event: Event,
        expected_revision: u64,
    },
    DeleteEvent {
        id: EventId,
        expected_revision: u64,
    },
    InsertRelationship(Relationship),
    UpdateRelationship {
        relationship: Relationship,
        expected_revision: u64,
    },
    DeleteRelationship {
        id: RelationshipId,
        expected_revision: u64,
    },
    InsertSource(Source),
    UpdateSource {
        source: Source,
        expected_revision: u64,
    },
    DeleteSource {
        id: SourceId,
        expected_revision: u64,
    },
    InsertAssertion(Assertion),
    UpdateAssertion {
        assertion: Assertion,
        expected_revision: u64,
    },
    DeleteAssertion {
        id: AssertionId,
        expected_revision: u64,
    },
    InsertMedia(Media),
    UpdateMedia {
        media: Media,
        expected_revision: u64,
    },
    DeleteMedia {
        id: MediaId,
        expected_revision: u64,
    },
    LinkMedia {
        media_id: MediaId,
        target: MediaTarget,
    },
    UnlinkMedia {
        media_id: MediaId,
        target: MediaTarget,
    },
}

/// Audit entry written in the same transaction as the data changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: DateTime<Utc>,
    /// `user`, `ai:<provider>`, `extension:<id>`, `import:<name>`, ...
    pub actor: String,
    /// Stable action code, e.g. `person.create`, `assertion.attach_source`.
    pub action: String,
    pub entity_kind: EntityKind,
    pub entity_id: String,
    pub details: serde_json::Value,
}

impl AuditEntry {
    #[must_use]
    pub fn new(
        at: DateTime<Utc>,
        actor: impl Into<String>,
        action: impl Into<String>,
        entity_kind: EntityKind,
        entity_id: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self {
            at,
            actor: actor.into(),
            action: action.into(),
            entity_kind,
            entity_id: entity_id.into(),
            details,
        }
    }
}

/// A batch of operations committed atomically.
///
/// Providers must apply all operations and all audit entries in one
/// transaction, or none at all. This is the transaction boundary of the
/// storage contract.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WriteBatch {
    pub operations: Vec<WriteOp>,
    pub audit: Vec<AuditEntry>,
}

impl WriteBatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, operation: WriteOp) {
        self.operations.push(operation);
    }

    pub fn audit(&mut self, entry: AuditEntry) {
        self.audit.push(entry);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.operations.is_empty() && self.audit.is_empty()
    }
}

/// Filters for person lists. Text is matched case-insensitively against all
/// recorded names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonFilter {
    pub text: Option<String>,
    pub sex: Option<Sex>,
}

impl PersonFilter {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            sex: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventFilter {
    pub person_id: Option<PersonId>,
    /// Typed, so a misspelt kind cannot silently match nothing.
    pub kind: Option<genea_domain::EventKind>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreStats {
    pub people: u64,
    pub events: u64,
    pub relationships: u64,
    pub sources: u64,
    pub assertions: u64,
    pub media: u64,
    pub schema_version: u32,
}

/// Summary of an entity hidden in the logical trash/archive.
///
/// The complete entity remains in its normal table and can still be fetched by
/// identifier. This summary is intentionally small so the trash can be listed
/// across all entity kinds without exposing a union of incompatible payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedEntity {
    pub kind: EntityKind,
    pub id: String,
    pub title: String,
    pub archived_at: DateTime<Utc>,
    pub archive_reason: Option<String>,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub id: i64,
    pub at: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub entity_kind: EntityKind,
    pub entity_id: String,
    pub details: serde_json::Value,
}

/// Complete structured snapshot used by exports. Unlike normal list methods,
/// it deliberately includes archived rows and dependent rows hidden from the
/// active workspace, so exporting cannot silently discard recoverable data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreSnapshot {
    pub people: Vec<Person>,
    pub events: Vec<Event>,
    pub relationships: Vec<Relationship>,
    pub sources: Vec<Source>,
    pub assertions: Vec<Assertion>,
    pub media: Vec<Media>,
    /// Media → target associations. They live outside the media payload, so
    /// a snapshot without them would silently lose every attachment.
    #[serde(default)]
    pub media_links: Vec<MediaLink>,
}

/// One association between a media object and the entity it documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaLink {
    pub media_id: MediaId,
    pub target: MediaTarget,
}

impl StoreSnapshot {
    /// Targets of one media object, in snapshot order.
    #[must_use]
    pub fn targets_of(&self, media: &MediaId) -> Vec<MediaTarget> {
        self.media_links
            .iter()
            .filter(|link| &link.media_id == media)
            .map(|link| link.target.clone())
            .collect()
    }
}

/// Contract for structured genealogical storage.
///
/// Deliberately narrow and entity-oriented. Providers implement atomic
/// batches, optimistic concurrency, pagination, referential integrity and
/// audit persistence. They do not contain domain rules.
/// Rows rebuilt per table by [`GenealogyRepository::reindex`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ReindexReport {
    pub people: u64,
    pub events: u64,
    pub relationships: u64,
    pub sources: u64,
    pub assertions: u64,
    pub media: u64,
}

#[async_trait]
pub trait GenealogyRepository: Send + Sync {
    /// Applies pending migrations and returns the new schema version.
    async fn migrate(&self) -> Result<u32>;

    /// Recomputes every derived column (`search_text`, `date_sort`, …) from
    /// the stored payloads. These columns are written once at insert/update
    /// time; when the normalisation logic is corrected, rows written before
    /// stay silently unsearchable until a reindex. Revisions, timestamps and
    /// the audit log are untouched: this is a rewrite of redundant data.
    async fn reindex(&self) -> Result<ReindexReport>;

    /// Current schema version (0 when the store is not initialised).
    async fn schema_version(&self) -> Result<u32>;

    /// Applies a write batch atomically. Returns the number of operations.
    async fn commit(&self, batch: WriteBatch) -> Result<usize>;

    async fn get_person(&self, id: &PersonId) -> Result<Option<Person>>;
    async fn list_people(&self, filter: &PersonFilter, page: PageRequest) -> Result<Page<Person>>;
    async fn count_people(&self) -> Result<u64>;

    async fn get_event(&self, id: &EventId) -> Result<Option<Event>>;
    async fn list_events(&self, filter: &EventFilter, page: PageRequest) -> Result<Page<Event>>;
    async fn events_for_person(&self, person: &PersonId, page: PageRequest) -> Result<Page<Event>>;

    async fn get_relationship(&self, id: &RelationshipId) -> Result<Option<Relationship>>;
    async fn list_relationships(&self, page: PageRequest) -> Result<Page<Relationship>>;
    async fn relationships_for_person(
        &self,
        person: &PersonId,
        page: PageRequest,
    ) -> Result<Page<Relationship>>;

    /// Every relationship involving at least one of `people`, deduplicated.
    /// The default loops over the per-person contract; backends with cheaper
    /// `IN` queries override it so tree-like traversals do not pay one
    /// round-trip per node.
    async fn relationships_for_people(&self, people: &[PersonId]) -> Result<Vec<Relationship>> {
        let mut seen = std::collections::HashSet::new();
        let mut relationships = Vec::new();
        for person in people {
            let page = self
                .relationships_for_person(person, PageRequest::first(PageRequest::MAX_LIMIT))
                .await?;
            for relationship in page.items {
                if seen.insert(relationship.id.clone()) {
                    relationships.push(relationship);
                }
            }
        }
        Ok(relationships)
    }

    /// Every non-archived event involving at least one of `people`,
    /// deduplicated. Same batching rationale as [`relationships_for_people`].
    async fn events_for_people(&self, people: &[PersonId]) -> Result<Vec<Event>> {
        let mut seen = std::collections::HashSet::new();
        let mut events = Vec::new();
        for person in people {
            let page = self
                .events_for_person(person, PageRequest::first(PageRequest::MAX_LIMIT))
                .await?;
            for event in page.items {
                if seen.insert(event.id.clone()) {
                    events.push(event);
                }
            }
        }
        Ok(events)
    }

    /// People for the given ids, in no guaranteed order; missing ids are
    /// simply absent. The default loops over `get_person`.
    async fn people_by_ids(&self, ids: &[PersonId]) -> Result<Vec<Person>> {
        let mut people = Vec::new();
        for id in ids {
            if let Some(person) = self.get_person(id).await? {
                people.push(person);
            }
        }
        Ok(people)
    }

    async fn get_source(&self, id: &SourceId) -> Result<Option<Source>>;
    async fn list_sources(&self, page: PageRequest) -> Result<Page<Source>>;

    async fn get_assertion(&self, id: &AssertionId) -> Result<Option<Assertion>>;
    async fn list_assertions(&self, page: PageRequest) -> Result<Page<Assertion>>;
    async fn assertions_for(&self, subject: &SubjectRef) -> Result<Vec<Assertion>>;
    async fn assertions_for_source(&self, source: &SourceId) -> Result<Vec<Assertion>>;

    async fn get_media(&self, id: &MediaId) -> Result<Option<Media>>;
    async fn list_media(&self, page: PageRequest) -> Result<Page<Media>>;
    async fn media_for_target(&self, target: &MediaTarget) -> Result<Vec<Media>>;
    async fn targets_for_media(&self, media: &MediaId) -> Result<Vec<MediaTarget>>;

    /// Lists entities hidden in the logical trash, newest archive first.
    async fn list_archived(&self, page: PageRequest) -> Result<Page<ArchivedEntity>>;

    /// Complete unfiltered structured snapshot for portable exports.
    async fn snapshot(&self) -> Result<StoreSnapshot>;

    async fn recent_audit(&self, limit: u32) -> Result<Vec<AuditRecord>>;
    async fn audit_for(&self, kind: EntityKind, id: &str) -> Result<Vec<AuditRecord>>;
    /// Returns the person ID only when the actor's creation audit identifies one person.
    async fn person_created_by(&self, actor: &str) -> Result<Option<PersonId>>;

    async fn stats(&self) -> Result<StoreStats>;

    async fn health_check(&self) -> Result<()>;

    /// Provider-specific consistent backup. Default: unsupported.
    async fn backup_to(&self, destination: &Path) -> Result<()> {
        let _ = destination;
        Err(StorageError::unsupported(
            "this repository does not expose an online backup operation",
        ))
    }
}
