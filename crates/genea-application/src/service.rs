use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use base64::Engine as _;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use genea_domain::{
    Assertion, AssertionId, AssertionStatus, EntityKind, Event, EventId, Media, MediaTarget,
    Person, PersonId, RelationshipId, RelationshipKind, RelationshipRole, Source, SourceId,
    SubjectRef,
};
use genea_storage_api::{
    AuditEntry, Conversation, ConversationStore, GenealogyRepository, MediaStore, Message, Page,
    PageRequest, PersonFilter, Proposal, ProposalStatus, ProposalStore, SearchHit, SearchProvider,
    StoreStats, WriteBatch, WriteOp,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{debug, info};

use crate::actor::Actor;
use crate::clock::{Clock, IdGenerator, SystemClock, UuidGenerator};
use crate::commands::{
    NewAssertion, NewEvent, NewMedia, NewPerson, NewRelationship, NewSource, ProposedMutation,
    StagedMedia,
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
const DEFAULT_PAGE: PageRequest = PageRequest {
    limit: 500,
    offset: 0,
};

/// Longest ancestor/descendant path rendered by the MVP tree view.
const DEFAULT_DEPTH: u32 = 3;
const MAX_TREE_NODES: usize = 150;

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

    #[must_use]
    pub fn ui(&self) -> &UiBus {
        &self.ui
    }

    #[must_use]
    pub fn repository(&self) -> &Arc<dyn GenealogyRepository> {
        &self.repository
    }

    #[must_use]
    pub fn media_store(&self) -> &Arc<dyn MediaStore> {
        &self.media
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

    pub async fn backup(&self, destination: &std::path::Path) -> AppResult<()> {
        Ok(self.repository.backup_to(destination).await?)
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

    pub async fn get_person(&self, id: &PersonId) -> AppResult<Option<Person>> {
        Ok(self.repository.get_person(id).await?)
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
        Ok(self
            .repository
            .list_people(&PersonFilter::text(query), PageRequest::first(limit))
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

        let events = events_page
            .items
            .into_iter()
            .map(|event| EventView {
                participants: event
                    .participants
                    .iter()
                    .filter_map(|participant| {
                        summaries.get(participant.person_id.as_str()).cloned()
                    })
                    .collect(),
                event,
            })
            .collect();
        let relationships = relationships_page
            .items
            .into_iter()
            .map(|relationship| RelationshipView {
                people: relationship
                    .participants
                    .iter()
                    .filter_map(|participant| {
                        summaries.get(participant.person_id.as_str()).cloned()
                    })
                    .collect(),
                relationship,
            })
            .collect();

        Ok(PersonDetail {
            person,
            events,
            relationships,
            assertions,
            media,
        })
    }

    // ----------------------------------------------------------- relationships

    pub async fn create_relationship(
        &self,
        command: NewRelationship,
        actor: &Actor,
    ) -> AppResult<genea_domain::Relationship> {
        for participant in &command.participants {
            self.require_person(&participant.person_id).await?;
        }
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
            if self.repository.get_source(source_id).await?.is_none() {
                return Err(ApplicationError::NotFound {
                    kind: "source",
                    id: source_id.to_string(),
                });
            }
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
            SubjectRef::Person(id) => self.repository.get_person(id).await?.is_some(),
            SubjectRef::Event(id) => self.repository.get_event(id).await?.is_some(),
            SubjectRef::Relationship(id) => self.repository.get_relationship(id).await?.is_some(),
            SubjectRef::Media(id) => self.repository.get_media(id).await?.is_some(),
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
        let now = self.clock.now();
        let actor = "import:gedcom";
        let mut batch = WriteBatch::new();
        let mut report = ImportReport {
            warnings: parsed.warnings.len(),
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

        self.repository.commit(batch).await?;
        for kind in [
            EntityKind::Person,
            EntityKind::Event,
            EntityKind::Relationship,
            EntityKind::Source,
            EntityKind::Assertion,
        ] {
            self.ui.publish(UiEvent::DataChanged {
                kind,
                id: "gedcom-import".to_owned(),
            });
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

    // ----------------------------------------------------------- JSON import

    /// Validates a JSON export and reports what would be imported. No entity
    /// and no media byte is written. `skip_existing` is reflected in the
    /// estimated counts so the CLI dry-run matches the real command.
    pub async fn json_preview(
        &self,
        text: &str,
        skip_existing: bool,
    ) -> AppResult<JsonImportReport> {
        let prepared = crate::json_import::prepare(text)?;
        self.validate_json_import(&prepared).await?;
        let mut warnings = self.validate_json_media_availability(&prepared).await?;
        let mut report = JsonImportReport {
            imported: JsonImportStats {
                people: prepared.file.people.len(),
                events: prepared.file.events.len(),
                relationships: prepared.file.relationships.len(),
                sources: prepared.file.sources.len(),
                assertions: prepared.file.assertions.len(),
                media: prepared.file.media.len(),
                media_links: prepared
                    .file
                    .media
                    .iter()
                    .map(|entry| entry.targets.len())
                    .sum(),
            },
            skipped_existing: 0,
            warnings: Vec::new(),
        };

        if skip_existing {
            for person in &prepared.file.people {
                if self.repository.get_person(&person.id).await?.is_some() {
                    report.skipped_existing += 1;
                    report.imported.people = report.imported.people.saturating_sub(1);
                }
            }
            for event in &prepared.file.events {
                if self.repository.get_event(&event.id).await?.is_some() {
                    report.skipped_existing += 1;
                    report.imported.events = report.imported.events.saturating_sub(1);
                }
            }
            for relationship in &prepared.file.relationships {
                if self
                    .repository
                    .get_relationship(&relationship.id)
                    .await?
                    .is_some()
                {
                    report.skipped_existing += 1;
                    report.imported.relationships = report.imported.relationships.saturating_sub(1);
                }
            }
            for source in &prepared.file.sources {
                if self.repository.get_source(&source.id).await?.is_some() {
                    report.skipped_existing += 1;
                    report.imported.sources = report.imported.sources.saturating_sub(1);
                }
            }
            for assertion in &prepared.file.assertions {
                if self
                    .repository
                    .get_assertion(&assertion.id)
                    .await?
                    .is_some()
                {
                    report.skipped_existing += 1;
                    report.imported.assertions = report.imported.assertions.saturating_sub(1);
                }
            }
            for entry in &prepared.file.media {
                if self.repository.get_media(&entry.media.id).await?.is_some() {
                    report.skipped_existing += 1;
                    report.imported.media = report.imported.media.saturating_sub(1);
                    report.imported.media_links = report
                        .imported
                        .media_links
                        .saturating_sub(entry.targets.len());
                }
            }
        }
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

        let mut people = Vec::new();
        for person in &prepared.file.people {
            if skip_existing && self.repository.get_person(&person.id).await?.is_some() {
                report.skipped_existing += 1;
            } else {
                people.push(person.clone());
                report.imported.people += 1;
            }
        }
        let mut events = Vec::new();
        for event in &prepared.file.events {
            if skip_existing && self.repository.get_event(&event.id).await?.is_some() {
                report.skipped_existing += 1;
            } else {
                events.push(event.clone());
                report.imported.events += 1;
            }
        }
        let mut relationships = Vec::new();
        for relationship in &prepared.file.relationships {
            if skip_existing
                && self
                    .repository
                    .get_relationship(&relationship.id)
                    .await?
                    .is_some()
            {
                report.skipped_existing += 1;
            } else {
                relationships.push(relationship.clone());
                report.imported.relationships += 1;
            }
        }
        let mut sources = Vec::new();
        for source in &prepared.file.sources {
            if skip_existing && self.repository.get_source(&source.id).await?.is_some() {
                report.skipped_existing += 1;
            } else {
                sources.push(source.clone());
                report.imported.sources += 1;
            }
        }
        let mut assertions = Vec::new();
        for assertion in &prepared.file.assertions {
            if skip_existing
                && self
                    .repository
                    .get_assertion(&assertion.id)
                    .await?
                    .is_some()
            {
                report.skipped_existing += 1;
            } else {
                assertions.push(assertion.clone());
                report.imported.assertions += 1;
            }
        }
        let mut media_entries = Vec::new();
        for entry in &prepared.file.media {
            if skip_existing && self.repository.get_media(&entry.media.id).await?.is_some() {
                report.skipped_existing += 1;
            } else {
                media_entries.push(entry.clone());
                report.imported.media += 1;
                report.imported.media_links += entry.targets.len();
            }
        }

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
            self.ui.publish(UiEvent::DataChanged {
                kind,
                id: "json-import".to_owned(),
            });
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
    ) -> AppResult<Vec<String>> {
        let mut local_only = 0_usize;
        for entry in &prepared.file.media {
            if prepared.media_bytes.contains_key(entry.media.id.as_str()) {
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
        Ok(self.repository.get_person(id).await?.is_some())
    }

    async fn json_event_exists(&self, id: &EventId, imported: &HashSet<String>) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self.repository.get_event(id).await?.is_some())
    }

    async fn json_source_exists(
        &self,
        id: &SourceId,
        imported: &HashSet<String>,
    ) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self.repository.get_source(id).await?.is_some())
    }

    async fn json_media_exists(
        &self,
        id: &genea_domain::MediaId,
        imported: &HashSet<String>,
    ) -> AppResult<bool> {
        if imported.contains(id.as_str()) {
            return Ok(true);
        }
        Ok(self.repository.get_media(id).await?.is_some())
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
                    Ok(self.repository.get_relationship(id).await?.is_some())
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
    /// is verified again at acceptance time so a forged proposal cannot attach
    /// unrelated bytes under a misleading name or type.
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
        let media =
            self.repository
                .get_media(id)
                .await?
                .ok_or_else(|| ApplicationError::NotFound {
                    kind: "média",
                    id: id.to_string(),
                })?;
        let bytes = self.media.get(&media.storage_key).await?;
        Ok((media, bytes))
    }

    async fn ensure_media_target(&self, target: &MediaTarget) -> AppResult<()> {
        let exists = match target {
            MediaTarget::Person(id) => self.repository.get_person(id).await?.is_some(),
            MediaTarget::Event(id) => self.repository.get_event(id).await?.is_some(),
            MediaTarget::Source(id) => self.repository.get_source(id).await?.is_some(),
            MediaTarget::Assertion(id) => self.repository.get_assertion(id).await?.is_some(),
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
        Ok(self
            .conversations
            .list_conversations(PageRequest::first(limit))
            .await?)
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
        let page = self
            .proposals
            .list_proposals(status, PageRequest::first(100))
            .await?;
        page.items
            .into_iter()
            .map(|proposal| {
                let mutation = Self::parse_proposal_mutation(&proposal)?;
                Ok(ProposalView { proposal, mutation })
            })
            .collect()
    }

    pub async fn proposal(&self, id: &str) -> AppResult<Option<ProposalView>> {
        let Some(proposal) = self.proposals.get_proposal(id).await? else {
            return Ok(None);
        };
        let mutation = Self::parse_proposal_mutation(&proposal)?;
        Ok(Some(ProposalView { proposal, mutation }))
    }

    pub async fn accept_proposal(&self, id: &str, approver: &Actor) -> AppResult<()> {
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
        let mutation = Self::parse_proposal_mutation(&proposal)?;
        let approval_actor = Actor::approval(&proposal.actor, &proposal.id);
        let result = self.apply_mutation(mutation, &approval_actor).await;
        let now = self.clock.now();
        match result {
            Ok(()) => {
                self.proposals
                    .set_proposal_status(id, ProposalStatus::Accepted, now)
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
                self.proposals
                    .set_proposal_status(id, ProposalStatus::Failed, now)
                    .await?;
                self.record_audit(
                    approver,
                    "proposal.fail",
                    EntityKind::Proposal,
                    id,
                    serde_json::json!({"error": error.user_message()}),
                )
                .await?;
                Err(error)
            }
        }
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
        self.proposals
            .set_proposal_status(id, ProposalStatus::Rejected, self.clock.now())
            .await?;
        self.record_audit(
            approver,
            "proposal.reject",
            EntityKind::Proposal,
            id,
            serde_json::json!({"title": proposal.title}),
        )
        .await?;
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

    pub async fn tree(&self, root: &PersonId, depth: u32) -> AppResult<TreeView> {
        let root_person = self.require_person(root).await?;
        let root_summary = self.summary_with_events(&root_person).await?;
        let depth = depth.clamp(1, 8);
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
        queue.push_back((root_person.id.clone(), 0_i32, depth, depth));
        let mut truncated = false;

        while let Some((person_id, generation, up_left, down_left)) = queue.pop_front() {
            if !expanded.insert(person_id.to_string()) {
                continue;
            }
            let relationships = self
                .repository
                .relationships_for_person(&person_id, DEFAULT_PAGE)
                .await?;
            for relationship in relationships.items {
                let Some(current) = relationship
                    .participants
                    .iter()
                    .find(|participant| participant.person_id == person_id)
                else {
                    continue;
                };
                let Some(other) = relationship
                    .participants
                    .iter()
                    .find(|participant| participant.person_id != person_id)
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
                            if up_left == 0 {
                                continue;
                            }
                            (
                                generation - 1,
                                up_left - 1,
                                down_left,
                                format!("filiation ({})", kind_label(kind)),
                                true,
                            )
                        }
                        (
                            RelationshipKind::ParentChild { kind },
                            RelationshipRole::Parent,
                            RelationshipRole::Child,
                        ) => {
                            if down_left == 0 {
                                continue;
                            }
                            (
                                generation + 1,
                                up_left,
                                down_left - 1,
                                format!("filiation ({})", kind_label(kind)),
                                true,
                            )
                        }
                        (RelationshipKind::Spousal { kind }, _, _) => (
                            generation,
                            up_left,
                            down_left,
                            format!("union ({})", kind_label(kind)),
                            false,
                        ),
                        (RelationshipKind::Sibling { kind }, _, _) => (
                            generation,
                            up_left,
                            down_left,
                            format!("fratrie ({})", kind_label(kind)),
                            false,
                        ),
                        _ => continue,
                    };

                let edge_key = if directed {
                    (
                        if generation < other_generation {
                            person_id.to_string()
                        } else {
                            other.person_id.to_string()
                        },
                        if generation < other_generation {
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

                if nodes.contains_key(other.person_id.as_str()) {
                    continue;
                }
                if nodes.len() >= MAX_TREE_NODES {
                    truncated = true;
                    continue;
                }
                let Some(person) = self.repository.get_person(&other.person_id).await? else {
                    continue;
                };
                let summary = self.summary_with_events(&person).await?;
                nodes.insert(
                    person.id.to_string(),
                    TreeNode {
                        person: summary,
                        generation: other_generation,
                    },
                );
                queue.push_back((person.id.clone(), other_generation, next_up, next_down));
            }
        }

        Ok(TreeView {
            root: root_summary,
            nodes: nodes.into_values().collect(),
            edges: edges.into_values().collect(),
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
        let people = self.collect_people().await?;
        let events = self.collect_events().await?;
        let relationships = self.collect_relationships().await?;
        let sources = self.collect_sources().await?;
        let assertions = self.collect_assertions().await?;
        let media = self.collect_media(include_media_bytes).await?;
        Ok(ExportBundle {
            format: "genea-json",
            format_version: if include_media_bytes { 2 } else { 1 },
            schema_version: self.repository.schema_version().await?,
            generated_at: self.clock.now(),
            people,
            events,
            relationships,
            sources,
            assertions,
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

    /// GEDCOM 5.5.1 rendering of the whole store. Non-fatal conversion issues
    /// are logged and collected in the returned warnings and traced.
    pub async fn export_gedcom(&self) -> AppResult<(String, Vec<String>)> {
        let bundle = self.export().await?;
        let rendered = crate::gedcom_export::export(&bundle);
        for warning in &rendered.warnings {
            tracing::warn!("export GEDCOM : {warning}");
        }
        Ok((rendered.text, rendered.warnings))
    }

    async fn collect_people(&self) -> AppResult<Vec<Person>> {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = self
                .repository
                .list_people(&PersonFilter::default(), PageRequest::new(500, offset))
                .await?;
            let fetched = page.items.len();
            items.extend(page.items);
            offset += u32::try_from(fetched).unwrap_or(u32::MAX);
            if fetched == 0 || u64::from(offset) >= page.total {
                break;
            }
        }
        Ok(items)
    }

    async fn collect_events(&self) -> AppResult<Vec<Event>> {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = self
                .repository
                .list_events(
                    &genea_storage_api::EventFilter::default(),
                    PageRequest::new(500, offset),
                )
                .await?;
            let fetched = page.items.len();
            items.extend(page.items);
            offset += u32::try_from(fetched).unwrap_or(u32::MAX);
            if fetched == 0 || u64::from(offset) >= page.total {
                break;
            }
        }
        Ok(items)
    }

    async fn collect_relationships(&self) -> AppResult<Vec<genea_domain::Relationship>> {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = self
                .repository
                .list_relationships(PageRequest::new(500, offset))
                .await?;
            let fetched = page.items.len();
            items.extend(page.items);
            offset += u32::try_from(fetched).unwrap_or(u32::MAX);
            if fetched == 0 || u64::from(offset) >= page.total {
                break;
            }
        }
        Ok(items)
    }

    async fn collect_sources(&self) -> AppResult<Vec<Source>> {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = self
                .repository
                .list_sources(PageRequest::new(500, offset))
                .await?;
            let fetched = page.items.len();
            items.extend(page.items);
            offset += u32::try_from(fetched).unwrap_or(u32::MAX);
            if fetched == 0 || u64::from(offset) >= page.total {
                break;
            }
        }
        Ok(items)
    }

    async fn collect_assertions(&self) -> AppResult<Vec<Assertion>> {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = self
                .repository
                .list_assertions(PageRequest::new(500, offset))
                .await?;
            let fetched = page.items.len();
            items.extend(page.items);
            offset += u32::try_from(fetched).unwrap_or(u32::MAX);
            if fetched == 0 || u64::from(offset) >= page.total {
                break;
            }
        }
        Ok(items)
    }

    async fn collect_media(&self, include_media_bytes: bool) -> AppResult<Vec<ExportMedia>> {
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = self
                .repository
                .list_media(PageRequest::new(500, offset))
                .await?;
            let fetched = page.items.len();
            for media in page.items {
                let targets = self.repository.targets_for_media(&media.id).await?;
                let data_base64 = if include_media_bytes {
                    let bytes = self.media.get(&media.storage_key).await?;
                    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
                } else {
                    None
                };
                items.push(ExportMedia {
                    media,
                    targets,
                    data_base64,
                });
            }
            offset += u32::try_from(fetched).unwrap_or(u32::MAX);
            if fetched == 0 || u64::from(offset) >= page.total {
                break;
            }
        }
        Ok(items)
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
            if let Some(person) = self.repository.get_person(&id).await? {
                summaries.insert(id.to_string(), PersonSummary::from_person(&person));
            }
        }
        Ok(summaries)
    }

    async fn summary_with_events(&self, person: &Person) -> AppResult<PersonSummary> {
        let mut summary = PersonSummary::from_person(person);
        let events = self
            .repository
            .events_for_person(&person.id, DEFAULT_PAGE)
            .await?;
        for event in events.items {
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
        Ok(summary)
    }
}

fn participants_or_default(summaries: &HashMap<String, PersonSummary>, event: &Event) -> EventView {
    EventView {
        event: event.clone(),
        participants: event
            .participants
            .iter()
            .filter_map(|participant| summaries.get(participant.person_id.as_str()).cloned())
            .collect(),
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
