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
        store.commit(batch).await.expect("commit");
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
    assert!(store.commit(batch).await.is_err());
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
    store.commit(batch).await.expect("commit");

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
    store.commit(batch).await.expect("insert");

    let mut archived = store.get_person(&id).await.expect("get").expect("person");
    archived.archived_at = Some(now());
    archived.archive_reason = Some("test".to_owned());
    archived.touch(now());
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::UpdatePerson {
        person: archived,
        expected_revision: 1,
    });
    store.commit(batch).await.expect("archive update");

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
    let person = Person::new(
        id.clone(),
        vec![PersonName::simple("Personne Révisionnée").expect("name")],
        None,
        None,
        now(),
    )
    .expect("person");
    let mut batch = WriteBatch::new();
    batch.push(WriteOp::InsertPerson(person));
    store.commit(batch).await.expect("insert");

    let mut stale = WriteBatch::new();
    stale.push(WriteOp::DeletePerson {
        id: id.clone(),
        expected_revision: 99,
    });
    assert!(store.commit(stale).await.is_err());
    assert!(store.get_person(&id).await.expect("get").is_some());

    let mut current = WriteBatch::new();
    current.push(WriteOp::DeletePerson {
        id: id.clone(),
        expected_revision: 1,
    });
    store.commit(current).await.expect("delete at revision");
    assert!(store.get_person(&id).await.expect("get").is_none());
}
