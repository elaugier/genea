//! Reusable provider conformance suites.
//!
//! Any new storage or media provider should run these functions in its own
//! tests. They define the minimum behavioural contract: schema migration,
//! atomic writes, optimistic concurrency, pagination, referential integrity,
//! provenance lookup, conversation history and typed failures.
//!
//! Each suite expects a fresh, empty store. Pass a namespace to avoid
//! collisions when a test database is shared.

use chrono::{DateTime, Utc};
use genea_domain::{
    Assertion, AssertionId, AssertionStatus, EntityKind, Event, EventId, EventKind,
    EventParticipant, Media, MediaId, MediaKind, MediaTarget, NameKind, ParentChildKind,
    ParticipantRole, Person, PersonId, PersonName, Relationship, RelationshipId, RelationshipKind,
    RelationshipParticipant, RelationshipRole, Source, SourceId, SourceKind, SubjectRef,
};

use crate::conversation::{Conversation, ConversationStore, Message, MessageRole};
use crate::error::Result;
use crate::media::{MediaStore, PutMedia};
use crate::page::{Page, PageRequest};
use crate::proposal::{Proposal, ProposalStatus, ProposalStore};
use crate::repository::{
    AuditEntry, EventFilter, GenealogyRepository, PersonFilter, WriteBatch, WriteOp,
};
use crate::search::{SearchProvider, SearchRequest};

type CheckResult = std::result::Result<(), String>;

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).expect("valid timestamp")
}

fn fail(message: impl Into<String>) -> String {
    message.into()
}

fn ensure(condition: bool, message: impl Into<String>) -> CheckResult {
    if condition {
        Ok(())
    } else {
        Err(fail(message))
    }
}

fn audit(actor: &str, action: &str, kind: EntityKind, id: &str) -> AuditEntry {
    AuditEntry::new(
        now(),
        actor,
        action,
        kind,
        id,
        serde_json::json!({"conformance": true}),
    )
}

/// Runs the genealogical repository conformance suite.
pub async fn run_repository_conformance(
    repo: &dyn GenealogyRepository,
    namespace: &str,
) -> CheckResult {
    let version = repo.migrate().await.map_err(|error| error.to_string())?;
    ensure(version >= 1, "migrate() must return a schema version >= 1")?;
    ensure(
        repo.schema_version()
            .await
            .map_err(|error| error.to_string())?
            == version,
        "schema_version() must match migrate()",
    )?;
    repo.health_check()
        .await
        .map_err(|error| error.to_string())?;

    let p1 = PersonId::new(format!("{namespace}-person-1")).map_err(|e| e.to_string())?;
    let p2 = PersonId::new(format!("{namespace}-person-2")).map_err(|e| e.to_string())?;
    let p3 = PersonId::new(format!("{namespace}-person-3")).map_err(|e| e.to_string())?;
    let s1 = SourceId::new(format!("{namespace}-source-1")).map_err(|e| e.to_string())?;
    let r1 = RelationshipId::new(format!("{namespace}-rel-1")).map_err(|e| e.to_string())?;
    let e1 = EventId::new(format!("{namespace}-event-1")).map_err(|e| e.to_string())?;
    let a1 = AssertionId::new(format!("{namespace}-assertion-1")).map_err(|e| e.to_string())?;
    let m1 = MediaId::new(format!("{namespace}-media-1")).map_err(|e| e.to_string())?;

    let alice = Person::new(
        p1.clone(),
        vec![
            PersonName::new("Alice Martin", NameKind::Birth, true).map_err(|e| e.to_string())?,
            PersonName::new("Alice Bernard", NameKind::Married, false)
                .map_err(|e| e.to_string())?,
        ],
        None,
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let bob = Person::new(
        p2.clone(),
        vec![PersonName::simple("Bob Martin").map_err(|e| e.to_string())?],
        None,
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let carol = Person::new(
        p3.clone(),
        vec![PersonName::simple("Carol Martin").map_err(|e| e.to_string())?],
        None,
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let source = Source::new(
        s1.clone(),
        SourceKind::CivilRegister,
        "Registre de naissance",
        now(),
    )
    .map_err(|e| e.to_string())?;

    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(alice.clone()));
    batch.push(WriteOp::InsertPerson(bob.clone()));
    batch.push(WriteOp::InsertPerson(carol.clone()));
    batch.push(WriteOp::InsertSource(source.clone()));
    batch.audit(audit(
        "test",
        "person.create",
        EntityKind::Person,
        p1.as_str(),
    ));
    batch.audit(audit(
        "test",
        "person.create",
        EntityKind::Person,
        p2.as_str(),
    ));
    batch.audit(audit(
        "test",
        "person.create",
        EntityKind::Person,
        p3.as_str(),
    ));
    batch.audit(audit(
        "test",
        "source.create",
        EntityKind::Source,
        s1.as_str(),
    ));
    let applied = repo.commit(batch).await.map_err(|e| e.to_string())?;
    ensure(applied == 4, "commit() must report four applied operations")?;

    ensure(
        repo.get_person(&p1)
            .await
            .map_err(|e| e.to_string())?
            .is_some_and(|person| person.names.len() == 2),
        "get_person() must return all recorded names",
    )?;
    ensure(
        repo.get_person(&PersonId::new(format!("{namespace}-missing")).map_err(|e| e.to_string())?)
            .await
            .map_err(|e| e.to_string())?
            .is_none(),
        "unknown person must return None",
    )?;

    let page = repo
        .list_people(&PersonFilter::text("martin"), PageRequest::new(2, 0))
        .await
        .map_err(|e| e.to_string())?;
    ensure(page.total == 3, "list_people total must count all matches")?;
    ensure(page.items.len() == 2, "list_people must honour the limit")?;
    let second = repo
        .list_people(&PersonFilter::text("martin"), PageRequest::new(2, 2))
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        second.items.len() == 1,
        "list_people must honour the offset",
    )?;

    ensure(
        repo.count_people().await.map_err(|e| e.to_string())? == 3,
        "count_people must match inserted people",
    )?;

    // Optimistic concurrency.
    let mut stale = alice.clone();
    stale.touch(now());
    let mut stale_batch = WriteBatch::new();
    stale_batch.push(WriteOp::UpdatePerson {
        person: stale.clone(),
        expected_revision: 0,
    });
    stale_batch.audit(audit(
        "test",
        "person.update",
        EntityKind::Person,
        p1.as_str(),
    ));
    ensure(
        repo.commit(stale_batch).await.is_err(),
        "a stale revision must be rejected",
    )?;
    let mut updated = alice.clone();
    updated.notes = Some("notes mises à jour".to_owned());
    updated.touch(now());
    let mut update_batch = WriteBatch::new();
    update_batch.push(WriteOp::UpdatePerson {
        person: updated.clone(),
        expected_revision: 1,
    });
    update_batch.audit(audit(
        "test",
        "person.update",
        EntityKind::Person,
        p1.as_str(),
    ));
    repo.commit(update_batch).await.map_err(|e| e.to_string())?;
    let reloaded = repo
        .get_person(&p1)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| fail("updated person disappeared"))?;
    ensure(
        reloaded.revision == 2,
        "revision must increase after update",
    )?;
    ensure(
        reloaded.notes.as_deref() == Some("notes mises à jour"),
        "update must persist changes",
    )?;

    let relationship = Relationship::new(
        r1.clone(),
        RelationshipKind::ParentChild {
            kind: ParentChildKind::Biological,
        },
        vec![
            RelationshipParticipant::new(p1.clone(), RelationshipRole::Parent),
            RelationshipParticipant::new(p3.clone(), RelationshipRole::Child),
        ],
        None,
        None,
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let event = Event::new(
        e1.clone(),
        EventKind::Birth,
        Some(genea_domain::GenealogicalDate::parse("1900-05-12").map_err(|e| e.to_string())?),
        Some(genea_domain::Place::new("Lyon").map_err(|e| e.to_string())?),
        vec![EventParticipant::new(p3.clone(), ParticipantRole::Subject)],
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let assertion = Assertion::new(
        a1.clone(),
        SubjectRef::Person(p3.clone()),
        "Née à Lyon en 1900",
        AssertionStatus::Documented,
        vec![s1.clone()],
        Some("conformance".to_owned()),
        Some(90),
        now(),
    )
    .map_err(|e| e.to_string())?;
    let media = Media::new(
        m1.clone(),
        MediaKind::DocumentScan,
        "image/svg+xml",
        "acte.svg",
        "aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "a".repeat(64),
        42,
        Some("acte fictif".to_owned()),
        now(),
    )
    .map_err(|e| e.to_string())?;

    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertRelationship(relationship.clone()));
    batch.push(WriteOp::InsertEvent(event.clone()));
    batch.push(WriteOp::InsertAssertion(assertion.clone()));
    batch.push(WriteOp::InsertMedia(media.clone()));
    batch.push(WriteOp::LinkMedia {
        media_id: m1.clone(),
        target: MediaTarget::Person(p3.clone()),
    });
    batch.push(WriteOp::LinkMedia {
        media_id: m1.clone(),
        target: MediaTarget::Event(e1.clone()),
    });
    batch.audit(audit(
        "test",
        "relationship.create",
        EntityKind::Relationship,
        r1.as_str(),
    ));
    batch.audit(audit(
        "test",
        "event.create",
        EntityKind::Event,
        e1.as_str(),
    ));
    batch.audit(audit(
        "test",
        "assertion.create",
        EntityKind::Assertion,
        a1.as_str(),
    ));
    batch.audit(audit(
        "test",
        "media.create",
        EntityKind::Media,
        m1.as_str(),
    ));
    repo.commit(batch).await.map_err(|e| e.to_string())?;

    ensure(
        repo.get_relationship(&r1)
            .await
            .map_err(|e| e.to_string())?
            .is_some_and(|value| value.participants.len() == 2),
        "relationship must round-trip with participants",
    )?;
    let rels = repo
        .relationships_for_person(&p3, PageRequest::default())
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        rels.items.iter().any(|value| value.id == r1),
        "relationships_for_person must find the relationship",
    )?;
    let events = repo
        .events_for_person(&p3, PageRequest::default())
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        events.items.iter().any(|value| value.id == e1),
        "events_for_person must find the event",
    )?;
    let events = repo
        .list_events(
            &EventFilter {
                person_id: Some(p3.clone()),
                kind: Some(EventKind::Birth),
                text: None,
            },
            PageRequest::default(),
        )
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        events.total == 1,
        "event filter must combine person and kind",
    )?;

    let assertions = repo
        .assertions_for(&SubjectRef::Person(p3.clone()))
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        assertions.iter().any(|value| value.id == a1),
        "assertions_for must find the assertion",
    )?;
    let by_source = repo
        .assertions_for_source(&s1)
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        by_source.iter().any(|value| value.id == a1),
        "assertions_for_source must find the assertion",
    )?;

    let media_for_person = repo
        .media_for_target(&MediaTarget::Person(p3.clone()))
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        media_for_person.iter().any(|value| value.id == m1),
        "media_for_target must find the linked media",
    )?;
    let targets = repo
        .targets_for_media(&m1)
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        targets.contains(&MediaTarget::Person(p3.clone()))
            && targets.contains(&MediaTarget::Event(e1.clone())),
        "targets_for_media must return every association",
    )?;

    let audits = repo
        .audit_for(EntityKind::Person, p3.as_str())
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        audits.iter().any(|value| value.action == "person.create"),
        "audit entries must be persisted",
    )?;

    let stats = repo.stats().await.map_err(|e| e.to_string())?;
    ensure(stats.people == 3, "stats.people must be accurate")?;
    ensure(stats.events == 1, "stats.events must be accurate")?;
    ensure(
        stats.relationships == 1,
        "stats.relationships must be accurate",
    )?;
    ensure(stats.sources == 1, "stats.sources must be accurate")?;
    ensure(stats.assertions == 1, "stats.assertions must be accurate")?;
    ensure(stats.media == 1, "stats.media must be accurate")?;

    // Physical deletion only applies to archived rows.
    let purge_id = PersonId::new(format!("{namespace}-purge")).map_err(|e| e.to_string())?;
    let mut purgeable = Person::new(
        purge_id.clone(),
        vec![PersonName::simple("Personne À Purger").map_err(|e| e.to_string())?],
        None,
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let mut insert_batch = WriteBatch::new();
    insert_batch.push(WriteOp::InsertPerson(purgeable.clone()));
    insert_batch.audit(audit(
        "test",
        "person.create",
        EntityKind::Person,
        purge_id.as_str(),
    ));
    repo.commit(insert_batch).await.map_err(|e| e.to_string())?;
    let mut live_delete = WriteBatch::new();
    live_delete.push(WriteOp::DeletePerson {
        id: purge_id.clone(),
        expected_revision: purgeable.revision,
    });
    live_delete.audit(audit(
        "test",
        "person.purge",
        EntityKind::Person,
        purge_id.as_str(),
    ));
    ensure(
        repo.commit(live_delete)
            .await
            .is_err_and(|error| error.is_conflict()),
        "deleting a row that was never archived must be a conflict",
    )?;
    ensure(
        repo.get_person(&purge_id)
            .await
            .map_err(|e| e.to_string())?
            .is_some(),
        "a refused deletion must leave the row in place",
    )?;
    let live_revision = purgeable.revision;
    purgeable.archived_at = Some(now());
    purgeable.touch(now());
    let mut archive_batch = WriteBatch::new();
    archive_batch.push(WriteOp::UpdatePerson {
        person: purgeable.clone(),
        expected_revision: live_revision,
    });
    archive_batch.audit(audit(
        "test",
        "person.archive",
        EntityKind::Person,
        purge_id.as_str(),
    ));
    repo.commit(archive_batch)
        .await
        .map_err(|e| e.to_string())?;
    let mut purge_batch = WriteBatch::new();
    purge_batch.push(WriteOp::DeletePerson {
        id: purge_id.clone(),
        expected_revision: purgeable.revision,
    });
    purge_batch.audit(audit(
        "test",
        "person.purge",
        EntityKind::Person,
        purge_id.as_str(),
    ));
    repo.commit(purge_batch).await.map_err(|e| e.to_string())?;
    ensure(
        repo.get_person(&purge_id)
            .await
            .map_err(|e| e.to_string())?
            .is_none(),
        "an archived row must be purged at its exact revision",
    )?;

    // The database must refuse to orphan a relationship participant, even
    // once the person is in the trash.
    let mut archived_p1 = repo
        .get_person(&p1)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "person p1 must exist before delete conformance".to_owned())?;
    let p1_live_revision = archived_p1.revision;
    archived_p1.archived_at = Some(now());
    archived_p1.touch(now());
    let p1_revision = archived_p1.revision;
    let mut archive_p1 = WriteBatch::new();
    archive_p1.push(WriteOp::UpdatePerson {
        person: archived_p1,
        expected_revision: p1_live_revision,
    });
    archive_p1.audit(audit(
        "test",
        "person.archive",
        EntityKind::Person,
        p1.as_str(),
    ));
    repo.commit(archive_p1).await.map_err(|e| e.to_string())?;
    let mut delete_batch = WriteBatch::new();
    delete_batch.push(WriteOp::DeletePerson {
        id: p1.clone(),
        expected_revision: p1_revision,
    });
    delete_batch.audit(audit(
        "test",
        "person.delete",
        EntityKind::Person,
        p1.as_str(),
    ));
    ensure(
        repo.commit(delete_batch).await.is_err(),
        "deleting a referenced person must fail instead of orphaning data",
    )?;

    Ok(())
}

/// Runs search conformance. Requires the same underlying data as `repo`.
pub async fn run_search_conformance(
    repo: &dyn GenealogyRepository,
    search: &dyn SearchProvider,
    namespace: &str,
) -> CheckResult {
    let person_id =
        PersonId::new(format!("{namespace}-search-person")).map_err(|e| e.to_string())?;
    let person = Person::new(
        person_id.clone(),
        vec![PersonName::simple("Éloïse Durand").map_err(|e| e.to_string())?],
        None,
        None,
        now(),
    )
    .map_err(|e| e.to_string())?;
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    batch.audit(audit(
        "test",
        "person.create",
        EntityKind::Person,
        person_id.as_str(),
    ));
    repo.commit(batch).await.map_err(|e| e.to_string())?;

    let result = search
        .search(&SearchRequest::new("durand"))
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        result
            .items
            .iter()
            .any(|hit| hit.kind == EntityKind::Person && hit.id == person_id.as_str()),
        "search must find a person by name",
    )?;

    let result = search
        .search(
            &SearchRequest::new("durand")
                .kinds(vec![EntityKind::Event])
                .with_page(PageRequest::first(10)),
        )
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        result.items.iter().all(|hit| hit.kind == EntityKind::Event),
        "search kind filter must be honoured",
    )?;
    Ok(())
}

/// Runs conversation persistence conformance.
pub async fn run_conversation_conformance(
    store: &dyn ConversationStore,
    namespace: &str,
) -> CheckResult {
    let id = format!("{namespace}-conversation");
    let conversation = Conversation {
        id: id.clone(),
        title: "Conversation de test".to_owned(),
        created_at: now(),
        updated_at: now(),
        metadata: serde_json::json!({}),
    };
    store
        .create_conversation(&conversation)
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        store
            .get_conversation(&id)
            .await
            .map_err(|e| e.to_string())?
            .is_some(),
        "conversation must be retrievable",
    )?;

    let message = Message::user(format!("{namespace}-msg-1"), &id, "Bonjour", now());
    store
        .append_message(&message)
        .await
        .map_err(|e| e.to_string())?;
    let mut assistant = message.clone();
    assistant.id = format!("{namespace}-msg-2");
    assistant.role = MessageRole::Assistant;
    "Bonjour, comment puis-je aider ?".clone_into(&mut assistant.content);
    store
        .append_message(&assistant)
        .await
        .map_err(|e| e.to_string())?;

    let messages = store.all_messages(&id).await.map_err(|e| e.to_string())?;
    ensure(
        messages.len() == 2,
        "all_messages must preserve order and count",
    )?;
    ensure(
        messages[0].role == MessageRole::User && messages[1].role == MessageRole::Assistant,
        "message roles must round-trip",
    )?;

    store
        .rename_conversation(&id, "Titre modifié", now())
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        store
            .get_conversation(&id)
            .await
            .map_err(|e| e.to_string())?
            .is_some_and(|value| value.title == "Titre modifié"),
        "rename_conversation must persist",
    )?;

    let page = store
        .list_conversations(PageRequest::default())
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        page.total >= 1,
        "list_conversations must include the conversation",
    )?;

    store
        .delete_conversation(&id)
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        store
            .get_conversation(&id)
            .await
            .map_err(|e| e.to_string())?
            .is_none(),
        "delete_conversation must remove the conversation",
    )?;
    Ok(())
}

/// Runs proposal persistence conformance.
pub async fn run_proposal_conformance(store: &dyn ProposalStore, namespace: &str) -> CheckResult {
    let id = format!("{namespace}-proposal");
    let proposal = Proposal {
        id: id.clone(),
        conversation_id: None,
        title: "Créer une personne".to_owned(),
        rationale: "Test".to_owned(),
        payload: serde_json::json!({"type": "create_person"}),
        status: ProposalStatus::Pending,
        actor: "ai:fake".to_owned(),
        created_at: now(),
        decided_at: None,
    };
    store
        .save_proposal(&proposal)
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        store
            .get_proposal(&id)
            .await
            .map_err(|e| e.to_string())?
            .is_some_and(|value| value.status == ProposalStatus::Pending),
        "pending proposal must be retrievable",
    )?;
    let pending = store
        .list_proposals(Some(ProposalStatus::Pending), PageRequest::default())
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        pending.items.iter().any(|value| value.id == id),
        "list_proposals must filter by status",
    )?;

    store
        .set_proposal_status(
            &id,
            ProposalStatus::Pending,
            ProposalStatus::Accepted,
            now(),
        )
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        store
            .get_proposal(&id)
            .await
            .map_err(|e| e.to_string())?
            .is_some_and(|value| value.status == ProposalStatus::Accepted),
        "proposal status update must persist",
    )?;
    ensure(
        store
            .set_proposal_status(
                &id,
                ProposalStatus::Pending,
                ProposalStatus::Rejected,
                now(),
            )
            .await
            .is_err_and(|error| error.is_conflict()),
        "a stale expected status must be a conflict",
    )?;
    Ok(())
}

/// Runs media byte-store conformance.
pub async fn run_media_conformance(store: &dyn MediaStore) -> CheckResult {
    let payload = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec();
    let stored = store
        .put(PutMedia {
            file_name: "test.svg".to_owned(),
            mime_type: "image/svg+xml".to_owned(),
            bytes: payload.clone(),
        })
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        stored.content_hash.len() == 64,
        "stored object must expose a SHA-256 hash",
    )?;
    ensure(
        store.get(&stored.key).await.map_err(|e| e.to_string())? == payload,
        "media bytes must round-trip",
    )?;
    ensure(
        store.exists(&stored.key).await.map_err(|e| e.to_string())?,
        "exists must report a stored object",
    )?;
    ensure(
        store
            .list_keys()
            .await
            .map_err(|e| e.to_string())?
            .contains(&stored.key),
        "list_keys must enumerate a stored object",
    )?;

    // Content addressing should deduplicate identical bytes.
    let duplicate = store
        .put(PutMedia {
            file_name: "other.svg".to_owned(),
            mime_type: "image/svg+xml".to_owned(),
            bytes: payload,
        })
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        duplicate.key == stored.key,
        "content-addressed stores should deduplicate identical bytes",
    )?;

    ensure(
        store.get("../outside").await.is_err(),
        "media keys must not allow path traversal",
    )?;

    ensure(
        store.delete(&stored.key).await.map_err(|e| e.to_string())?,
        "delete must report a removed object",
    )?;
    ensure(
        !store.exists(&stored.key).await.map_err(|e| e.to_string())?,
        "deleted media must not exist",
    )?;
    Ok(())
}

/// Small helper for provider tests that want an `Ok` page conversion.
pub fn require_page<T>(page: Result<Page<T>>) -> CheckResult {
    page.map(|_| ()).map_err(|error| error.to_string())
}
