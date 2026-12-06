use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use base64::Engine as _;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use genea_domain::{
    Assertion, AssertionId, AssertionStatus, EntityKind, Event, EventId, Media, MediaId,
    MediaTarget, Person, PersonId, Relationship, RelationshipId, RelationshipKind,
    RelationshipRole, Source, SourceId, SubjectRef,
};
use genea_storage_api::{
    AuditEntry, Conversation, ConversationStore, GenealogyRepository, MediaStore, Message, Page,
    PageRequest, PersonFilter, Proposal, ProposalStatus, ProposalStore, SearchHit, SearchProvider,
    StoreSnapshot, StoreStats, WriteBatch, WriteOp,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

use crate::actor::Actor;
use crate::clock::{Clock, IdGenerator, SystemClock, UuidGenerator};
use crate::commands::{
    ArchiveEntity, DeletePerson, NewAssertion, NewEvent, NewMedia, NewPerson, NewRelationship,
    NewSource, PURGE_CONFIRMATION, ProposedMutation, PurgeEntity, RestoreEntity, StagedMedia,
    UpdateAssertion, UpdateEvent, UpdateMedia, UpdatePerson, UpdateRelationship, UpdateSource,
};
use crate::error::{AppResult, ApplicationError};
use crate::gedcom::{ImportReport, ParsedGedcom};
use crate::json_import::{JsonImportReport, JsonImportStats, PreparedJsonImport};
use crate::types::{
    EventView, PersonDetail, PersonSummary, ProposalView, RelationshipView, TimelineEntry,
    TimelineView, TreeEdge, TreeNode, TreeView,
};
use crate::ui::{UiBus, UiEvent};

/// Length of a normal page when an interface asks for "everything" in a
/// bounded view. Callers can paginate for more.
const DEFAULT_PAGE: PageRequest = PageRequest::first(PageRequest::MAX_LIMIT);

/// Longest ancestor/descendant path rendered by the MVP tree view.
const DEFAULT_DEPTH: u32 = 3;
const MAX_TREE_NODES: usize = 150;

fn filter_export_to_active_workspace(bundle: &mut crate::service::ExportBundle) {
    bundle.people.retain(|person| person.archived_at.is_none());
    bundle.events.retain(|event| event.archived_at.is_none());
    bundle
        .relationships
        .retain(|relationship| relationship.archived_at.is_none());
    bundle.sources.retain(|source| source.archived_at.is_none());
    bundle
        .assertions
        .retain(|assertion| assertion.archived_at.is_none());
    bundle
        .media
        .retain(|entry| entry.media.archived_at.is_none());

    let people: HashSet<String> = bundle
        .people
        .iter()
        .map(|person| person.id.as_str().to_owned())
        .collect();

    // Mirror the active workspace semantics: rows depending on an archived
    // person are hidden even though they remain recoverable in the database.
    bundle.events.retain(|event| {
        event
            .participants
            .iter()
            .all(|participant| people.contains(participant.person_id.as_str()))
    });
    bundle.relationships.retain(|relationship| {
        relationship
            .participants
            .iter()
            .all(|participant| people.contains(participant.person_id.as_str()))
    });

    let events: HashSet<String> = bundle
        .events
        .iter()
        .map(|event| event.id.as_str().to_owned())
        .collect();
    let relationships: HashSet<String> = bundle
        .relationships
        .iter()
        .map(|relationship| relationship.id.as_str().to_owned())
        .collect();
    let sources: HashSet<String> = bundle
        .sources
        .iter()
        .map(|source| source.id.as_str().to_owned())
        .collect();
    let active_media: HashSet<String> = bundle
        .media
        .iter()
        .map(|entry| entry.media.id.as_str().to_owned())
        .collect();

    bundle.assertions.retain_mut(|assertion| {
        assertion
            .source_ids
            .retain(|source_id| sources.contains(source_id.as_str()));
        match &assertion.subject {
            SubjectRef::Person(id) => people.contains(id.as_str()),
            SubjectRef::Event(id) => events.contains(id.as_str()),
            SubjectRef::Relationship(id) => relationships.contains(id.as_str()),
            SubjectRef::Media(id) => active_media.contains(id.as_str()),
        }
    });
    let assertions: HashSet<String> = bundle
        .assertions
        .iter()
        .map(|assertion| assertion.id.as_str().to_owned())
        .collect();

    bundle.media.retain_mut(|entry| {
        entry.targets.retain(|target| match target {
            MediaTarget::Person(id) => people.contains(id.as_str()),
            MediaTarget::Event(id) => events.contains(id.as_str()),
            MediaTarget::Source(id) => sources.contains(id.as_str()),
            MediaTarget::Assertion(id) => assertions.contains(id.as_str()),
        });
        !entry.targets.is_empty()
    });
}

fn normalize_archive_reason(reason: Option<&str>) -> Option<String> {
    reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned)
}

fn ensure_expected_revision(
    actual: u64,
    expected: u64,
    kind: EntityKind,
    id: &str,
) -> AppResult<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(ApplicationError::Conflict(format!(
            "révision obsolète pour {kind} {id} : attendue {expected}, actuelle {actual}"
        )))
    }
}

/// Outcome of a composite backup: where the database copy landed and how
/// much media was exported alongside it.
#[derive(Debug, Clone, Serialize)]
pub struct BackupReport {
    pub database: std::path::PathBuf,
    pub media_files: u64,
    pub media_bytes: u64,
}

pub struct Application {
    repository: Arc<dyn GenealogyRepository>,
    media: Arc<dyn MediaStore>,
    conversations: Arc<dyn ConversationStore>,
    proposals: Arc<dyn ProposalStore>,
    search: Arc<dyn SearchProvider>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    ui: UiBus,
}

impl Application {
    #[must_use]
    pub fn new(
        repository: Arc<dyn GenealogyRepository>,
        media: Arc<dyn MediaStore>,
        conversations: Arc<dyn ConversationStore>,
        proposals: Arc<dyn ProposalStore>,
        search: Arc<dyn SearchProvider>,
    ) -> Self {
        Self {
            repository,
            media,
            conversations,
            proposals,
            search,
            clock: Arc::new(SystemClock),
            ids: Arc::new(UuidGenerator),
            ui: UiBus::default(),
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn with_id_generator(mut self, ids: Arc<dyn IdGenerator>) -> Self {
        self.ids = ids;
        self
    }

    #[must_use]
    pub fn with_ui_bus(mut self, ui: UiBus) -> Self {
        self.ui = ui;
        self
    }

    /// Current time of the injected clock, for callers that build records
    /// outside the service (demo data, conversation messages).
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    #[must_use]
    pub fn ui(&self) -> &UiBus {
        &self.ui
    }

    /// Direct port access, reserved for integration tests: using it bypasses
    /// the archive filter, the audit trail and `UiEvent` publication. New
    /// callers must go through the service methods instead.
    #[doc(hidden)]
    #[must_use]
    pub fn repository(&self) -> &Arc<dyn GenealogyRepository> {
        &self.repository
    }

    /// See [`Self::repository`].
    #[doc(hidden)]
    #[must_use]
    pub fn media_store(&self) -> &Arc<dyn MediaStore> {
        &self.media
    }

    /// Recomputes the derived search columns of the store; see
    /// [`genea_storage_api::GenealogyRepository::reindex`].
    pub async fn reindex(&self) -> AppResult<genea_storage_api::ReindexReport> {
        Ok(self.repository.reindex().await?)
    }

    pub async fn migrate(&self) -> AppResult<u32> {
        Ok(self.repository.migrate().await?)
    }

    pub async fn stats(&self) -> AppResult<StoreStats> {
        Ok(self.repository.stats().await?)
    }

    pub async fn health_check(&self) -> AppResult<()> {
        self.repository.health_check().await?;
        self.media.health_check().await?;
        Ok(())
    }

    /// Composite backup: `destination` is a directory created by this call,
    /// holding `genea.db` (a consistent `VACUUM INTO` copy), every media blob
    /// under `media/` using the store's key layout, and a `manifest.json`.
    /// Backing up the database alone would leave every `Media` record
    /// pointing at bytes a restore could never bring back.
    pub async fn backup(&self, destination: &std::path::Path) -> AppResult<BackupReport> {
        if destination.exists() {
            return Err(ApplicationError::InvalidInput(format!(
                "la destination de sauvegarde existe déjà : {}",
                destination.display()
            )));
        }
        std::fs::create_dir_all(destination)?;
        let database = destination.join("genea.db");
        self.repository.backup_to(&database).await?;

        let mut media_files = 0_u64;
        let mut media_bytes = 0_u64;
        for key in self.media.list_keys().await? {
            let bytes = self.media.get(&key).await?;
            let target = destination.join("media").join(&key);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            media_bytes += bytes.len() as u64;
            std::fs::write(&target, &bytes)?;
            media_files += 1;
        }

        let report = BackupReport {
            database,
            media_files,
            media_bytes,
        };
        let manifest = serde_json::json!({
            "format": "genea-backup",
            "format_version": 1,
            "media_files": report.media_files,
            "media_bytes": report.media_bytes,
        });
        std::fs::write(
            destination.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest)
                .map_err(|error| ApplicationError::Serialization(error.to_string()))?,
        )?;
        info!(path = %destination.display(), media_files, "composite backup written");
        Ok(report)
    }

    // ---------------------------------------------------------------- people

    pub async fn create_person(&self, command: NewPerson, actor: &Actor) -> AppResult<Person> {
        if command.names.is_empty() {
            return Err(ApplicationError::InvalidInput(
                "une personne doit avoir au moins un nom".to_owned(),
            ));
        }
        let now = self.clock.now();
        let id = PersonId::new(self.ids.next_id())?;
        let person = Person::new(id, command.names, command.sex, command.notes, now)?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertPerson(person.clone()));
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "person.create",
            EntityKind::Person,
            person.id.as_str(),
            serde_json::json!({
                "name": person.display_name(),
                "revision": person.revision,
                "source": "application-service",
            }),
        ));
        self.repository.commit(batch).await?;
        debug!(person = %person.id, actor = %actor, "person created");
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Person,
            id: person.id.to_string(),
        });
        Ok(person)
    }

    /// Updates the mutable identity fields of a person with optimistic
    /// concurrency. Relationships, events, assertions and media are deliberately
    /// untouched: they are separate historical claims.
    pub async fn update_person(&self, command: UpdatePerson, actor: &Actor) -> AppResult<Person> {
        let mut person = self.require_person(&command.id).await?;
        ensure_expected_revision(
            person.revision,
            command.expected_revision,
            EntityKind::Person,
            person.id.as_str(),
        )?;
        if command.changes.names.is_empty() {
            return Err(ApplicationError::InvalidInput(
                "une personne doit avoir au moins un nom".to_owned(),
            ));
        }
        let now = self.clock.now();
        person.names = command.changes.names;
        person.sex = command.changes.sex;
        person.notes = command.changes.notes;
        person.touch(now);
        person = person.normalized();
        person.validate()?;

        let mut batch = WriteBatch::new();
        batch.push(WriteOp::UpdatePerson {
            person: person.clone(),
            expected_revision: command.expected_revision,
        });
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "person.update",
            EntityKind::Person,
            person.id.as_str(),
            serde_json::json!({
                "name": person.display_name(),
                "revision": person.revision,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Person,
            id: person.id.to_string(),
        });
        Ok(person)
    }

    /// Compatibility implementation of the pre-release `delete_person`
    /// mutation. Deletion is logical by product decision: the person is moved
    /// to the archive/trash and remains restorable instead of being purged.
    pub async fn delete_person(&self, command: DeletePerson, actor: &Actor) -> AppResult<()> {
        self.archive_entity(
            ArchiveEntity {
                kind: EntityKind::Person,
                id: command.id.to_string(),
                expected_revision: command.expected_revision,
                reason: Some("suppression demandée ; conservation dans la corbeille".to_owned()),
            },
            actor,
        )
        .await
    }

    pub async fn get_person(&self, id: &PersonId) -> AppResult<Option<Person>> {
        Ok(self
            .repository
            .get_person(id)
            .await?
            .filter(|person| person.archived_at.is_none()))
    }

    pub async fn require_person(&self, id: &PersonId) -> AppResult<Person> {
        self.get_person(id)
            .await?
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "personne",
                id: id.to_string(),
            })
    }

    pub async fn list_people(
        &self,
        filter: &PersonFilter,
        page: PageRequest,
    ) -> AppResult<Page<Person>> {
        Ok(self.repository.list_people(filter, page).await?)
    }

    pub async fn search_people(&self, query: &str, limit: u32) -> AppResult<Page<Person>> {
        self.search_people_page(query, PageRequest::first(limit))
            .await
    }

    pub async fn search_people_page(
        &self,
        query: &str,
        page: PageRequest,
    ) -> AppResult<Page<Person>> {
        Ok(self
            .repository
            .list_people(&PersonFilter::text(query), page)
            .await?)
    }

    pub async fn find_person_by_name(&self, query: &str) -> AppResult<Option<Person>> {
        let page = self.search_people(query, 10).await?;
        Ok(page.items.into_iter().next())
    }

    pub async fn search(
        &self,
        query: &str,
        kinds: Vec<EntityKind>,
        page: PageRequest,
    ) -> AppResult<Page<SearchHit>> {
        let request = genea_storage_api::SearchRequest {
            query: query.to_owned(),
            kinds,
            page,
        };
        Ok(self.search.search(&request).await?)
    }

    /// Lists the logical trash. Rows stay in their normal tables and keep their
    /// identifiers, revisions and dependencies; this method only exposes a
    /// small cross-entity summary for restoration.
    pub async fn list_archived(
        &self,
        page: PageRequest,
    ) -> AppResult<Page<genea_storage_api::ArchivedEntity>> {
        Ok(self.repository.list_archived(page).await?)
    }

    /// Archives an entity with optimistic concurrency. This is the product's
    /// ordinary deletion: no row is removed, no foreign key is broken and no
    /// cascade is invented. Restoration is therefore an exact inverse operation.
    pub async fn archive_entity(&self, command: ArchiveEntity, actor: &Actor) -> AppResult<()> {
        let reason = normalize_archive_reason(command.reason.as_deref());
        macro_rules! archive_branch {
            ($id_type:ty, $getter:ident, $variant:ident, $field:ident, $entity_kind:expr, $label:literal) => {{
                let id = <$id_type>::new(&command.id)?;
                let mut entity = self
                    .repository
                    .$getter(&id)
                    .await?
                    .ok_or_else(|| ApplicationError::NotFound {
                        kind: $label,
                        id: command.id.clone(),
                    })?;
                ensure_expected_revision(
                    entity.revision,
                    command.expected_revision,
                    $entity_kind,
                    &command.id,
                )?;
                if entity.archived_at.is_some() {
                    return Err(ApplicationError::Conflict(format!(
                        "{} {} est déjà dans la corbeille",
                        $entity_kind, command.id
                    )));
                }
                let now = self.clock.now();
                entity.archived_at = Some(now);
                entity.archive_reason = reason.clone();
                entity.touch(now);
                entity.validate()?;

                let mut batch = WriteBatch::new();
                batch.push(WriteOp::$variant {
                    $field: entity.clone(),
                    expected_revision: command.expected_revision,
                });
                batch.audit(AuditEntry::new(
                    now,
                    actor.as_str(),
                    format!("{}.archive", $entity_kind.as_str()),
                    $entity_kind,
                    command.id.as_str(),
                    serde_json::json!({
                        "revision": entity.revision,
                        "reason": entity.archive_reason,
                    }),
                ));
                self.repository.commit(batch).await?;
                self.ui.publish(UiEvent::DataChanged {
                    kind: $entity_kind,
                    id: command.id.clone(),
                });
                Ok(())
            }};
        }

        match command.kind {
            EntityKind::Person => archive_branch!(
                PersonId,
                get_person,
                UpdatePerson,
                person,
                EntityKind::Person,
                "personne"
            ),
            EntityKind::Event => archive_branch!(
                EventId,
                get_event,
                UpdateEvent,
                event,
                EntityKind::Event,
                "événement"
            ),
            EntityKind::Relationship => archive_branch!(
                RelationshipId,
                get_relationship,
                UpdateRelationship,
                relationship,
                EntityKind::Relationship,
                "relation"
            ),
            EntityKind::Source => archive_branch!(
                SourceId,
                get_source,
                UpdateSource,
                source,
                EntityKind::Source,
                "source"
            ),
            EntityKind::Assertion => archive_branch!(
                AssertionId,
                get_assertion,
                UpdateAssertion,
                assertion,
                EntityKind::Assertion,
                "assertion"
            ),
            EntityKind::Media => archive_branch!(
                MediaId,
                get_media,
                UpdateMedia,
                media,
                EntityKind::Media,
                "média"
            ),
            other => Err(ApplicationError::InvalidInput(format!(
                "type non archivable : {other}"
            ))),
        }
    }

    /// Restores an archived entity. The expected revision must be the revision
    /// visible in the trash, preventing a restore from overwriting a concurrent
    /// archive/edit operation.
    pub async fn restore_entity(&self, command: RestoreEntity, actor: &Actor) -> AppResult<()> {
        macro_rules! restore_branch {
            ($id_type:ty, $getter:ident, $variant:ident, $field:ident, $entity_kind:expr, $label:literal) => {{
                let id = <$id_type>::new(&command.id)?;
                let mut entity = self
                    .repository
                    .$getter(&id)
                    .await?
                    .ok_or_else(|| ApplicationError::NotFound {
                        kind: $label,
                        id: command.id.clone(),
                    })?;
                ensure_expected_revision(
                    entity.revision,
                    command.expected_revision,
                    $entity_kind,
                    &command.id,
                )?;
                if entity.archived_at.is_none() {
                    return Err(ApplicationError::Conflict(format!(
                        "{} {} n’est pas dans la corbeille",
                        $entity_kind, command.id
                    )));
                }
                let now = self.clock.now();
                entity.archived_at = None;
                entity.archive_reason = None;
                entity.touch(now);
                entity.validate()?;

                let mut batch = WriteBatch::new();
                batch.push(WriteOp::$variant {
                    $field: entity.clone(),
                    expected_revision: command.expected_revision,
                });
                batch.audit(AuditEntry::new(
                    now,
                    actor.as_str(),
                    format!("{}.restore", $entity_kind.as_str()),
                    $entity_kind,
                    command.id.as_str(),
                    serde_json::json!({
                        "revision": entity.revision,
                    }),
                ));
                self.repository.commit(batch).await?;
                self.ui.publish(UiEvent::DataChanged {
                    kind: $entity_kind,
                    id: command.id.clone(),
                });
                Ok(())
            }};
        }

        match command.kind {
            EntityKind::Person => restore_branch!(
                PersonId,
                get_person,
                UpdatePerson,
                person,
                EntityKind::Person,
                "personne"
            ),
            EntityKind::Event => restore_branch!(
                EventId,
                get_event,
                UpdateEvent,
                event,
                EntityKind::Event,
                "événement"
            ),
            EntityKind::Relationship => restore_branch!(
                RelationshipId,
                get_relationship,
                UpdateRelationship,
                relationship,
                EntityKind::Relationship,
                "relation"
            ),
            EntityKind::Source => restore_branch!(
                SourceId,
                get_source,
                UpdateSource,
                source,
                EntityKind::Source,
                "source"
            ),
            EntityKind::Assertion => restore_branch!(
                AssertionId,
                get_assertion,
                UpdateAssertion,
                assertion,
                EntityKind::Assertion,
                "assertion"
            ),
            EntityKind::Media => restore_branch!(
                MediaId,
                get_media,
                UpdateMedia,
                media,
                EntityKind::Media,
                "média"
            ),
            other => Err(ApplicationError::InvalidInput(format!(
                "type non restaurable : {other}"
            ))),
        }
    }

    /// Physically purges an entity already present in the trash. This is the
    /// only destructive entity operation in the application service. It is
    /// deliberately narrower than archive: the caller must type the exact
    /// confirmation word, the revision must match and every remaining reference
    /// — active or archived — must first be purged.
    pub async fn purge_entity(&self, command: PurgeEntity, actor: &Actor) -> AppResult<()> {
        if command.confirmation.trim() != PURGE_CONFIRMATION {
            return Err(ApplicationError::InvalidInput(
                "la purge définitive exige de saisir exactement PURGER".to_owned(),
            ));
        }

        let snapshot = self.repository.snapshot().await?;
        let mut media_blob = None;
        let missing = |label| ApplicationError::NotFound {
            kind: label,
            id: command.id.clone(),
        };
        let (revision, archived, operation) = match command.kind {
            EntityKind::Person => {
                let id = PersonId::new(&command.id)?;
                let entity = snapshot
                    .people
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| missing("personne"))?;
                (
                    entity.revision,
                    entity.archived_at.is_some(),
                    WriteOp::DeletePerson {
                        id,
                        expected_revision: entity.revision,
                    },
                )
            }
            EntityKind::Event => {
                let id = EventId::new(&command.id)?;
                let entity = snapshot
                    .events
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| missing("événement"))?;
                (
                    entity.revision,
                    entity.archived_at.is_some(),
                    WriteOp::DeleteEvent {
                        id,
                        expected_revision: entity.revision,
                    },
                )
            }
            EntityKind::Relationship => {
                let id = RelationshipId::new(&command.id)?;
                let entity = snapshot
                    .relationships
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| missing("relation"))?;
                (
                    entity.revision,
                    entity.archived_at.is_some(),
                    WriteOp::DeleteRelationship {
                        id,
                        expected_revision: entity.revision,
                    },
                )
            }
            EntityKind::Source => {
                let id = SourceId::new(&command.id)?;
                let entity = snapshot
                    .sources
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| missing("source"))?;
                (
                    entity.revision,
                    entity.archived_at.is_some(),
                    WriteOp::DeleteSource {
                        id,
                        expected_revision: entity.revision,
                    },
                )
            }
            EntityKind::Assertion => {
                let id = AssertionId::new(&command.id)?;
                let entity = snapshot
                    .assertions
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| missing("assertion"))?;
                (
                    entity.revision,
                    entity.archived_at.is_some(),
                    WriteOp::DeleteAssertion {
                        id,
                        expected_revision: entity.revision,
                    },
                )
            }
            EntityKind::Media => {
                let id = MediaId::new(&command.id)?;
                let entity = snapshot
                    .media
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| missing("média"))?;
                media_blob = Some((entity.content_hash.clone(), entity.storage_key.clone()));
                (
                    entity.revision,
                    entity.archived_at.is_some(),
                    WriteOp::DeleteMedia {
                        id,
                        expected_revision: entity.revision,
                    },
                )
            }
            other => {
                return Err(ApplicationError::InvalidInput(format!(
                    "type non purgeable : {other}"
                )));
            }
        };

        ensure_expected_revision(
            revision,
            command.expected_revision,
            command.kind,
            &command.id,
        )?;
        if !archived {
            return Err(ApplicationError::Conflict(format!(
                "{} {} doit être dans la corbeille avant une purge définitive",
                command.kind, command.id
            )));
        }

        let (blockers, media_unlinks) = Self::purge_scan(&snapshot, command.kind, &command.id)?;
        if !blockers.is_empty() {
            return Err(ApplicationError::Conflict(format!(
                "purge impossible tant que des données y font référence : {}",
                blockers.join(" ; ")
            )));
        }

        let mut batch = WriteBatch::new();
        for (media_id, target) in &media_unlinks {
            batch.push(WriteOp::UnlinkMedia {
                media_id: media_id.clone(),
                target: target.clone(),
            });
        }
        batch.push(operation);
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            format!("{}.purge", command.kind.as_str()),
            command.kind,
            command.id.as_str(),
            serde_json::json!({
                "revision": revision,
                "confirmation": "PURGER",
                "media_links_removed": media_unlinks.len(),
            }),
        ));
        self.repository.commit(batch).await?;

        // Media bytes are content-addressed and may be shared by duplicate
        // metadata rows. Remove the object only when no other pre-delete row
        // uses the same hash, and only after the atomic database commit.
        if let Some((content_hash, storage_key)) = media_blob {
            let still_shared = snapshot
                .media
                .iter()
                .any(|media| media.id.as_str() != command.id && media.content_hash == content_hash);
            if !still_shared && let Err(error) = self.media.delete(&storage_key).await {
                warn!(
                    media_id = command.id.as_str(),
                    storage_key = storage_key.as_str(),
                    error = %error,
                    "media metadata purged but blob deletion failed"
                );
                if let Err(audit_error) = self
                    .record_audit(
                        actor,
                        "media.purge_blob_failed",
                        EntityKind::Media,
                        &command.id,
                        serde_json::json!({
                            "storage_key": storage_key,
                            "error": error.to_string(),
                        }),
                    )
                    .await
                {
                    warn!(
                        media_id = command.id.as_str(),
                        error = %audit_error,
                        "failed to record media blob purge failure"
                    );
                }
            }
        }

        self.ui.publish(UiEvent::DataChanged {
            kind: command.kind,
            id: command.id,
        });
        Ok(())
    }

    /// Dependencies blocking a purge, and the media links to remove with it.
    fn purge_scan(snapshot: &StoreSnapshot, kind: EntityKind, id: &str) -> AppResult<PurgePlan> {
        // The links come from the same snapshot as the rows: no query per
        // media, and no window between the two reads.
        let media_targets: Vec<(MediaId, Vec<MediaTarget>)> = snapshot
            .media
            .iter()
            .map(|media| (media.id.clone(), snapshot.targets_of(&media.id)))
            .collect();
        let target_kind = match kind {
            EntityKind::Person => Some("person"),
            EntityKind::Event => Some("event"),
            EntityKind::Source => Some("source"),
            EntityKind::Assertion => Some("assertion"),
            _ => None,
        };
        let mut media_unlinks = Vec::new();
        if let Some(wanted_kind) = target_kind {
            for (media_id, targets) in &media_targets {
                for target in targets {
                    if target.kind() == wanted_kind && target.id() == id {
                        media_unlinks.push((media_id.clone(), target.clone()));
                    }
                }
            }
        }
        let assertion_subject_is = |wanted_kind: &str| {
            snapshot.assertions.iter().any(|assertion| {
                assertion.subject.kind() == wanted_kind && assertion.subject.id() == id
            })
        };
        let mut blockers = Vec::new();
        match kind {
            EntityKind::Person => {
                if snapshot.events.iter().any(|event| {
                    event
                        .participants
                        .iter()
                        .any(|item| item.person_id.as_str() == id)
                }) {
                    blockers.push("un événement y rattache encore cette personne".to_owned());
                }
                if snapshot.relationships.iter().any(|relationship| {
                    relationship
                        .participants
                        .iter()
                        .any(|item| item.person_id.as_str() == id)
                }) {
                    blockers.push("une relation y rattache encore cette personne".to_owned());
                }
                if assertion_subject_is("person") {
                    blockers.push("une assertion a encore cette personne pour sujet".to_owned());
                }
            }
            EntityKind::Event => {
                if assertion_subject_is("event") {
                    blockers.push("une assertion a encore cet événement pour sujet".to_owned());
                }
            }
            EntityKind::Relationship => {
                if assertion_subject_is("relationship") {
                    blockers.push("une assertion a encore cette relation pour sujet".to_owned());
                }
            }
            EntityKind::Source => {
                if snapshot.assertions.iter().any(|assertion| {
                    assertion
                        .source_ids
                        .iter()
                        .any(|source_id| source_id.as_str() == id)
                }) {
                    blockers.push("une assertion cite encore cette source".to_owned());
                }
            }
            EntityKind::Assertion => {}
            EntityKind::Media => {
                if assertion_subject_is("media") {
                    blockers.push("une assertion a encore ce média pour sujet".to_owned());
                }
            }
            other => {
                return Err(ApplicationError::InvalidInput(format!(
                    "type non purgeable : {other}"
                )));
            }
        }
        Ok((blockers, media_unlinks))
    }

    pub async fn person_detail(&self, id: &PersonId) -> AppResult<PersonDetail> {
        let person = self.require_person(id).await?;
        let events_page = self.repository.events_for_person(id, DEFAULT_PAGE).await?;
        let relationships_page = self
            .repository
            .relationships_for_person(id, DEFAULT_PAGE)
            .await?;
        let assertions = self
            .repository
            .assertions_for(&SubjectRef::Person(id.clone()))
            .await?;
        let media = self
            .repository
            .media_for_target(&MediaTarget::Person(id.clone()))
            .await?;

        let mut needed = HashSet::new();
        for event in &events_page.items {
            for participant in &event.participants {
                needed.insert(participant.person_id.clone());
            }
        }
        for relationship in &relationships_page.items {
            for participant in &relationship.participants {
                needed.insert(participant.person_id.clone());
            }
        }
        let summaries = self.load_summaries(needed.into_iter().collect()).await?;

        let events_total = events_page.total;
        let relationships_total = relationships_page.total;
        let events = events_page
            .items
            .iter()
            .map(|event| participants_or_default(&summaries, event))
            .collect();
        let relationships = relationships_page
            .items
            .into_iter()
            .map(|relationship| {
                let people: Vec<PersonSummary> = relationship
                    .participants
                    .iter()
                    .filter_map(|participant| {
                        summaries.get(participant.person_id.as_str()).cloned()
                    })
                    .collect();
                RelationshipView {
                    hidden_people: relationship.participants.len() - people.len(),
                    people,
                    relationship,
                }
            })
            .collect();

        Ok(PersonDetail {
            person,
            events,
            relationships,
            assertions,
            media,
            events_total,
            relationships_total,
        })
    }

    // ----------------------------------------------------------- relationships

    /// All parent/child edges of active filiations, as `(parent, child)`
    /// pairs, optionally ignoring one relationship (the one being replaced).
    async fn filiation_edges(
        &self,
        ignore: Option<&genea_domain::RelationshipId>,
    ) -> AppResult<Vec<(PersonId, PersonId)>> {
        let mut edges = Vec::new();
        let mut offset = 0u32;
        loop {
            let page = self
                .repository
                .list_relationships(PageRequest::new(PageRequest::MAX_LIMIT, offset))
                .await?;
            let done = page.items.len() < PageRequest::MAX_LIMIT as usize;
            for relationship in &page.items {
                if relationship.archived_at.is_some()
                    || ignore.is_some_and(|ignored| &relationship.id == ignored)
                {
                    continue;
                }
                if let Some(edge) =
                    parent_child_edge(&relationship.kind, &relationship.participants)
                {
                    edges.push(edge);
                }
            }
            if done {
                return Ok(edges);
            }
            offset = offset.saturating_add(PageRequest::MAX_LIMIT);
        }
    }

    /// Refuses a whole import (GEDCOM or JSON) whose filiations would close
    /// a cycle, alone or combined with the existing ones. Imports insert in
    /// bulk and bypass `create_relationship`, so they are checked here.
    async fn ensure_import_acyclic(
        &self,
        relationships: &[genea_domain::Relationship],
    ) -> AppResult<()> {
        let mut edges = self.filiation_edges(None).await?;
        for relationship in relationships {
            if relationship.archived_at.is_none()
                && let Some(edge) =
                    parent_child_edge(&relationship.kind, &relationship.participants)
            {
                edges.push(edge);
            }
        }
        if filiation_cycle_exists(&edges) {
            return Err(ApplicationError::InvalidInput(
                "l'import créerait un cycle de filiation (une personne serait son propre ancêtre)"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Refuses a filiation that would close a cycle: making `parent` a parent
    /// of `child` is impossible when `parent` already descends from `child`.
    /// The domain validation is intra-record by design; this invariant is
    /// carried by the application, which is the only write door.
    async fn ensure_filiation_acyclic(
        &self,
        kind: &genea_domain::RelationshipKind,
        participants: &[genea_domain::RelationshipParticipant],
        ignore: Option<&genea_domain::RelationshipId>,
    ) -> AppResult<()> {
        let Some((parent, child)) = parent_child_edge(kind, participants) else {
            return Ok(());
        };
        let mut edges = self.filiation_edges(ignore).await?;
        edges.push((parent.clone(), child.clone()));
        if filiation_cycle_exists(&edges) {
            return Err(ApplicationError::InvalidInput(format!(
                "cette filiation créerait un cycle : {parent} descend déjà de {child}"
            )));
        }
        Ok(())
    }

    pub async fn create_relationship(
        &self,
        command: NewRelationship,
        actor: &Actor,
    ) -> AppResult<genea_domain::Relationship> {
        for participant in &command.participants {
            self.require_person(&participant.person_id).await?;
        }
        self.ensure_filiation_acyclic(&command.kind, &command.participants, None)
            .await?;
        let now = self.clock.now();
        let id = RelationshipId::new(self.ids.next_id())?;
        let relationship = genea_domain::Relationship::new(
            id,
            command.kind,
            command.participants,
            command.start_date,
            command.end_date,
            command.notes,
            now,
        )?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertRelationship(relationship.clone()));
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "relationship.create",
            EntityKind::Relationship,
            relationship.id.as_str(),
            serde_json::json!({
                "kind": relationship.kind.code(),
                "participants": relationship
                    .participants
                    .iter()
                    .map(|participant| serde_json::json!({
                        "person_id": participant.person_id,
                        "role": participant.role.code(),
                    }))
                    .collect::<Vec<_>>(),
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Relationship,
            id: relationship.id.to_string(),
        });
        Ok(relationship)
    }

    // ---------------------------------------------------------------- events

    pub async fn create_event(&self, command: NewEvent, actor: &Actor) -> AppResult<Event> {
        for participant in &command.participants {
            self.require_person(&participant.person_id).await?;
        }
        let now = self.clock.now();
        let id = EventId::new(self.ids.next_id())?;
        let event = Event::new(
            id,
            command.kind,
            command.date,
            command.place,
            command.participants,
            command.description,
            now,
        )?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertEvent(event.clone()));
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "event.create",
            EntityKind::Event,
            event.id.as_str(),
            serde_json::json!({
                "kind": event.kind.code(),
                "date": event.date.as_ref().map(ToString::to_string),
                "participants": event.participants.iter().map(|participant| {
                    serde_json::json!({
                        "person_id": participant.person_id,
                        "role": participant.role.code(),
                    })
                }).collect::<Vec<_>>(),
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Event,
            id: event.id.to_string(),
        });
        Ok(event)
    }

    // --------------------------------------------------------------- sources

    pub async fn create_source(&self, command: NewSource, actor: &Actor) -> AppResult<Source> {
        let now = self.clock.now();
        let id = SourceId::new(self.ids.next_id())?;
        let mut source = Source::new(id, command.kind, command.title, now)?;
        source.archive_reference = command.archive_reference;
        source.repository = command.repository;
        source.description = command.description;
        source.url = command.url;
        source.consultation_notes = command.consultation_notes;
        source.validate()?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertSource(source.clone()));
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "source.create",
            EntityKind::Source,
            source.id.as_str(),
            serde_json::json!({
                "title": source.title,
                "kind": source.kind.code(),
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Source,
            id: source.id.to_string(),
        });
        Ok(source)
    }

    // ------------------------------------------------------------ assertions

    pub async fn create_assertion(
        &self,
        command: NewAssertion,
        actor: &Actor,
    ) -> AppResult<Assertion> {
        self.ensure_subject_exists(&command.subject).await?;
        for source_id in &command.source_ids {
            self.require_active_source(source_id).await?;
        }
        let now = self.clock.now();
        let id = AssertionId::new(self.ids.next_id())?;
        let assertion = Assertion::new(
            id,
            command.subject.clone(),
            command.proposition,
            command.status,
            command.source_ids,
            command.author.or_else(|| Some(actor.as_str().to_owned())),
            command.confidence,
            now,
        )?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertAssertion(assertion.clone()));
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "assertion.create",
            EntityKind::Assertion,
            assertion.id.as_str(),
            serde_json::json!({
                "subject": assertion.subject.code(),
                "status": assertion.status.as_str(),
                "sources": assertion.source_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
                "proposition": assertion.proposition,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Assertion,
            id: assertion.id.to_string(),
        });
        Ok(assertion)
    }

    /// Attaches provenance to an existing subject by creating an assertion.
    pub async fn attach_source(
        &self,
        source_id: &SourceId,
        subject: SubjectRef,
        proposition: impl Into<String>,
        status: AssertionStatus,
        actor: &Actor,
    ) -> AppResult<Assertion> {
        let mut command = NewAssertion::new(subject, proposition, status);
        command.source_ids = vec![source_id.clone()];
        command.author = Some(actor.as_str().to_owned());
        self.create_assertion(command, actor).await
    }

    async fn ensure_subject_exists(&self, subject: &SubjectRef) -> AppResult<()> {
        let exists = match subject {
            SubjectRef::Person(id) => self.get_person(id).await?.is_some(),
            SubjectRef::Event(id) => self
                .repository
                .get_event(id)
                .await?
                .is_some_and(|event| event.archived_at.is_none()),
            SubjectRef::Relationship(id) => self
                .repository
                .get_relationship(id)
                .await?
                .is_some_and(|relationship| relationship.archived_at.is_none()),
            SubjectRef::Media(id) => self
                .repository
                .get_media(id)
                .await?
                .is_some_and(|media| media.archived_at.is_none()),
        };
        if exists {
            Ok(())
        } else {
            Err(ApplicationError::NotFound {
                kind: subject.kind(),
                id: subject.id().to_owned(),
            })
        }
    }

    // ----------------------------------------------------------------- import

    /// Parses GEDCOM text into domain entities without touching storage.
    /// Used for dry-runs and previews.
    pub fn gedcom_preview(&self, text: &str, import_name: &str) -> AppResult<ParsedGedcom> {
        crate::gedcom::parse(text, self.clock.now(), import_name)
            .map_err(|error| ApplicationError::InvalidInput(error.to_string()))
    }

    /// Commits a parsed GEDCOM import as a single atomic batch. When
    /// `skip_existing` is set, entities whose deterministic `gedcom-` id is
    /// already present are skipped instead of failing the whole import.
    pub async fn import_gedcom(
        &self,
        parsed: ParsedGedcom,
        skip_existing: bool,
    ) -> AppResult<ImportReport> {
        let (batch, report) = self.plan_gedcom_import(&parsed, skip_existing).await?;
        self.repository.commit(batch).await?;
        for kind in [
            EntityKind::Person,
            EntityKind::Event,
            EntityKind::Relationship,
            EntityKind::Source,
            EntityKind::Assertion,
        ] {
            self.ui.publish(UiEvent::BulkChanged { kind });
        }
        info!(
            people = report.imported.people,
            events = report.imported.events,
            relationships = report.imported.relationships,
            sources = report.imported.sources,
            assertions = report.imported.assertions,
            skipped = report.skipped_existing,
            "GEDCOM import committed"
        );
        Ok(report)
    }

    /// What [`Self::import_gedcom`] would write, without writing anything.
    /// The simulation and the real import share one plan, so their counts
    /// cannot diverge.
    pub async fn gedcom_import_plan(
        &self,
        parsed: &ParsedGedcom,
        skip_existing: bool,
    ) -> AppResult<ImportReport> {
        Ok(self.plan_gedcom_import(parsed, skip_existing).await?.1)
    }

    async fn plan_gedcom_import(
        &self,
        parsed: &ParsedGedcom,
        skip_existing: bool,
    ) -> AppResult<(WriteBatch, ImportReport)> {
        let now = self.clock.now();
        let actor = "import:gedcom";
        let mut batch = WriteBatch::new();
        let mut report = ImportReport {
            warnings: parsed.stats.warnings,
            ..ImportReport::default()
        };

        for person in &parsed.people {
            if skip_existing && self.repository.get_person(&person.id).await?.is_some() {
                report.skipped_existing += 1;
                continue;
            }
            batch.push(WriteOp::InsertPerson(person.clone()));
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.gedcom.person",
                EntityKind::Person,
                person.id.as_str(),
                serde_json::json!({"name": person.display_name()}),
            ));
            report.imported.people += 1;
        }
        for event in &parsed.events {
            if skip_existing && self.repository.get_event(&event.id).await?.is_some() {
                report.skipped_existing += 1;
                continue;
            }
            batch.push(WriteOp::InsertEvent(event.clone()));
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.gedcom.event",
                EntityKind::Event,
                event.id.as_str(),
                serde_json::json!({"kind": event.kind.code()}),
            ));
            report.imported.events += 1;
        }
        let mut imported_relationships = Vec::new();
        for relationship in &parsed.relationships {
            if skip_existing
                && self
                    .repository
                    .get_relationship(&relationship.id)
                    .await?
                    .is_some()
            {
                report.skipped_existing += 1;
                continue;
            }
            imported_relationships.push(relationship.clone());
            batch.push(WriteOp::InsertRelationship(relationship.clone()));
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.gedcom.relationship",
                EntityKind::Relationship,
                relationship.id.as_str(),
                serde_json::json!({"kind": relationship.kind.code()}),
            ));
            report.imported.relationships += 1;
        }
        for source in &parsed.sources {
            if skip_existing && self.repository.get_source(&source.id).await?.is_some() {
                report.skipped_existing += 1;
                continue;
            }
            batch.push(WriteOp::InsertSource(source.clone()));
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.gedcom.source",
                EntityKind::Source,
                source.id.as_str(),
                serde_json::json!({"title": source.title}),
            ));
            report.imported.sources += 1;
        }
        for assertion in &parsed.assertions {
            if skip_existing
                && self
                    .repository
                    .get_assertion(&assertion.id)
                    .await?
                    .is_some()
            {
                report.skipped_existing += 1;
                continue;
            }
            batch.push(WriteOp::InsertAssertion(assertion.clone()));
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.gedcom.assertion",
                EntityKind::Assertion,
                assertion.id.as_str(),
                serde_json::json!({"subject": assertion.subject.code()}),
            ));
            report.imported.assertions += 1;
        }
        self.ensure_import_acyclic(&imported_relationships).await?;
        Ok((batch, report))
    }

    // ----------------------------------------------------------- JSON import

    /// Validates a JSON export and reports what would be imported. No entity
    /// and no media byte is written. `skip_existing` is reflected in the
    /// estimated counts so the CLI dry-run matches the real command.
    /// Single implementation of the `skip_existing` rule for JSON imports:
    /// entities whose id already exists are separated out and counted once.
    /// Preview and import both derive their report from this partition, which
    /// keeps the promised counts and the applied counts identical.
    async fn filter_json_import(
        &self,
        prepared: &crate::json_import::PreparedJsonImport,
        skip_existing: bool,
    ) -> AppResult<(crate::json_import::JsonImportFile, u64)> {
        let mut filtered = crate::json_import::JsonImportFile {
            format: prepared.file.format.clone(),
            format_version: prepared.file.format_version,
            schema_version: prepared.file.schema_version,
            generated_at: prepared.file.generated_at,
            people: Vec::new(),
            events: Vec::new(),
            relationships: Vec::new(),
            sources: Vec::new(),
            assertions: Vec::new(),
            media: Vec::new(),
        };
        let mut skipped = 0_u64;
        for person in &prepared.file.people {
            if skip_existing && self.repository.get_person(&person.id).await?.is_some() {
                skipped += 1;
            } else {
                filtered.people.push(person.clone());
            }
        }
        for event in &prepared.file.events {
            if skip_existing && self.repository.get_event(&event.id).await?.is_some() {
                skipped += 1;
            } else {
                filtered.events.push(event.clone());
            }
        }
        for relationship in &prepared.file.relationships {
            if skip_existing
                && self
                    .repository
                    .get_relationship(&relationship.id)
                    .await?
                    .is_some()
            {
                skipped += 1;
            } else {
                filtered.relationships.push(relationship.clone());
            }
        }
        for source in &prepared.file.sources {
            if skip_existing && self.repository.get_source(&source.id).await?.is_some() {
                skipped += 1;
            } else {
                filtered.sources.push(source.clone());
            }
        }
        for assertion in &prepared.file.assertions {
            if skip_existing
                && self
                    .repository
                    .get_assertion(&assertion.id)
                    .await?
                    .is_some()
            {
                skipped += 1;
            } else {
                filtered.assertions.push(assertion.clone());
            }
        }
        for entry in &prepared.file.media {
            if skip_existing && self.repository.get_media(&entry.media.id).await?.is_some() {
                skipped += 1;
            } else {
                filtered.media.push(entry.clone());
            }
        }
        Ok((filtered, skipped))
    }

    pub async fn json_preview(
        &self,
        text: &str,
        skip_existing: bool,
    ) -> AppResult<JsonImportReport> {
        let prepared = crate::json_import::prepare(text)?;
        self.validate_json_import(&prepared).await?;
        let mut warnings = self
            .validate_json_media_availability(&prepared, skip_existing)
            .await?;
        let (filtered, skipped) = self.filter_json_import(&prepared, skip_existing).await?;
        let mut report = JsonImportReport {
            imported: JsonImportStats {
                people: filtered.people.len(),
                events: filtered.events.len(),
                relationships: filtered.relationships.len(),
                sources: filtered.sources.len(),
                assertions: filtered.assertions.len(),
                media: filtered.media.len(),
                media_links: filtered.media.iter().map(|entry| entry.targets.len()).sum(),
            },
            skipped_existing: skipped,
            warnings: Vec::new(),
        };
        report.warnings.append(&mut warnings);
        Ok(report)
    }

    /// Imports a validated JSON export atomically. Media bytes embedded in a
    /// v2 export are written to the content-addressed store before the database
    /// transaction; if the transaction fails, newly written objects are removed
    /// best-effort so no dangling database record can appear.
    pub async fn import_json(
        &self,
        text: &str,
        skip_existing: bool,
    ) -> AppResult<JsonImportReport> {
        let prepared = crate::json_import::prepare(text)?;
        self.validate_json_import(&prepared).await?;
        let now = self.clock.now();
        let actor = "import:json";
        let mut report = JsonImportReport::default();

        let (filtered, skipped) = self.filter_json_import(&prepared, skip_existing).await?;
        report.skipped_existing = skipped;
        report.imported.people = filtered.people.len();
        report.imported.events = filtered.events.len();
        report.imported.relationships = filtered.relationships.len();
        report.imported.sources = filtered.sources.len();
        report.imported.assertions = filtered.assertions.len();
        report.imported.media = filtered.media.len();
        report.imported.media_links = filtered.media.iter().map(|entry| entry.targets.len()).sum();
        let people = filtered.people;
        let events = filtered.events;
        let relationships = filtered.relationships;
        let sources = filtered.sources;
        let assertions = filtered.assertions;
        let media_entries = filtered.media;

        let mut staged_media = Vec::new();
        let mut created_keys: Vec<String> = Vec::new();
        for entry in media_entries {
            let mut media = entry.media.clone();
            if let Some(bytes) = prepared.media_bytes.get(media.id.as_str()) {
                let existed_before = match self.media.exists(&media.storage_key).await {
                    Ok(exists) => exists,
                    Err(error) => {
                        self.cleanup_media_keys(&created_keys).await;
                        return Err(error.into());
                    }
                };
                let stored = match self
                    .media
                    .put(genea_storage_api::PutMedia {
                        file_name: media.file_name.clone(),
                        mime_type: media.mime_type.clone(),
                        bytes: bytes.clone(),
                    })
                    .await
                {
                    Ok(stored) => stored,
                    Err(error) => {
                        self.cleanup_media_keys(&created_keys).await;
                        return Err(error.into());
                    }
                };
                if stored.content_hash != media.content_hash || stored.byte_size != media.byte_size
                {
                    self.cleanup_media_keys(&created_keys).await;
                    return Err(ApplicationError::InvalidInput(format!(
                        "média {} : le magasin a produit une empreinte différente",
                        media.id
                    )));
                }
                if media.storage_key != stored.key {
                    media.storage_key = stored.key.clone();
                }
                if !existed_before {
                    created_keys.push(stored.key);
                }
            } else {
                let bytes = match self.media.get(&media.storage_key).await {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        self.cleanup_media_keys(&created_keys).await;
                        return Err(ApplicationError::InvalidInput(format!(
                            "média {} sans octets intégrés et objet local indisponible ({error}). Réexportez avec --include-media.",
                            media.id
                        )));
                    }
                };
                if let Err(error) = crate::json_import::validate_media_bytes(&media, &bytes) {
                    self.cleanup_media_keys(&created_keys).await;
                    return Err(error);
                }
                report.warnings.push(format!(
                    "média {} restauré à partir des octets déjà présents localement",
                    media.id
                ));
            }
            staged_media.push((media, entry.targets));
        }

        self.ensure_import_acyclic(&relationships).await?;

        let mut batch = WriteBatch::new();
        for person in people {
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.json.person",
                EntityKind::Person,
                person.id.as_str(),
                serde_json::json!({"name": person.display_name()}),
            ));
            batch.push(WriteOp::InsertPerson(person));
        }
        for source in sources {
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.json.source",
                EntityKind::Source,
                source.id.as_str(),
                serde_json::json!({"title": source.title}),
            ));
            batch.push(WriteOp::InsertSource(source));
        }
        for event in events {
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.json.event",
                EntityKind::Event,
                event.id.as_str(),
                serde_json::json!({"kind": event.kind.code()}),
            ));
            batch.push(WriteOp::InsertEvent(event));
        }
        for relationship in relationships {
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.json.relationship",
                EntityKind::Relationship,
                relationship.id.as_str(),
                serde_json::json!({"kind": relationship.kind.code()}),
            ));
            batch.push(WriteOp::InsertRelationship(relationship));
        }
        for assertion in assertions {
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.json.assertion",
                EntityKind::Assertion,
                assertion.id.as_str(),
                serde_json::json!({"subject": assertion.subject.code()}),
            ));
            batch.push(WriteOp::InsertAssertion(assertion));
        }
        for (media, targets) in staged_media {
            batch.audit(AuditEntry::new(
                now,
                actor,
                "import.json.media",
                EntityKind::Media,
                media.id.as_str(),
                serde_json::json!({
                    "file_name": media.file_name,
                    "sha256": media.content_hash,
                }),
            ));
            let media_id = media.id.clone();
            batch.push(WriteOp::InsertMedia(media));
            for target in targets {
                batch.push(WriteOp::LinkMedia {
                    media_id: media_id.clone(),
                    target,
                });
            }
        }

        if let Err(error) = self.repository.commit(batch).await {
            self.cleanup_media_keys(&created_keys).await;
            return Err(error.into());
        }
        for kind in [
            EntityKind::Person,
            EntityKind::Event,
            EntityKind::Relationship,
            EntityKind::Source,
            EntityKind::Assertion,
            EntityKind::Media,
        ] {
            self.ui.publish(UiEvent::BulkChanged { kind });
        }
        info!(
            people = report.imported.people,
            events = report.imported.events,
            relationships = report.imported.relationships,
            sources = report.imported.sources,
            assertions = report.imported.assertions,
            media = report.imported.media,
            skipped = report.skipped_existing,
            "JSON import committed"
        );
        Ok(report)
    }

    async fn validate_json_import(&self, prepared: &PreparedJsonImport) -> AppResult<()> {
        if let Some(schema_version) = prepared.file.schema_version {
            let current = self.repository.schema_version().await?;
            if schema_version > current {
                return Err(ApplicationError::InvalidInput(format!(
                    "le fichier utilise le schéma v{schema_version}, mais cette application ne connaît que la v{current}"
                )));
            }
        }

        let people: HashSet<String> = prepared
            .file
            .people
            .iter()
            .map(|person| person.id.to_string())
            .collect();
        let events: HashSet<String> = prepared
            .file
            .events
            .iter()
            .map(|event| event.id.to_string())
            .collect();
        let relationships: HashSet<String> = prepared
            .file
            .relationships
            .iter()
            .map(|relationship| relationship.id.to_string())
            .collect();
        let sources: HashSet<String> = prepared
            .file
            .sources
            .iter()
            .map(|source| source.id.to_string())
            .collect();
        let media: HashSet<String> = prepared
            .file
            .media
            .iter()
            .map(|entry| entry.media.id.to_string())
            .collect();

        for event in &prepared.file.events {
            for participant in &event.participants {
                if !self
                    .json_person_exists(&participant.person_id, &people)
                    .await?
                {
                    return Err(ApplicationError::InvalidInput(format!(
                        "événement {} : participant inconnu {}",
                        event.id, participant.person_id
                    )));
                }
            }
        }
        for relationship in &prepared.file.relationships {
            for participant in &relationship.participants {
                if !self
                    .json_person_exists(&participant.person_id, &people)
                    .await?
                {
                    return Err(ApplicationError::InvalidInput(format!(
                        "relation {} : participant inconnu {}",
                        relationship.id, participant.person_id
                    )));
                }
            }
        }
        for assertion in &prepared.file.assertions {
            if !self
                .json_subject_exists(&assertion.subject, &people, &events, &relationships, &media)
                .await?
            {
                return Err(ApplicationError::InvalidInput(format!(
                    "assertion {} : sujet inconnu {}",
                    assertion.id,
                    assertion.subject.code()
                )));
            }
            for source_id in &assertion.source_ids {
                if !self.json_source_exists(source_id, &sources).await? {
                    return Err(ApplicationError::InvalidInput(format!(
                        "assertion {} : source inconnue {source_id}",
                        assertion.id
                    )));
                }
            }
        }
        for entry in &prepared.file.media {
            for target in &entry.targets {
                let exists = match target {
                    MediaTarget::Person(id) => self.json_person_exists(id, &people).await?,
                    MediaTarget::Event(id) => self.json_event_exists(id, &events).await?,
                    MediaTarget::Source(id) => self.json_source_exists(id, &sources).await?,
                    MediaTarget::Assertion(id) => {
                        if prepared
                            .file
                            .assertions
                            .iter()
                            .any(|assertion| assertion.id == *id)
                        {
                            true
                        } else {
                            self.repository.get_assertion(id).await?.is_some()
                        }
                    }
                };
                if !exists {
                    return Err(ApplicationError::InvalidInput(format!(
                        "média {} : cible inconnue {}:{}",
                        entry.media.id,
                        target.kind(),
                        target.id()
                    )));
                }
            }
        }
        Ok(())
    }

    async fn validate_json_media_availability(
        &self,
        prepared: &PreparedJsonImport,
        skip_existing: bool,
    ) -> AppResult<Vec<String>> {
        let mut local_only = 0_usize;
        for entry in &prepared.file.media {
            if prepared.media_bytes.contains_key(entry.media.id.as_str()) {
                continue;
            }
            // A media row the import will skip needs no bytes: requiring them
            // would make the preview refuse what the import accepts.
            if skip_existing && self.repository.get_media(&entry.media.id).await?.is_some() {
                continue;
            }
            let bytes = self.media.get(&entry.media.storage_key).await.map_err(|error| {
                ApplicationError::InvalidInput(format!(
                    "média {} sans octets intégrés et objet local indisponible ({error}). Réexportez avec --include-media.",
                    entry.media.id
                ))
            })?;
            crate::json_import::validate_media_bytes(&entry.media, &bytes)?;
            local_only += 1;
        }
        if local_only == 0 {
            Ok(Vec::new())
        } else {
            Ok(vec![format!(
                "{local_only} média(s) reposent sur les octets déjà présents dans ce magasin local"
            )])
        }
    }

    async fn json_person_exists(
        &self,
        id: &PersonId,
        imported: &HashSet<String>,
    ) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self
            .repository
            .get_person(id)
            .await?
            .is_some_and(|person| person.archived_at.is_none()))
    }

    async fn json_event_exists(&self, id: &EventId, imported: &HashSet<String>) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self
            .repository
            .get_event(id)
            .await?
            .is_some_and(|event| event.archived_at.is_none()))
    }

    async fn json_source_exists(
        &self,
        id: &SourceId,
        imported: &HashSet<String>,
    ) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self
            .repository
            .get_source(id)
            .await?
            .is_some_and(|source| source.archived_at.is_none()))
    }

    async fn json_media_exists(
        &self,
        id: &genea_domain::MediaId,
        imported: &HashSet<String>,
    ) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self
            .repository
            .get_media(id)
            .await?
            .is_some_and(|media| media.archived_at.is_none()))
    }

    async fn json_subject_exists(
        &self,
        subject: &SubjectRef,
        people: &HashSet<String>,
        events: &HashSet<String>,
        relationships: &HashSet<String>,
        media: &HashSet<String>,
    ) -> AppResult<bool> {
        match subject {
            SubjectRef::Person(id) => self.json_person_exists(id, people).await,
            SubjectRef::Event(id) => self.json_event_exists(id, events).await,
            SubjectRef::Relationship(id) => {
                if relationships.contains(id.as_str()) {
                    Ok(true)
                } else {
                    Ok(self
                        .repository
                        .get_relationship(id)
                        .await?
                        .is_some_and(|relationship| relationship.archived_at.is_none()))
                }
            }
            SubjectRef::Media(id) => self.json_media_exists(id, media).await,
        }
    }

    async fn cleanup_media_keys(&self, keys: &[String]) {
        for key in keys {
            let _ = self.media.delete(key).await;
        }
    }

    // -------------------------------------------------------- entity updates

    async fn require_active_event(&self, id: &EventId) -> AppResult<Event> {
        self.repository
            .get_event(id)
            .await?
            .filter(|event| event.archived_at.is_none())
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "événement",
                id: id.to_string(),
            })
    }

    async fn require_active_relationship(&self, id: &RelationshipId) -> AppResult<Relationship> {
        self.repository
            .get_relationship(id)
            .await?
            .filter(|relationship| relationship.archived_at.is_none())
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "relation",
                id: id.to_string(),
            })
    }

    async fn require_active_source(&self, id: &SourceId) -> AppResult<Source> {
        self.repository
            .get_source(id)
            .await?
            .filter(|source| source.archived_at.is_none())
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "source",
                id: id.to_string(),
            })
    }

    async fn require_active_assertion(&self, id: &AssertionId) -> AppResult<Assertion> {
        self.repository
            .get_assertion(id)
            .await?
            .filter(|assertion| assertion.archived_at.is_none())
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "assertion",
                id: id.to_string(),
            })
    }

    async fn require_active_media(&self, id: &MediaId) -> AppResult<Media> {
        self.repository
            .get_media(id)
            .await?
            .filter(|media| media.archived_at.is_none())
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "média",
                id: id.to_string(),
            })
    }

    /// Replaces the editable fields of an event. Participants are validated
    /// against active people; the revision check makes concurrent edits fail
    /// instead of silently overwriting each other.
    pub async fn update_event(&self, command: UpdateEvent, actor: &Actor) -> AppResult<Event> {
        let mut event = self.require_active_event(&command.id).await?;
        ensure_expected_revision(
            event.revision,
            command.expected_revision,
            EntityKind::Event,
            command.id.as_str(),
        )?;
        for participant in &command.changes.participants {
            self.require_person(&participant.person_id).await?;
        }
        event.kind = command.changes.kind;
        event.date = command.changes.date;
        event.place = command.changes.place;
        event.participants = command.changes.participants;
        event.description = command.changes.description;
        event.touch(self.clock.now());
        event.validate()?;

        let mut batch = WriteBatch::new();
        batch.push(WriteOp::UpdateEvent {
            event: event.clone(),
            expected_revision: command.expected_revision,
        });
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            "event.update",
            EntityKind::Event,
            event.id.as_str(),
            serde_json::json!({
                "kind": event.kind.code(),
                "revision": event.revision,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Event,
            id: event.id.to_string(),
        });
        Ok(event)
    }

    /// Replaces the editable fields of a relationship. Participants must be
    /// active people; no inference or tree cleanup is performed implicitly.
    pub async fn update_relationship(
        &self,
        command: UpdateRelationship,
        actor: &Actor,
    ) -> AppResult<Relationship> {
        let mut relationship = self.require_active_relationship(&command.id).await?;
        ensure_expected_revision(
            relationship.revision,
            command.expected_revision,
            EntityKind::Relationship,
            command.id.as_str(),
        )?;
        for participant in &command.changes.participants {
            self.require_person(&participant.person_id).await?;
        }
        self.ensure_filiation_acyclic(
            &command.changes.kind,
            &command.changes.participants,
            Some(&command.id),
        )
        .await?;
        relationship.kind = command.changes.kind;
        relationship.participants = command.changes.participants;
        relationship.start_date = command.changes.start_date;
        relationship.end_date = command.changes.end_date;
        relationship.notes = command.changes.notes;
        relationship.touch(self.clock.now());
        relationship.validate()?;

        let mut batch = WriteBatch::new();
        batch.push(WriteOp::UpdateRelationship {
            relationship: relationship.clone(),
            expected_revision: command.expected_revision,
        });
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            "relationship.update",
            EntityKind::Relationship,
            relationship.id.as_str(),
            serde_json::json!({
                "kind": relationship.kind.code(),
                "revision": relationship.revision,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Relationship,
            id: relationship.id.to_string(),
        });
        Ok(relationship)
    }

    /// Replaces source metadata. Assertions referring to the source keep their
    /// references; changing the meaning of a source should instead be modelled
    /// as a new source when provenance would become ambiguous.
    pub async fn update_source(&self, command: UpdateSource, actor: &Actor) -> AppResult<Source> {
        let mut source = self.require_active_source(&command.id).await?;
        ensure_expected_revision(
            source.revision,
            command.expected_revision,
            EntityKind::Source,
            command.id.as_str(),
        )?;
        source.kind = command.changes.kind;
        source.title = command.changes.title.trim().to_owned();
        source.archive_reference = command.changes.archive_reference;
        source.repository = command.changes.repository;
        source.description = command.changes.description;
        source.url = command.changes.url;
        source.consultation_notes = command.changes.consultation_notes;
        source.touch(self.clock.now());
        source.validate()?;

        let mut batch = WriteBatch::new();
        batch.push(WriteOp::UpdateSource {
            source: source.clone(),
            expected_revision: command.expected_revision,
        });
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            "source.update",
            EntityKind::Source,
            source.id.as_str(),
            serde_json::json!({
                "title": source.title,
                "revision": source.revision,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Source,
            id: source.id.to_string(),
        });
        Ok(source)
    }

    /// Replaces an assertion, including its status and supporting sources.
    /// Contradictory assertions still coexist; editing does not merge or solve
    /// genealogical conflicts automatically.
    pub async fn update_assertion(
        &self,
        command: UpdateAssertion,
        actor: &Actor,
    ) -> AppResult<Assertion> {
        let mut assertion = self.require_active_assertion(&command.id).await?;
        ensure_expected_revision(
            assertion.revision,
            command.expected_revision,
            EntityKind::Assertion,
            command.id.as_str(),
        )?;
        self.ensure_subject_exists(&command.changes.subject).await?;
        for source_id in &command.changes.source_ids {
            self.require_active_source(source_id).await?;
        }
        assertion.subject = command.changes.subject;
        assertion.proposition = command.changes.proposition.trim().to_owned();
        assertion.status = command.changes.status;
        assertion.source_ids = command.changes.source_ids;
        assertion.author = command.changes.author;
        assertion.confidence = command.changes.confidence;
        assertion.touch(self.clock.now());
        assertion.validate()?;

        let mut batch = WriteBatch::new();
        batch.push(WriteOp::UpdateAssertion {
            assertion: assertion.clone(),
            expected_revision: command.expected_revision,
        });
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            "assertion.update",
            EntityKind::Assertion,
            assertion.id.as_str(),
            serde_json::json!({
                "subject": assertion.subject.code(),
                "status": assertion.status.as_str(),
                "revision": assertion.revision,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Assertion,
            id: assertion.id.to_string(),
        });
        Ok(assertion)
    }

    /// Updates media metadata only. Bytes, MIME type, storage key and content
    /// hash are immutable so a correction cannot silently replace evidence.
    pub async fn update_media(&self, command: UpdateMedia, actor: &Actor) -> AppResult<Media> {
        let mut media = self.require_active_media(&command.id).await?;
        ensure_expected_revision(
            media.revision,
            command.expected_revision,
            EntityKind::Media,
            command.id.as_str(),
        )?;
        media.kind = command.changes.kind;
        media.file_name = command.changes.file_name;
        media.caption = command
            .changes
            .caption
            .map(|caption| caption.trim().to_owned())
            .filter(|caption| !caption.is_empty());
        media.touch(self.clock.now());
        media = media.normalized();
        media.validate()?;

        let mut batch = WriteBatch::new();
        batch.push(WriteOp::UpdateMedia {
            media: media.clone(),
            expected_revision: command.expected_revision,
        });
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            "media.update",
            EntityKind::Media,
            media.id.as_str(),
            serde_json::json!({
                "file_name": media.file_name,
                "revision": media.revision,
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Media,
            id: media.id.to_string(),
        });
        Ok(media)
    }

    // ----------------------------------------------------------------- media

    pub async fn add_media(&self, command: NewMedia, actor: &Actor) -> AppResult<Media> {
        for target in &command.targets {
            self.ensure_media_target(target).await?;
        }
        if command.targets.is_empty() {
            return Err(ApplicationError::InvalidInput(
                "un média doit être associé à au moins une entité".to_owned(),
            ));
        }
        let stored = self
            .media
            .put(genea_storage_api::PutMedia {
                file_name: command.file_name.clone(),
                mime_type: command.mime_type.clone(),
                bytes: command.bytes,
            })
            .await?;
        let now = self.clock.now();
        let media = Media::new(
            genea_domain::MediaId::new(self.ids.next_id())?,
            command.kind,
            command.mime_type,
            command.file_name,
            stored.key.clone(),
            stored.content_hash,
            stored.byte_size,
            command.caption,
            now,
        )?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertMedia(media.clone()));
        for target in &command.targets {
            batch.push(WriteOp::LinkMedia {
                media_id: media.id.clone(),
                target: target.clone(),
            });
        }
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "media.create",
            EntityKind::Media,
            media.id.as_str(),
            serde_json::json!({
                "file_name": media.file_name,
                "mime_type": media.mime_type,
                "sha256": media.content_hash,
                "targets": command.targets.iter().map(|target| {
                    format!("{}:{}", target.kind(), target.id())
                }).collect::<Vec<_>>(),
            }),
        ));
        if let Err(error) = self.repository.commit(batch).await {
            // Best-effort cleanup; an orphaned blob is better than a dangling
            // database record. A future garbage collector can remove leftovers.
            let _ = self.media.delete(&stored.key).await;
            return Err(error.into());
        }
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Media,
            id: media.id.to_string(),
        });
        Ok(media)
    }

    /// Records metadata for bytes already staged in the media store. The hash
    /// and the binary signature are verified again at acceptance time so a
    /// forged proposal cannot attach unrelated bytes or a misleading type.
    pub async fn create_staged_media(
        &self,
        command: StagedMedia,
        actor: &Actor,
    ) -> AppResult<Media> {
        for target in &command.targets {
            self.ensure_media_target(target).await?;
        }
        if command.targets.is_empty() {
            return Err(ApplicationError::InvalidInput(
                "un média doit être associé à au moins une entité".to_owned(),
            ));
        }
        let bytes = self.media.get(&command.storage_key).await?;
        let actual_hash = hex::encode(Sha256::digest(&bytes));
        let actual_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if actual_hash != command.content_hash || actual_size != command.byte_size {
            return Err(ApplicationError::InvalidInput(
                "le média mis en attente ne correspond plus au contenu proposé".to_owned(),
            ));
        }
        if sniff_media_type(&bytes) != Some(command.mime_type.as_str()) {
            return Err(ApplicationError::InvalidInput(format!(
                "le type déclaré ({}) ne correspond pas au contenu du média",
                command.mime_type
            )));
        }
        let now = self.clock.now();
        let media = Media::new(
            genea_domain::MediaId::new(self.ids.next_id())?,
            command.kind,
            command.mime_type,
            command.file_name,
            command.storage_key,
            command.content_hash,
            command.byte_size,
            command.caption,
            now,
        )?;
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertMedia(media.clone()));
        for target in &command.targets {
            batch.push(WriteOp::LinkMedia {
                media_id: media.id.clone(),
                target: target.clone(),
            });
        }
        batch.audit(AuditEntry::new(
            now,
            actor.as_str(),
            "media.create",
            EntityKind::Media,
            media.id.as_str(),
            serde_json::json!({
                "file_name": media.file_name,
                "mime_type": media.mime_type,
                "sha256": media.content_hash,
                "staged": true,
                "targets": command.targets.iter().map(|target| {
                    format!("{}:{}", target.kind(), target.id())
                }).collect::<Vec<_>>(),
            }),
        ));
        self.repository.commit(batch).await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Media,
            id: media.id.to_string(),
        });
        Ok(media)
    }

    pub async fn media_bytes(&self, id: &genea_domain::MediaId) -> AppResult<(Media, Vec<u8>)> {
        let media = self
            .repository
            .get_media(id)
            .await?
            .filter(|media| media.archived_at.is_none())
            .ok_or_else(|| ApplicationError::NotFound {
                kind: "média",
                id: id.to_string(),
            })?;
        let bytes = self.media.get(&media.storage_key).await?;
        Ok((media, bytes))
    }

    /// Whether the target of a media link exists and is not archived.
    pub async fn media_target_exists(&self, target: &MediaTarget) -> bool {
        self.ensure_media_target(target).await.is_ok()
    }

    /// Stages media bytes in the content-addressed store without touching the
    /// genealogical database. Used by upload flows that then propose the
    /// `Media` record; an orphaned object can be garbage-collected.
    pub async fn stage_media(
        &self,
        media: genea_storage_api::PutMedia,
    ) -> AppResult<genea_storage_api::StoredObject> {
        Ok(self.media.put(media).await?)
    }

    pub async fn schema_version(&self) -> AppResult<u32> {
        Ok(self.repository.schema_version().await?)
    }

    pub async fn list_sources(
        &self,
        page: PageRequest,
    ) -> AppResult<genea_storage_api::Page<genea_domain::Source>> {
        Ok(self.repository.list_sources(page).await?)
    }

    pub async fn recent_audit(&self, limit: u32) -> AppResult<Vec<genea_storage_api::AuditRecord>> {
        Ok(self.repository.recent_audit(limit).await?)
    }

    pub async fn get_source(
        &self,
        id: &genea_domain::SourceId,
    ) -> AppResult<Option<genea_domain::Source>> {
        Ok(self
            .repository
            .get_source(id)
            .await?
            .filter(|source| source.archived_at.is_none()))
    }

    async fn ensure_media_target(&self, target: &MediaTarget) -> AppResult<()> {
        let exists = match target {
            MediaTarget::Person(id) => self.get_person(id).await?.is_some(),
            MediaTarget::Event(id) => self
                .repository
                .get_event(id)
                .await?
                .is_some_and(|event| event.archived_at.is_none()),
            MediaTarget::Source(id) => self
                .repository
                .get_source(id)
                .await?
                .is_some_and(|source| source.archived_at.is_none()),
            MediaTarget::Assertion(id) => self
                .repository
                .get_assertion(id)
                .await?
                .is_some_and(|assertion| assertion.archived_at.is_none()),
        };
        if exists {
            Ok(())
        } else {
            Err(ApplicationError::NotFound {
                kind: target.kind(),
                id: target.id().to_owned(),
            })
        }
    }

    // ----------------------------------------------------------- conversations

    pub async fn start_conversation(&self, title: impl Into<String>) -> AppResult<Conversation> {
        let now = self.clock.now();
        let conversation = Conversation {
            id: self.ids.next_id(),
            title: title.into(),
            created_at: now,
            updated_at: now,
            metadata: serde_json::json!({}),
        };
        self.conversations
            .create_conversation(&conversation)
            .await?;
        Ok(conversation)
    }

    pub async fn list_conversations(&self, limit: u32) -> AppResult<Page<Conversation>> {
        self.list_conversations_page(PageRequest::first(limit))
            .await
    }

    pub async fn list_conversations_page(
        &self,
        page: PageRequest,
    ) -> AppResult<Page<Conversation>> {
        Ok(self.conversations.list_conversations(page).await?)
    }

    pub async fn get_conversation(&self, id: &str) -> AppResult<Option<Conversation>> {
        Ok(self.conversations.get_conversation(id).await?)
    }

    pub async fn conversation_messages(&self, id: &str) -> AppResult<Vec<Message>> {
        Ok(self.conversations.all_messages(id).await?)
    }

    pub async fn append_message(&self, message: &Message) -> AppResult<()> {
        Ok(self.conversations.append_message(message).await?)
    }

    pub async fn rename_conversation(&self, id: &str, title: &str) -> AppResult<()> {
        Ok(self
            .conversations
            .rename_conversation(id, title, self.clock.now())
            .await?)
    }

    // -------------------------------------------------------------- proposals

    pub async fn propose(
        &self,
        mutation: ProposedMutation,
        conversation_id: Option<String>,
        rationale: impl Into<String>,
        proposer: &Actor,
    ) -> AppResult<Proposal> {
        let now = self.clock.now();
        // A proposal that can never be applied must not be stored and shown
        // as actionable: the same domain rules as at acceptance run here.
        if !proposer.may_propose() {
            return Err(ApplicationError::InvalidInput(format!(
                "acteur de proposition non reconnu : {}",
                proposer.as_str()
            )));
        }
        validate_mutation_shape(&mutation, now)?;
        self.validate_mutation_references(&mutation).await?;
        let proposal = Proposal {
            id: self.ids.next_id(),
            conversation_id,
            title: mutation.title_fr(),
            rationale: rationale.into(),
            payload: serde_json::json!({"mutation": mutation}),
            status: ProposalStatus::Pending,
            actor: proposer.as_str().to_owned(),
            created_at: now,
            decided_at: None,
        };
        self.proposals.save_proposal(&proposal).await?;
        self.record_audit(
            proposer,
            "proposal.create",
            EntityKind::Proposal,
            &proposal.id,
            serde_json::json!({"title": proposal.title}),
        )
        .await?;
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Proposal,
            id: proposal.id.clone(),
        });
        Ok(proposal)
    }

    pub async fn list_proposals(
        &self,
        status: Option<ProposalStatus>,
    ) -> AppResult<Vec<ProposalView>> {
        Ok(self
            .list_proposals_page(status, PageRequest::first(100))
            .await?
            .items)
    }

    pub async fn list_proposals_page(
        &self,
        status: Option<ProposalStatus>,
        page: PageRequest,
    ) -> AppResult<Page<ProposalView>> {
        let page = self.proposals.list_proposals(status, page).await?;
        Ok(Page {
            total: page.total,
            limit: page.limit,
            offset: page.offset,
            items: page.items.into_iter().map(Self::proposal_view).collect(),
        })
    }

    pub async fn proposal(&self, id: &str) -> AppResult<Option<ProposalView>> {
        Ok(self
            .proposals
            .get_proposal(id)
            .await?
            .map(Self::proposal_view))
    }

    /// One unreadable payload (older schema, removed variant) must not hide
    /// every other proposal: it is listed without its mutation.
    fn proposal_view(proposal: Proposal) -> ProposalView {
        let mutation = match Self::parse_proposal_mutation(&proposal) {
            Ok(mutation) => Some(mutation),
            Err(error) => {
                warn!(proposal = %proposal.id, %error, "unreadable proposal payload");
                None
            }
        };
        ProposalView { proposal, mutation }
    }

    /// Resolves a person-creation proposal from this conversation only. The creation audit
    /// identifies the actual record, including for proposals accepted by earlier versions.
    pub async fn conversation_person_proposal(
        &self,
        conversation_id: &str,
        proposal_id: &str,
    ) -> AppResult<Option<(ProposalStatus, Option<PersonId>)>> {
        let Some(proposal) = self.proposals.get_proposal(proposal_id).await? else {
            return Ok(None);
        };
        if proposal.conversation_id.as_deref() != Some(conversation_id)
            || !matches!(
                Self::parse_proposal_mutation(&proposal)?,
                ProposedMutation::CreatePerson(_)
            )
        {
            return Ok(None);
        }
        let mut person_id = None;
        if proposal.status == ProposalStatus::Accepted {
            // The mutation audit actor embeds the approver, which is not known
            // here: read it back from the proposal.accept audit entry.
            let audits = self
                .repository
                .audit_for(EntityKind::Proposal, &proposal.id)
                .await?;
            let approver = audits
                .iter()
                .find(|record| record.action == "proposal.accept")
                .map(|record| record.actor.clone());
            if let Some(approver) = approver {
                let actor = Actor::approval(&Actor::new(approver), &proposal.actor, &proposal.id);
                if let Some(id) = self.repository.person_created_by(actor.as_str()).await?
                    && self.get_person(&id).await?.is_some()
                {
                    person_id = Some(id);
                }
            }
        }
        Ok(Some((proposal.status, person_id)))
    }

    pub async fn accept_proposal(&self, id: &str, approver: &Actor) -> AppResult<()> {
        self.accept_proposal_confirmed(id, approver, None).await
    }

    /// Accepts a proposal. A purge proposal is applied only when the approver
    /// supplies the confirmation word here: the word stored in the payload was
    /// written by the proposer and proves nothing about the human decision.
    pub async fn accept_proposal_confirmed(
        &self,
        id: &str,
        approver: &Actor,
        confirmation: Option<&str>,
    ) -> AppResult<()> {
        let proposal =
            self.proposals
                .get_proposal(id)
                .await?
                .ok_or_else(|| ApplicationError::NotFound {
                    kind: "proposition",
                    id: id.to_owned(),
                })?;
        if proposal.status != ProposalStatus::Pending {
            return Err(ApplicationError::ProposalNotPending(id.to_owned()));
        }
        let mut mutation = Self::parse_proposal_mutation(&proposal)?;
        if let ProposedMutation::PurgeEntity(command) = &mut mutation {
            if confirmation.map(str::trim) != Some(PURGE_CONFIRMATION) {
                return Err(ApplicationError::InvalidInput(format!(
                    "accepter une purge définitive exige de saisir exactement {PURGE_CONFIRMATION} au moment de l'acceptation"
                )));
            }
            PURGE_CONFIRMATION.clone_into(&mut command.confirmation);
        }
        let approval_actor = Actor::approval(approver, &proposal.actor, &proposal.id);
        // Claim the proposal before touching any data: only one approver can
        // win this transition, so the mutation is applied at most once.
        self.transition_proposal(id, ProposalStatus::Pending, ProposalStatus::Applying)
            .await?;
        match self.apply_mutation(mutation, &approval_actor).await {
            Ok(()) => {
                self.transition_proposal(id, ProposalStatus::Applying, ProposalStatus::Accepted)
                    .await?;
                self.record_audit(
                    approver,
                    "proposal.accept",
                    EntityKind::Proposal,
                    id,
                    serde_json::json!({"approved_actor": approval_actor.as_str()}),
                )
                .await?;
                info!(proposal = id, "proposal accepted and applied");
                self.ui.publish(UiEvent::DataChanged {
                    kind: EntityKind::Proposal,
                    id: id.to_owned(),
                });
                Ok(())
            }
            Err(error) => {
                // A transient failure leaves the proposal decidable again; only a
                // definitive one freezes it. The original error is always returned.
                let (status, action) = if error.is_transient() {
                    (ProposalStatus::Pending, "proposal.retryable")
                } else {
                    (ProposalStatus::Failed, "proposal.fail")
                };
                let failed_staging = (status == ProposalStatus::Failed)
                    .then(|| Self::parse_proposal_mutation(&proposal).ok())
                    .flatten();
                if let Err(status_error) = self
                    .transition_proposal(id, ProposalStatus::Applying, status)
                    .await
                {
                    warn!(proposal = id, error = %status_error, "proposal status not updated after a failed application");
                } else if let Err(audit_error) = self
                    .record_audit(
                        approver,
                        action,
                        EntityKind::Proposal,
                        id,
                        serde_json::json!({"error": error.user_message()}),
                    )
                    .await
                {
                    warn!(proposal = id, error = %audit_error, "failed proposal application not audited");
                }
                if let Some(ProposedMutation::CreateMedia(staged)) = failed_staging {
                    self.discard_staged_blob(&staged.storage_key).await;
                }
                self.ui.publish(UiEvent::DataChanged {
                    kind: EntityKind::Proposal,
                    id: id.to_owned(),
                });
                Err(error)
            }
        }
    }

    /// Entities a new record would point to must exist when it is proposed: a
    /// mistyped identifier is reported to the proposer, instead of producing
    /// a pending card that can only fail at acceptance.
    async fn validate_mutation_references(&self, mutation: &ProposedMutation) -> AppResult<()> {
        match mutation {
            ProposedMutation::CreateEvent(command) => {
                for participant in &command.participants {
                    self.require_person(&participant.person_id).await?;
                }
            }
            ProposedMutation::CreateRelationship(command) => {
                for participant in &command.participants {
                    self.require_person(&participant.person_id).await?;
                }
            }
            ProposedMutation::CreateAssertion(command) => {
                self.ensure_subject_exists(&command.subject).await?;
                for source_id in &command.source_ids {
                    self.require_active_source(source_id).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Storage keys that something still needs: every media row (trash
    /// included) and every media proposal still awaiting a decision.
    async fn referenced_media_keys(&self) -> AppResult<HashSet<String>> {
        let mut keys: HashSet<String> = self
            .repository
            .snapshot()
            .await?
            .media
            .into_iter()
            .map(|media| media.storage_key)
            .collect();
        for status in [ProposalStatus::Pending, ProposalStatus::Applying] {
            let mut offset = 0;
            loop {
                let page = self
                    .proposals
                    .list_proposals(Some(status), PageRequest::new(500, offset))
                    .await?;
                let fetched = u32::try_from(page.items.len()).unwrap_or(u32::MAX);
                for proposal in &page.items {
                    if let Ok(ProposedMutation::CreateMedia(staged)) =
                        Self::parse_proposal_mutation(proposal)
                    {
                        keys.insert(staged.storage_key);
                    }
                }
                offset = offset.saturating_add(fetched);
                if fetched == 0 || u64::from(offset) >= page.total {
                    break;
                }
            }
        }
        Ok(keys)
    }

    /// Removes bytes staged for a media proposal that will never be applied
    /// (creation failed, proposal rejected or failed), unless a media row or
    /// another open proposal uses the same content. Best effort: a leftover
    /// blob is reclaimed later by [`Self::collect_media_garbage`].
    pub async fn discard_staged_blob(&self, storage_key: &str) {
        match self.referenced_media_keys().await {
            Ok(keys) if !keys.contains(storage_key) => {
                if let Err(error) = self.media.delete(storage_key).await {
                    warn!(storage_key, %error, "staged media blob not removed");
                }
            }
            Ok(_) => {}
            Err(error) => warn!(storage_key, %error, "staged media blob not checked"),
        }
    }

    /// Finds the stored objects that no media row and no open proposal
    /// references, and deletes them when `apply` is set.
    pub async fn collect_media_garbage(
        &self,
        apply: bool,
        actor: &Actor,
    ) -> AppResult<MediaGarbageReport> {
        let referenced = self.referenced_media_keys().await?;
        let unreferenced: Vec<String> = self
            .media
            .list_keys()
            .await?
            .into_iter()
            .filter(|key| !referenced.contains(key))
            .collect();
        let mut deleted = 0;
        if apply {
            for key in &unreferenced {
                if self.media.delete(key).await? {
                    deleted += 1;
                }
            }
            if deleted > 0 {
                self.record_audit(
                    actor,
                    "media.gc",
                    EntityKind::Media,
                    "store",
                    serde_json::json!({"deleted": deleted}),
                )
                .await?;
            }
        }
        Ok(MediaGarbageReport {
            unreferenced,
            deleted,
        })
    }

    async fn transition_proposal(
        &self,
        id: &str,
        expected: ProposalStatus,
        status: ProposalStatus,
    ) -> AppResult<()> {
        self.proposals
            .set_proposal_status(id, expected, status, self.clock.now())
            .await
            .map_err(|error| {
                if error.is_conflict() {
                    ApplicationError::ProposalNotPending(id.to_owned())
                } else {
                    error.into()
                }
            })
    }

    pub async fn reject_proposal(&self, id: &str, approver: &Actor) -> AppResult<()> {
        let proposal =
            self.proposals
                .get_proposal(id)
                .await?
                .ok_or_else(|| ApplicationError::NotFound {
                    kind: "proposition",
                    id: id.to_owned(),
                })?;
        if proposal.status != ProposalStatus::Pending {
            return Err(ApplicationError::ProposalNotPending(id.to_owned()));
        }
        self.transition_proposal(id, ProposalStatus::Pending, ProposalStatus::Rejected)
            .await?;
        self.record_audit(
            approver,
            "proposal.reject",
            EntityKind::Proposal,
            id,
            serde_json::json!({"title": proposal.title}),
        )
        .await?;
        // Bytes staged for a rejected media proposal have no owner left.
        if let Ok(ProposedMutation::CreateMedia(staged)) = Self::parse_proposal_mutation(&proposal)
        {
            self.discard_staged_blob(&staged.storage_key).await;
        }
        self.ui.publish(UiEvent::DataChanged {
            kind: EntityKind::Proposal,
            id: id.to_owned(),
        });
        Ok(())
    }

    async fn apply_mutation(&self, mutation: ProposedMutation, actor: &Actor) -> AppResult<()> {
        match mutation {
            ProposedMutation::CreatePerson(command) => {
                self.create_person(command, actor).await?;
            }
            ProposedMutation::CreateRelationship(command) => {
                self.create_relationship(command, actor).await?;
            }
            ProposedMutation::CreateEvent(command) => {
                self.create_event(command, actor).await?;
            }
            ProposedMutation::CreateSource(command) => {
                self.create_source(command, actor).await?;
            }
            ProposedMutation::CreateAssertion(command) => {
                self.create_assertion(command, actor).await?;
            }
            ProposedMutation::CreateMedia(command) => {
                self.create_staged_media(command, actor).await?;
            }
            ProposedMutation::UpdatePerson(command) => {
                self.update_person(command, actor).await?;
            }
            ProposedMutation::UpdateEvent(command) => {
                self.update_event(command, actor).await?;
            }
            ProposedMutation::UpdateRelationship(command) => {
                self.update_relationship(command, actor).await?;
            }
            ProposedMutation::UpdateSource(command) => {
                self.update_source(command, actor).await?;
            }
            ProposedMutation::UpdateAssertion(command) => {
                self.update_assertion(command, actor).await?;
            }
            ProposedMutation::UpdateMedia(command) => {
                self.update_media(command, actor).await?;
            }
            ProposedMutation::ArchiveEntity(command) => {
                self.archive_entity(command, actor).await?;
            }
            ProposedMutation::RestoreEntity(command) => {
                self.restore_entity(command, actor).await?;
            }
            ProposedMutation::PurgeEntity(command) => {
                self.purge_entity(command, actor).await?;
            }
            ProposedMutation::DeletePerson(command) => {
                self.delete_person(command, actor).await?;
            }
        }
        Ok(())
    }

    fn parse_proposal_mutation(proposal: &Proposal) -> AppResult<ProposedMutation> {
        let value = proposal.payload.get("mutation").cloned().ok_or_else(|| {
            ApplicationError::Serialization("proposal payload has no mutation field".to_owned())
        })?;
        serde_json::from_value(value).map_err(Into::into)
    }

    async fn record_audit(
        &self,
        actor: &Actor,
        action: &str,
        kind: EntityKind,
        id: &str,
        details: serde_json::Value,
    ) -> AppResult<()> {
        let mut batch = WriteBatch::new();
        batch.audit(AuditEntry::new(
            self.clock.now(),
            actor.as_str(),
            action,
            kind,
            id,
            details,
        ));
        self.repository.commit(batch).await?;
        Ok(())
    }

    // ------------------------------------------------------------------ tree

    /// Tree rendering with the default ancestor/descendant depth.
    pub async fn family_tree(&self, root: &PersonId) -> AppResult<TreeView> {
        self.tree(root, DEFAULT_DEPTH).await
    }

    /// Builds the tree around `root`. `depth` is the number of generations
    /// followed upwards and downwards through filiation; spouses and siblings
    /// of each person reached that way are included, but not their own
    /// spouses and siblings.
    pub async fn tree(&self, root: &PersonId, depth: u32) -> AppResult<TreeView> {
        let root_person = self.require_person(root).await?;
        let depth = depth.clamp(1, 8);

        // Breadth-first by waves: every node of a wave is expanded with one
        // batched relationship read, then the newcomers' people and events
        // are fetched in one read each — three round-trips per wave instead
        // of three per node.
        let root_events = self
            .repository
            .events_for_people(std::slice::from_ref(&root_person.id))
            .await?;
        let root_summary = summary_from_events(&root_person, &root_events);
        let mut nodes: BTreeMap<String, TreeNode> = BTreeMap::new();
        nodes.insert(
            root_person.id.to_string(),
            TreeNode {
                person: root_summary.clone(),
                generation: 0,
            },
        );
        let mut edges = BTreeMap::new();
        let mut expanded = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back((root_person.id.clone(), 0_i32, depth, depth, false));
        let mut truncated = false;

        while !queue.is_empty() {
            // The wave is everything queued so far: entries pushed while
            // processing it form the next wave.
            let wave: Vec<(PersonId, i32, u32, u32, bool)> = queue.drain(..).collect();
            let mut wave_ids = Vec::new();
            let mut wave_entries = Vec::new();
            for entry in wave {
                if expanded.insert(entry.0.to_string()) {
                    wave_ids.push(entry.0.clone());
                    wave_entries.push(entry);
                }
            }
            if wave_entries.is_empty() {
                continue;
            }

            let wave_relationships = self.repository.relationships_for_people(&wave_ids).await?;
            let mut by_person: HashMap<String, Vec<&genea_domain::Relationship>> = HashMap::new();
            for relationship in &wave_relationships {
                for participant in &relationship.participants {
                    by_person
                        .entry(participant.person_id.to_string())
                        .or_default()
                        .push(relationship);
                }
            }

            // Newcomers in discovery order, deduplicated: the first wave
            // entry that reaches a person decides its generation and
            // remaining depth, exactly like the per-node traversal did.
            let mut newcomers: Vec<TreeNewcomer> = Vec::new();
            let mut newcomer_ids = HashSet::new();

            for (person_id, generation, up_left, down_left, lateral) in &wave_entries {
                let empty: Vec<&genea_domain::Relationship> = Vec::new();
                let relationships = by_person.get(person_id.as_str()).unwrap_or(&empty);
                for relationship in relationships {
                    let Some(current) = relationship
                        .participants
                        .iter()
                        .find(|participant| participant.person_id == *person_id)
                    else {
                        continue;
                    };
                    let Some(other) = relationship
                        .participants
                        .iter()
                        .find(|participant| participant.person_id != *person_id)
                    else {
                        continue;
                    };

                    let (other_generation, next_up, next_down, label, directed) =
                        match (&relationship.kind, &current.role, &other.role) {
                            (
                                RelationshipKind::ParentChild { kind },
                                RelationshipRole::Child,
                                RelationshipRole::Parent,
                            ) => {
                                if *up_left == 0 {
                                    continue;
                                }
                                (
                                    generation - 1,
                                    up_left - 1,
                                    *down_left,
                                    format!("filiation ({})", kind_label(kind)),
                                    true,
                                )
                            }
                            (
                                RelationshipKind::ParentChild { kind },
                                RelationshipRole::Parent,
                                RelationshipRole::Child,
                            ) => {
                                if *down_left == 0 {
                                    continue;
                                }
                                (
                                    generation + 1,
                                    *up_left,
                                    down_left - 1,
                                    format!("filiation ({})", kind_label(kind)),
                                    true,
                                )
                            }
                            // `depth` bounds filiation. Unions and siblings do not
                            // consume it, so they are followed one step only:
                            // otherwise `tree(root, 1)` would walk the whole
                            // connected component through marriages.
                            (
                                RelationshipKind::Spousal { .. } | RelationshipKind::Sibling { .. },
                                _,
                                _,
                            ) if *lateral => continue,
                            (RelationshipKind::Spousal { kind }, _, _) => (
                                *generation,
                                *up_left,
                                *down_left,
                                format!("union ({})", kind_label(kind)),
                                false,
                            ),
                            (RelationshipKind::Sibling { kind }, _, _) => (
                                *generation,
                                *up_left,
                                *down_left,
                                format!("fratrie ({})", kind_label(kind)),
                                false,
                            ),
                            _ => continue,
                        };

                    let edge_key = if directed {
                        (
                            if *generation < other_generation {
                                person_id.to_string()
                            } else {
                                other.person_id.to_string()
                            },
                            if *generation < other_generation {
                                other.person_id.to_string()
                            } else {
                                person_id.to_string()
                            },
                            label.clone(),
                        )
                    } else {
                        let mut ends = [person_id.to_string(), other.person_id.to_string()];
                        ends.sort();
                        (ends[0].clone(), ends[1].clone(), label.clone())
                    };
                    edges.entry(edge_key).or_insert(TreeEdge {
                        from: person_id.to_string(),
                        to: other.person_id.to_string(),
                        kind: relationship.kind.code(),
                        label,
                    });

                    if nodes.contains_key(other.person_id.as_str())
                        || !newcomer_ids.insert(other.person_id.to_string())
                    {
                        continue;
                    }
                    newcomers.push(TreeNewcomer {
                        id: other.person_id.clone(),
                        generation: other_generation,
                        next_up,
                        next_down,
                        lateral: !directed,
                    });
                }
            }

            if newcomers.is_empty() {
                continue;
            }

            // One read for the people, one for their events, however many
            // newcomers the wave discovered.
            let newcomer_id_list: Vec<PersonId> = newcomers
                .iter()
                .map(|newcomer| newcomer.id.clone())
                .collect();
            let people = self.repository.people_by_ids(&newcomer_id_list).await?;
            let visible: HashMap<String, genea_domain::Person> = people
                .into_iter()
                .filter(|person| person.archived_at.is_none())
                .map(|person| (person.id.to_string(), person))
                .collect();
            let events = self.repository.events_for_people(&newcomer_id_list).await?;
            let mut events_by_person: HashMap<String, Vec<genea_domain::Event>> = HashMap::new();
            for event in events {
                let mut targets = HashSet::new();
                for participant in &event.participants {
                    targets.insert(participant.person_id.to_string());
                }
                for target in targets {
                    events_by_person
                        .entry(target)
                        .or_default()
                        .push(event.clone());
                }
            }

            for newcomer in newcomers {
                if nodes.len() >= MAX_TREE_NODES {
                    truncated = true;
                    break;
                }
                let Some(person) = visible.get(newcomer.id.as_str()) else {
                    continue;
                };
                let empty: Vec<genea_domain::Event> = Vec::new();
                let person_events = events_by_person.get(newcomer.id.as_str()).unwrap_or(&empty);
                let summary = summary_from_events(person, person_events);
                nodes.insert(
                    person.id.to_string(),
                    TreeNode {
                        person: summary,
                        generation: newcomer.generation,
                    },
                );
                queue.push_back((
                    person.id.clone(),
                    newcomer.generation,
                    newcomer.next_up,
                    newcomer.next_down,
                    newcomer.lateral,
                ));
            }
        }

        // An edge is recorded before its target is resolved; drop those whose
        // target was truncated away or is hidden (archived), so every edge
        // returned joins two returned nodes.
        let edges = edges
            .into_values()
            .filter(|edge: &TreeEdge| {
                nodes.contains_key(&edge.from) && nodes.contains_key(&edge.to)
            })
            .collect();
        Ok(TreeView {
            root: root_summary,
            nodes: nodes.into_values().collect(),
            edges,
            truncated,
        })
    }

    // -------------------------------------------------------------- timeline

    pub async fn timeline(
        &self,
        person_id: Option<&PersonId>,
        limit: u32,
    ) -> AppResult<TimelineView> {
        let subject = if let Some(id) = person_id {
            Some(
                self.summary_with_events(&self.require_person(id).await?)
                    .await?,
            )
        } else {
            None
        };
        let page = self
            .repository
            .list_events(
                &genea_storage_api::EventFilter {
                    person_id: person_id.cloned(),
                    kind: None,
                    text: None,
                },
                PageRequest::first(limit.clamp(1, 1000)),
            )
            .await?;

        let total = page.total;
        let mut needed = HashSet::new();
        for event in &page.items {
            for participant in &event.participants {
                needed.insert(participant.person_id.clone());
            }
        }
        let summaries = self.load_summaries(needed.into_iter().collect()).await?;
        let mut entries = Vec::new();
        let mut undated = 0;
        for event in page.items {
            if event.date.is_none() {
                undated += 1;
            }
            let date_label = event.date.as_ref().map(ToString::to_string);
            entries.push(TimelineEntry {
                event: participants_or_default(&summaries, &event),
                date_label,
            });
        }
        entries.sort_by(|left, right| {
            left.event
                .event
                .date_sort_key()
                .cmp(&right.event.event.date_sort_key())
        });
        Ok(TimelineView {
            subject,
            entries,
            undated,
            total,
        })
    }

    // ---------------------------------------------------------------- export

    pub async fn export(&self) -> AppResult<ExportBundle> {
        self.export_with_media(false).await
    }

    /// Exports the structured store. When `include_media_bytes` is true, media
    /// payloads are embedded as base64 and the format version is 2, making the
    /// file portable to another machine. The default version-1 export remains
    /// metadata-only and can only restore media already present locally.
    pub async fn export_with_media(&self, include_media_bytes: bool) -> AppResult<ExportBundle> {
        self.collect_export(include_media_bytes, usize::MAX).await
    }

    async fn collect_export(
        &self,
        include_media_bytes: bool,
        media_budget: usize,
    ) -> AppResult<ExportBundle> {
        // Export from an unfiltered snapshot, not from active workspace lists.
        // Otherwise archiving a person would silently omit the archived row and
        // its dependent events/relationships from a so-called portable backup.
        let snapshot = self.repository.snapshot().await?;
        let mut media = Vec::new();
        let mut encoded_size = 0usize;
        let mut targets_by_media: HashMap<MediaId, Vec<MediaTarget>> = HashMap::new();
        for link in snapshot.media_links {
            targets_by_media
                .entry(link.media_id)
                .or_default()
                .push(link.target);
        }
        for medium in snapshot.media {
            let targets = targets_by_media.remove(&medium.id).unwrap_or_default();
            let data_base64 = if include_media_bytes {
                let expected = usize::try_from(medium.byte_size).unwrap_or(usize::MAX);
                if encoded_size.saturating_add(expected.div_ceil(3).saturating_mul(4))
                    > media_budget
                {
                    return Err(portable_export_too_large());
                }
                let bytes = self.media.get(&medium.storage_key).await?;
                encoded_size =
                    encoded_size.saturating_add(bytes.len().div_ceil(3).saturating_mul(4));
                if encoded_size > media_budget {
                    return Err(portable_export_too_large());
                }
                Some(base64::engine::general_purpose::STANDARD.encode(bytes))
            } else {
                None
            };
            media.push(ExportMedia {
                media: medium,
                targets,
                data_base64,
            });
        }
        Ok(ExportBundle {
            format: "genea-json",
            format_version: if include_media_bytes { 2 } else { 1 },
            schema_version: self.repository.schema_version().await?,
            generated_at: self.clock.now(),
            people: snapshot.people,
            events: snapshot.events,
            relationships: snapshot.relationships,
            sources: snapshot.sources,
            assertions: snapshot.assertions,
            media,
        })
    }

    pub async fn export_json(&self) -> AppResult<String> {
        Ok(serde_json::to_string_pretty(&self.export().await?)?)
    }

    pub async fn export_json_with_media(&self, include_media_bytes: bool) -> AppResult<String> {
        Ok(serde_json::to_string_pretty(
            &self.export_with_media(include_media_bytes).await?,
        )?)
    }

    /// Generates a portable export that can be read back under the same limit.
    pub async fn export_portable_limited(&self, max_bytes: usize) -> AppResult<String> {
        let bundle = self.collect_export(true, max_bytes).await?;
        let text = serde_json::to_string(&bundle)?;
        if text.len() > max_bytes {
            return Err(portable_export_too_large());
        }
        Ok(text)
    }

    /// GEDCOM 5.5.1 rendering of the active workspace. Archived rows and
    /// dependencies hidden through them are excluded; use portable JSON for a
    /// complete backup. Non-fatal conversion issues are logged, traced and
    /// returned as warnings.
    pub async fn export_gedcom(&self) -> AppResult<(String, Vec<String>)> {
        let mut bundle = self.export().await?;
        filter_export_to_active_workspace(&mut bundle);
        let rendered = crate::gedcom_export::export(&bundle);
        for warning in &rendered.warnings {
            tracing::warn!("export GEDCOM : {warning}");
        }
        Ok((rendered.text, rendered.warnings))
    }

    // --------------------------------------------------------------- helpers

    async fn load_summaries(
        &self,
        ids: Vec<PersonId>,
    ) -> AppResult<HashMap<String, PersonSummary>> {
        let mut summaries = HashMap::new();
        for id in ids {
            if summaries.contains_key(id.as_str()) {
                continue;
            }
            if let Some(person) = self.get_person(&id).await? {
                summaries.insert(id.to_string(), PersonSummary::from_person(&person));
            }
        }
        Ok(summaries)
    }

    async fn summary_with_events(&self, person: &Person) -> AppResult<PersonSummary> {
        let events = self
            .repository
            .events_for_person(&person.id, DEFAULT_PAGE)
            .await?;
        Ok(summary_from_events(person, &events.items))
    }
}

/// A node discovered while expanding a tree wave, queued for the next one.
struct TreeNewcomer {
    id: PersonId,
    generation: i32,
    next_up: u32,
    next_down: u32,
    lateral: bool,
}

/// Birth/death dates of a person, picked from events already in memory.
/// Shared by the per-person summary path and the batched tree traversal.
fn summary_from_events(person: &Person, events: &[genea_domain::Event]) -> PersonSummary {
    let mut summary = PersonSummary::from_person(person);
    for event in events {
        match event.kind {
            genea_domain::EventKind::Birth if summary.birth.is_none() => {
                summary.birth = event.date.as_ref().map(ToString::to_string);
            }
            genea_domain::EventKind::Death if summary.death.is_none() => {
                summary.death = event.date.as_ref().map(ToString::to_string);
            }
            _ => {}
        }
    }
    summary
}

fn participants_or_default(summaries: &HashMap<String, PersonSummary>, event: &Event) -> EventView {
    let participants: Vec<PersonSummary> = event
        .participants
        .iter()
        .filter_map(|participant| summaries.get(participant.person_id.as_str()).cloned())
        .collect();
    EventView {
        hidden_participants: event.participants.len() - participants.len(),
        event: event.clone(),
        participants,
    }
}

fn kind_label(kind: &impl KindLabel) -> String {
    kind.label_fr()
}

trait KindLabel {
    fn label_fr(&self) -> String;
}

impl KindLabel for genea_domain::ParentChildKind {
    fn label_fr(&self) -> String {
        use genea_domain::ParentChildKind;
        match self {
            ParentChildKind::Biological => "biologique".to_owned(),
            ParentChildKind::Adoptive => "adoptive".to_owned(),
            ParentChildKind::Step => "belle-filiation".to_owned(),
            ParentChildKind::Foster => "accueil".to_owned(),
            ParentChildKind::Guardian => "tutelle".to_owned(),
            ParentChildKind::Unknown => "nature inconnue".to_owned(),
            ParentChildKind::Other(label) => label.clone(),
        }
    }
}

impl KindLabel for genea_domain::SpousalKind {
    fn label_fr(&self) -> String {
        use genea_domain::SpousalKind;
        match self {
            SpousalKind::Marriage => "mariage".to_owned(),
            SpousalKind::CivilUnion => "union civile".to_owned(),
            SpousalKind::Partnership => "partenariat".to_owned(),
            SpousalKind::Informal => "union libre".to_owned(),
            SpousalKind::Unknown => "nature inconnue".to_owned(),
            SpousalKind::Other(label) => label.clone(),
        }
    }
}

impl KindLabel for genea_domain::SiblingKind {
    fn label_fr(&self) -> String {
        use genea_domain::SiblingKind;
        match self {
            SiblingKind::Full => "germains".to_owned(),
            SiblingKind::Half => "demi-frères/sœurs".to_owned(),
            SiblingKind::Adoptive => "adoptive".to_owned(),
            SiblingKind::Step => "belle-fratrie".to_owned(),
            SiblingKind::Unknown => "nature inconnue".to_owned(),
            SiblingKind::Other(label) => label.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportMedia {
    pub media: Media,
    pub targets: Vec<MediaTarget>,
    /// Base64-encoded bytes when the caller requested a portable export.
    /// Omitted by the default structured-data export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportBundle {
    pub format: &'static str,
    pub format_version: u32,
    pub schema_version: u32,
    pub generated_at: DateTime<Utc>,
    pub people: Vec<Person>,
    pub events: Vec<Event>,
    pub relationships: Vec<genea_domain::Relationship>,
    pub sources: Vec<Source>,
    pub assertions: Vec<Assertion>,
    pub media: Vec<ExportMedia>,
}

fn portable_export_too_large() -> ApplicationError {
    ApplicationError::InvalidInput(
        "la sauvegarde dépasse la limite de l’interface web ; utilisez l’export JSON de la CLI avec --include-media".to_owned(),
    )
}

/// Checks everything about a proposed mutation that does not depend on the
/// stored data: the domain constructors run on a throw-away copy. References
/// to other entities and revisions are checked at acceptance.
fn validate_mutation_shape(mutation: &ProposedMutation, now: DateTime<Utc>) -> AppResult<()> {
    const PLACEHOLDER: &str = "validation";
    let person = |command: &NewPerson| -> AppResult<()> {
        if command.names.is_empty() {
            return Err(ApplicationError::InvalidInput(
                "une personne doit avoir au moins un nom".to_owned(),
            ));
        }
        Person::new(
            PersonId::from_trusted(PLACEHOLDER),
            command.names.clone(),
            command.sex.clone(),
            command.notes.clone(),
            now,
        )?;
        Ok(())
    };
    let event = |command: &NewEvent| -> AppResult<()> {
        Event::new(
            EventId::from_trusted(PLACEHOLDER),
            command.kind.clone(),
            command.date.clone(),
            command.place.clone(),
            command.participants.clone(),
            command.description.clone(),
            now,
        )?;
        Ok(())
    };
    let relationship = |command: &NewRelationship| -> AppResult<()> {
        Relationship::new(
            RelationshipId::from_trusted(PLACEHOLDER),
            command.kind.clone(),
            command.participants.clone(),
            command.start_date.clone(),
            command.end_date.clone(),
            command.notes.clone(),
            now,
        )?;
        Ok(())
    };
    let source = |command: &NewSource| -> AppResult<()> {
        let mut source = Source::new(
            SourceId::from_trusted(PLACEHOLDER),
            command.kind.clone(),
            command.title.clone(),
            now,
        )?;
        source
            .archive_reference
            .clone_from(&command.archive_reference);
        source.repository.clone_from(&command.repository);
        source.description.clone_from(&command.description);
        source.url.clone_from(&command.url);
        source
            .consultation_notes
            .clone_from(&command.consultation_notes);
        source.validate()?;
        Ok(())
    };
    let assertion = |command: &NewAssertion| -> AppResult<()> {
        Assertion::new(
            AssertionId::from_trusted(PLACEHOLDER),
            command.subject.clone(),
            command.proposition.clone(),
            command.status,
            command.source_ids.clone(),
            command.author.clone(),
            command.confidence,
            now,
        )?;
        Ok(())
    };
    match mutation {
        ProposedMutation::CreatePerson(command) => person(command),
        ProposedMutation::UpdatePerson(command) => person(&command.changes),
        ProposedMutation::CreateEvent(command) => event(command),
        ProposedMutation::UpdateEvent(command) => event(&command.changes),
        ProposedMutation::CreateRelationship(command) => relationship(command),
        ProposedMutation::UpdateRelationship(command) => relationship(&command.changes),
        ProposedMutation::CreateSource(command) => source(command),
        ProposedMutation::UpdateSource(command) => source(&command.changes),
        ProposedMutation::CreateAssertion(command) => assertion(command),
        ProposedMutation::UpdateAssertion(command) => assertion(&command.changes),
        ProposedMutation::CreateMedia(_)
        | ProposedMutation::UpdateMedia(_)
        | ProposedMutation::ArchiveEntity(_)
        | ProposedMutation::RestoreEntity(_)
        | ProposedMutation::PurgeEntity(_)
        | ProposedMutation::DeletePerson(_) => Ok(()),
    }
}

/// The `(parent, child)` edge of a parent/child relationship, if it is one.
fn parent_child_edge(
    kind: &genea_domain::RelationshipKind,
    participants: &[genea_domain::RelationshipParticipant],
) -> Option<(PersonId, PersonId)> {
    if !matches!(kind, genea_domain::RelationshipKind::ParentChild { .. }) {
        return None;
    }
    let parent = participants
        .iter()
        .find(|p| p.role == genea_domain::RelationshipRole::Parent)?;
    let child = participants
        .iter()
        .find(|p| p.role == genea_domain::RelationshipRole::Child)?;
    Some((parent.person_id.clone(), child.person_id.clone()))
}

/// Depth-first search over parent→child edges: `true` when a person is its
/// own ancestor. `expanded` guards the recursion on a legacy cyclic graph.
fn filiation_cycle_exists(edges: &[(PersonId, PersonId)]) -> bool {
    use std::collections::{BTreeMap, BTreeSet};
    let mut children_of: BTreeMap<&PersonId, Vec<&PersonId>> = BTreeMap::new();
    for (parent, child) in edges {
        children_of.entry(parent).or_default().push(child);
    }
    edges.iter().any(|(parent, _)| {
        // A cycle exists when a parent is reachable from its own child.
        edges.iter().any(|(p, child)| {
            p == parent && filiation_reaches(&children_of, child, parent, &mut BTreeSet::new())
        })
    })
}

fn filiation_reaches(
    children_of: &std::collections::BTreeMap<&PersonId, Vec<&PersonId>>,
    from: &PersonId,
    target: &PersonId,
    expanded: &mut std::collections::BTreeSet<PersonId>,
) -> bool {
    if from == target {
        return true;
    }
    if !expanded.insert(from.clone()) {
        return false;
    }
    children_of
        .get(from)
        .into_iter()
        .flatten()
        .any(|child| filiation_reaches(children_of, child, target, expanded))
}

/// Blocking dependencies and media links found before a purge.
type PurgePlan = (Vec<String>, Vec<(MediaId, MediaTarget)>);

/// Outcome of [`Application::collect_media_garbage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaGarbageReport {
    /// Keys held by the store that nothing references.
    pub unreferenced: Vec<String>,
    /// Objects actually deleted (0 for a dry run).
    pub deleted: usize,
}

/// Recognises, from its binary signature, a media type that may be staged by a
/// proposal and displayed inline. Returns `None` for anything else.
#[must_use]
pub fn sniff_media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}
