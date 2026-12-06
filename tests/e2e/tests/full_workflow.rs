//! Full local workflow: seed the fictional family, converse through the fake
//! provider, confirm a proposal, export, back up, and reopen the database.
//!
//! No network, no model file and no external service are used.

use std::sync::Arc;

use genea_ai_fake::FakeProvider;
use genea_application::demo::seed_demo;
use genea_application::{Actor, Application};
use genea_domain::EntityKind;
use genea_media_local::LocalMediaStore;
use genea_orchestrator::Orchestrator;
use genea_storage_api::{GenealogyRepository, ProposalStatus};
use genea_storage_sqlite::SqliteStore;
use tempfile::TempDir;

struct Harness {
    application: Arc<Application>,
    orchestrator: Orchestrator,
    store: Arc<SqliteStore>,
    media: Arc<LocalMediaStore>,
    directory: TempDir,
    database: std::path::PathBuf,
}

async fn harness() -> Harness {
    let directory = tempfile::tempdir().expect("temp directory");
    let database = directory.path().join("genea.db");
    let store = Arc::new(SqliteStore::open(&database).expect("sqlite"));
    let media = Arc::new(
        LocalMediaStore::open(directory.path().join("media"))
            .await
            .expect("media store"),
    );
    let application = Arc::new(Application::new(
        store.clone(),
        media.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
    ));
    application.migrate().await.expect("migrations");
    let orchestrator = Orchestrator::new(Arc::clone(&application), Arc::new(FakeProvider::new()));
    Harness {
        application,
        orchestrator,
        store,
        media,
        directory,
        database,
    }
}

#[tokio::test]
async fn demo_chat_proposal_export_and_backup_round_trip() {
    let harness = harness().await;
    let demo = seed_demo(&harness.application).await.expect("seed demo");

    let stats = harness.application.stats().await.expect("stats");
    assert_eq!(stats.people, 9);
    assert_eq!(stats.events, 13);
    assert_eq!(stats.relationships, 14);
    assert_eq!(stats.sources, 3);
    assert_eq!(stats.assertions, 4);
    assert_eq!(stats.media, 1);

    // A read conversation uses tools but never mutates the store.
    let read = harness
        .orchestrator
        .chat(None, "Qui est Aurélie Verdier ?")
        .await
        .expect("read chat");
    assert!(!read.reply.trim().is_empty());
    assert!(
        !read.tool_calls.is_empty(),
        "the fake provider should search"
    );
    assert!(read.proposals.is_empty());
    assert_eq!(harness.application.stats().await.expect("stats").people, 9);

    // A write conversation produces a pending proposal only.
    let write = harness
        .orchestrator
        .chat(
            Some(&read.conversation_id),
            "Crée une personne Camille Fictif",
        )
        .await
        .expect("write chat");
    assert_eq!(write.proposals.len(), 1);
    let proposal = &write.proposals[0];
    assert_eq!(proposal.status, ProposalStatus::Pending);
    assert!(proposal.actor.starts_with("ai:"));
    assert_eq!(harness.application.stats().await.expect("stats").people, 9);

    // Human confirmation applies the mutation with an auditable actor.
    harness
        .application
        .accept_proposal(&proposal.id, &Actor::user())
        .await
        .expect("accept proposal");
    assert_eq!(harness.application.stats().await.expect("stats").people, 10);
    let created = harness
        .application
        .find_person_by_name("Camille Fictif")
        .await
        .expect("search")
        .expect("created person");
    let detail = harness
        .application
        .person_detail(&created.id)
        .await
        .expect("detail");
    assert_eq!(detail.person.display_name(), "Camille Fictif");

    let pending = harness
        .application
        .list_proposals(Some(ProposalStatus::Pending))
        .await
        .expect("pending proposals");
    assert_eq!(
        pending.len(),
        1,
        "the seeded demo proposal must stay pending"
    );
    assert_ne!(pending[0].proposal.id, proposal.id);

    // Export is valid, complete JSON.
    let export = harness.application.export_json().await.expect("export");
    let value: serde_json::Value = serde_json::from_str(&export).expect("valid export JSON");
    assert_eq!(value["format"], "genea-json");
    assert_eq!(value["people"].as_array().expect("people").len(), 10);
    assert_eq!(value["media"].as_array().expect("media").len(), 1);

    // Media bytes are still readable through the content-addressed store.
    let media = harness
        .application
        .repository()
        .get_media(&demo.media)
        .await
        .expect("get media")
        .expect("demo media");
    let bytes = harness
        .application
        .media_store()
        .get(&media.storage_key)
        .await
        .expect("media bytes");
    assert!(!bytes.is_empty());

    // The composite backup is a directory whose database copy is readable
    // with the same counts, and which carries the media bytes.
    let backup = harness.directory.path().join("backup");
    harness.application.backup(&backup).await.expect("backup");
    let backup_store = SqliteStore::open(backup.join("genea.db")).expect("open backup");
    let backup_stats = backup_store.stats().await.expect("backup stats");
    assert_eq!(backup_stats.people, 10);
    assert!(
        backup.join("media").is_dir(),
        "backup must carry media bytes"
    );

    // Data survives closing and reopening the primary database.
    drop(harness.orchestrator);
    drop(harness.application);
    drop(harness.store);
    drop(harness.media);
    let reopened = SqliteStore::open(&harness.database).expect("reopen");
    let reopened_stats = reopened.stats().await.expect("reopened stats");
    assert_eq!(reopened_stats.people, 10);
    let hits = search_people(&reopened, "Camille").await;
    assert!(
        hits >= 1,
        "created person should be searchable after reopen"
    );
}

async fn search_people(store: &SqliteStore, query: &str) -> usize {
    use genea_storage_api::{PageRequest, SearchProvider, SearchRequest};
    let page = store
        .search(&SearchRequest {
            query: query.to_owned(),
            kinds: vec![EntityKind::Person],
            page: PageRequest::first(20),
        })
        .await
        .expect("search");
    page.items.len()
}
