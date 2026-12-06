use chrono::{DateTime, Utc};
use genea_domain::{NameKind, Person, PersonId, PersonName};
use genea_storage_api::conformance::{
    run_conversation_conformance, run_proposal_conformance, run_repository_conformance,
    run_search_conformance,
};
use genea_storage_api::{
    AuditEntry, GenealogyRepository, PageRequest, PersonFilter, WriteBatch, WriteOp,
};
use genea_storage_sqlite::SqliteStore;

/// The store refuses a mutation without an audit entry.
fn audited(mut batch: WriteBatch) -> WriteBatch {
    batch.audit(AuditEntry::new(
        now(),
        "test",
        "test.write",
        genea_domain::EntityKind::Person,
        "test",
        serde_json::Value::Null,
    ));
    batch
}

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp")
}

#[tokio::test]
async fn sqlite_passes_provider_conformance_on_disk() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = SqliteStore::open(directory.path().join("genea.db")).expect("open");
    run_repository_conformance(&store, "disk")
        .await
        .expect("repository conformance");
    run_search_conformance(&store, &store, "disk")
        .await
        .expect("search conformance");
    run_conversation_conformance(&store, "disk")
        .await
        .expect("conversation conformance");
    run_proposal_conformance(&store, "disk")
        .await
        .expect("proposal conformance");
}

#[tokio::test]
async fn sqlite_passes_provider_conformance_in_memory() {
    let store = SqliteStore::open_in_memory().expect("open");
    run_repository_conformance(&store, "mem")
        .await
        .expect("repository conformance");
    run_search_conformance(&store, &store, "mem")
        .await
        .expect("search conformance");
}

#[tokio::test]
async fn migrations_are_idempotent() {
    let store = SqliteStore::open_in_memory().expect("open");
    let first = store.migrate().await.expect("migrate");
    let second = store.migrate().await.expect("migrate");
    assert_eq!(first, second);
    assert!(store.schema_version().await.expect("version") >= 1);
}

#[tokio::test]
async fn data_survives_reopening_the_database() {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("genea.db");
    let id = PersonId::new("persisted-person").expect("id");
    {
        let store = SqliteStore::open(&path).expect("open");
        store.migrate().await.expect("migrate");
        let person = Person::new(
            id.clone(),
            vec![PersonName::new("Jeanne Persistée", NameKind::Birth, true).expect("name")],
            None,
            None,
            now(),
        )
        .expect("person");
        let mut batch = WriteBatch::new();
        batch.push(WriteOp::InsertPerson(person));
        batch.audit(AuditEntry::new(
            now(),
            "test",
            "person.create",
            genea_domain::EntityKind::Person,
            id.as_str(),
            serde_json::json!({}),
        ));
        store.commit(audited(batch)).await.expect("commit");
    }
    let reopened = SqliteStore::open(&path).expect("reopen");
    let person = reopened
        .get_person(&id)
        .await
        .expect("get")
        .expect("person exists");
    assert_eq!(person.display_name(), "Jeanne Persistée");
}

#[tokio::test]
async fn a_failed_batch_rolls_back_everything_including_audit() {
    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let id = PersonId::new("rollback-person").expect("id");
    let person = Person::new(
        id.clone(),
        vec![PersonName::simple("Personne Annulée").expect("name")],
        None,
        None,
        now(),
    )
    .expect("person");

    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    // Missing person references make the second operation fail.
    batch.push(WriteOp::InsertEvent(
        genea_domain::Event::new(
            genea_domain::EventId::new("rollback-event").expect("id"),
            genea_domain::EventKind::Birth,
            None,
            None,
            vec![genea_domain::EventParticipant::new(
                PersonId::new("missing-person").expect("id"),
                genea_domain::ParticipantRole::Subject,
            )],
            None,
            now(),
        )
        .expect("event"),
    ));
    batch.audit(AuditEntry::new(
        now(),
        "test",
        "person.create",
        genea_domain::EntityKind::Person,
        id.as_str(),
        serde_json::json!({}),
    ));
    assert!(store.commit(audited(batch)).await.is_err());
    assert!(store.get_person(&id).await.expect("get").is_none());
    assert!(
        store.recent_audit(10).await.expect("audit").is_empty(),
        "audit must roll back with the data"
    );
}

#[tokio::test]
async fn search_is_accent_and_case_insensitive() {
    use genea_storage_api::{SearchProvider, SearchRequest};

    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let id = PersonId::new("accent-person").expect("id");
    let person = Person::new(
        id.clone(),
        vec![PersonName::simple("Éloïse Noël").expect("name")],
        None,
        None,
        now(),
    )
    .expect("person");
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    store.commit(audited(batch)).await.expect("commit");

    let hits = store
        .search(&SearchRequest::new("eloise noel"))
        .await
        .expect("search");
    assert!(hits.items.iter().any(|hit| hit.id == id.as_str()));
}

#[tokio::test]
async fn backup_creates_a_readable_database() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = SqliteStore::open(directory.path().join("source.db")).expect("open");
    store.migrate().await.expect("migrate");
    let backup_path = directory.path().join("backup.db");
    store.backup_to(&backup_path).await.expect("backup");
    assert!(backup_path.exists());

    let restored = SqliteStore::open(&backup_path).expect("open backup");
    assert!(restored.schema_version().await.expect("version") >= 1);
    assert_eq!(
        restored
            .list_people(&PersonFilter::default(), PageRequest::default())
            .await
            .expect("list")
            .total,
        0
    );
}

#[tokio::test]
async fn archived_rows_are_hidden_from_active_reads_but_present_in_snapshot() {
    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let id = PersonId::new("archived-person").expect("id");
    let person = Person::new(
        id.clone(),
        vec![PersonName::simple("Personne Archivée").expect("name")],
        None,
        None,
        now(),
    )
    .expect("person");
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    store.commit(audited(batch)).await.expect("insert");

    let mut archived = store.get_person(&id).await.expect("get").expect("person");
    archived.archived_at = Some(now());
    archived.archive_reason = Some("test".to_owned());
    archived.touch(now());
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::UpdatePerson {
        person: archived,
        expected_revision: 1,
    });
    store.commit(audited(batch)).await.expect("archive update");

    let active = store
        .list_people(&PersonFilter::default(), PageRequest::first(10))
        .await
        .expect("active list");
    assert_eq!(active.total, 0);
    assert_eq!(store.count_people().await.expect("count"), 0);
    assert!(
        store
            .get_person(&id)
            .await
            .expect("raw get")
            .expect("archived row")
            .archived_at
            .is_some()
    );

    let trash = store
        .list_archived(PageRequest::first(10))
        .await
        .expect("trash");
    assert_eq!(trash.total, 1);
    assert_eq!(trash.items[0].id, id.to_string());
    assert_eq!(trash.items[0].archive_reason.as_deref(), Some("test"));

    let snapshot = store.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.people.len(), 1);
    assert!(snapshot.people[0].archived_at.is_some());
}

#[tokio::test]
async fn physical_delete_requires_the_exact_revision() {
    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let id = PersonId::new("revisioned-delete-person").expect("id");
    // Only an archived row can be physically deleted.
    let mut person = Person::new(
        id.clone(),
        vec![PersonName::simple("Personne Révisionnée").expect("name")],
        None,
        None,
        now(),
    )
    .expect("person");
    person.archived_at = Some(now());
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    store.commit(audited(batch)).await.expect("insert");

    let mut stale = WriteBatch::new();
    stale.push(WriteOp::DeletePerson {
        id: id.clone(),
        expected_revision: 99,
    });
    assert!(store.commit(audited(stale)).await.is_err());
    assert!(store.get_person(&id).await.expect("get").is_some());

    let mut current = WriteBatch::new();
    current.push(WriteOp::DeletePerson {
        id: id.clone(),
        expected_revision: 1,
    });
    store
        .commit(audited(current))
        .await
        .expect("delete at revision");
    assert!(store.get_person(&id).await.expect("get").is_none());
}

#[tokio::test]
async fn stats_on_an_uninitialised_store_report_schema_version_zero() {
    let store = SqliteStore::open_in_memory().expect("open");
    let stats = store.stats().await.expect("stats before migrate");
    assert_eq!(stats.schema_version, 0);
    assert_eq!(stats.people, 0);
}

#[tokio::test]
async fn like_wildcards_in_a_person_filter_are_literal() {
    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let mut batch = WriteBatch::new();
    for (id, name) in [("w1", "John Martin"), ("w2", "Jehn 100% Martin")] {
        batch.push(WriteOp::InsertPerson(
            Person::new(
                PersonId::new(id).expect("id"),
                vec![PersonName::simple(name).expect("name")],
                None,
                None,
                now(),
            )
            .expect("person"),
        ));
    }
    store.commit(audited(batch)).await.expect("insert");
    let count = |text: &'static str| {
        let store = &store;
        async move {
            store
                .list_people(&PersonFilter::text(text), PageRequest::default())
                .await
                .expect("list")
                .total
        }
    };
    assert_eq!(count("%").await, 1, "`%` matches only the literal percent");
    assert_eq!(
        count("J_hn").await,
        0,
        "`_` is not a single-character joker"
    );
    assert_eq!(count("martin").await, 2);
}

#[tokio::test]
async fn a_message_for_an_unknown_conversation_is_not_found() {
    use genea_storage_api::{ConversationStore, Message};

    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let error = store
        .append_message(&Message::user("m1", "absente", "bonjour", now()))
        .await
        .expect_err("unknown conversation");
    assert!(error.is_not_found(), "{error}");
}

#[tokio::test]
async fn a_mutation_without_an_audit_entry_is_refused() {
    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let id = PersonId::new("unaudited").expect("id");
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(
        Person::new(
            id.clone(),
            vec![PersonName::simple("Sans Trace").expect("name")],
            None,
            None,
            now(),
        )
        .expect("person"),
    ));
    assert!(store.commit(batch).await.is_err());
    assert!(store.get_person(&id).await.expect("get").is_none());
}

#[tokio::test]
async fn reindex_rebuilds_derived_columns_without_touching_revisions() {
    use genea_storage_api::{SearchProvider, SearchRequest};
    let store = SqliteStore::open_in_memory().expect("open");
    store.migrate().await.expect("migrate");
    let id = PersonId::new("reindex-p1").expect("id");
    let person = Person::new(
        id.clone(),
        vec![PersonName::new("Éloïse Reindex", NameKind::Birth, true).expect("name")],
        None,
        None,
        now(),
    )
    .expect("person");
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    batch.audit(AuditEntry::new(
        now(),
        "test",
        "person.create",
        genea_domain::EntityKind::Person,
        id.as_str(),
        serde_json::json!({}),
    ));
    store.commit(audited(batch)).await.expect("commit");

    let report = store.reindex().await.expect("reindex");
    assert_eq!(report.people, 1);

    // Search still relies on the rebuilt columns, the entity is unchanged.
    let hits = store
        .search(&SearchRequest::new("eloise reindex"))
        .await
        .expect("search");
    assert!(
        !hits.is_empty(),
        "search after reindex must find the person"
    );
    let reloaded = store.get_person(&id).await.expect("get").expect("person");
    assert_eq!(reloaded.revision, 1, "reindex must not bump revisions");
}
