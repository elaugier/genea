//! Application-service integration tests against the real `SQLite` repository and
//! the local media store (no mocks, no network).

use std::sync::Arc;

use genea_application::demo::seed_demo;
use genea_application::{
    Actor, Application, IdGenerator, NewPerson, ProposedMutation, SequenceIdGenerator,
    UuidGenerator,
};
use genea_domain::EntityKind;
use genea_media_local::LocalMediaStore;
use genea_storage_api::{GenealogyRepository, MediaStore, PageRequest, ProposalStatus};
use genea_storage_sqlite::SqliteStore;
use tempfile::TempDir;

struct Harness {
    application: Application,
    store: Arc<SqliteStore>,
    media: Arc<LocalMediaStore>,
    _directory: TempDir,
}

async fn harness() -> Harness {
    let directory = tempfile::tempdir().expect("temp directory");
    let store = Arc::new(SqliteStore::open_in_memory().expect("in-memory sqlite"));
    let media = Arc::new(
        LocalMediaStore::open(directory.path().join("media"))
            .await
            .expect("local media store"),
    );
    let application = Application::new(
        store.clone(),
        media.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
    );
    application.migrate().await.expect("migrations");
    Harness {
        application,
        store,
        media,
        _directory: directory,
    }
}

#[tokio::test]
async fn demo_seed_produces_a_browsable_family() {
    let harness = harness().await;
    let demo = seed_demo(&harness.application).await.expect("seed demo");

    let stats = harness.application.stats().await.expect("stats");
    assert_eq!(stats.people, 9);
    assert_eq!(stats.events, 13);
    assert_eq!(stats.relationships, 14);
    assert_eq!(stats.sources, 3);
    assert_eq!(stats.assertions, 4);
    assert_eq!(stats.media, 1);

    let tree = harness.application.tree(&demo.root, 3).await.expect("tree");
    assert_eq!(tree.root.name, "Aurélie Verdier");
    assert!(tree.nodes.len() >= 7, "tree nodes: {}", tree.nodes.len());
    assert!(!tree.edges.is_empty());
    assert!(!tree.truncated);

    let timeline = harness
        .application
        .timeline(Some(&demo.root), 100)
        .await
        .expect("timeline");
    assert_eq!(
        timeline.subject.as_ref().map(|person| person.name.as_str()),
        Some("Aurélie Verdier")
    );
    let labels: Vec<_> = timeline
        .entries
        .iter()
        .filter_map(|entry| entry.date_label.as_deref())
        .collect();
    let mut sorted = labels.clone();
    sorted.sort_unstable();
    assert_eq!(labels, sorted, "timeline must be chronological");

    let detail = harness
        .application
        .person_detail(&demo.root)
        .await
        .expect("detail");
    assert_eq!(detail.relationships.len(), 6);
    assert!(!detail.assertions.is_empty());
    assert_eq!(detail.media.len(), 1);

    let (media, bytes) = harness
        .application
        .media_bytes(&demo.media)
        .await
        .expect("media bytes");
    assert!(bytes.starts_with(b"genea"));
    assert_eq!(media.content_hash.len(), 64);
    assert_eq!(bytes.len() as u64, media.byte_size);
    assert!(
        harness
            .media
            .exists(&media.storage_key)
            .await
            .expect("exists")
    );
}

#[tokio::test]
async fn accepting_a_proposal_requires_explicit_approval_and_audits_it() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed demo");

    let pending = harness
        .application
        .list_proposals(Some(ProposalStatus::Pending))
        .await
        .expect("list pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].proposal.actor, "ai:fake");

    let sources_before = harness.application.stats().await.expect("stats").sources;
    harness
        .application
        .accept_proposal(&pending[0].proposal.id, &Actor::user())
        .await
        .expect("accept");
    let sources_after = harness.application.stats().await.expect("stats").sources;
    assert_eq!(sources_after, sources_before + 1);

    let stored = harness
        .application
        .proposal(&pending[0].proposal.id)
        .await
        .expect("proposal")
        .expect("proposal exists");
    assert_eq!(stored.proposal.status, ProposalStatus::Accepted);

    let audit = harness
        .store
        .audit_for(EntityKind::Proposal, &pending[0].proposal.id)
        .await
        .expect("audit");
    let actions: Vec<_> = audit.iter().map(|entry| entry.action.as_str()).collect();
    assert!(actions.contains(&"proposal.create"));
    assert!(actions.contains(&"proposal.accept"));

    let replayed = harness
        .application
        .accept_proposal(&pending[0].proposal.id, &Actor::user())
        .await;
    assert!(replayed.is_err(), "a proposal may be applied only once");
}

#[tokio::test]
async fn rejecting_a_proposal_leaves_the_data_untouched() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed demo");
    let pending = harness
        .application
        .list_proposals(Some(ProposalStatus::Pending))
        .await
        .expect("list pending");
    let proposal = pending.first().expect("demo proposal").proposal.id.clone();
    let before = harness.application.stats().await.expect("stats").sources;
    harness
        .application
        .reject_proposal(&proposal, &Actor::user())
        .await
        .expect("reject");
    let after = harness.application.stats().await.expect("stats").sources;
    assert_eq!(before, after);
    let stored = harness
        .application
        .proposal(&proposal)
        .await
        .expect("proposal")
        .expect("exists");
    assert_eq!(stored.proposal.status, ProposalStatus::Rejected);
}

#[tokio::test]
async fn export_contains_every_seeded_entity() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed demo");
    let json = harness.application.export_json().await.expect("export");
    let value: serde_json::Value = serde_json::from_str(&json).expect("json");
    assert_eq!(value["format"], "genea-json");
    assert_eq!(value["format_version"], 1);
    assert_eq!(value["people"].as_array().expect("people").len(), 9);
    assert_eq!(value["events"].as_array().expect("events").len(), 13);
    assert_eq!(
        value["relationships"].as_array().expect("relations").len(),
        14
    );
    assert_eq!(value["sources"].as_array().expect("sources").len(), 3);
    assert_eq!(value["assertions"].as_array().expect("assertions").len(), 4);
    assert_eq!(value["media"].as_array().expect("media").len(), 1);
}

#[tokio::test]
async fn ids_can_be_deterministic_in_tests() {
    let harness = harness().await;
    let application = Application::new(
        harness.store.clone(),
        harness.media.clone(),
        harness.store.clone(),
        harness.store.clone(),
        harness.store.clone(),
    )
    .with_id_generator(Arc::new(SequenceIdGenerator::new("test")));
    let person = application
        .create_person(
            NewPerson::simple("Test Déterministe").expect("name"),
            &Actor::user(),
        )
        .await
        .expect("create");
    assert_eq!(person.id.as_str(), "test-000001");

    let default_application = Application::new(
        harness.store.clone(),
        harness.media.clone(),
        harness.store.clone(),
        harness.store.clone(),
        harness.store.clone(),
    );
    let generated = default_application
        .create_person(
            NewPerson::simple("Identifiant Aléatoire").expect("name"),
            &Actor::user(),
        )
        .await
        .expect("create");
    assert_ne!(generated.id.as_str(), person.id.as_str());
    assert_eq!(generated.id.as_str().len(), 36);
    assert!(UuidGenerator.next_id().len() == 36);
}

#[tokio::test]
async fn invalid_input_is_rejected_before_storage() {
    let harness = harness().await;
    let result = harness
        .application
        .create_person(
            NewPerson {
                names: vec![],
                sex: None,
                notes: None,
            },
            &Actor::user(),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(harness.application.stats().await.expect("stats").people, 0);
}

#[tokio::test]
async fn search_finds_accented_names_without_accents() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed demo");
    let page = harness
        .application
        .search("aurelie", vec![EntityKind::Person], PageRequest::default())
        .await
        .expect("search");
    assert!(page.total >= 1);
    assert!(page.items.iter().any(|hit| hit.title.contains("Aurélie")));

    let direct = harness
        .application
        .search_people("verdie", 20)
        .await
        .expect("search people");
    assert!(direct.total >= 3);
}

#[tokio::test]
async fn gedcom_import_commits_and_is_idempotent_with_skip_existing() {
    let harness = harness().await;
    let gedcom = "0 HEAD\n1 SOUR GenDIY\n\
0 @I1@ INDI\n1 NAME A /B/\n1 SEX M\n\
0 @I2@ INDI\n1 NAME C /D/\n1 SEX F\n\
0 @F1@ FAM\n1 HUSB @I1@\n1 WIFE @I2@\n\
0 TRLR\n";
    let parsed = harness
        .application
        .gedcom_preview(gedcom, "test.ged")
        .expect("preview");
    assert_eq!(parsed.people.len(), 2);

    let report = harness
        .application
        .import_gedcom(parsed, false)
        .await
        .expect("import");
    assert_eq!(report.imported.people, 2);
    assert_eq!(report.imported.relationships, 1);

    let stats = harness.application.stats().await.expect("stats");
    assert_eq!(stats.people, 2);
    assert_eq!(stats.relationships, 1);

    let person = harness
        .application
        .find_person_by_name("A B")
        .await
        .expect("find")
        .expect("person");
    assert_eq!(person.id.as_str(), "gedcom-I1");

    // A second import without skip_existing must fail atomically.
    let parsed = harness
        .application
        .gedcom_preview(gedcom, "test.ged")
        .expect("preview");
    assert!(
        harness
            .application
            .import_gedcom(parsed, false)
            .await
            .is_err()
    );
    assert_eq!(harness.application.stats().await.expect("stats").people, 2);

    // With skip_existing the same file is a no-op.
    let parsed = harness
        .application
        .gedcom_preview(gedcom, "test.ged")
        .expect("preview");
    let report = harness
        .application
        .import_gedcom(parsed, true)
        .await
        .expect("reimport");
    assert_eq!(report.imported.people, 0);
    assert_eq!(report.skipped_existing, 3);
}

#[tokio::test]
async fn a_human_can_still_propose_then_approve_a_person() {
    let harness = harness().await;
    let proposal = harness
        .application
        .propose(
            ProposedMutation::CreatePerson(NewPerson::simple("Camille Test").expect("name")),
            None,
            "Créé par un humain pour vérifier le circuit complet.",
            &Actor::new("user"),
        )
        .await
        .expect("propose");
    assert_eq!(harness.application.stats().await.expect("stats").people, 0);
    harness
        .application
        .accept_proposal(&proposal.id, &Actor::user())
        .await
        .expect("accept");
    assert_eq!(harness.application.stats().await.expect("stats").people, 1);
    let found = harness
        .application
        .find_person_by_name("Camille")
        .await
        .expect("find")
        .expect("found");
    assert_eq!(found.display_name(), "Camille Test");
}

#[tokio::test]
async fn portable_json_export_import_round_trips_entities_and_media() {
    let source = harness().await;
    seed_demo(&source.application).await.expect("seed demo");
    let json = source
        .application
        .export_json_with_media(true)
        .await
        .expect("portable export");
    let value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    assert_eq!(value["format_version"], 2);
    assert!(value["media"][0]["data_base64"].is_string());

    let restored = harness().await;
    let preview = restored
        .application
        .json_preview(&json, false)
        .await
        .expect("preview");
    assert_eq!(preview.imported.people, 9);
    assert_eq!(preview.imported.media, 1);
    assert_eq!(restored.application.stats().await.expect("stats").people, 0);

    let report = restored
        .application
        .import_json(&json, false)
        .await
        .expect("json import");
    assert_eq!(report.imported.people, 9);
    assert_eq!(report.imported.events, 13);
    assert_eq!(report.imported.relationships, 14);
    assert_eq!(report.imported.sources, 3);
    assert_eq!(report.imported.assertions, 4);
    assert_eq!(report.imported.media, 1);

    let stats = restored.application.stats().await.expect("stats");
    assert_eq!(stats.people, 9);
    assert_eq!(stats.events, 13);
    assert_eq!(stats.relationships, 14);
    assert_eq!(stats.sources, 3);
    assert_eq!(stats.assertions, 4);
    assert_eq!(stats.media, 1);

    let media = restored
        .application
        .repository()
        .list_media(genea_storage_api::PageRequest::first(10))
        .await
        .expect("media list")
        .items
        .into_iter()
        .next()
        .expect("restored media");
    let bytes = restored
        .application
        .media_store()
        .get(&media.storage_key)
        .await
        .expect("restored bytes");
    assert_eq!(bytes.len() as u64, media.byte_size);

    let second = restored
        .application
        .import_json(&json, true)
        .await
        .expect("idempotent reimport");
    assert_eq!(second.imported.people, 0);
    assert_eq!(second.skipped_existing, 44);
    assert_eq!(restored.application.stats().await.expect("stats").people, 9);
}

#[tokio::test]
async fn json_import_rejects_broken_references_before_writing() {
    let source = harness().await;
    seed_demo(&source.application).await.expect("seed demo");
    let json = source
        .application
        .export_json_with_media(true)
        .await
        .expect("portable export");
    let mut value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    value["people"] = serde_json::json!([]);
    let broken = serde_json::to_string(&value).expect("serialize");

    let restored = harness().await;
    let result = restored.application.json_preview(&broken, false).await;
    assert!(result.is_err(), "broken references must be rejected");
    assert_eq!(restored.application.stats().await.expect("stats").people, 0);
    assert_eq!(restored.application.stats().await.expect("stats").events, 0);
}
